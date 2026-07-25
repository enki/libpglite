#[path = "../seqpacket.rs"]
mod seqpacket;
#[path = "../wire.rs"]
mod wire;

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use seqpacket::SeqPacket;
use wire::{Frame, Kind, decode_u64_pair, encode_u64_pair};

fn main() {
    if let Err(error) = run() {
        eprintln!("libpglite native generation worker refused: {error}");
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let mut arguments = std::env::args_os().skip(1);
    match arguments.next().as_deref() {
        Some(command) if command == "probe-linked-runtime" => {
            if runtime::available() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "linked PGlite runtime is unavailable",
                ))
            }
        }
        Some(command) if command == "serve-generation" => {
            let socket = PathBuf::from(required(arguments.next(), "worker socket")?);
            let data_dir = PathBuf::from(required(arguments.next(), "data directory")?);
            let generation = required(arguments.next(), "generation")?
                .to_string_lossy()
                .parse()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid generation"))?;
            let capability_path = PathBuf::from(required(arguments.next(), "capability file")?);
            let capability = read_capability(&capability_path)?;
            serve_generation(&socket, &data_dir, generation, capability)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unknown worker operation",
        )),
    }
}

fn serve_generation(
    socket: &Path,
    data_dir: &Path,
    generation: u64,
    capability: [u8; 32],
) -> io::Result<()> {
    let channel = SeqPacket::connect(socket)?;
    channel.send(&Frame::new(
        Kind::WorkerCommand,
        encode_u64_pair(generation, 0, &capability)?,
    )?)?;
    let mut engine = runtime::Engine::start(data_dir)?;
    let mut expected_sequence = 1_u64;
    loop {
        let command = channel.recv(0)?;
        let (command_generation, sequence, tail) = decode_u64_pair(&command.payload)?;
        if command.kind != Kind::WorkerCommand || tail.len() < 34 {
            return worker_refusal(&channel, generation, expected_sequence, 1);
        }
        let request_kind = Kind::try_from(u16::from_be_bytes([tail[0], tail[1]]))?;
        if !matches!(
            request_kind,
            Kind::ExecuteStartup | Kind::ExecuteProtocol | Kind::ExecuteShutdown
        ) || command_generation != generation
            || sequence != expected_sequence
            || tail[2..34] != capability
        {
            return worker_refusal(&channel, generation, sequence, 1);
        }
        let result = capture_stdio(&channel, generation, sequence, || {
            engine.execute(&channel, generation, sequence, request_kind, &tail[34..])
        });
        match result {
            Ok(()) => {}
            Err(runtime::Fault::OutputLimitExceeded) => {
                return worker_refusal(&channel, generation, sequence, 4);
            }
            Err(runtime::Fault::Runtime) => {
                return worker_refusal(&channel, generation, sequence, 2);
            }
        }
        channel.send(&Frame::new(
            Kind::WorkerCompletion,
            encode_u64_pair(generation, sequence, &[])?,
        )?)?;
        expected_sequence = expected_sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sequence exhausted"))?;
        if request_kind == Kind::ExecuteShutdown {
            return Ok(());
        }
    }
}

fn send_worker_output(
    channel: &SeqPacket,
    generation: u64,
    sequence: u64,
    stream: u8,
    bytes: &[u8],
) -> io::Result<()> {
    const CHUNK: usize = 64 * 1024;
    for chunk in bytes.chunks(CHUNK) {
        let mut tail = Vec::with_capacity(1 + chunk.len());
        tail.push(stream);
        tail.extend_from_slice(chunk);
        channel.send(&Frame::new(
            Kind::WorkerOutput,
            encode_u64_pair(generation, sequence, &tail)?,
        )?)?;
    }
    Ok(())
}

fn capture_stdio(
    channel: &SeqPacket,
    generation: u64,
    sequence: u64,
    operation: impl FnOnce() -> Result<(), runtime::Fault>,
) -> Result<(), runtime::Fault> {
    let saved_stdout = duplicate_fd(libc::STDOUT_FILENO).map_err(|_| runtime::Fault::Runtime)?;
    let saved_stderr = duplicate_fd(libc::STDERR_FILENO).map_err(|_| runtime::Fault::Runtime)?;
    let (stdout_read, stdout_write) = pipe().map_err(|_| runtime::Fault::Runtime)?;
    let (stderr_read, stderr_write) = pipe().map_err(|_| runtime::Fault::Runtime)?;
    if unsafe { libc::dup2(stdout_write.as_raw_fd(), libc::STDOUT_FILENO) } < 0
        || unsafe { libc::dup2(stderr_write.as_raw_fd(), libc::STDERR_FILENO) } < 0
    {
        return Err(runtime::Fault::Runtime);
    }
    drop(stdout_write);
    drop(stderr_write);
    let stdout_channel = channel.try_clone().map_err(|_| runtime::Fault::Runtime)?;
    let stderr_channel = channel.try_clone().map_err(|_| runtime::Fault::Runtime)?;
    let stdout = std::thread::spawn(move || {
        drain_stdio(stdout_read, stdout_channel, generation, sequence, 1)
    });
    let stderr = std::thread::spawn(move || {
        drain_stdio(stderr_read, stderr_channel, generation, sequence, 2)
    });

    let result = operation();
    unsafe {
        libc::fflush(std::ptr::null_mut());
        let _ = libc::dup2(saved_stdout.as_raw_fd(), libc::STDOUT_FILENO);
        let _ = libc::dup2(saved_stderr.as_raw_fd(), libc::STDERR_FILENO);
    }
    drop(saved_stdout);
    drop(saved_stderr);
    stdout
        .join()
        .map_err(|_| runtime::Fault::Runtime)?
        .map_err(|_| runtime::Fault::Runtime)?;
    stderr
        .join()
        .map_err(|_| runtime::Fault::Runtime)?
        .map_err(|_| runtime::Fault::Runtime)?;
    result
}

fn drain_stdio(
    fd: OwnedFd,
    channel: SeqPacket,
    generation: u64,
    sequence: u64,
    stream: u8,
) -> io::Result<()> {
    let mut file = File::from(fd);
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        send_worker_output(&channel, generation, sequence, stream, &buffer[..read])?;
    }
}

fn worker_refusal(channel: &SeqPacket, generation: u64, sequence: u64, code: u8) -> io::Result<()> {
    channel.send(&Frame::new(
        Kind::WorkerRefusal,
        encode_u64_pair(generation, sequence, &[code])?,
    )?)
}

fn read_capability(path: &Path) -> io::Result<[u8; 32]> {
    let bytes = fs::read(path)?;
    let _ = fs::remove_file(path);
    bytes
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid capability file"))
}

fn required(
    value: Option<std::ffi::OsString>,
    name: &'static str,
) -> io::Result<std::ffi::OsString> {
    value.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, name))
}

fn duplicate_fd(fd: libc::c_int) -> io::Result<OwnedFd> {
    let duplicate = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((unsafe { OwnedFd::from_raw_fd(fds[0]) }, unsafe {
        OwnedFd::from_raw_fd(fds[1])
    }))
}

#[cfg(not(libpglite_native_link_pglite))]
mod runtime {
    use std::io;
    use std::path::Path;

    use crate::seqpacket::SeqPacket;
    use crate::wire::Kind;

    pub(super) fn available() -> bool {
        false
    }

    pub(super) struct Engine;

    #[derive(Debug)]
    pub(super) enum Fault {
        Runtime,
        OutputLimitExceeded,
    }

    impl Engine {
        pub(super) fn start(_data_dir: &Path) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "linked PGlite runtime unavailable",
            ))
        }

        pub(super) fn execute(
            &mut self,
            _channel: &SeqPacket,
            _generation: u64,
            _sequence: u64,
            _kind: Kind,
            _payload: &[u8],
        ) -> Result<(), Fault> {
            Err(Fault::Runtime)
        }
    }
}

#[cfg(libpglite_native_link_pglite)]
mod runtime {
    use std::ffi::{CString, c_void};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::ptr;
    use std::sync::atomic::{AtomicPtr, Ordering};

    use crate::seqpacket::SeqPacket;
    use crate::wire::Kind;

    const PGLITE_EXIT_ALIVE: i32 = 99;
    const POSTGRES_MAIN_LONGJMP: i32 = 100;

    unsafe extern "C" {
        fn libpglite_native_pgl_start_pglite() -> i32;
        fn libpglite_native_pgl_run_atexit_funcs() -> i32;
        fn libpglite_native_pgl_set_active(new_value: i32) -> i32;
        fn libpglite_native_pgl_pq_flush() -> i32;
        fn libpglite_native_pgl_send_conn_data() -> i32;
        fn libpglite_native_process_startup_packet() -> i32;
        fn libpglite_native_postgres_main_longjmp() -> i32;
        fn libpglite_native_postgres_main_loop_once() -> i32;
        fn libpglite_native_postgres_send_ready_for_query_if_necessary() -> i32;
        fn libpglite_native_postgres_single_user_main(
            argc: i32,
            argv: *mut *mut libc::c_char,
            username: *const libc::c_char,
        ) -> i32;
        fn libpglite_native_pq_buffer_remaining_data() -> isize;
        fn pgl_set_rw_cbs(
            read_cb: Option<unsafe extern "C" fn(*mut c_void, usize) -> isize>,
            write_cb: Option<unsafe extern "C" fn(*const c_void, usize) -> isize>,
        );
    }

    pub(super) fn available() -> bool {
        std::env::var_os("LIBPGLITE_POSTGRES_PREFIX").is_some()
    }

    #[derive(Debug)]
    pub(super) enum Fault {
        Runtime,
        OutputLimitExceeded,
    }

    struct OutputSink {
        channel: SeqPacket,
        generation: u64,
        sequence: u64,
        failed: bool,
    }

    struct Transport {
        input: Vec<u8>,
        offset: usize,
        sink: Option<OutputSink>,
    }

    static ACTIVE: AtomicPtr<Transport> = AtomicPtr::new(ptr::null_mut());

    pub(super) struct Engine {
        transport: Box<Transport>,
        data_dir: PathBuf,
    }

    impl Engine {
        pub(super) fn start(data_dir: &Path) -> io::Result<Self> {
            let prefix = PathBuf::from(std::env::var_os("LIBPGLITE_POSTGRES_PREFIX").ok_or_else(
                || io::Error::new(io::ErrorKind::NotFound, "Postgres prefix absent"),
            )?);
            ensure_data_dir(&prefix, data_dir)?;
            let mut engine = Self {
                transport: Box::new(Transport {
                    input: Vec::new(),
                    offset: 0,
                    sink: None,
                }),
                data_dir: data_dir.to_owned(),
            };
            ACTIVE.store(&mut *engine.transport, Ordering::SeqCst);
            unsafe {
                pgl_set_rw_cbs(Some(native_read), Some(native_write));
            }
            check(unsafe { libpglite_native_pgl_set_active(1) })?;
            let user = CString::new("postgres").expect("constant has no NUL");
            let postgres = prefix.join("bin/postgres").to_string_lossy().into_owned();
            let directory = data_dir.to_string_lossy().into_owned();
            let args = [
                postgres.as_str(),
                "--single",
                "-F",
                "-O",
                "-j",
                "-c",
                "max_worker_processes=0",
                "-D",
                directory.as_str(),
                "postgres",
            ];
            let args = args
                .iter()
                .map(|arg| CString::new(*arg).map_err(|_| io::ErrorKind::InvalidInput.into()))
                .collect::<io::Result<Vec<_>>>()?;
            let mut argv = args
                .iter()
                .map(|arg| arg.as_ptr().cast_mut())
                .collect::<Vec<_>>();
            let status = unsafe {
                libpglite_native_postgres_single_user_main(
                    argv.len() as i32,
                    argv.as_mut_ptr(),
                    user.as_ptr(),
                )
            };
            if status != PGLITE_EXIT_ALIVE {
                return Err(io::Error::other(
                    "single-user runtime failed to become active",
                ));
            }
            check(unsafe { libpglite_native_pgl_start_pglite() })?;
            Ok(engine)
        }

        pub(super) fn execute(
            &mut self,
            channel: &SeqPacket,
            generation: u64,
            sequence: u64,
            kind: Kind,
            payload: &[u8],
        ) -> Result<(), Fault> {
            self.transport.input.clear();
            self.transport.input.extend_from_slice(payload);
            self.transport.offset = 0;
            self.transport.sink = Some(OutputSink {
                channel: channel.try_clone().map_err(|_| Fault::Runtime)?,
                generation,
                sequence,
                failed: false,
            });
            match kind {
                Kind::ExecuteStartup => {
                    check(unsafe { libpglite_native_process_startup_packet() })
                        .map_err(|_| Fault::Runtime)?;
                    check(unsafe { libpglite_native_pgl_send_conn_data() })
                        .map_err(|_| Fault::Runtime)?;
                }
                Kind::ExecuteProtocol => {
                    while self.transport.offset < self.transport.input.len()
                        || unsafe { libpglite_native_pq_buffer_remaining_data() } > 0
                    {
                        match unsafe { libpglite_native_postgres_main_loop_once() } {
                            0 => {}
                            POSTGRES_MAIN_LONGJMP => {
                                check(unsafe { libpglite_native_postgres_main_longjmp() })
                                    .map_err(|_| Fault::Runtime)?
                            }
                            PGLITE_EXIT_ALIVE => break,
                            _ => return Err(Fault::Runtime),
                        }
                    }
                    check(unsafe { libpglite_native_postgres_send_ready_for_query_if_necessary() })
                        .map_err(|_| Fault::Runtime)?;
                }
                Kind::ExecuteShutdown => {
                    check(unsafe { libpglite_native_pgl_set_active(0) })
                        .map_err(|_| Fault::Runtime)?;
                    check(unsafe { libpglite_native_pgl_run_atexit_funcs() })
                        .map_err(|_| Fault::Runtime)?;
                }
                _ => return Err(Fault::Runtime),
            }
            check(unsafe { libpglite_native_pgl_pq_flush() }).map_err(|_| Fault::Runtime)?;
            let sink = self.transport.sink.take().ok_or(Fault::Runtime)?;
            if sink.failed {
                Err(Fault::OutputLimitExceeded)
            } else {
                Ok(())
            }
        }
    }

    impl Drop for Engine {
        fn drop(&mut self) {
            ACTIVE.store(ptr::null_mut(), Ordering::SeqCst);
            unsafe {
                pgl_set_rw_cbs(None, None);
                let _ = libpglite_native_pgl_set_active(0);
            }
            let _ = &self.data_dir;
        }
    }

    unsafe extern "C" fn native_read(buffer: *mut c_void, maximum: usize) -> isize {
        let transport = ACTIVE.load(Ordering::SeqCst);
        if transport.is_null() || buffer.is_null() {
            return 0;
        }
        let transport = unsafe { &mut *transport };
        let length = maximum.min(transport.input.len().saturating_sub(transport.offset));
        unsafe {
            ptr::copy_nonoverlapping(
                transport.input.as_ptr().add(transport.offset),
                buffer.cast::<u8>(),
                length,
            );
        }
        transport.offset += length;
        length as isize
    }

    unsafe extern "C" fn native_write(buffer: *const c_void, length: usize) -> isize {
        let transport = ACTIVE.load(Ordering::SeqCst);
        if transport.is_null() || buffer.is_null() {
            return 0;
        }
        let transport = unsafe { &mut *transport };
        let Some(sink) = transport.sink.as_mut() else {
            return length as isize;
        };
        let bytes = unsafe { std::slice::from_raw_parts(buffer.cast(), length) };
        if crate::send_worker_output(&sink.channel, sink.generation, sink.sequence, 0, bytes)
            .is_err()
        {
            sink.failed = true;
            return -1;
        }
        length as isize
    }

    fn ensure_data_dir(prefix: &Path, data_dir: &Path) -> io::Result<()> {
        if data_dir.join("PG_VERSION").is_file() {
            return Ok(());
        }
        let output = Command::new(prefix.join("bin/initdb"))
            .args([
                "--encoding",
                "UTF8",
                "--locale",
                "C",
                "--auth",
                "trust",
                "-D",
            ])
            .arg(data_dir)
            .output()?;
        if output.status.success() {
            Ok(())
        } else {
            Err(io::Error::other("initdb failed"))
        }
    }

    fn check(status: i32) -> io::Result<()> {
        if status == 0 {
            Ok(())
        } else {
            Err(io::Error::other("linked PGlite operation failed"))
        }
    }
}
