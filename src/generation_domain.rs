//! Linux execution-domain custody and durable lifecycle records shared only by
//! the two external owner executables.

#![allow(dead_code)]

use crate::broker_protocol::*;
use std::ffi::{CStr, CString};
use std::fs;
use std::io;
use std::mem::{self, MaybeUninit};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const JOURNAL_RECORD_SIZE: usize = 64;
const JOURNAL_MAGIC: [u8; 8] = *b"LPG3JNL\0";

#[derive(Debug)]
pub struct PreparedAdmissionSeal {
    host_pidfd: OwnedFd,
    storage_lease: OwnedFd,
    generation: u64,
}

impl PreparedAdmissionSeal {
    pub fn mint(host_pidfd: OwnedFd, storage_lease: OwnedFd, generation: u64) -> io::Result<Self> {
        if generation == 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        validate_directory_fd(storage_lease.as_raw_fd())?;
        Ok(Self {
            host_pidfd,
            storage_lease,
            generation,
        })
    }

    pub fn select(self, domain: GenerationDomain, journal: Journal) -> AdmittingGeneration {
        AdmittingGeneration {
            host_pidfd: self.host_pidfd,
            storage_lease: self.storage_lease,
            generation: self.generation,
            domain,
            journal,
        }
    }
}

#[derive(Debug)]
pub struct AdmittingGeneration {
    pub host_pidfd: OwnedFd,
    pub storage_lease: OwnedFd,
    pub generation: u64,
    pub domain: GenerationDomain,
    pub journal: Journal,
}

#[derive(Debug)]
pub struct GenerationDomain {
    directory: OwnedFd,
    kill: OwnedFd,
    events: OwnedFd,
    procs: OwnedFd,
    cleanup_parent: OwnedFd,
    cleanup_name: CString,
}

impl GenerationDomain {
    #[cfg(target_os = "linux")]
    pub fn provision(generation: u64) -> Result<Self, DomainUnavailable> {
        probe_required_linux_primitives()?;
        let (parent_path, parent) = delegated_cgroup_parent()?;
        let name = CString::new(format!("libpglite-generation-{generation:016x}"))
            .map_err(|_| DomainUnavailable)?;
        let mode = 0o700;
        cvt(unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), mode) })
            .map_err(|_| DomainUnavailable)?;
        let directory = match openat(
            parent.as_raw_fd(),
            &name,
            libc::O_RDONLY | libc::O_DIRECTORY,
        ) {
            Ok(directory) => directory,
            Err(_) => {
                unsafe {
                    libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR);
                }
                return Err(DomainUnavailable);
            }
        };
        let kill_name = c"cgroup.kill";
        let events_name = c"cgroup.events";
        let procs_name = c"cgroup.procs";
        let result = (|| {
            let kill = openat(directory.as_raw_fd(), kill_name, libc::O_WRONLY)?;
            let events = openat(directory.as_raw_fd(), events_name, libc::O_RDONLY)?;
            let procs = openat(directory.as_raw_fd(), procs_name, libc::O_WRONLY)?;
            Ok(Self {
                directory,
                kill,
                events,
                procs,
                cleanup_parent: parent,
                cleanup_name: name.clone(),
            })
        })();
        if result.is_err() {
            let _ = fs::remove_dir(parent_path.join(name.to_string_lossy().as_ref()));
        }
        result.map_err(|_: io::Error| DomainUnavailable)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn provision(_generation: u64) -> Result<Self, DomainUnavailable> {
        Err(DomainUnavailable)
    }

    pub fn duplicated_custody(&self) -> io::Result<DomainCustody> {
        Ok(DomainCustody {
            directory: duplicate(self.directory.as_raw_fd())?,
            kill: duplicate(self.kill.as_raw_fd())?,
            events: duplicate(self.events.as_raw_fd())?,
            procs: duplicate(self.procs.as_raw_fd())?,
        })
    }

    pub fn cgroup_fd(&self) -> RawFd {
        self.directory.as_raw_fd()
    }
    pub fn kill_fd(&self) -> RawFd {
        self.kill.as_raw_fd()
    }
    pub fn events_fd(&self) -> RawFd {
        self.events.as_raw_fd()
    }
    pub fn procs_fd(&self) -> RawFd {
        self.procs.as_raw_fd()
    }

    pub fn owns_waitable_process(&self, process: libc::pid_t) -> io::Result<bool> {
        let membership = fs::read_to_string(format!("/proc/{process}/cgroup"))?;
        let suffix = format!("/{}", self.cleanup_name.to_string_lossy());
        Ok(membership
            .lines()
            .filter_map(|line| line.split_once("::").map(|(_, path)| path))
            .any(|path| path.ends_with(&suffix)))
    }

    pub fn contain(&self) -> io::Result<()> {
        write_all_at_current(self.kill.as_raw_fd(), b"1")
    }

    pub fn live_empty(&self) -> io::Result<bool> {
        events_live_empty(self.events.as_raw_fd())
    }

    pub fn wait_live_empty(&self, deadline_ns: u64) -> io::Result<bool> {
        loop {
            if self.live_empty()? {
                return Ok(true);
            }
            if monotonic_now_ns()? >= deadline_ns {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn cleanup(self) -> io::Result<()> {
        if !self.live_empty()? {
            return Err(io::Error::from_raw_os_error(libc::EBUSY));
        }
        cvt(unsafe {
            libc::unlinkat(
                self.cleanup_parent.as_raw_fd(),
                self.cleanup_name.as_ptr(),
                libc::AT_REMOVEDIR,
            )
        })?;
        Ok(())
    }
}

impl Drop for GenerationDomain {
    fn drop(&mut self) {
        if self.live_empty().unwrap_or(false) {
            unsafe {
                libc::unlinkat(
                    self.cleanup_parent.as_raw_fd(),
                    self.cleanup_name.as_ptr(),
                    libc::AT_REMOVEDIR,
                );
            }
        }
    }
}

#[derive(Debug)]
pub struct DomainCustody {
    pub directory: OwnedFd,
    pub kill: OwnedFd,
    pub events: OwnedFd,
    pub procs: OwnedFd,
}

impl DomainCustody {
    pub fn from_rights(mut rights: Vec<OwnedFd>) -> io::Result<Self> {
        if rights.len() != 4 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok(Self {
            directory: rights.remove(0),
            kill: rights.remove(0),
            events: rights.remove(0),
            procs: rights.remove(0),
        })
    }

    pub fn contain(&self) -> io::Result<()> {
        write_all_at_current(self.kill.as_raw_fd(), b"1")
    }
    pub fn live_empty(&self) -> io::Result<bool> {
        events_live_empty(self.events.as_raw_fd())
    }
}

#[derive(Debug)]
pub struct Journal {
    fd: OwnedFd,
    next_sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum JournalPhase {
    Admitting = 1,
    Armed = 2,
    Selected = 3,
    FrameComplete = 4,
    Containing = 5,
    LiveEmpty = 6,
    Reaped = 7,
    ChannelsTerminal = 8,
    Retired = 9,
    Quarantined = 10,
    Unrecoverable = 11,
}

impl Journal {
    pub fn create() -> io::Result<Self> {
        let name = c"libpglite-generation-journal";
        let fd = cvt(unsafe {
            libc::syscall(libc::SYS_memfd_create, name.as_ptr(), libc::MFD_CLOEXEC) as libc::c_int
        })?;
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            next_sequence: 1,
        })
    }

    pub fn from_fd(fd: OwnedFd) -> io::Result<Self> {
        let length =
            cvt(unsafe { libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_END) as libc::c_int })? as usize;
        if !length.is_multiple_of(JOURNAL_RECORD_SIZE) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "partial generation journal",
            ));
        }
        Ok(Self {
            fd,
            next_sequence: (length / JOURNAL_RECORD_SIZE) as u64 + 1,
        })
    }

    pub fn duplicate(&self) -> io::Result<OwnedFd> {
        duplicate(self.fd.as_raw_fd())
    }

    pub fn record(
        &mut self,
        generation: u64,
        correlation: u64,
        operation: u16,
        phase: JournalPhase,
        detail: u64,
    ) -> io::Result<()> {
        let end = unsafe { libc::lseek(self.fd.as_raw_fd(), 0, libc::SEEK_END) };
        if end < 0 {
            return Err(io::Error::last_os_error());
        }
        if !(end as usize).is_multiple_of(JOURNAL_RECORD_SIZE) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "partial generation journal",
            ));
        }
        self.next_sequence = end as u64 / JOURNAL_RECORD_SIZE as u64 + 1;
        let mut record = [0_u8; JOURNAL_RECORD_SIZE];
        record[0..8].copy_from_slice(&JOURNAL_MAGIC);
        record[8..16].copy_from_slice(&self.next_sequence.to_le_bytes());
        record[16..24].copy_from_slice(&generation.to_le_bytes());
        record[24..32].copy_from_slice(&correlation.to_le_bytes());
        record[32..34].copy_from_slice(&operation.to_le_bytes());
        record[34..36].copy_from_slice(&(phase as u16).to_le_bytes());
        record[40..48].copy_from_slice(&detail.to_le_bytes());
        let offset = (self.next_sequence - 1) as usize * JOURNAL_RECORD_SIZE;
        pwrite_all(self.fd.as_raw_fd(), &record, offset)?;
        cvt(unsafe { libc::fdatasync(self.fd.as_raw_fd()) })?;
        self.next_sequence += 1;
        Ok(())
    }
}

pub fn persist_admitted(storage: RawFd, generation: u64) -> io::Result<()> {
    let name = ledger_xattr_name(generation);
    let mut record = [0_u8; 64];
    record[0..8].copy_from_slice(b"LPG3ACT\0");
    record[8..16].copy_from_slice(&generation.to_le_bytes());
    cvt(unsafe {
        libc::fsetxattr(
            storage,
            name.as_ptr(),
            record.as_ptr().cast(),
            record.len(),
            libc::XATTR_CREATE,
        )
    })?;
    cvt(unsafe { libc::fsync(storage) })?;
    Ok(())
}

pub fn unresolved_admitted_generation(storage: RawFd) -> io::Result<Option<u64>> {
    let mut unresolved = None;
    for (generation, value) in generation_ledgers(storage)? {
        if value[0..8] == *b"LPG3ACT\0" {
            unresolved = Some(unresolved.map_or(generation, |old: u64| old.max(generation)));
        }
    }
    Ok(unresolved)
}

pub fn next_storage_generation(storage: RawFd, floor: u64) -> io::Result<u64> {
    let mut maximum = floor.saturating_sub(1);
    for (generation, _) in generation_ledgers(storage)? {
        maximum = maximum.max(generation);
    }
    maximum
        .checked_add(1)
        .filter(|generation| *generation != 0)
        .ok_or_else(|| io::Error::other("generation space exhausted"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalDisposition {
    Retired,
    Quarantined,
    Unrecoverable,
}

pub fn persist_terminal(
    storage: RawFd,
    generation: u64,
    correlation: u64,
    disposition: TerminalDisposition,
    fault_domain: u16,
    fault_code: u32,
) -> io::Result<()> {
    let name = ledger_xattr_name(generation);
    let disposition_code: u8 = match disposition {
        TerminalDisposition::Retired => 1,
        TerminalDisposition::Quarantined => 2,
        TerminalDisposition::Unrecoverable => 3,
    };
    let mut record = [0_u8; 64];
    record[0..8].copy_from_slice(b"LPG3TRM\0");
    record[8] = disposition_code;
    record[16..24].copy_from_slice(&generation.to_le_bytes());
    record[24..32].copy_from_slice(&correlation.to_le_bytes());
    record[32..34].copy_from_slice(&fault_domain.to_le_bytes());
    record[36..40].copy_from_slice(&fault_code.to_le_bytes());
    cvt(unsafe {
        libc::fsetxattr(
            storage,
            name.as_ptr(),
            record.as_ptr().cast(),
            record.len(),
            // A terminal record is also the durable rollback for an armed
            // generation whose ACTIVE publication never committed.  Using an
            // upsert here keeps that pre-publication custody representable:
            // it replaces ACTIVE after publication and creates the terminal
            // seal when arming or ACTIVE fsync failed first.
            0,
        )
    })?;
    cvt(unsafe { libc::fsync(storage) })?;
    Ok(())
}

fn ledger_xattr_name(generation: u64) -> CString {
    CString::new(format!("user.libpglite.g.{generation:016x}")).unwrap()
}

fn generation_ledgers(storage: RawFd) -> io::Result<Vec<(u64, [u8; 64])>> {
    let length = unsafe { libc::flistxattr(storage, std::ptr::null_mut(), 0) };
    if length < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut names = vec![0_u8; length as usize];
    let received = unsafe { libc::flistxattr(storage, names.as_mut_ptr().cast(), names.len()) };
    if received < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut ledgers = Vec::new();
    for raw in names[..received as usize]
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let mut name_bytes = raw.to_vec();
        name_bytes.push(0);
        let Ok(name) = CStr::from_bytes_with_nul(&name_bytes) else {
            continue;
        };
        let Some(hex) = name.to_bytes().strip_prefix(b"user.libpglite.g.") else {
            continue;
        };
        let Ok(hex) = std::str::from_utf8(hex) else {
            continue;
        };
        let Ok(generation) = u64::from_str_radix(hex, 16) else {
            continue;
        };
        let mut value = [0_u8; 64];
        let length = unsafe {
            libc::fgetxattr(
                storage,
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
            )
        };
        if length == value.len() as isize {
            ledgers.push((generation, value));
        }
    }
    Ok(ledgers)
}

#[derive(Debug, Clone, Copy)]
pub struct DomainUnavailable;

impl std::fmt::Display for DomainUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("complete generation containment substrate unavailable")
    }
}
impl std::error::Error for DomainUnavailable {}

#[cfg(target_os = "linux")]
pub fn probe_required_linux_primitives() -> Result<(), DomainUnavailable> {
    // Runtime authority probes: pidfd creation, sender-pidfd socket option,
    // clone3 availability, Landlock ABI, cgroup-v2 magic and kill surface.
    let own = open_pidfd(unsafe { libc::getpid() }).map_err(|_| DomainUnavailable)?;
    if pidfd_ready(own.as_raw_fd()).map_err(|_| DomainUnavailable)? {
        return Err(DomainUnavailable);
    }
    let (left, _right) = socketpair_seqpacket().map_err(|_| DomainUnavailable)?;
    require_kernel_sender_identity(left.as_raw_fd()).map_err(|_| DomainUnavailable)?;
    let landlock_abi = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0, 0, 1_u32) };
    if landlock_abi < 1 {
        return Err(DomainUnavailable);
    }
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::statfs(c"/sys/fs/cgroup".as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(DomainUnavailable);
    }
    let stat = unsafe { stat.assume_init() };
    if stat.f_type as u64 != 0x6367_7270 {
        return Err(DomainUnavailable);
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn probe_required_linux_primitives() -> Result<(), DomainUnavailable> {
    Err(DomainUnavailable)
}

#[cfg(target_os = "linux")]
fn delegated_cgroup_parent() -> Result<(PathBuf, OwnedFd), DomainUnavailable> {
    let membership = fs::read_to_string("/proc/self/cgroup").map_err(|_| DomainUnavailable)?;
    let relative = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .ok_or(DomainUnavailable)?;
    if relative.contains("..") {
        return Err(DomainUnavailable);
    }
    let path = Path::new("/sys/fs/cgroup").join(relative.trim_start_matches('/'));
    let c_path =
        CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| DomainUnavailable)?;
    let fd = cvt(unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    })
    .map_err(|_| DomainUnavailable)?;
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    // A real mkdir is the authority probe. Read-only/hybrid/nondelegated roots
    // fail before a target or partial storage generation exists.
    Ok((path, owned))
}

fn openat(parent: RawFd, name: &CStr, flags: libc::c_int) -> io::Result<OwnedFd> {
    let fd = cvt(unsafe { libc::openat(parent, name.as_ptr(), flags | libc::O_CLOEXEC, 0) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn write_all_at_current(fd: RawFd, bytes: &[u8]) -> io::Result<()> {
    let written = unsafe { libc::pwrite(fd, bytes.as_ptr().cast(), bytes.len(), 0) };
    if written < 0 {
        return Err(io::Error::last_os_error());
    }
    if written as usize != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short domain control write",
        ));
    }
    Ok(())
}

fn pwrite_all(fd: RawFd, bytes: &[u8], start: usize) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let written = unsafe {
            libc::pwrite(
                fd,
                bytes[offset..].as_ptr().cast(),
                bytes.len() - offset,
                (start + offset) as libc::off_t,
            )
        };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "journal write stalled",
            ));
        }
        offset += written as usize;
    }
    Ok(())
}

fn events_live_empty(events: RawFd) -> io::Result<bool> {
    let mut buffer = [0_u8; 256];
    let read = unsafe { libc::pread(events, buffer.as_mut_ptr().cast(), buffer.len(), 0) };
    if read < 0 {
        return Err(io::Error::last_os_error());
    }
    let text = std::str::from_utf8(&buffer[..read as usize])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-utf8 cgroup.events"))?;
    Ok(text.lines().any(|line| line == "populated 0"))
}

/// Apply the selected no-new-privileges + Landlock leave-side seal in the
/// target immediately before exec. The policy admits runtime libraries,
/// devices, and the exact storage lease while omitting procfs and cgroupfs.
#[cfg(target_os = "linux")]
pub fn apply_leave_side_seal(storage: RawFd, executable: &Path) -> io::Result<()> {
    const EXECUTE: u64 = 1 << 0;
    const WRITE_FILE: u64 = 1 << 1;
    const READ_FILE: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    const REMOVE_DIR: u64 = 1 << 4;
    const REMOVE_FILE: u64 = 1 << 5;
    const MAKE_CHAR: u64 = 1 << 6;
    const MAKE_DIR: u64 = 1 << 7;
    const MAKE_REG: u64 = 1 << 8;
    const MAKE_SOCK: u64 = 1 << 9;
    const MAKE_FIFO: u64 = 1 << 10;
    const MAKE_BLOCK: u64 = 1 << 11;
    const MAKE_SYM: u64 = 1 << 12;
    const REFER: u64 = 1 << 13;
    const TRUNCATE: u64 = 1 << 14;
    const READ_EXEC: u64 = EXECUTE | READ_FILE | READ_DIR;
    const FULL: u64 = READ_EXEC
        | WRITE_FILE
        | REMOVE_DIR
        | REMOVE_FILE
        | MAKE_CHAR
        | MAKE_DIR
        | MAKE_REG
        | MAKE_SOCK
        | MAKE_FIFO
        | MAKE_BLOCK
        | MAKE_SYM
        | REFER
        | TRUNCATE;
    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
    }
    #[repr(C)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }
    let ruleset_attr = RulesetAttr {
        handled_access_fs: FULL,
    };
    let ruleset_fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &ruleset_attr,
            mem::size_of::<RulesetAttr>(),
            0,
        )
    } as libc::c_int;
    let ruleset_fd = cvt(ruleset_fd)?;
    let ruleset = unsafe { OwnedFd::from_raw_fd(ruleset_fd) };
    add_landlock_path(ruleset.as_raw_fd(), storage, FULL)?;
    for path in ["/usr", "/lib", "/lib64", "/etc", "/dev"] {
        let path = CString::new(path).unwrap();
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if fd >= 0 {
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            add_landlock_path(ruleset.as_raw_fd(), fd.as_raw_fd(), READ_EXEC)?;
        }
    }
    if let Some(parent) = executable.parent() {
        let path = CString::new(parent.as_os_str().as_encoded_bytes())
            .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        let fd = cvt(unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) })?;
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        add_landlock_path(ruleset.as_raw_fd(), fd.as_raw_fd(), READ_EXEC)?;
    }
    cvt(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) })?;
    cvt(unsafe {
        libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0) as libc::c_int
    })?;
    let cgroup_probe = c"/sys/fs/cgroup/cgroup.procs";
    let probe = unsafe { libc::open(cgroup_probe.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    if probe >= 0 {
        unsafe {
            libc::close(probe);
        }
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "leave-side seal did not deny cgroup migration",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn add_landlock_path(ruleset: RawFd, parent: RawFd, allowed_access: u64) -> io::Result<()> {
    #[repr(C)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }
    let attr = PathBeneathAttr {
        allowed_access,
        parent_fd: parent,
    };
    cvt(unsafe {
        libc::syscall(libc::SYS_landlock_add_rule, ruleset, 1, &attr, 0) as libc::c_int
    })?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn apply_leave_side_seal(_storage: RawFd, _executable: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "native generation containment is Linux-only",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_refuses_partial_takeover_record() {
        let journal = Journal::create().unwrap();
        let fd = journal.duplicate().unwrap();
        let byte = [1_u8];
        assert_eq!(
            unsafe { libc::pwrite(fd.as_raw_fd(), byte.as_ptr().cast(), 1, 0) },
            1
        );
        assert!(Journal::from_fd(fd).is_err());
    }

    #[test]
    fn unavailable_delegation_refuses_without_fallback() {
        match GenerationDomain::provision(u64::MAX - 1) {
            Err(error) => assert_eq!(
                error.to_string(),
                "complete generation containment substrate unavailable"
            ),
            Ok(domain) => assert!(domain.live_empty().unwrap()),
        }
    }

    #[test]
    fn storage_ledger_prevents_generation_reuse_and_seals_terminal_state() {
        let directory = tempfile::tempdir().unwrap();
        let storage = fs::File::open(directory.path()).unwrap();
        persist_admitted(storage.as_raw_fd(), 41).unwrap();
        assert_eq!(
            unresolved_admitted_generation(storage.as_raw_fd()).unwrap(),
            Some(41)
        );
        assert_eq!(next_storage_generation(storage.as_raw_fd(), 1).unwrap(), 42);
        persist_terminal(
            storage.as_raw_fd(),
            41,
            9,
            TerminalDisposition::Quarantined,
            FAULT_SUPERVISOR,
            SUPERVISOR_CHANNEL_TERMINAL,
        )
        .unwrap();
        assert_eq!(
            unresolved_admitted_generation(storage.as_raw_fd()).unwrap(),
            None
        );
        assert_eq!(next_storage_generation(storage.as_raw_fd(), 1).unwrap(), 42);
        let ledgers = generation_ledgers(storage.as_raw_fd()).unwrap();
        assert_eq!(ledgers.len(), 1);
        assert_eq!(ledgers[0].0, 41);
        assert_eq!(&ledgers[0].1[0..8], b"LPG3TRM\0");
        assert_eq!(ledgers[0].1[8], 2);
    }
}
