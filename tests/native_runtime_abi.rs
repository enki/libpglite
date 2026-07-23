#![cfg(target_os = "linux")]

use libpglite::plugin_abi::LIBPGLITE_PLUGIN_ABI_VERSION;
use std::os::fd::AsRawFd;

#[repr(C)]
struct StartRequest {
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
struct Disposition {
    struct_size: u32,
    abi_version: u32,
    kind: u32,
    fault_domain: u32,
    fault_code: u32,
    flags: u32,
    generation: u64,
    correlation: u64,
    retirement_proof: u64,
    session: *mut libc::c_void,
    postgres_bytes: *const u8,
    postgres_bytes_len: u64,
    release_token: *mut libc::c_void,
    reserved: [u64; 2],
}

unsafe extern "C" {
    fn libpglite_plugin_session_start(request: *const StartRequest) -> Disposition;
}

#[test]
fn unavailable_cgroup_refuses_before_generation_or_target() {
    assert_eq!(LIBPGLITE_PLUGIN_ABI_VERSION, 3);
    let directory = tempfile::tempdir().unwrap();
    let lease = std::fs::File::open(directory.path()).unwrap();
    let deadline = monotonic_now_ns() + 5_000_000_000;
    let request = StartRequest {
        struct_size: 48,
        abi_version: 3,
        flags: 0,
        reserved0: 0,
        correlation: 1,
        deadline_mono_ns: deadline,
        data_dir_fd: lease.as_raw_fd(),
        reserved1: 0,
        reserved2: 0,
    };
    let disposition = unsafe { libpglite_plugin_session_start(&request) };
    assert_eq!(disposition.struct_size, 96);
    assert_eq!(disposition.abi_version, 3);
    assert_eq!(disposition.kind, 3, "unavailable containment must refuse");
    assert_eq!((disposition.fault_domain, disposition.fault_code), (2, 12));
    assert_eq!(disposition.generation, 0);
    assert!(disposition.session.is_null());
    assert_eq!(disposition.retirement_proof, 0);
}

fn monotonic_now_ns() -> u64 {
    let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, time.as_mut_ptr()) },
        0
    );
    let time = unsafe { time.assume_init() };
    (time.tv_sec as u64) * 1_000_000_000 + time.tv_nsec as u64
}
