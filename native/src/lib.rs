//! Native PGlite adapter for the stable `libpglite` facade.
//!
//! This crate is intentionally internal. The supervised native worker owns this
//! engine; product hosts cannot construct or link it as session authority.

#![allow(dead_code)]

#[cfg(libpglite_native_link_pglite)]
use std::ffi::CString;
#[cfg(libpglite_native_link_pglite)]
use std::ffi::c_void;
#[cfg(libpglite_native_link_pglite)]
use std::fs::{self, File, OpenOptions};
#[cfg(libpglite_native_link_pglite)]
use std::io::{Read, Seek, SeekFrom};
#[cfg(libpglite_native_link_pglite)]
use std::os::fd::{AsRawFd, RawFd};
#[cfg(libpglite_native_link_pglite)]
use std::path::{Path, PathBuf};
#[cfg(libpglite_native_link_pglite)]
use std::process::Command;
#[cfg(libpglite_native_link_pglite)]
use std::ptr;
#[cfg(any(test, libpglite_native_link_pglite))]
use std::sync::Mutex;
#[cfg(libpglite_native_link_pglite)]
use std::sync::OnceLock;
#[cfg(libpglite_native_link_pglite)]
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

use libpglite::{PgliteBackendOutputLedger, PgliteConfig, PgliteError, PgliteResult};
#[cfg(libpglite_native_link_pglite)]
use libpglite::{PgliteBackendOutputRecord, PgliteBackendOutputStream};

#[cfg(libpglite_native_link_pglite)]
const POSTGRES_PREFIX_ENV: &str = "LIBPGLITE_POSTGRES_PREFIX";
#[cfg(libpglite_native_link_pglite)]
const PGLITE_EXIT_ALIVE: i32 = 99;
#[cfg(libpglite_native_link_pglite)]
const POSTGRES_MAIN_LONGJMP: i32 = 100;
#[cfg(any(test, libpglite_native_link_pglite))]
const POSTMASTER_PID_FILE: &str = "postmaster.pid";
#[cfg(libpglite_native_link_pglite)]
const MAX_CAPTURED_BACKEND_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

#[cfg(libpglite_native_link_pglite)]
mod ffi {
    use std::ffi::c_char;
    use std::ffi::c_void;

    unsafe extern "C" {
        pub fn libpglite_native_pgl_start_pglite() -> i32;
        pub fn libpglite_native_pgl_run_atexit_funcs() -> i32;
        pub fn libpglite_native_pgl_set_active(new_value: i32) -> i32;
        pub fn libpglite_native_pgl_pq_flush() -> i32;
        pub fn libpglite_native_pgl_send_conn_data() -> i32;
        pub fn libpglite_native_process_startup_packet() -> i32;
        pub fn libpglite_native_postgres_main_longjmp() -> i32;
        pub fn libpglite_native_postgres_main_loop_once() -> i32;
        pub fn libpglite_native_postgres_send_ready_for_query_if_necessary() -> i32;
        pub fn libpglite_native_postgres_single_user_main(
            argc: i32,
            argv: *mut *mut c_char,
            username: *const c_char,
        ) -> i32;
        pub fn libpglite_native_pq_buffer_remaining_data() -> isize;
        pub fn PostgresMainLoopOnce();
        pub fn PostgresSingleUserMain(argc: i32, argv: *mut *mut c_char, username: *const c_char);
        pub fn pgl_set_rw_cbs(
            read_cb: Option<unsafe extern "C" fn(*mut c_void, usize) -> isize>,
            write_cb: Option<unsafe extern "C" fn(*const c_void, usize) -> isize>,
        );
        pub fn pgl_startPGlite();
    }

    #[inline(never)]
    pub fn native_link_probe() -> usize {
        PostgresMainLoopOnce as usize
            ^ PostgresSingleUserMain as usize
            ^ pgl_set_rw_cbs as usize
            ^ pgl_startPGlite as usize
            ^ libpglite_native_postgres_main_loop_once as usize
            ^ libpglite_native_postgres_main_longjmp as usize
            ^ libpglite_native_postgres_send_ready_for_query_if_necessary as usize
            ^ libpglite_native_postgres_single_user_main as usize
            ^ libpglite_native_process_startup_packet as usize
            ^ libpglite_native_pgl_send_conn_data as usize
            ^ libpglite_native_pgl_pq_flush as usize
            ^ libpglite_native_pgl_run_atexit_funcs as usize
            ^ libpglite_native_pgl_set_active as usize
            ^ libpglite_native_pgl_start_pglite as usize
            ^ libpglite_native_pq_buffer_remaining_data as usize
    }
}

#[derive(Debug)]
struct NativeWorkerEngine {
    #[cfg(libpglite_native_link_pglite)]
    config: PgliteConfig,
    #[cfg(libpglite_native_link_pglite)]
    transport: Box<NativeTransport>,
    #[cfg(libpglite_native_link_pglite)]
    backend_output: PgliteBackendOutputLedger,
    #[cfg(libpglite_native_link_pglite)]
    lifecycle: NativeRuntimeLifecycle,
    #[cfg(not(libpglite_native_link_pglite))]
    shutdown: bool,
}

#[cfg(libpglite_native_link_pglite)]
#[derive(Debug)]
enum NativeRuntimeLifecycle {
    Starting,
    Active(NativeActivePermit<'static>),
    Retired(NativeRetirementReceipt),
    Indeterminate,
}

#[cfg(libpglite_native_link_pglite)]
#[derive(Debug, Default)]
struct NativeTransport {
    input: Vec<u8>,
    read_offset: usize,
    output: Vec<u8>,
}

#[cfg(libpglite_native_link_pglite)]
impl NativeTransport {
    fn begin(&mut self, message: &[u8]) {
        self.input.clear();
        self.input.extend_from_slice(message);
        self.read_offset = 0;
        self.output.clear();
    }

    fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }
}

#[cfg(libpglite_native_link_pglite)]
static ACTIVE_TRANSPORT: AtomicPtr<NativeTransport> = AtomicPtr::new(ptr::null_mut());
#[cfg(libpglite_native_link_pglite)]
static NATIVE_STDIO_CAPTURE_SEQUENCE: AtomicU64 = AtomicU64::new(1);

impl NativeWorkerEngine {
    fn start(config: PgliteConfig) -> PgliteResult<Self> {
        config.validate()?;
        #[cfg(libpglite_native_link_pglite)]
        {
            std::hint::black_box(ffi::native_link_probe());
            let postgres_prefix = postgres_prefix(&config)?;
            ensure_data_dir(&postgres_prefix, &config.data_dir)?;
            remove_stale_single_user_postmaster_pid(&config.data_dir)?;
            let mut start_plan = NativeStartPlan::prepare(&config, &postgres_prefix)?;
            let start_guard = native_process_lifecycle()
                .begin_start()
                .map_err(|fault| fault.into_pglite_error())?;

            let mut runtime = Self {
                config,
                transport: Box::default(),
                backend_output: PgliteBackendOutputLedger::empty(),
                lifecycle: NativeRuntimeLifecycle::Starting,
            };
            ACTIVE_TRANSPORT.store(&mut *runtime.transport, Ordering::SeqCst);
            unsafe {
                ffi::pgl_set_rw_cbs(Some(native_read), Some(native_write));
            }
            if let Err(err) = runtime
                .with_backend_stdio_capture(NativeBackendStdioPhase::Startup, |runtime| {
                    runtime.start_postgres(&mut start_plan)
                })
            {
                ACTIVE_TRANSPORT.store(ptr::null_mut(), Ordering::SeqCst);
                unsafe {
                    ffi::pgl_set_rw_cbs(None, None);
                    let _ = ffi::libpglite_native_pgl_set_active(0);
                }
                start_guard.indeterminate(NativeIndeterminateCause::StartupReturnedFault);
                return Err(err);
            }
            let active_permit = start_guard.activate().map_err(|fault| {
                ACTIVE_TRANSPORT.store(ptr::null_mut(), Ordering::SeqCst);
                unsafe {
                    ffi::pgl_set_rw_cbs(None, None);
                    let _ = ffi::libpglite_native_pgl_set_active(0);
                }
                fault.into_pglite_error()
            })?;
            runtime.lifecycle = NativeRuntimeLifecycle::Active(active_permit);
            Ok(runtime)
        }
        #[cfg(not(libpglite_native_link_pglite))]
        {
            let _ = config;
            Err(PgliteError::initialize(
                "native PGlite runtime is not linked yet; see docs/ADR-0002-NATIVE-PGLITE-BUILD-LANE.md",
            ))
        }
    }

    fn execute_protocol(&mut self, message: &[u8]) -> PgliteResult<Vec<u8>> {
        #[cfg(libpglite_native_link_pglite)]
        if !matches!(self.lifecycle, NativeRuntimeLifecycle::Active(_)) {
            return Err(PgliteError::SessionInactive);
        }
        #[cfg(not(libpglite_native_link_pglite))]
        if self.shutdown {
            return Err(PgliteError::SessionInactive);
        }
        #[cfg(libpglite_native_link_pglite)]
        {
            if message.first() == Some(&b'X') {
                return Ok(Vec::new());
            }
            self.transport.begin(message);
            if message.first() == Some(&0) {
                check_status(
                    unsafe { ffi::libpglite_native_process_startup_packet() },
                    "ProcessStartupPacket",
                )?;
                check_status(
                    unsafe { ffi::libpglite_native_pgl_send_conn_data() },
                    "pgl_sendConnData",
                )?;
                check_status(
                    unsafe { ffi::libpglite_native_pgl_pq_flush() },
                    "pgl_pq_flush",
                )?;
                return Ok(self.transport.finish());
            }

            self.with_backend_stdio_capture(NativeBackendStdioPhase::Protocol, |runtime| {
                while runtime.transport.read_offset < runtime.transport.input.len()
                    || unsafe { ffi::libpglite_native_pq_buffer_remaining_data() } > 0
                {
                    let status = unsafe { ffi::libpglite_native_postgres_main_loop_once() };
                    match status {
                        0 => {}
                        POSTGRES_MAIN_LONGJMP => {
                            check_status(
                                unsafe { ffi::libpglite_native_postgres_main_longjmp() },
                                "PostgresMainLongJmp",
                            )?;
                        }
                        PGLITE_EXIT_ALIVE => break,
                        other => {
                            return Err(PgliteError::protocol(format!(
                                "PostgresMainLoopOnce exited with status {other}"
                            )));
                        }
                    }
                }
                Ok(())
            })?;

            check_status(
                unsafe { ffi::libpglite_native_postgres_send_ready_for_query_if_necessary() },
                "PostgresSendReadyForQueryIfNecessary",
            )?;
            check_status(
                unsafe { ffi::libpglite_native_pgl_pq_flush() },
                "pgl_pq_flush",
            )?;
            Ok(self.transport.finish())
        }
        #[cfg(not(libpglite_native_link_pglite))]
        {
            let _ = message;
            Err(PgliteError::protocol(
                "native PGlite protocol execution is not implemented yet",
            ))
        }
    }

    fn retire_session(mut self) -> PgliteResult<PgliteBackendOutputLedger> {
        #[cfg(libpglite_native_link_pglite)]
        {
            self.retire()?;
            Ok(std::mem::take(&mut self.backend_output))
        }
        #[cfg(not(libpglite_native_link_pglite))]
        {
            if self.shutdown {
                return Err(PgliteError::SessionInactive);
            }
            self.shutdown = true;
            Ok(PgliteBackendOutputLedger::empty())
        }
    }
}

/// Entrypoint used only by the packaged worker executable. The broker and
/// supervisor crates never depend on this crate, so backend objects cannot be
/// linked into either external owner or the six-symbol shared library.
pub fn run_worker_from_inherited_transport() -> std::io::Result<()> {
    worker_process::run()
}

mod worker_process {
    use super::NativeWorkerEngine;
    use libpglite::PgliteConfig;
    use std::io;
    use std::os::fd::RawFd;
    use std::panic::{self, AssertUnwindSafe};

    const FD: RawFd = 3;
    const MAGIC: [u8; 8] = *b"LPG3WRK\0";
    const VERSION: u16 = 3;
    const SIZE: usize = 64;
    const MAX_BODY: usize = 16 * 1024 * 1024;
    const RESPONSE: u16 = 1;
    const TERMINAL: u16 = 2;
    const OPEN: u16 = 1;
    const EXECUTE: u16 = 2;
    const RETIRE: u16 = 3;
    const STARTED: u16 = 1;
    const EXECUTED: u16 = 2;
    const REFUSED: u16 = 3;
    const RETIRED: u16 = 5;
    const INDETERMINATE: u16 = 6;
    const SESSION_DOMAIN: u16 = 3;
    const TRANSPORT_DOMAIN: u16 = 4;
    const WORKER_DOMAIN: u16 = 5;

    #[derive(Clone, Copy)]
    struct Frame {
        operation: u16,
        flags: u16,
        body_len: u32,
        disposition: u16,
        fault_domain: u16,
        fault_code: u32,
        generation: u64,
        correlation: u64,
        deadline: u64,
        proof: u64,
    }

    pub(super) fn run() -> io::Result<()> {
        match panic::catch_unwind(AssertUnwindSafe(run_inner)) {
            Ok(result) => result,
            Err(_) => Err(io::Error::other("native worker panicked")),
        }
    }

    fn run_inner() -> io::Result<()> {
        let mut engine = None;
        let mut generation = 0;
        let mut last_correlation = 0;
        let mut startup_seen = false;
        loop {
            let mut header = [0_u8; SIZE];
            read_exact(FD, &mut header)?;
            let request = match decode(&header) {
                Ok(frame) => frame,
                Err((domain, code)) => {
                    // A malformed header has no trustworthy correspondence;
                    // closing the channel makes the external owner quarantine.
                    let _ = (domain, code);
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "malformed worker frame",
                    ));
                }
            };
            let mut body = vec![0_u8; request.body_len as usize];
            read_exact(FD, &mut body)?;
            if request.correlation == 0 || request.correlation <= last_correlation {
                respond(request, REFUSED, SESSION_DOMAIN, 6, &[])?;
                continue;
            }
            if monotonic_now_ns()? >= request.deadline {
                respond(request, REFUSED, WORKER_DOMAIN, 5, &[])?;
                continue;
            }
            match request.operation {
                OPEN if generation == 0 && body.is_empty() && request.generation != 0 => {
                    let config = PgliteConfig::new("external-native-generation", ".");
                    match NativeWorkerEngine::start(config) {
                        Ok(opened) => {
                            generation = request.generation;
                            last_correlation = request.correlation;
                            engine = Some(opened);
                            respond(request, STARTED, 0, 0, &[])?;
                        }
                        Err(_) => {
                            respond(request, INDETERMINATE, WORKER_DOMAIN, 2, &[])?;
                            return Ok(());
                        }
                    }
                }
                EXECUTE if request.generation == generation && engine.is_some() => {
                    if !startup_seen {
                        if !authentic_startup_message(&body) {
                            respond(request, REFUSED, SESSION_DOMAIN, 8, &[])?;
                            continue;
                        }
                        startup_seen = true;
                    } else if authentic_startup_message(&body) {
                        respond(request, REFUSED, SESSION_DOMAIN, 9, &[])?;
                        continue;
                    }
                    match engine.as_mut().unwrap().execute_protocol(&body) {
                        Ok(output) => {
                            last_correlation = request.correlation;
                            respond(request, EXECUTED, 0, 0, &output)?;
                        }
                        Err(_) => {
                            respond(request, INDETERMINATE, WORKER_DOMAIN, 3, &[])?;
                            return Ok(());
                        }
                    }
                }
                RETIRE
                    if request.generation == generation && engine.is_some() && body.is_empty() =>
                {
                    match engine.take().unwrap().retire_session() {
                        Ok(_) => {
                            last_correlation = request.correlation;
                            let _ = last_correlation;
                            respond(request, RETIRED, 0, 0, &[])?;
                            return Ok(());
                        }
                        Err(_) => {
                            respond(request, INDETERMINATE, WORKER_DOMAIN, 4, &[])?;
                            return Ok(());
                        }
                    }
                }
                _ => respond(request, REFUSED, TRANSPORT_DOMAIN, 9, &[])?,
            }
        }
    }

    fn authentic_startup_message(body: &[u8]) -> bool {
        if body.len() < 8 {
            return false;
        }
        let length = u32::from_be_bytes(body[0..4].try_into().unwrap()) as usize;
        let protocol = u32::from_be_bytes(body[4..8].try_into().unwrap());
        length == body.len() && protocol == 196_608 && body.last() == Some(&0)
    }

    fn decode(bytes: &[u8; SIZE]) -> Result<Frame, (u16, u32)> {
        if bytes[0..8] != MAGIC {
            return Err((TRANSPORT_DOMAIN, 6));
        }
        if u16::from_le_bytes(bytes[8..10].try_into().unwrap()) != VERSION {
            return Err((TRANSPORT_DOMAIN, 7));
        }
        if u16::from_le_bytes(bytes[10..12].try_into().unwrap()) as usize != SIZE {
            return Err((TRANSPORT_DOMAIN, 8));
        }
        if bytes[28..32] != [0; 4] {
            return Err((TRANSPORT_DOMAIN, 11));
        }
        let body_len = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        if body_len as usize > MAX_BODY {
            return Err((TRANSPORT_DOMAIN, 12));
        }
        let frame = Frame {
            operation: u16::from_le_bytes(bytes[12..14].try_into().unwrap()),
            flags: u16::from_le_bytes(bytes[14..16].try_into().unwrap()),
            body_len,
            disposition: u16::from_le_bytes(bytes[20..22].try_into().unwrap()),
            fault_domain: u16::from_le_bytes(bytes[22..24].try_into().unwrap()),
            fault_code: u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            generation: u64::from_le_bytes(bytes[32..40].try_into().unwrap()),
            correlation: u64::from_le_bytes(bytes[40..48].try_into().unwrap()),
            deadline: u64::from_le_bytes(bytes[48..56].try_into().unwrap()),
            proof: u64::from_le_bytes(bytes[56..64].try_into().unwrap()),
        };
        if frame.flags != 0
            || frame.disposition != 0
            || frame.fault_domain != 0
            || frame.fault_code != 0
            || frame.proof != 0
        {
            return Err((TRANSPORT_DOMAIN, 10));
        }
        Ok(frame)
    }

    fn respond(
        request: Frame,
        disposition: u16,
        fault_domain: u16,
        fault_code: u32,
        body: &[u8],
    ) -> io::Result<()> {
        let flags = RESPONSE
            | if matches!(disposition, RETIRED | INDETERMINATE) {
                TERMINAL
            } else {
                0
            };
        let mut bytes = [0_u8; SIZE];
        bytes[0..8].copy_from_slice(&MAGIC);
        bytes[8..10].copy_from_slice(&VERSION.to_le_bytes());
        bytes[10..12].copy_from_slice(&(SIZE as u16).to_le_bytes());
        bytes[12..14].copy_from_slice(&request.operation.to_le_bytes());
        bytes[14..16].copy_from_slice(&flags.to_le_bytes());
        bytes[16..20].copy_from_slice(&(body.len() as u32).to_le_bytes());
        bytes[20..22].copy_from_slice(&disposition.to_le_bytes());
        bytes[22..24].copy_from_slice(&fault_domain.to_le_bytes());
        bytes[24..28].copy_from_slice(&fault_code.to_le_bytes());
        bytes[32..40].copy_from_slice(&request.generation.to_le_bytes());
        bytes[40..48].copy_from_slice(&request.correlation.to_le_bytes());
        bytes[48..56].copy_from_slice(&request.deadline.to_le_bytes());
        write_all(FD, &bytes)?;
        write_all(FD, body)
    }

    fn monotonic_now_ns() -> io::Result<u64> {
        let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
        if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, time.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let time = unsafe { time.assume_init() };
        Ok((time.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(time.tv_nsec as u64))
    }

    fn read_exact(fd: RawFd, bytes: &mut [u8]) -> io::Result<()> {
        let mut offset = 0;
        while offset < bytes.len() {
            let read = unsafe {
                libc::read(
                    fd,
                    bytes[offset..].as_mut_ptr().cast(),
                    bytes.len() - offset,
                )
            };
            if read < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(error);
            }
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "worker owner closed transport",
                ));
            }
            offset += read as usize;
        }
        Ok(())
    }

    fn write_all(fd: RawFd, bytes: &[u8]) -> io::Result<()> {
        let mut offset = 0;
        while offset < bytes.len() {
            let written =
                unsafe { libc::write(fd, bytes[offset..].as_ptr().cast(), bytes.len() - offset) };
            if written < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(error);
            }
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "worker response stalled",
                ));
            }
            offset += written as usize;
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn first_authentic_startup_is_structural_not_host_metadata() {
            let startup = [0, 0, 0, 9, 0, 3, 0, 0, 0];
            assert!(authentic_startup_message(&startup));
            assert!(!authentic_startup_message(b"host-id"));
        }
    }
}

impl Drop for NativeWorkerEngine {
    fn drop(&mut self) {
        #[cfg(libpglite_native_link_pglite)]
        {
            let lifecycle =
                std::mem::replace(&mut self.lifecycle, NativeRuntimeLifecycle::Indeterminate);
            drop(lifecycle);
        }
    }
}

impl NativeWorkerEngine {
    #[cfg(libpglite_native_link_pglite)]
    fn retire(&mut self) -> PgliteResult<()> {
        let lifecycle =
            std::mem::replace(&mut self.lifecycle, NativeRuntimeLifecycle::Indeterminate);
        let permit = match lifecycle {
            NativeRuntimeLifecycle::Active(permit) => permit,
            retired @ NativeRuntimeLifecycle::Retired(_) => {
                self.lifecycle = retired;
                return Ok(());
            }
            NativeRuntimeLifecycle::Starting | NativeRuntimeLifecycle::Indeterminate => {
                return Err(PgliteError::SessionInactive);
            }
        };

        let stdio_guard = match native_stdio_capture_guard().lock() {
            Ok(guard) => guard,
            Err(_) => {
                return self.finish_retirement_fault(NativeRetirementFault::Retaining {
                    permit,
                    cause: NativeRetainingCause::StdioCaptureGuardPoisoned,
                    source: PgliteError::retirement(
                        "native backend stdio capture guard is poisoned",
                    ),
                });
            }
        };
        let lease = match NativeBackendStdioLease::begin(NativeBackendStdioPhase::Shutdown) {
            Ok(lease) => lease,
            Err(source) => {
                drop(stdio_guard);
                return self.finish_retirement_fault(NativeRetirementFault::Retaining {
                    permit,
                    cause: NativeRetainingCause::StdioCaptureSetupFailed,
                    source,
                });
            }
        };
        let retirement_guard = match permit.begin_retirement() {
            Ok(guard) => guard,
            Err(fault) => {
                drop(lease);
                drop(stdio_guard);
                return self.finish_retirement_fault(fault);
            }
        };

        let result = self.retire_postgres();
        let records = lease.finish();
        drop(stdio_guard);
        let result = match records {
            Ok(records) => {
                self.backend_output.extend(records);
                result
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => match retirement_guard.retire() {
                Ok(receipt) => {
                    self.lifecycle = NativeRuntimeLifecycle::Retired(receipt);
                    Ok(())
                }
                Err(fault) => self.finish_retirement_fault(fault),
            },
            Err(source) => {
                retirement_guard.indeterminate(NativeIndeterminateCause::RetirementReturnedFault);
                self.finish_retirement_fault(NativeRetirementFault::Indeterminate {
                    cause: NativeIndeterminateCause::RetirementReturnedFault,
                    source,
                })
            }
        }
    }

    #[cfg(libpglite_native_link_pglite)]
    fn finish_retirement_fault(
        &mut self,
        fault: NativeRetirementFault<'static>,
    ) -> PgliteResult<()> {
        match fault {
            NativeRetirementFault::Retaining {
                permit,
                cause,
                source,
            } => {
                let _ = cause;
                self.lifecycle = NativeRuntimeLifecycle::Active(permit);
                Err(source)
            }
            NativeRetirementFault::Indeterminate { cause, source } => {
                let _ = cause;
                self.lifecycle = NativeRuntimeLifecycle::Indeterminate;
                Err(source)
            }
        }
    }

    #[cfg(libpglite_native_link_pglite)]
    fn retire_postgres(&mut self) -> PgliteResult<()> {
        unsafe {
            let _ = ffi::libpglite_native_pgl_set_active(0);
            let status = ffi::libpglite_native_pgl_run_atexit_funcs();
            ACTIVE_TRANSPORT.store(ptr::null_mut(), Ordering::SeqCst);
            ffi::pgl_set_rw_cbs(None, None);
            check_status(status, "pgl_run_atexit_funcs")?;
        }
        remove_current_single_user_postmaster_pid(&self.config.data_dir)
    }

    #[cfg(libpglite_native_link_pglite)]
    fn with_backend_stdio_capture<T>(
        &mut self,
        phase: NativeBackendStdioPhase,
        operation: impl FnOnce(&mut Self) -> PgliteResult<T>,
    ) -> PgliteResult<T> {
        let _guard = native_stdio_capture_guard().lock().map_err(|_| {
            PgliteError::initialize("native backend stdio capture guard is poisoned")
        })?;
        let lease = NativeBackendStdioLease::begin(phase)?;
        let result = operation(self);
        let records = lease.finish()?;
        self.backend_output.extend(records);
        result
    }

    #[cfg(libpglite_native_link_pglite)]
    fn start_postgres(&mut self, plan: &mut NativeStartPlan) -> PgliteResult<()> {
        check_status(
            unsafe { ffi::libpglite_native_pgl_set_active(1) },
            "pgl_setPGliteActive",
        )?;
        let status = unsafe {
            ffi::libpglite_native_postgres_single_user_main(
                plan.argv.len() as i32,
                plan.argv.as_mut_ptr(),
                plan.user.as_ptr(),
            )
        };
        if status != PGLITE_EXIT_ALIVE {
            return Err(PgliteError::initialize(format!(
                "PostgresSingleUserMain exited with status {status}, expected {PGLITE_EXIT_ALIVE}"
            )));
        }
        check_status(
            unsafe { ffi::libpglite_native_pgl_start_pglite() },
            "pgl_startPGlite",
        )
    }
}

#[cfg(libpglite_native_link_pglite)]
struct NativeStartPlan {
    user: CString,
    _args: Vec<CString>,
    argv: Vec<*mut std::ffi::c_char>,
}

#[cfg(libpglite_native_link_pglite)]
impl NativeStartPlan {
    fn prepare(config: &PgliteConfig, postgres_prefix: &Path) -> PgliteResult<Self> {
        let user = CString::new(config.user.as_str())
            .map_err(|_| PgliteError::initialize("database user contains a NUL byte"))?;
        let data_dir = config.data_dir.to_string_lossy().into_owned();
        let postgres = postgres_prefix
            .join("bin")
            .join("postgres")
            .to_string_lossy()
            .into_owned();
        let args = [
            postgres.as_str(),
            "--single",
            "-F",
            "-O",
            "-j",
            "-c",
            "search_path=public",
            "-c",
            "exit_on_error=false",
            "-c",
            "log_checkpoints=false",
            "-c",
            "max_worker_processes=0",
            "-c",
            "max_parallel_workers=0",
            "-c",
            "max_parallel_workers_per_gather=0",
            "-D",
            data_dir.as_str(),
            config.database.as_str(),
        ];
        let args = args
            .iter()
            .map(|arg| {
                CString::new(*arg).map_err(|_| {
                    PgliteError::initialize("native Postgres argument contains a NUL byte")
                })
            })
            .collect::<PgliteResult<Vec<_>>>()?;
        let argv = args
            .iter()
            .map(|arg| arg.as_ptr().cast_mut())
            .collect::<Vec<_>>();
        Ok(Self {
            user,
            _args: args,
            argv,
        })
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
struct NativeLifecycleOwner {
    state: Mutex<NativeLifecycleState>,
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl NativeLifecycleOwner {
    const fn fresh() -> Self {
        Self {
            state: Mutex::new(NativeLifecycleState::Fresh),
        }
    }

    fn begin_start(&self) -> Result<NativeStartGuard<'_>, NativeStartAdmissionFault> {
        let mut state = self.lock_state_for_start()?;
        match &*state {
            NativeLifecycleState::Fresh => {
                *state = NativeLifecycleState::Starting;
                Ok(NativeStartGuard {
                    owner: self,
                    armed: true,
                })
            }
            NativeLifecycleState::Indeterminate(indeterminate) => {
                Err(NativeStartAdmissionFault::Indeterminate(*indeterminate))
            }
            other => Err(NativeStartAdmissionFault::AlreadyAdmitted(other.phase())),
        }
    }

    fn lock_state_for_start(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, NativeLifecycleState>, NativeStartAdmissionFault> {
        match self.state.lock() {
            Ok(state) => Ok(state),
            Err(poisoned) => {
                let mut state = poisoned.into_inner();
                let indeterminate = NativeIndeterminate {
                    phase: state.phase(),
                    cause: NativeIndeterminateCause::LifecycleLockPoisoned,
                };
                *state = NativeLifecycleState::Indeterminate(indeterminate);
                Err(NativeStartAdmissionFault::Indeterminate(indeterminate))
            }
        }
    }

    fn activate(&self) -> Result<(), NativeStartAdmissionFault> {
        let mut state = self.lock_state_for_start()?;
        if matches!(*state, NativeLifecycleState::Starting) {
            *state = NativeLifecycleState::Active;
            Ok(())
        } else {
            let indeterminate = NativeIndeterminate {
                phase: state.phase(),
                cause: NativeIndeterminateCause::LifecycleInvariantLost,
            };
            *state = NativeLifecycleState::Indeterminate(indeterminate);
            Err(NativeStartAdmissionFault::Indeterminate(indeterminate))
        }
    }

    fn begin_retirement(&self) -> Result<(), NativeRetirementTransitionFault> {
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => {
                let mut state = poisoned.into_inner();
                let indeterminate = NativeIndeterminate {
                    phase: state.phase(),
                    cause: NativeIndeterminateCause::LifecycleLockPoisoned,
                };
                *state = NativeLifecycleState::Indeterminate(indeterminate);
                return Err(NativeRetirementTransitionFault::Indeterminate(
                    indeterminate,
                ));
            }
        };
        if matches!(*state, NativeLifecycleState::Active) {
            *state = NativeLifecycleState::Retiring;
            Ok(())
        } else {
            let indeterminate = NativeIndeterminate {
                phase: state.phase(),
                cause: NativeIndeterminateCause::LifecycleInvariantLost,
            };
            *state = NativeLifecycleState::Indeterminate(indeterminate);
            Err(NativeRetirementTransitionFault::Indeterminate(
                indeterminate,
            ))
        }
    }

    fn retire(&self) -> Result<NativeRetirementReceipt, NativeIndeterminate> {
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => {
                let mut state = poisoned.into_inner();
                let indeterminate = NativeIndeterminate {
                    phase: state.phase(),
                    cause: NativeIndeterminateCause::LifecycleLockPoisoned,
                };
                *state = NativeLifecycleState::Indeterminate(indeterminate);
                return Err(indeterminate);
            }
        };
        if matches!(*state, NativeLifecycleState::Retiring) {
            *state = NativeLifecycleState::Retired(NativeRetirementReceipt::sealed());
            Ok(NativeRetirementReceipt::sealed())
        } else {
            let indeterminate = NativeIndeterminate {
                phase: state.phase(),
                cause: NativeIndeterminateCause::LifecycleInvariantLost,
            };
            *state = NativeLifecycleState::Indeterminate(indeterminate);
            Err(indeterminate)
        }
    }

    fn indeterminate(&self, phase: NativeLifecyclePhase, cause: NativeIndeterminateCause) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *state = NativeLifecycleState::Indeterminate(NativeIndeterminate { phase, cause });
    }

    #[cfg(test)]
    fn test_state(&self) -> NativeLifecycleTestState {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match &*state {
            NativeLifecycleState::Fresh => NativeLifecycleTestState::Fresh,
            NativeLifecycleState::Starting => NativeLifecycleTestState::Starting,
            NativeLifecycleState::Active => NativeLifecycleTestState::Active,
            NativeLifecycleState::Retiring => NativeLifecycleTestState::Retiring,
            NativeLifecycleState::Retired(_) => NativeLifecycleTestState::Retired,
            NativeLifecycleState::Indeterminate(indeterminate) => {
                NativeLifecycleTestState::Indeterminate(*indeterminate)
            }
        }
    }
}

#[cfg(libpglite_native_link_pglite)]
fn native_process_lifecycle() -> &'static NativeLifecycleOwner {
    static OWNER: OnceLock<NativeLifecycleOwner> = OnceLock::new();
    OWNER.get_or_init(NativeLifecycleOwner::fresh)
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
enum NativeLifecycleState {
    Fresh,
    Starting,
    Active,
    Retiring,
    Retired(NativeRetirementReceipt),
    Indeterminate(NativeIndeterminate),
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl NativeLifecycleState {
    fn phase(&self) -> NativeLifecyclePhase {
        match self {
            Self::Fresh => NativeLifecyclePhase::Fresh,
            Self::Starting => NativeLifecyclePhase::Starting,
            Self::Active => NativeLifecyclePhase::Active,
            Self::Retiring => NativeLifecyclePhase::Retiring,
            Self::Retired(_) => NativeLifecyclePhase::Retired,
            Self::Indeterminate(indeterminate) => indeterminate.phase,
        }
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeLifecyclePhase {
    Fresh,
    Starting,
    Active,
    Retiring,
    Retired,
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NativeIndeterminate {
    phase: NativeLifecyclePhase,
    cause: NativeIndeterminateCause,
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeIndeterminateCause {
    LifecycleLockPoisoned,
    LifecycleInvariantLost,
    StartupReturnedFault,
    StartupUnwound,
    ActiveRuntimeDropped,
    RetirementReturnedFault,
    RetirementUnwound,
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
enum NativeStartAdmissionFault {
    AlreadyAdmitted(NativeLifecyclePhase),
    Indeterminate(NativeIndeterminate),
}

#[cfg(libpglite_native_link_pglite)]
impl NativeStartAdmissionFault {
    fn into_pglite_error(self) -> PgliteError {
        match self {
            Self::AlreadyAdmitted(phase) => PgliteError::initialize(format!(
                "native PGlite supports one backend startup per process; lifecycle is already {phase:?}"
            )),
            Self::Indeterminate(indeterminate) => PgliteError::initialize(format!(
                "native PGlite lifecycle became indeterminate during {:?}: {:?}",
                indeterminate.phase, indeterminate.cause
            )),
        }
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
struct NativeStartGuard<'owner> {
    owner: &'owner NativeLifecycleOwner,
    armed: bool,
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl<'owner> NativeStartGuard<'owner> {
    fn activate(mut self) -> Result<NativeActivePermit<'owner>, NativeStartAdmissionFault> {
        if let Err(fault) = self.owner.activate() {
            self.armed = false;
            return Err(fault);
        }
        self.armed = false;
        Ok(NativeActivePermit {
            owner: self.owner,
            armed: true,
        })
    }

    fn indeterminate(mut self, cause: NativeIndeterminateCause) {
        self.owner
            .indeterminate(NativeLifecyclePhase::Starting, cause);
        self.armed = false;
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl Drop for NativeStartGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.owner.indeterminate(
                NativeLifecyclePhase::Starting,
                NativeIndeterminateCause::StartupUnwound,
            );
        }
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
struct NativeActivePermit<'owner> {
    owner: &'owner NativeLifecycleOwner,
    armed: bool,
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl<'owner> NativeActivePermit<'owner> {
    fn begin_retirement(
        mut self,
    ) -> Result<NativeRetirementGuard<'owner>, NativeRetirementFault<'owner>> {
        match self.owner.begin_retirement() {
            Ok(()) => {
                self.armed = false;
                Ok(NativeRetirementGuard {
                    owner: self.owner,
                    armed: true,
                })
            }
            Err(NativeRetirementTransitionFault::Indeterminate(indeterminate)) => {
                self.armed = false;
                Err(NativeRetirementFault::Indeterminate {
                    cause: indeterminate.cause,
                    source: PgliteError::retirement(format!(
                        "native PGlite lifecycle became indeterminate during {:?}: {:?}",
                        indeterminate.phase, indeterminate.cause
                    )),
                })
            }
        }
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl Drop for NativeActivePermit<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.owner.indeterminate(
                NativeLifecyclePhase::Active,
                NativeIndeterminateCause::ActiveRuntimeDropped,
            );
        }
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
struct NativeRetirementGuard<'owner> {
    owner: &'owner NativeLifecycleOwner,
    armed: bool,
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl<'owner> NativeRetirementGuard<'owner> {
    fn retire(mut self) -> Result<NativeRetirementReceipt, NativeRetirementFault<'owner>> {
        match self.owner.retire() {
            Ok(receipt) => {
                self.armed = false;
                Ok(receipt)
            }
            Err(indeterminate) => {
                self.armed = false;
                Err(NativeRetirementFault::Indeterminate {
                    cause: indeterminate.cause,
                    source: PgliteError::retirement(format!(
                        "native PGlite retirement commit became indeterminate during {:?}: {:?}",
                        indeterminate.phase, indeterminate.cause
                    )),
                })
            }
        }
    }

    fn indeterminate(mut self, cause: NativeIndeterminateCause) {
        self.owner
            .indeterminate(NativeLifecyclePhase::Retiring, cause);
        self.armed = false;
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl Drop for NativeRetirementGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.owner.indeterminate(
                NativeLifecyclePhase::Retiring,
                NativeIndeterminateCause::RetirementUnwound,
            );
        }
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
struct NativeRetirementReceipt {
    _sealed: (),
}

#[cfg(any(test, libpglite_native_link_pglite))]
impl NativeRetirementReceipt {
    fn sealed() -> Self {
        Self { _sealed: () }
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
enum NativeRetirementTransitionFault {
    Indeterminate(NativeIndeterminate),
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeRetainingCause {
    StdioCaptureGuardPoisoned,
    StdioCaptureSetupFailed,
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug)]
enum NativeRetirementFault<'owner> {
    Retaining {
        permit: NativeActivePermit<'owner>,
        cause: NativeRetainingCause,
        source: PgliteError,
    },
    Indeterminate {
        cause: NativeIndeterminateCause,
        source: PgliteError,
    },
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeLifecycleTestState {
    Fresh,
    Starting,
    Active,
    Retiring,
    Retired,
    Indeterminate(NativeIndeterminate),
}

#[cfg(libpglite_native_link_pglite)]
#[derive(Debug, Clone, Copy)]
enum NativeBackendStdioPhase {
    Startup,
    Protocol,
    Shutdown,
}

#[cfg(libpglite_native_link_pglite)]
impl NativeBackendStdioPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Startup => "native_backend_startup",
            Self::Protocol => "native_backend_protocol",
            Self::Shutdown => "native_backend_shutdown",
        }
    }
}

#[cfg(libpglite_native_link_pglite)]
struct NativeBackendStdioLease {
    phase: NativeBackendStdioPhase,
    stdin: RedirectedFd,
    stdout: CapturedFd,
    stderr: CapturedFd,
    restored: bool,
}

#[cfg(libpglite_native_link_pglite)]
impl NativeBackendStdioLease {
    fn begin(phase: NativeBackendStdioPhase) -> PgliteResult<Self> {
        unsafe {
            libc::fflush(ptr::null_mut());
        }
        Ok(Self {
            phase,
            stdin: RedirectedFd::redirect_to_dev_null(libc::STDIN_FILENO, "stdin")?,
            stdout: CapturedFd::redirect(libc::STDOUT_FILENO, "stdout")?,
            stderr: CapturedFd::redirect(libc::STDERR_FILENO, "stderr")?,
            restored: false,
        })
    }

    fn finish(mut self) -> PgliteResult<Vec<PgliteBackendOutputRecord>> {
        self.restore()?;
        let mut records = Vec::new();
        if let Some(text) = self.stdout.read_text()? {
            records.push(PgliteBackendOutputRecord::new(
                PgliteBackendOutputStream::Stdout,
                self.phase.as_str(),
                text,
            ));
        }
        if let Some(text) = self.stderr.read_text()? {
            records.push(PgliteBackendOutputRecord::new(
                PgliteBackendOutputStream::Stderr,
                self.phase.as_str(),
                text,
            ));
        }
        Ok(records)
    }

    fn restore(&mut self) -> PgliteResult<()> {
        if self.restored {
            return Ok(());
        }
        unsafe {
            libc::fflush(ptr::null_mut());
        }
        self.stderr.restore()?;
        self.stdout.restore()?;
        self.stdin.restore()?;
        self.restored = true;
        Ok(())
    }
}

#[cfg(libpglite_native_link_pglite)]
impl Drop for NativeBackendStdioLease {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

#[cfg(libpglite_native_link_pglite)]
struct CapturedFd {
    label: &'static str,
    fd: RawFd,
    saved_fd: RawFd,
    file: File,
    path: PathBuf,
    restored: bool,
}

#[cfg(libpglite_native_link_pglite)]
struct RedirectedFd {
    label: &'static str,
    fd: RawFd,
    saved_fd: RawFd,
    restored: bool,
}

#[cfg(libpglite_native_link_pglite)]
impl RedirectedFd {
    fn redirect_to_dev_null(fd: RawFd, label: &'static str) -> PgliteResult<Self> {
        let file = OpenOptions::new()
            .read(true)
            .open("/dev/null")
            .map_err(|error| {
                PgliteError::initialize(format!(
                    "native backend stdio capture failed to open /dev/null for {label}: {error}"
                ))
            })?;
        let saved_fd = unsafe { libc::dup(fd) };
        if saved_fd < 0 {
            return Err(PgliteError::initialize(format!(
                "native backend stdio capture failed to duplicate {label}: {}",
                std::io::Error::last_os_error()
            )));
        }
        if unsafe { libc::dup2(file.as_raw_fd(), fd) } < 0 {
            let error = std::io::Error::last_os_error();
            unsafe {
                libc::close(saved_fd);
            }
            return Err(PgliteError::initialize(format!(
                "native backend stdio capture failed to redirect {label}: {error}"
            )));
        }
        Ok(Self {
            label,
            fd,
            saved_fd,
            restored: false,
        })
    }

    fn restore(&mut self) -> PgliteResult<()> {
        if self.restored {
            return Ok(());
        }
        if unsafe { libc::dup2(self.saved_fd, self.fd) } < 0 {
            return Err(PgliteError::initialize(format!(
                "native backend stdio capture failed to restore {}: {}",
                self.label,
                std::io::Error::last_os_error()
            )));
        }
        unsafe {
            libc::close(self.saved_fd);
        }
        self.restored = true;
        Ok(())
    }
}

#[cfg(libpglite_native_link_pglite)]
impl Drop for RedirectedFd {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

#[cfg(libpglite_native_link_pglite)]
impl CapturedFd {
    fn redirect(fd: RawFd, label: &'static str) -> PgliteResult<Self> {
        let (path, file) = create_capture_file(label)?;
        let saved_fd = unsafe { libc::dup(fd) };
        if saved_fd < 0 {
            return Err(PgliteError::initialize(format!(
                "native backend stdio capture failed to duplicate {label}: {}",
                std::io::Error::last_os_error()
            )));
        }
        if unsafe { libc::dup2(file.as_raw_fd(), fd) } < 0 {
            let error = std::io::Error::last_os_error();
            unsafe {
                libc::close(saved_fd);
            }
            return Err(PgliteError::initialize(format!(
                "native backend stdio capture failed to redirect {label}: {error}"
            )));
        }
        Ok(Self {
            label,
            fd,
            saved_fd,
            file,
            path,
            restored: false,
        })
    }

    fn restore(&mut self) -> PgliteResult<()> {
        if self.restored {
            return Ok(());
        }
        if unsafe { libc::dup2(self.saved_fd, self.fd) } < 0 {
            return Err(PgliteError::initialize(format!(
                "native backend stdio capture failed to restore {}: {}",
                self.label,
                std::io::Error::last_os_error()
            )));
        }
        unsafe {
            libc::close(self.saved_fd);
        }
        self.restored = true;
        Ok(())
    }

    fn read_text(&mut self) -> PgliteResult<Option<String>> {
        self.file.seek(SeekFrom::Start(0)).map_err(|error| {
            PgliteError::initialize(format!(
                "native backend stdio capture failed to seek {} output: {error}",
                self.label
            ))
        })?;
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 8192];
        loop {
            let length = self.file.read(&mut buffer).map_err(|error| {
                PgliteError::initialize(format!(
                    "native backend stdio capture failed to read {} output: {error}",
                    self.label
                ))
            })?;
            if length == 0 {
                break;
            }
            if bytes.len().saturating_add(length) > MAX_CAPTURED_BACKEND_OUTPUT_BYTES {
                return Err(PgliteError::initialize(format!(
                    "native backend {} output exceeded the {} byte custody limit",
                    self.label, MAX_CAPTURED_BACKEND_OUTPUT_BYTES
                )));
            }
            bytes.extend_from_slice(&buffer[..length]);
        }
        if bytes.is_empty() {
            Ok(None)
        } else {
            Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
        }
    }
}

#[cfg(libpglite_native_link_pglite)]
impl Drop for CapturedFd {
    fn drop(&mut self) {
        let _ = self.restore();
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(libpglite_native_link_pglite)]
fn create_capture_file(label: &'static str) -> PgliteResult<(PathBuf, File)> {
    for _ in 0..100 {
        let sequence = NATIVE_STDIO_CAPTURE_SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let path = PathBuf::from(format!(
            ".libpglite-native-stdio-{}-{label}-{sequence}.log",
            std::process::id()
        ));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(PgliteError::initialize(format!(
                    "native backend stdio capture failed to create {}: {error}",
                    path.display()
                )));
            }
        }
    }
    Err(PgliteError::initialize(
        "native backend stdio capture could not allocate a unique capture file",
    ))
}

#[cfg(libpglite_native_link_pglite)]
fn native_stdio_capture_guard() -> &'static Mutex<()> {
    static GUARD: OnceLock<Mutex<()>> = OnceLock::new();
    GUARD.get_or_init(|| Mutex::new(()))
}

#[cfg(libpglite_native_link_pglite)]
fn postgres_prefix(config: &PgliteConfig) -> PgliteResult<PathBuf> {
    config
        .environment
        .iter()
        .find_map(|(key, value)| (key == POSTGRES_PREFIX_ENV).then(|| PathBuf::from(value)))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|worker| worker.parent().map(|directory| directory.join("postgres")))
                .filter(|prefix| prefix.join("bin/initdb").is_file())
        })
        .ok_or_else(|| {
            PgliteError::initialize("native PGlite worker bundle is missing its PostgreSQL prefix")
        })
}

#[cfg(libpglite_native_link_pglite)]
fn ensure_data_dir(postgres_prefix: &Path, data_dir: &Path) -> PgliteResult<()> {
    if data_dir.join("PG_VERSION").is_file() {
        return Ok(());
    }
    if data_dir.exists()
        && data_dir
            .read_dir()
            .map(|mut it| it.next().is_some())
            .unwrap_or(true)
    {
        return Err(PgliteError::initialize(format!(
            "data directory {} exists but is not an initialized PostgreSQL cluster",
            data_dir.display()
        )));
    }
    let initdb = postgres_prefix.join("bin").join("initdb");
    let lib_dir = postgres_prefix.join("lib");
    let output = Command::new(&initdb)
        .arg("-D")
        .arg(data_dir)
        .arg("--encoding")
        .arg("UTF8")
        .arg("--locale")
        .arg("C")
        .arg("--locale-provider")
        .arg("libc")
        .arg("--auth")
        .arg("trust")
        .env("DYLD_LIBRARY_PATH", &lib_dir)
        .env("LD_LIBRARY_PATH", &lib_dir)
        .output()
        .map_err(|err| {
            PgliteError::initialize(format!(
                "failed to run initdb at {}: {err}",
                initdb.display()
            ))
        })?;
    if !output.status.success() {
        return Err(PgliteError::initialize(format!(
            "initdb failed with status {}: {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

#[cfg(any(test, libpglite_native_link_pglite))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostmasterPidLock {
    SingleUser { pid: i32 },
    Postmaster,
}

#[cfg(any(test, libpglite_native_link_pglite))]
fn remove_stale_single_user_postmaster_pid(data_dir: &std::path::Path) -> PgliteResult<()> {
    let Some(PostmasterPidLock::SingleUser { pid }) = read_postmaster_pid_lock(data_dir)? else {
        return Ok(());
    };
    if native_process_is_alive(pid) {
        return Err(PgliteError::initialize(format!(
            "native PGlite data directory {} is locked by active single-user process {pid}",
            data_dir.display()
        )));
    }
    remove_postmaster_pid(data_dir, "stale single-user")
}

#[cfg(any(test, libpglite_native_link_pglite))]
fn remove_current_single_user_postmaster_pid(data_dir: &std::path::Path) -> PgliteResult<()> {
    let Some(PostmasterPidLock::SingleUser { pid }) = read_postmaster_pid_lock(data_dir)? else {
        return Ok(());
    };
    if pid != std::process::id() as i32 {
        if native_process_is_alive(pid) {
            return Err(PgliteError::retirement(format!(
                "native PGlite data directory {} is locked by active single-user process {pid}",
                data_dir.display()
            )));
        }
        return remove_postmaster_pid(data_dir, "stale single-user");
    }
    remove_postmaster_pid(data_dir, "current single-user")
}

#[cfg(any(test, libpglite_native_link_pglite))]
fn read_postmaster_pid_lock(data_dir: &std::path::Path) -> PgliteResult<Option<PostmasterPidLock>> {
    let path = data_dir.join(POSTMASTER_PID_FILE);
    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(PgliteError::initialize(format!(
                "failed to read native PGlite lockfile {}: {error}",
                path.display()
            )));
        }
    };
    let Some(first_line) = contents.lines().next() else {
        return Ok(Some(PostmasterPidLock::Postmaster));
    };
    let Ok(raw_pid) = first_line.trim().parse::<i64>() else {
        return Ok(Some(PostmasterPidLock::Postmaster));
    };
    if raw_pid >= 0 {
        return Ok(Some(PostmasterPidLock::Postmaster));
    }
    let pid = raw_pid
        .checked_abs()
        .and_then(|pid| i32::try_from(pid).ok())
        .ok_or_else(|| {
            PgliteError::initialize(format!(
                "native PGlite single-user lock pid is outside supported range in {}",
                path.display()
            ))
        })?;
    Ok(Some(PostmasterPidLock::SingleUser { pid }))
}

#[cfg(any(test, libpglite_native_link_pglite))]
fn remove_postmaster_pid(data_dir: &std::path::Path, lock_kind: &'static str) -> PgliteResult<()> {
    let path = data_dir.join(POSTMASTER_PID_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PgliteError::initialize(format!(
            "failed to remove {lock_kind} native PGlite lockfile {}: {error}",
            path.display()
        ))),
    }
}

#[cfg(any(test, libpglite_native_link_pglite))]
fn native_process_is_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let status = unsafe { libc::kill(pid, 0) };
    status == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(libpglite_native_link_pglite)]
fn check_status(status: i32, operation: &str) -> PgliteResult<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(PgliteError::initialize(format!(
            "{operation} exited with status {status}"
        )))
    }
}

#[cfg(libpglite_native_link_pglite)]
unsafe extern "C" fn native_read(buffer: *mut c_void, max_length: usize) -> isize {
    if buffer.is_null() || max_length == 0 {
        return 0;
    }
    let transport = ACTIVE_TRANSPORT.load(Ordering::SeqCst);
    if transport.is_null() {
        return 0;
    }
    let transport = unsafe { &mut *transport };
    let available = transport.input.len().saturating_sub(transport.read_offset);
    let length = available.min(max_length);
    if length == 0 {
        return 0;
    }
    unsafe {
        ptr::copy_nonoverlapping(
            transport.input.as_ptr().add(transport.read_offset),
            buffer.cast::<u8>(),
            length,
        );
    }
    transport.read_offset += length;
    length as isize
}

#[cfg(libpglite_native_link_pglite)]
unsafe extern "C" fn native_write(buffer: *const c_void, length: usize) -> isize {
    if buffer.is_null() || length == 0 {
        return 0;
    }
    let transport = ACTIVE_TRANSPORT.load(Ordering::SeqCst);
    if transport.is_null() {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), length) };
    unsafe { &mut *transport }.output.extend_from_slice(bytes);
    length as isize
}

#[cfg(test)]
mod tests {
    use super::*;
    use static_assertions::assert_not_impl_any;

    assert_not_impl_any!(NativeStartGuard<'static>: Clone, Copy);
    assert_not_impl_any!(NativeActivePermit<'static>: Clone, Copy);
    assert_not_impl_any!(NativeRetirementGuard<'static>: Clone, Copy);
    assert_not_impl_any!(NativeRetirementReceipt: Clone, Copy);

    fn unique_data_dir(label: &str) -> std::path::PathBuf {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after Unix epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "libpglite-native-{label}-{}-{timestamp}",
            std::process::id(),
        ))
    }

    fn with_data_dir(label: &str, test: impl FnOnce(&std::path::Path)) {
        let data_dir = unique_data_dir(label);
        std::fs::create_dir_all(&data_dir).expect("create temp native data dir");
        test(&data_dir);
        std::fs::remove_dir_all(&data_dir).expect("remove temp native data dir");
    }

    fn write_postmaster_pid(data_dir: &std::path::Path, first_line: impl std::fmt::Display) {
        std::fs::write(
            data_dir.join(POSTMASTER_PID_FILE),
            format!("{first_line}\n{}\n0\n5432\n", data_dir.display()),
        )
        .expect("write postmaster.pid");
    }

    #[test]
    fn lifecycle_admits_exactly_one_start() {
        let owner = NativeLifecycleOwner::fresh();
        let permit = owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .activate()
            .expect("starting lifecycle activates");

        assert!(matches!(
            owner.begin_start(),
            Err(NativeStartAdmissionFault::AlreadyAdmitted(
                NativeLifecyclePhase::Active
            ))
        ));

        drop(permit);
    }

    #[test]
    fn retired_lifecycle_has_no_reset_or_reopen_transition() {
        let owner = NativeLifecycleOwner::fresh();
        let permit = owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .activate()
            .expect("starting lifecycle activates");
        let _receipt = permit
            .begin_retirement()
            .expect("active permit begins retirement")
            .retire()
            .expect("retirement commits");

        assert_eq!(owner.test_state(), NativeLifecycleTestState::Retired);
        assert!(matches!(
            owner.begin_start(),
            Err(NativeStartAdmissionFault::AlreadyAdmitted(
                NativeLifecyclePhase::Retired
            ))
        ));
    }

    #[test]
    fn startup_failure_is_typed_indeterminate() {
        let owner = NativeLifecycleOwner::fresh();
        owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .indeterminate(NativeIndeterminateCause::StartupReturnedFault);

        assert_eq!(
            owner.test_state(),
            NativeLifecycleTestState::Indeterminate(NativeIndeterminate {
                phase: NativeLifecyclePhase::Starting,
                cause: NativeIndeterminateCause::StartupReturnedFault,
            })
        );
        assert!(matches!(
            owner.begin_start(),
            Err(NativeStartAdmissionFault::Indeterminate(
                NativeIndeterminate {
                    phase: NativeLifecyclePhase::Starting,
                    cause: NativeIndeterminateCause::StartupReturnedFault,
                }
            ))
        ));
    }

    #[test]
    fn retirement_is_committed_exactly_once() {
        let owner = NativeLifecycleOwner::fresh();
        let permit = owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .activate()
            .expect("starting lifecycle activates");
        let retirement = permit
            .begin_retirement()
            .expect("active permit begins retirement");

        assert_eq!(owner.test_state(), NativeLifecycleTestState::Retiring);
        let _receipt = retirement.retire().expect("retirement commits");
        assert_eq!(owner.test_state(), NativeLifecycleTestState::Retired);

        assert_eq!(owner.test_state(), NativeLifecycleTestState::Retired);
    }

    #[test]
    fn retirement_faults_preserve_typed_custody_classification() {
        let retaining_owner = NativeLifecycleOwner::fresh();
        let permit = retaining_owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .activate()
            .expect("starting lifecycle activates");
        let fault = NativeRetirementFault::Retaining {
            permit,
            cause: NativeRetainingCause::StdioCaptureSetupFailed,
            source: PgliteError::retirement("fixture capture setup fault"),
        };
        match fault {
            NativeRetirementFault::Retaining {
                permit,
                cause,
                source,
            } => {
                assert_eq!(cause, NativeRetainingCause::StdioCaptureSetupFailed);
                assert!(source.to_string().contains("fixture capture setup fault"));
                assert_ne!(NativeRetainingCause::StdioCaptureGuardPoisoned, cause);
                drop(permit);
            }
            NativeRetirementFault::Indeterminate { .. } => {
                panic!("fixture retaining fault changed custody class")
            }
        }

        let indeterminate_owner = NativeLifecycleOwner::fresh();
        let permit = indeterminate_owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .activate()
            .expect("starting lifecycle activates");
        *indeterminate_owner
            .state
            .lock()
            .expect("fixture lifecycle lock") = NativeLifecycleState::Retiring;
        let fault = permit
            .begin_retirement()
            .expect_err("mismatched owner state is indeterminate");
        match fault {
            NativeRetirementFault::Indeterminate { cause, source } => {
                assert_eq!(cause, NativeIndeterminateCause::LifecycleInvariantLost);
                assert!(source.to_string().contains("indeterminate"));
            }
            NativeRetirementFault::Retaining { .. } => {
                panic!("lost owner invariant cannot retain active authority")
            }
        }
    }

    #[test]
    fn returned_retirement_fault_is_indeterminate() {
        let owner = NativeLifecycleOwner::fresh();
        let permit = owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .activate()
            .expect("starting lifecycle activates");
        permit
            .begin_retirement()
            .expect("active permit begins retirement")
            .indeterminate(NativeIndeterminateCause::RetirementReturnedFault);

        assert_eq!(
            owner.test_state(),
            NativeLifecycleTestState::Indeterminate(NativeIndeterminate {
                phase: NativeLifecyclePhase::Retiring,
                cause: NativeIndeterminateCause::RetirementReturnedFault,
            })
        );
    }

    #[test]
    fn unwind_and_active_permit_drop_never_record_retirement_success() {
        let startup_owner = NativeLifecycleOwner::fresh();
        let startup_unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = startup_owner
                .begin_start()
                .expect("fresh lifecycle admits startup");
            panic!("startup fixture panic");
        }));
        assert!(startup_unwind.is_err());
        assert_eq!(
            startup_owner.test_state(),
            NativeLifecycleTestState::Indeterminate(NativeIndeterminate {
                phase: NativeLifecyclePhase::Starting,
                cause: NativeIndeterminateCause::StartupUnwound,
            })
        );

        let active_owner = NativeLifecycleOwner::fresh();
        let permit = active_owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .activate()
            .expect("starting lifecycle activates");
        drop(permit);
        assert_eq!(
            active_owner.test_state(),
            NativeLifecycleTestState::Indeterminate(NativeIndeterminate {
                phase: NativeLifecyclePhase::Active,
                cause: NativeIndeterminateCause::ActiveRuntimeDropped,
            })
        );

        let retirement_owner = NativeLifecycleOwner::fresh();
        let permit = retirement_owner
            .begin_start()
            .expect("fresh lifecycle admits startup")
            .activate()
            .expect("starting lifecycle activates");
        let retirement_unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = permit
                .begin_retirement()
                .expect("active permit begins retirement");
            panic!("retirement fixture panic");
        }));
        assert!(retirement_unwind.is_err());
        assert_eq!(
            retirement_owner.test_state(),
            NativeLifecycleTestState::Indeterminate(NativeIndeterminate {
                phase: NativeLifecyclePhase::Retiring,
                cause: NativeIndeterminateCause::RetirementUnwound,
            })
        );
    }

    #[test]
    fn stale_single_user_postmaster_pid_is_removed_before_startup() {
        with_data_dir("stale-single-user", |data_dir| {
            write_postmaster_pid(data_dir, -2_147_483_647_i64);

            remove_stale_single_user_postmaster_pid(data_dir)
                .expect("remove stale single-user postmaster.pid");

            assert!(!data_dir.join(POSTMASTER_PID_FILE).exists());
        });
    }

    #[test]
    fn positive_postmaster_pid_is_not_removed_before_startup() {
        with_data_dir("positive-postmaster", |data_dir| {
            write_postmaster_pid(data_dir, 2_147_483_647_i64);

            remove_stale_single_user_postmaster_pid(data_dir)
                .expect("leave positive postmaster.pid in place");

            assert!(data_dir.join(POSTMASTER_PID_FILE).exists());
        });
    }

    #[test]
    fn current_single_user_postmaster_pid_is_removed_at_shutdown() {
        with_data_dir("current-single-user", |data_dir| {
            write_postmaster_pid(data_dir, -(std::process::id() as i64));

            remove_current_single_user_postmaster_pid(data_dir)
                .expect("remove current single-user postmaster.pid");

            assert!(!data_dir.join(POSTMASTER_PID_FILE).exists());
        });
    }

    #[test]
    fn non_pid_postmaster_pid_is_not_single_user() {
        with_data_dir("non-pid-postmaster", |data_dir| {
            write_postmaster_pid(data_dir, "not-a-pid");

            let lock = read_postmaster_pid_lock(data_dir).expect("read lock");

            assert_eq!(lock, Some(PostmasterPidLock::Postmaster));
        });
    }

    #[test]
    fn backend_capture_read_is_explicitly_bounded() {
        let source = include_str!("lib.rs");
        assert!(!source.contains(concat!("read_to_", "end")));
        assert!(source.contains("MAX_CAPTURED_BACKEND_OUTPUT_BYTES"));
    }
}
