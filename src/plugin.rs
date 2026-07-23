//! Frozen six-symbol C ABI.  All native authority remains behind the affine
//! broker client; pointers and release allocations are validated in private
//! registries before any dereference or free.

use crate::broker_protocol::*;
use crate::native_session::{NativeBrokerClient, NativeBrokerSession, NativeClientFault};
use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::sync::{Mutex, OnceLock};

const ABI_VERSION: u32 = 3;
const START_SIZE: u32 = 48;
const EXECUTE_SIZE: u32 = 64;
const TERMINAL_SIZE: u32 = 48;
const DISPOSITION_SIZE: u32 = 96;

#[cfg(test)]
const KIND_INVALID: u32 = 0;
const KIND_STARTED: u32 = 1;
const KIND_EXECUTED: u32 = 2;
const KIND_REFUSED: u32 = 3;
const KIND_RETIRED: u32 = 5;
const KIND_INDETERMINATE: u32 = 6;

const HAS_SESSION: u32 = 0x01;
const HAS_POSTGRES_BYTES: u32 = 0x02;
const TERMINAL: u32 = 0x04;
const SUPERVISED: u32 = 0x08;
const RELEASE_REQUIRED: u32 = 0x10;

#[repr(C)]
pub struct LibpglitePluginSessionHandle {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LibpglitePluginSessionStartRequest {
    struct_size: u32,
    abi_version: u32,
    flags: u32,
    reserved0: u32,
    correlation: u64,
    deadline_mono_ns: u64,
    data_dir_fd: i32,
    reserved1: u32,
    reserved2: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LibpglitePluginSessionExecuteRequest {
    struct_size: u32,
    abi_version: u32,
    flags: u32,
    reserved0: u32,
    generation: u64,
    correlation: u64,
    deadline_mono_ns: u64,
    postgres_bytes: *const u8,
    postgres_bytes_len: u64,
    reserved1: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LibpglitePluginSessionTerminalRequest {
    struct_size: u32,
    abi_version: u32,
    flags: u32,
    reserved0: u32,
    generation: u64,
    correlation: u64,
    deadline_mono_ns: u64,
    reserved1: u64,
}

#[repr(C)]
pub struct LibpglitePluginSessionDisposition {
    struct_size: u32,
    abi_version: u32,
    kind: u32,
    fault_domain: u32,
    fault_code: u32,
    flags: u32,
    generation: u64,
    correlation: u64,
    retirement_proof: u64,
    session: *mut LibpglitePluginSessionHandle,
    postgres_bytes: *const u8,
    postgres_bytes_len: u64,
    release_token: *mut libc::c_void,
    reserved: [u64; 2],
}

impl LibpglitePluginSessionDisposition {
    fn base(kind: u32, generation: u64, correlation: u64) -> Self {
        Self {
            struct_size: DISPOSITION_SIZE,
            abi_version: ABI_VERSION,
            kind,
            fault_domain: 0,
            fault_code: 0,
            flags: 0,
            generation,
            correlation,
            retirement_proof: 0,
            session: ptr::null_mut(),
            postgres_bytes: ptr::null(),
            postgres_bytes_len: 0,
            release_token: ptr::null_mut(),
            reserved: [0; 2],
        }
    }

    fn fault(kind: u32, generation: u64, correlation: u64, domain: u16, code: u32) -> Self {
        let mut disposition = Self::base(kind, generation, correlation);
        disposition.fault_domain = u32::from(domain);
        disposition.fault_code = code;
        disposition
    }

    fn from_client_fault(generation: u64, correlation: u64, fault: NativeClientFault) -> Self {
        let kind = u32::from(fault.disposition);
        let mut disposition = Self::fault(kind, generation, correlation, fault.domain, fault.code);
        if kind == KIND_INDETERMINATE {
            disposition.flags = TERMINAL | if fault.supervised { SUPERVISED } else { 0 };
        }
        disposition
    }

    fn invalid() -> Self {
        // The release operation writes exact all-zero storage.
        unsafe { std::mem::zeroed() }
    }
}

struct SessionEntry {
    session: NativeBrokerSession,
}
struct ReleaseEntry {
    bytes: Box<[u8]>,
}

fn sessions() -> &'static Mutex<HashMap<usize, Box<SessionEntry>>> {
    static SESSIONS: OnceLock<Mutex<HashMap<usize, Box<SessionEntry>>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn releases() -> &'static Mutex<HashMap<usize, Box<ReleaseEntry>>> {
    static RELEASES: OnceLock<Mutex<HashMap<usize, Box<ReleaseEntry>>>> = OnceLock::new();
    RELEASES.get_or_init(|| Mutex::new(HashMap::new()))
}

#[unsafe(no_mangle)]
pub extern "C" fn libpglite_plugin_abi_version() -> u32 {
    ABI_VERSION
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn libpglite_plugin_session_start(
    request: *const LibpglitePluginSessionStartRequest,
) -> LibpglitePluginSessionDisposition {
    ffi_boundary(|| {
        let request = unsafe { request.as_ref() }.ok_or_else(|| abi_fault(0, 0, 1))?;
        validate_start(request)?;
        let session = NativeBrokerClient::start(
            request.data_dir_fd,
            request.correlation,
            request.deadline_mono_ns,
        )
        .map_err(|fault| {
            LibpglitePluginSessionDisposition::from_client_fault(0, request.correlation, fault)
        })?;
        let generation = session.generation();
        let mut entry = Box::new(SessionEntry { session });
        let pointer = (&mut *entry as *mut SessionEntry).cast::<LibpglitePluginSessionHandle>();
        sessions()
            .lock()
            .map_err(|_| internal_fault(generation, request.correlation, 4))?
            .insert(pointer as usize, entry);
        let mut disposition =
            LibpglitePluginSessionDisposition::base(KIND_STARTED, generation, request.correlation);
        disposition.flags = HAS_SESSION;
        disposition.session = pointer;
        Ok(disposition)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn libpglite_plugin_session_execute(
    session_io: *mut *mut LibpglitePluginSessionHandle,
    request: *const LibpglitePluginSessionExecuteRequest,
) -> LibpglitePluginSessionDisposition {
    ffi_boundary(|| {
        let request = unsafe { request.as_ref() }.ok_or_else(|| abi_fault(0, 0, 1))?;
        validate_execute(request)?;
        let key = session_key(session_io, request.generation, request.correlation)?;
        let bytes = if request.postgres_bytes_len == 0 {
            &[][..]
        } else {
            unsafe {
                std::slice::from_raw_parts(
                    request.postgres_bytes,
                    request.postgres_bytes_len as usize,
                )
            }
        };
        let mut registry = sessions()
            .lock()
            .map_err(|_| internal_fault(request.generation, request.correlation, 4))?;
        let Some(entry) = registry.get_mut(&key) else {
            return Err(session_fault(
                request.generation,
                request.correlation,
                SESSION_STALE_GENERATION,
            ));
        };
        if entry.session.generation() != request.generation {
            return Err(session_fault(
                request.generation,
                request.correlation,
                SESSION_STALE_GENERATION,
            ));
        }
        match entry
            .session
            .execute(request.correlation, request.deadline_mono_ns, bytes)
        {
            Ok(bytes) => executed(request.generation, request.correlation, bytes),
            Err(fault) => {
                if fault.disposition == DISPOSITION_INDETERMINATE {
                    registry.remove(&key);
                    unsafe {
                        *session_io = ptr::null_mut();
                    }
                }
                Err(LibpglitePluginSessionDisposition::from_client_fault(
                    request.generation,
                    request.correlation,
                    fault,
                ))
            }
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn libpglite_plugin_session_retire(
    session_io: *mut *mut LibpglitePluginSessionHandle,
    request: *const LibpglitePluginSessionTerminalRequest,
) -> LibpglitePluginSessionDisposition {
    unsafe { terminal_call(session_io, request, OP_RETIRE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn libpglite_plugin_session_cancel(
    session_io: *mut *mut LibpglitePluginSessionHandle,
    request: *const LibpglitePluginSessionTerminalRequest,
) -> LibpglitePluginSessionDisposition {
    unsafe { terminal_call(session_io, request, OP_CANCEL) }
}

unsafe fn terminal_call(
    session_io: *mut *mut LibpglitePluginSessionHandle,
    request: *const LibpglitePluginSessionTerminalRequest,
    operation: u16,
) -> LibpglitePluginSessionDisposition {
    ffi_boundary(|| {
        let request = unsafe { request.as_ref() }.ok_or_else(|| abi_fault(0, 0, 1))?;
        validate_terminal(request)?;
        let key = session_key(session_io, request.generation, request.correlation)?;
        let mut registry = sessions()
            .lock()
            .map_err(|_| internal_fault(request.generation, request.correlation, 4))?;
        let Some(entry) = registry.get_mut(&key) else {
            return Err(session_fault(
                request.generation,
                request.correlation,
                SESSION_STALE_GENERATION,
            ));
        };
        if entry.session.generation() != request.generation {
            return Err(session_fault(
                request.generation,
                request.correlation,
                SESSION_STALE_GENERATION,
            ));
        }
        let result = if operation == OP_RETIRE {
            entry
                .session
                .retire(request.correlation, request.deadline_mono_ns)
        } else {
            entry
                .session
                .cancel(request.correlation, request.deadline_mono_ns)
        };
        match result {
            Ok(_) => {
                registry.remove(&key);
                unsafe {
                    *session_io = ptr::null_mut();
                }
                let mut disposition = LibpglitePluginSessionDisposition::base(
                    KIND_RETIRED,
                    request.generation,
                    request.correlation,
                );
                disposition.flags = TERMINAL;
                disposition.retirement_proof = RETIRED_PROOF;
                Ok(disposition)
            }
            Err(fault) => {
                if fault.disposition == DISPOSITION_INDETERMINATE {
                    registry.remove(&key);
                    unsafe {
                        *session_io = ptr::null_mut();
                    }
                }
                Err(LibpglitePluginSessionDisposition::from_client_fault(
                    request.generation,
                    request.correlation,
                    fault,
                ))
            }
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn libpglite_plugin_session_disposition_release(
    disposition: *mut LibpglitePluginSessionDisposition,
) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(disposition) = (unsafe { disposition.as_mut() }) else {
            return;
        };
        let token = disposition.release_token as usize;
        if token != 0
            && let Ok(mut registry) = releases().lock()
        {
            registry.remove(&token);
        }
        *disposition = LibpglitePluginSessionDisposition::invalid();
    }));
}

fn ffi_boundary(
    operation: impl FnOnce() -> Result<
        LibpglitePluginSessionDisposition,
        LibpglitePluginSessionDisposition,
    >,
) -> LibpglitePluginSessionDisposition {
    match panic::catch_unwind(AssertUnwindSafe(operation)) {
        Ok(Ok(disposition) | Err(disposition)) => disposition,
        Err(_) => internal_fault(0, 0, 3),
    }
}

fn executed(
    generation: u64,
    correlation: u64,
    bytes: Vec<u8>,
) -> Result<LibpglitePluginSessionDisposition, LibpglitePluginSessionDisposition> {
    let mut disposition =
        LibpglitePluginSessionDisposition::base(KIND_EXECUTED, generation, correlation);
    if bytes.is_empty() {
        return Ok(disposition);
    }
    let mut entry = Box::new(ReleaseEntry {
        bytes: bytes.into_boxed_slice(),
    });
    let token = (&mut *entry as *mut ReleaseEntry) as usize;
    disposition.flags = HAS_POSTGRES_BYTES | RELEASE_REQUIRED;
    disposition.postgres_bytes = entry.bytes.as_ptr();
    disposition.postgres_bytes_len = entry.bytes.len() as u64;
    disposition.release_token = token as *mut libc::c_void;
    releases()
        .lock()
        .map_err(|_| internal_fault(generation, correlation, 4))?
        .insert(token, entry);
    Ok(disposition)
}

fn session_key(
    session_io: *mut *mut LibpglitePluginSessionHandle,
    generation: u64,
    correlation: u64,
) -> Result<usize, LibpglitePluginSessionDisposition> {
    let slot =
        unsafe { session_io.as_ref() }.ok_or_else(|| abi_fault(generation, correlation, 1))?;
    if slot.is_null() {
        return Err(session_fault(
            generation,
            correlation,
            SESSION_STALE_GENERATION,
        ));
    }
    Ok(*slot as usize)
}

#[allow(clippy::too_many_arguments)]
fn validate_common(
    size: u32,
    expected: u32,
    version: u32,
    flags: u32,
    reserved: bool,
    correlation: u64,
    deadline: u64,
    generation: u64,
) -> Result<(), LibpglitePluginSessionDisposition> {
    if size != expected {
        return Err(abi_fault(generation, correlation, 2));
    }
    if version != ABI_VERSION {
        return Err(abi_fault(generation, correlation, 3));
    }
    if flags != 0 {
        return Err(abi_fault(generation, correlation, 4));
    }
    if reserved {
        return Err(abi_fault(generation, correlation, 5));
    }
    if correlation == 0 {
        return Err(session_fault(generation, correlation, 5));
    }
    if deadline == 0 {
        return Err(abi_fault(generation, correlation, 9));
    }
    Ok(())
}

fn validate_start(
    request: &LibpglitePluginSessionStartRequest,
) -> Result<(), LibpglitePluginSessionDisposition> {
    validate_common(
        request.struct_size,
        START_SIZE,
        request.abi_version,
        request.flags,
        request.reserved0 != 0 || request.reserved1 != 0 || request.reserved2 != 0,
        request.correlation,
        request.deadline_mono_ns,
        0,
    )?;
    if request.data_dir_fd < 0 {
        return Err(abi_fault(0, request.correlation, 10));
    }
    Ok(())
}

fn validate_execute(
    request: &LibpglitePluginSessionExecuteRequest,
) -> Result<(), LibpglitePluginSessionDisposition> {
    validate_common(
        request.struct_size,
        EXECUTE_SIZE,
        request.abi_version,
        request.flags,
        request.reserved0 != 0 || request.reserved1 != 0,
        request.correlation,
        request.deadline_mono_ns,
        request.generation,
    )?;
    if request.generation == 0 {
        return Err(session_fault(
            0,
            request.correlation,
            SESSION_STALE_GENERATION,
        ));
    }
    if request.postgres_bytes_len == 0 || request.postgres_bytes.is_null() {
        return Err(abi_fault(
            request.generation,
            request.correlation,
            if request.postgres_bytes_len == 0 {
                7
            } else {
                6
            },
        ));
    }
    if request.postgres_bytes_len as usize > MAX_BODY {
        return Err(abi_fault(request.generation, request.correlation, 8));
    }
    Ok(())
}

fn validate_terminal(
    request: &LibpglitePluginSessionTerminalRequest,
) -> Result<(), LibpglitePluginSessionDisposition> {
    validate_common(
        request.struct_size,
        TERMINAL_SIZE,
        request.abi_version,
        request.flags,
        request.reserved0 != 0 || request.reserved1 != 0,
        request.correlation,
        request.deadline_mono_ns,
        request.generation,
    )?;
    if request.generation == 0 {
        return Err(session_fault(
            0,
            request.correlation,
            SESSION_STALE_GENERATION,
        ));
    }
    Ok(())
}

fn abi_fault(generation: u64, correlation: u64, code: u32) -> LibpglitePluginSessionDisposition {
    LibpglitePluginSessionDisposition::fault(
        KIND_REFUSED,
        generation,
        correlation,
        u16::try_from(1).unwrap(),
        code,
    )
}

fn session_fault(
    generation: u64,
    correlation: u64,
    code: u32,
) -> LibpglitePluginSessionDisposition {
    LibpglitePluginSessionDisposition::fault(
        KIND_REFUSED,
        generation,
        correlation,
        FAULT_SESSION,
        code,
    )
}

fn internal_fault(
    generation: u64,
    correlation: u64,
    code: u32,
) -> LibpglitePluginSessionDisposition {
    LibpglitePluginSessionDisposition::fault(
        KIND_REFUSED,
        generation,
        correlation,
        FAULT_INTERNAL,
        code,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use static_assertions::{const_assert, const_assert_eq};

    const_assert_eq!(
        std::mem::size_of::<LibpglitePluginSessionStartRequest>(),
        48
    );
    const_assert_eq!(
        std::mem::align_of::<LibpglitePluginSessionStartRequest>(),
        8
    );
    const_assert_eq!(
        std::mem::size_of::<LibpglitePluginSessionExecuteRequest>(),
        64
    );
    const_assert_eq!(
        std::mem::size_of::<LibpglitePluginSessionTerminalRequest>(),
        48
    );
    const_assert_eq!(std::mem::size_of::<LibpglitePluginSessionDisposition>(), 96);
    const_assert!(RETIRED_PROOF == 0x7f);

    #[test]
    fn release_zeroes_copied_or_foreign_tokens_without_dereferencing_them() {
        let mut disposition = LibpglitePluginSessionDisposition::base(KIND_EXECUTED, 1, 2);
        disposition.release_token = std::ptr::dangling_mut::<libc::c_void>();
        unsafe { libpglite_plugin_session_disposition_release(&mut disposition) };
        assert_eq!(disposition.kind, KIND_INVALID);
        assert_eq!(disposition.struct_size, 0);
    }
}
