//! Private, descriptor-carrying control protocol used by the client, broker,
//! and generation supervisors.  The kernel, rather than the packet author,
//! supplies the sender process capability.

#![allow(dead_code)]

use std::ffi::{CStr, CString};
use std::fs;
use std::io;
use std::mem::{self, MaybeUninit};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::ptr;

pub const INHERITED_CONTROL_FD: RawFd = 3;
pub const CONTROL_MAGIC: [u8; 8] = *b"LPG3CTL\0";
pub const WORKER_MAGIC: [u8; 8] = *b"LPG3WRK\0";
pub const WIRE_VERSION: u16 = 3;
pub const FRAME_SIZE: usize = 64;
pub const MAX_BODY: usize = 16 * 1024 * 1024;
pub const FLAG_RESPONSE: u16 = 0x0001;
pub const FLAG_TERMINAL: u16 = 0x0002;

pub const OP_OPEN: u16 = 1;
pub const OP_EXECUTE: u16 = 2;
pub const OP_RETIRE: u16 = 3;
pub const OP_CANCEL: u16 = 4;
pub const OP_SHUTDOWN: u16 = 5;
pub const OP_ARM: u16 = 6;

pub const DISPOSITION_STARTED: u16 = 1;
pub const DISPOSITION_EXECUTED: u16 = 2;
pub const DISPOSITION_REFUSED: u16 = 3;
pub const DISPOSITION_RETAINING: u16 = 4;
pub const DISPOSITION_RETIRED: u16 = 5;
pub const DISPOSITION_INDETERMINATE: u16 = 6;

pub const FAULT_NONE: u16 = 0;
pub const FAULT_ABI: u16 = 1;
pub const FAULT_ADMISSION: u16 = 2;
pub const FAULT_SESSION: u16 = 3;
pub const FAULT_TRANSPORT: u16 = 4;
pub const FAULT_WORKER: u16 = 5;
pub const FAULT_RETIREMENT: u16 = 6;
pub const FAULT_SUPERVISOR: u16 = 7;
pub const FAULT_INTERNAL: u16 = 8;

pub const ADMISSION_RESOURCE: u32 = 1;
pub const ADMISSION_DATA_DIR_NOT_DIR: u32 = 2;
pub const ADMISSION_DATA_DIR_DUP: u32 = 3;
pub const ADMISSION_OWNER_UNAVAILABLE: u32 = 4;
pub const ADMISSION_EXECUTOR_UNAVAILABLE: u32 = 5;
pub const ADMISSION_EXECUTOR_CREATE: u32 = 8;
pub const ADMISSION_HOST_BINDING: u32 = 11;
pub const ADMISSION_CONTAINMENT_UNAVAILABLE: u32 = 12;
pub const SESSION_FOREIGN_HOST: u32 = 1;
pub const SESSION_STALE_GENERATION: u32 = 2;
pub const SESSION_CORRELATION_REPLAY: u32 = 6;
pub const SESSION_DEADLINE_BEFORE_COMMIT: u32 = 10;
pub const TRANSPORT_TRUNCATED_HEADER: u32 = 4;
pub const TRANSPORT_TRUNCATED_BODY: u32 = 5;
pub const TRANSPORT_BAD_MAGIC: u32 = 6;
pub const TRANSPORT_BAD_VERSION: u32 = 7;
pub const TRANSPORT_BAD_HEADER_SIZE: u32 = 8;
pub const TRANSPORT_BAD_OPERATION: u32 = 9;
pub const TRANSPORT_BAD_FLAGS: u32 = 10;
pub const TRANSPORT_BAD_RESERVED: u32 = 11;
pub const TRANSPORT_BODY_OVERSIZE: u32 = 12;
pub const TRANSPORT_GENERATION_MISMATCH: u32 = 13;
pub const TRANSPORT_CORRELATION_MISMATCH: u32 = 14;
pub const WORKER_ENGINE_START: u32 = 2;
pub const WORKER_ENGINE_EXECUTE: u32 = 3;
pub const WORKER_ENGINE_RETIRE: u32 = 4;
pub const SUPERVISOR_PRIMARY_EXITED_EARLY: u32 = 1;
pub const SUPERVISOR_CONTAINMENT_ACTION: u32 = 3;
pub const SUPERVISOR_EXECUTION_DOMAIN_PRESENT: u32 = 4;
pub const SUPERVISOR_DESCENDANT_SETTLEMENT: u32 = 5;
pub const SUPERVISOR_CHANNEL_TERMINAL: u32 = 7;
pub const SUPERVISOR_OWNER_LOST: u32 = 10;
pub const INTERNAL_INVARIANT: u32 = 2;
pub const INTERNAL_CUSTODY_LOST: u32 = 6;

pub const RETIRED_PROOF: u64 = 0x7f;

const SO_PASSPIDFD: libc::c_int = 76;
const SCM_PIDFD_VALUE: libc::c_int = 0x04;
const MAX_RIGHTS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub magic: [u8; 8],
    pub operation: u16,
    pub flags: u16,
    pub body_len: u32,
    pub disposition: u16,
    pub fault_domain: u16,
    pub fault_code: u32,
    pub generation: u64,
    pub correlation: u64,
    pub deadline_mono_ns: u64,
    pub proof: u64,
}

impl Frame {
    pub fn request(operation: u16, generation: u64, correlation: u64, deadline: u64) -> Self {
        Self {
            magic: CONTROL_MAGIC,
            operation,
            flags: 0,
            body_len: 0,
            disposition: 0,
            fault_domain: 0,
            fault_code: 0,
            generation,
            correlation,
            deadline_mono_ns: deadline,
            proof: 0,
        }
    }

    pub fn response(mut request: Self, disposition: u16) -> Self {
        request.flags = FLAG_RESPONSE;
        request.disposition = disposition;
        request.body_len = 0;
        request.proof = 0;
        request
    }

    pub fn refused(request: Self, domain: u16, code: u32) -> Self {
        let mut response = Self::response(request, DISPOSITION_REFUSED);
        response.fault_domain = domain;
        response.fault_code = code;
        response
    }

    pub fn retaining(request: Self, domain: u16, code: u32) -> Self {
        let mut response = Self::response(request, DISPOSITION_RETAINING);
        response.fault_domain = domain;
        response.fault_code = code;
        response
    }

    pub fn indeterminate(request: Self, code: u32) -> Self {
        let mut response = Self::response(request, DISPOSITION_INDETERMINATE);
        response.flags |= FLAG_TERMINAL;
        response.fault_domain = FAULT_SUPERVISOR;
        response.fault_code = code;
        response
    }

    pub fn encode(self) -> [u8; FRAME_SIZE] {
        let mut bytes = [0_u8; FRAME_SIZE];
        bytes[0..8].copy_from_slice(&self.magic);
        bytes[8..10].copy_from_slice(&WIRE_VERSION.to_le_bytes());
        bytes[10..12].copy_from_slice(&(FRAME_SIZE as u16).to_le_bytes());
        bytes[12..14].copy_from_slice(&self.operation.to_le_bytes());
        bytes[14..16].copy_from_slice(&self.flags.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.body_len.to_le_bytes());
        bytes[20..22].copy_from_slice(&self.disposition.to_le_bytes());
        bytes[22..24].copy_from_slice(&self.fault_domain.to_le_bytes());
        bytes[24..28].copy_from_slice(&self.fault_code.to_le_bytes());
        bytes[28..32].fill(0);
        bytes[32..40].copy_from_slice(&self.generation.to_le_bytes());
        bytes[40..48].copy_from_slice(&self.correlation.to_le_bytes());
        bytes[48..56].copy_from_slice(&self.deadline_mono_ns.to_le_bytes());
        bytes[56..64].copy_from_slice(&self.proof.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8], expected_magic: [u8; 8]) -> Result<Self, ProtocolFault> {
        if bytes.len() != FRAME_SIZE {
            return Err(ProtocolFault::new(
                FAULT_TRANSPORT,
                TRANSPORT_TRUNCATED_HEADER,
            ));
        }
        if bytes[0..8] != expected_magic {
            return Err(ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_BAD_MAGIC));
        }
        if u16::from_le_bytes(bytes[8..10].try_into().unwrap()) != WIRE_VERSION {
            return Err(ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_BAD_VERSION));
        }
        if u16::from_le_bytes(bytes[10..12].try_into().unwrap()) as usize != FRAME_SIZE {
            return Err(ProtocolFault::new(
                FAULT_TRANSPORT,
                TRANSPORT_BAD_HEADER_SIZE,
            ));
        }
        if bytes[28..32] != [0; 4] {
            return Err(ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_BAD_RESERVED));
        }
        let body_len = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        if body_len as usize > MAX_BODY {
            return Err(ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_BODY_OVERSIZE));
        }
        Ok(Self {
            magic: expected_magic,
            operation: u16::from_le_bytes(bytes[12..14].try_into().unwrap()),
            flags: u16::from_le_bytes(bytes[14..16].try_into().unwrap()),
            body_len,
            disposition: u16::from_le_bytes(bytes[20..22].try_into().unwrap()),
            fault_domain: u16::from_le_bytes(bytes[22..24].try_into().unwrap()),
            fault_code: u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            generation: u64::from_le_bytes(bytes[32..40].try_into().unwrap()),
            correlation: u64::from_le_bytes(bytes[40..48].try_into().unwrap()),
            deadline_mono_ns: u64::from_le_bytes(bytes[48..56].try_into().unwrap()),
            proof: u64::from_le_bytes(bytes[56..64].try_into().unwrap()),
        })
    }

    pub fn validate_request(&self) -> Result<(), ProtocolFault> {
        if !matches!(
            self.operation,
            OP_OPEN | OP_EXECUTE | OP_RETIRE | OP_CANCEL | OP_SHUTDOWN | OP_ARM
        ) {
            return Err(ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_BAD_OPERATION));
        }
        if self.flags != 0
            || self.disposition != 0
            || self.fault_domain != 0
            || self.fault_code != 0
            || self.proof != 0
        {
            return Err(ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_BAD_FLAGS));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolFault {
    pub domain: u16,
    pub code: u32,
}

impl ProtocolFault {
    pub const fn new(domain: u16, code: u32) -> Self {
        Self { domain, code }
    }
}

impl std::fmt::Display for ProtocolFault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "protocol fault {}/{}", self.domain, self.code)
    }
}

impl std::error::Error for ProtocolFault {}

pub struct ReceivedPacket {
    pub frame: Frame,
    pub rights: Vec<OwnedFd>,
    pub sender_pidfd: Option<OwnedFd>,
}

pub fn socketpair_seqpacket() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut pair = [-1; 2];
    cvt(unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            pair.as_mut_ptr(),
        )
    })?;
    // SAFETY: socketpair initialized both descriptors on success.
    Ok(unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) })
}

pub fn require_kernel_sender_identity(socket: RawFd) -> io::Result<()> {
    let enabled: libc::c_int = 1;
    cvt(unsafe {
        libc::setsockopt(
            socket,
            libc::SOL_SOCKET,
            SO_PASSPIDFD,
            (&enabled as *const libc::c_int).cast(),
            mem::size_of_val(&enabled) as libc::socklen_t,
        )
    })?;
    Ok(())
}

pub fn send_packet(socket: RawFd, frame: Frame, rights: &[RawFd]) -> io::Result<()> {
    if rights.len() > MAX_RIGHTS {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let bytes = frame.encode();
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr().cast_mut().cast(),
        iov_len: bytes.len(),
    };
    let control_len = if rights.is_empty() {
        0
    } else {
        unsafe { libc::CMSG_SPACE(mem::size_of_val(rights) as u32) as usize }
    };
    let mut control = vec![0_u8; control_len];
    let mut message: libc::msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    if !rights.is_empty() {
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = control.len() as _;
        unsafe {
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(mem::size_of_val(rights) as u32) as _;
            ptr::copy_nonoverlapping(
                rights.as_ptr(),
                libc::CMSG_DATA(header).cast(),
                rights.len(),
            );
        }
    }
    let written = cvt_ssize(unsafe { libc::sendmsg(socket, &message, libc::MSG_NOSIGNAL) })?;
    if written != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short seqpacket write",
        ));
    }
    Ok(())
}

pub fn recv_packet(
    socket: RawFd,
    expected_magic: [u8; 8],
) -> Result<ReceivedPacket, ProtocolFault> {
    let mut bytes = [0_u8; FRAME_SIZE];
    let mut iov = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    let mut control = vec![
        0_u8;
        unsafe {
            libc::CMSG_SPACE((MAX_RIGHTS * mem::size_of::<RawFd>()) as u32) as usize
                + libc::CMSG_SPACE(mem::size_of::<RawFd>() as u32) as usize
        }
    ];
    let mut message: libc::msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = control.len() as _;
    let received =
        cvt_ssize(unsafe { libc::recvmsg(socket, &mut message, libc::MSG_CMSG_CLOEXEC) })
            .map_err(|_| ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_TRUNCATED_HEADER))?;
    if received != FRAME_SIZE || message.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0 {
        return Err(ProtocolFault::new(
            FAULT_TRANSPORT,
            TRANSPORT_TRUNCATED_HEADER,
        ));
    }
    let mut rights = Vec::new();
    let mut sender_pidfd = None;
    unsafe {
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET {
                let payload =
                    ((*header).cmsg_len as usize).saturating_sub(libc::CMSG_LEN(0) as usize);
                let count = payload / mem::size_of::<RawFd>();
                if (*header).cmsg_type == libc::SCM_RIGHTS {
                    for index in 0..count {
                        let fd = *libc::CMSG_DATA(header).cast::<RawFd>().add(index);
                        rights.push(OwnedFd::from_raw_fd(fd));
                    }
                } else if (*header).cmsg_type == SCM_PIDFD_VALUE && count == 1 {
                    let fd = *libc::CMSG_DATA(header).cast::<RawFd>();
                    sender_pidfd = Some(OwnedFd::from_raw_fd(fd));
                }
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
    }
    Ok(ReceivedPacket {
        frame: Frame::decode(&bytes, expected_magic)?,
        rights,
        sender_pidfd,
    })
}

pub fn duplicate(fd: RawFd) -> io::Result<OwnedFd> {
    let duplicated = cvt(unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 4) })?;
    // SAFETY: fcntl returned a new owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(duplicated) })
}

#[cfg(target_os = "linux")]
pub fn memfd_from_bytes(name: &CStr, bytes: &[u8]) -> io::Result<OwnedFd> {
    let fd = cvt(unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            name.as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        ) as libc::c_int
    })?;
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut offset = 0;
    while offset < bytes.len() {
        let written = cvt_ssize(unsafe {
            libc::pwrite(
                owned.as_raw_fd(),
                bytes[offset..].as_ptr().cast(),
                bytes.len() - offset,
                offset as libc::off_t,
            )
        })?;
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "memfd write stalled",
            ));
        }
        offset += written;
    }
    cvt(unsafe {
        libc::fcntl(
            owned.as_raw_fd(),
            libc::F_ADD_SEALS,
            libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL,
        )
    })?;
    Ok(owned)
}

#[cfg(not(target_os = "linux"))]
pub fn memfd_from_bytes(_name: &CStr, _bytes: &[u8]) -> io::Result<OwnedFd> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "descriptor-sealed native bodies require Linux",
    ))
}

pub fn read_body(fd: RawFd, length: usize) -> Result<Vec<u8>, ProtocolFault> {
    if length > MAX_BODY {
        return Err(ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_BODY_OVERSIZE));
    }
    let mut bytes = vec![0_u8; length];
    let mut offset = 0;
    while offset < length {
        let read = cvt_ssize(unsafe {
            libc::pread(
                fd,
                bytes[offset..].as_mut_ptr().cast(),
                length - offset,
                offset as libc::off_t,
            )
        })
        .map_err(|_| ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_TRUNCATED_BODY))?;
        if read == 0 {
            return Err(ProtocolFault::new(
                FAULT_TRANSPORT,
                TRANSPORT_TRUNCATED_BODY,
            ));
        }
        offset += read;
    }
    let mut trailing = [0_u8; 1];
    let extra = cvt_ssize(unsafe {
        libc::pread(fd, trailing.as_mut_ptr().cast(), 1, length as libc::off_t)
    })
    .map_err(|_| ProtocolFault::new(FAULT_TRANSPORT, TRANSPORT_TRUNCATED_BODY))?;
    if extra != 0 {
        return Err(ProtocolFault::new(
            FAULT_TRANSPORT,
            TRANSPORT_TRUNCATED_BODY,
        ));
    }
    Ok(bytes)
}

pub fn monotonic_now_ns() -> io::Result<u64> {
    let mut time = MaybeUninit::<libc::timespec>::uninit();
    cvt(unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, time.as_mut_ptr()) })?;
    let time = unsafe { time.assume_init() };
    Ok((time.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(time.tv_nsec as u64))
}

pub fn pidfd_ready(pidfd: RawFd) -> io::Result<bool> {
    let mut pollfd = libc::pollfd {
        fd: pidfd,
        events: libc::POLLIN,
        revents: 0,
    };
    cvt(unsafe { libc::poll(&mut pollfd, 1, 0) })?;
    Ok(pollfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0)
}

pub fn same_live_process(left: RawFd, right: RawFd) -> io::Result<bool> {
    if pidfd_ready(left)? || pidfd_ready(right)? {
        return Ok(false);
    }
    Ok(pidfd_identity(left)? == pidfd_identity(right)?)
}

fn pidfd_identity(fd: RawFd) -> io::Result<(String, String)> {
    let text = fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))?;
    let mut pid = None;
    let mut nspid = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Pid:\t") {
            pid = Some(value.to_owned());
        }
        if let Some(value) = line.strip_prefix("NSpid:\t") {
            nspid = Some(value.to_owned());
        }
    }
    match (pid, nspid) {
        (Some(pid), Some(nspid)) => Ok((pid, nspid)),
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pidfd lacks simultaneous-live fdinfo identity",
        )),
    }
}

#[cfg(target_os = "linux")]
pub fn open_pidfd(pid: libc::pid_t) -> io::Result<OwnedFd> {
    let fd = cvt(unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as libc::c_int })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(not(target_os = "linux"))]
pub fn open_pidfd(_pid: libc::pid_t) -> io::Result<OwnedFd> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "kernel process capabilities require Linux",
    ))
}

#[cfg(target_os = "linux")]
pub fn set_subreaper() -> io::Result<()> {
    cvt(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) })?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn set_subreaper() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "generation subreaping requires Linux",
    ))
}

pub fn exec_with_control(executable: &Path, control: RawFd) -> io::Result<()> {
    let executable = CString::new(executable.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let argument = executable.clone();
    let argv = [argument.as_ptr(), ptr::null()];
    let empty = CString::new("LIBPGLITE_EXTERNAL_OWNER=1").unwrap();
    let envp = [empty.as_ptr(), ptr::null()];
    if control != INHERITED_CONTROL_FD {
        cvt(unsafe { libc::dup3(control, INHERITED_CONTROL_FD, 0) })?;
    }
    unsafe {
        libc::fcntl(INHERITED_CONTROL_FD, libc::F_SETFD, 0);
    }
    unsafe {
        libc::execve(executable.as_ptr(), argv.as_ptr(), envp.as_ptr());
    }
    Err(io::Error::last_os_error())
}

#[cfg(target_os = "linux")]
pub fn fork_exec_with_control(executable: &Path, control: RawFd) -> io::Result<OwnedFd> {
    let executable = CString::new(executable.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let argv = [executable.as_ptr(), ptr::null()];
    let environment = CString::new("LIBPGLITE_EXTERNAL_OWNER=1").unwrap();
    let envp = [environment.as_ptr(), ptr::null()];
    let mut pidfd: libc::c_int = -1;
    let mut arguments: libc::clone_args = unsafe { mem::zeroed() };
    arguments.flags = libc::CLONE_PIDFD as u64;
    arguments.pidfd = (&mut pidfd as *mut libc::c_int) as u64;
    arguments.exit_signal = libc::SIGCHLD as u64;
    let child = unsafe {
        libc::syscall(
            libc::SYS_clone3,
            &mut arguments,
            mem::size_of::<libc::clone_args>(),
        ) as libc::pid_t
    };
    if child < 0 {
        return Err(io::Error::last_os_error());
    }
    if child == 0 {
        if control != INHERITED_CONTROL_FD
            && unsafe { libc::dup3(control, INHERITED_CONTROL_FD, 0) } < 0
        {
            unsafe { libc::_exit(126) }
        }
        unsafe {
            libc::fcntl(INHERITED_CONTROL_FD, libc::F_SETFD, 0);
            libc::syscall(libc::SYS_close_range, 4_u32, u32::MAX, 0_u32);
            libc::execve(executable.as_ptr(), argv.as_ptr(), envp.as_ptr());
            libc::_exit(126);
        }
    }
    if pidfd < 0 {
        // CLONE_PIDFD makes this impossible on a successful clone3.  Retire
        // the exact just-returned child before reporting the invariant fault.
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, ptr::null_mut(), 0);
        }
        return Err(io::Error::other("clone3 omitted child pidfd"));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(pidfd) })
}

#[cfg(not(target_os = "linux"))]
pub fn fork_exec_with_control(_executable: &Path, _control: RawFd) -> io::Result<OwnedFd> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "external native owners require atomic Linux pidfd creation",
    ))
}

pub fn validate_directory_fd(fd: RawFd) -> io::Result<()> {
    let mut stat = MaybeUninit::<libc::stat>::uninit();
    cvt(unsafe { libc::fstat(fd, stat.as_mut_ptr()) })?;
    let stat = unsafe { stat.assume_init() };
    if stat.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
    }
    Ok(())
}

pub fn cvt(value: libc::c_int) -> io::Result<libc::c_int> {
    if value == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}

fn cvt_ssize(value: libc::ssize_t) -> io::Result<usize> {
    if value == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_is_exactly_sixty_four_bytes_and_rejects_trailing_metadata() {
        let frame = Frame::request(OP_EXECUTE, 17, 19, 23);
        assert_eq!(frame.encode().len(), 64);
        assert_eq!(
            Frame::decode(&frame.encode(), CONTROL_MAGIC).unwrap(),
            frame
        );
        let mut malformed = frame.encode();
        malformed[28] = 1;
        assert_eq!(
            Frame::decode(&malformed, CONTROL_MAGIC).unwrap_err().code,
            TRANSPORT_BAD_RESERVED
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sealed_body_rejects_trailing_data() {
        let name = c"libpglite-test";
        let body = memfd_from_bytes(name, b"cargo").unwrap();
        assert_eq!(read_body(body.as_raw_fd(), 5).unwrap(), b"cargo");
        assert_eq!(
            read_body(body.as_raw_fd(), 4).unwrap_err().code,
            TRANSPORT_TRUNCATED_BODY
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn inherited_socket_packet_carries_the_fork_child_process_capability() {
        let (receiver, sender) = socketpair_seqpacket().unwrap();
        require_kernel_sender_identity(receiver.as_raw_fd()).unwrap();
        let mut gate = [-1; 2];
        assert_eq!(
            unsafe { libc::pipe2(gate.as_mut_ptr(), libc::O_CLOEXEC) },
            0
        );
        let child = unsafe { libc::fork() };
        assert!(child >= 0);
        if child == 0 {
            unsafe {
                libc::close(gate[1]);
                let bytes = Frame::request(OP_SHUTDOWN, 0, 1, u64::MAX).encode();
                let _ = libc::send(
                    sender.as_raw_fd(),
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    libc::MSG_NOSIGNAL,
                );
                let mut byte = 0_u8;
                let _ = libc::read(gate[0], (&mut byte as *mut u8).cast(), 1);
                libc::_exit(0);
            }
        }
        unsafe {
            libc::close(gate[0]);
        }
        let packet = recv_packet(receiver.as_raw_fd(), CONTROL_MAGIC).unwrap();
        let child_sender = packet.sender_pidfd.expect("kernel sender pidfd");
        let host = open_pidfd(unsafe { libc::getpid() }).unwrap();
        assert!(!same_live_process(host.as_raw_fd(), child_sender.as_raw_fd()).unwrap());
        let byte = [1_u8];
        unsafe {
            let _ = libc::write(gate[1], byte.as_ptr().cast(), 1);
            libc::close(gate[1]);
            libc::waitpid(child, std::ptr::null_mut(), 0);
        }
    }
}
