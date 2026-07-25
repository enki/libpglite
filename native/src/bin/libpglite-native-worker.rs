#[path = "../seqpacket.rs"]
mod seqpacket;
#[path = "../wire.rs"]
mod wire;

use std::io;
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
            let capability = decode_capability(&required(arguments.next(), "capability")?)?;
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
        if command_generation != generation
            || sequence != expected_sequence
            || tail[2..34] != capability
        {
            return worker_refusal(&channel, generation, sequence, 1);
        }
        let output = match engine.execute(request_kind, &tail[34..]) {
            Ok(output) => output,
            Err(runtime::Fault::OutputLimitExceeded) => {
                return worker_refusal(&channel, generation, sequence, 4);
            }
            Err(runtime::Fault::Runtime) => {
                return worker_refusal(&channel, generation, sequence, 2);
            }
        };
        channel.send(&Frame::new(
            Kind::WorkerCompletion,
            encode_u64_pair(generation, sequence, &output)?,
        )?)?;
        expected_sequence = expected_sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sequence exhausted"))?;
        if request_kind == Kind::ExecuteShutdown {
            return Ok(());
        }
    }
}

fn worker_refusal(channel: &SeqPacket, generation: u64, sequence: u64, code: u8) -> io::Result<()> {
    channel.send(&Frame::new(
        Kind::WorkerRefusal,
        encode_u64_pair(generation, sequence, &[code])?,
    )?)
}

fn required(
    value: Option<std::ffi::OsString>,
    name: &'static str,
) -> io::Result<std::ffi::OsString> {
    value.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, name))
}

fn decode_capability(value: &std::ffi::OsStr) -> io::Result<[u8; 32]> {
    let value = value
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "capability is not UTF-8"))?;
    if value.len() != 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "capability length",
        ));
    }
    let mut capability = [0_u8; 32];
    for (index, output) in capability.iter_mut().enumerate() {
        *output = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "capability encoding"))?;
    }
    Ok(capability)
}

#[cfg(not(libpglite_native_link_pglite))]
mod runtime {
    use std::io;
    use std::path::Path;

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

        pub(super) fn execute(&mut self, _kind: Kind, _payload: &[u8]) -> Result<Vec<u8>, Fault> {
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

    use crate::wire::{HEADER_LEN, Kind, MAX_FRAME_LEN};

    const PGLITE_EXIT_ALIVE: i32 = 99;
    const POSTGRES_MAIN_LONGJMP: i32 = 100;
    const OUTPUT_LIMIT: usize = MAX_FRAME_LEN - HEADER_LEN - 16;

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

    struct Transport {
        input: Vec<u8>,
        offset: usize,
        output: Vec<u8>,
        overflow: bool,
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
                    output: Vec::new(),
                    overflow: false,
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

        pub(super) fn execute(&mut self, kind: Kind, payload: &[u8]) -> Result<Vec<u8>, Fault> {
            self.transport.input.clear();
            self.transport.input.extend_from_slice(payload);
            self.transport.offset = 0;
            self.transport.output.clear();
            self.transport.overflow = false;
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
            if self.transport.overflow {
                return Err(Fault::OutputLimitExceeded);
            }
            Ok(std::mem::take(&mut self.transport.output))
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
        if transport.output.len().saturating_add(length) > OUTPUT_LIMIT {
            transport.overflow = true;
            return -1;
        }
        transport
            .output
            .extend_from_slice(unsafe { std::slice::from_raw_parts(buffer.cast(), length) });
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
