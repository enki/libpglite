#[path = "libpglite-native-broker/ledger.rs"]
mod broker_ledger;
#[path = "../seqpacket.rs"]
mod seqpacket;
#[path = "../supervisor_state.rs"]
mod supervisor_state;
#[path = "../wire.rs"]
mod wire;

use std::ffi::{CString, OsString};
use std::fs;
use std::io::{self, Read};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use broker_ledger::{DurableLedger, DurableState};
use seqpacket::{SeqPacket, SeqPacketListener};
use sha2::{Digest, Sha256};
use supervisor_state::{CancellationDisposition, Correspondence, prove_terminal_absence};
use wire::{Frame, HEADER_LEN, Kind, MAX_FRAME_LEN, decode_u64_pair, encode_u64_pair};

const OUTPUT_SPOOL_LIMIT: usize = MAX_FRAME_LEN - HEADER_LEN - 16;
const TERMINATION_TIMEOUT: Duration = Duration::from_secs(30);
const WORKER_ACCOUNT: &str = "libpglite-native";
const TRANSIENT_UNIT_PROPERTIES: &[&str] = &[
    "--property=Type=exec",
    "--property=KillMode=control-group",
    "--property=Delegate=no",
    "--property=ProtectControlGroups=yes",
    "--property=NoNewPrivileges=yes",
    "--property=PrivateTmp=yes",
    "--property=User=libpglite-native",
    "--property=Group=libpglite-native",
    "--property=CapabilityBoundingSet=",
    "--property=AmbientCapabilities=",
    "--property=RestrictAddressFamilies=AF_UNIX",
    "--property=RestrictNamespaces=yes",
    "--property=PrivateDevices=yes",
    "--property=ProtectProc=invisible",
    "--property=ProcSubset=pid",
    "--property=ProtectKernelTunables=yes",
    "--property=ProtectKernelModules=yes",
    "--property=ProtectKernelLogs=yes",
    "--property=LockPersonality=yes",
];

fn main() {
    if let Err(error) = run() {
        eprintln!("libpglite native broker refused: {error}");
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let mut arguments = std::env::args_os().skip(1);
    match arguments.next().as_deref() {
        Some(command) if command == "serve" || command == "fixture-serve" => {
            let socket = required_path(arguments.next(), "broker socket")?;
            let data_dir = required_path(arguments.next(), "data directory")?;
            let worker = std::env::var_os("LIBPGLITE_NATIVE_WORKER")
                .map(PathBuf::from)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "worker policy is absent")
                })?;
            serve(&socket, &data_dir, &worker)
        }
        Some(command) if command == "fixture-probe" => {
            let socket = required_path(arguments.next(), "broker socket")?;
            fixture_probe(&socket)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unknown broker operation",
        )),
    }
}

fn serve(socket_path: &Path, data_dir: &Path, worker_path: &Path) -> io::Result<()> {
    let broker_invocation = systemd_preflight(worker_path)?;
    let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned();
    recover_nonterminal_generation(data_dir, &boot_id)?;
    fs::create_dir_all(
        socket_path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "socket has no parent"))?,
    )?;
    let _ = fs::remove_file(socket_path);
    let listener = SeqPacketListener::bind(socket_path)?;
    notify_ready()?;

    loop {
        let client = listener.accept()?;
        if let Err(error) =
            handle_client(client, data_dir, worker_path, &boot_id, &broker_invocation)
        {
            eprintln!("native broker client quarantined: {error}");
        }
    }
}

fn handle_client(
    client: SeqPacket,
    data_dir: &Path,
    worker_path: &Path,
    boot_id: &str,
    broker_invocation: &str,
) -> io::Result<()> {
    authenticate_client(&client)?;
    let admission = client.recv(0)?;
    if admission.kind == Kind::Recover && admission.payload.is_empty() {
        return recover_client(client, data_dir, worker_path, boot_id, broker_invocation);
    }
    if admission.kind != Kind::Admit || !admission.payload.is_empty() {
        send_fault(&client, Kind::Refused, 4)?;
        return Ok(());
    }
    let mut ledger =
        match DurableLedger::admit(data_dir, boot_id.to_owned(), broker_invocation.to_owned()) {
            Ok(ledger) => ledger,
            Err(error) => {
                let code = if error.kind() == io::ErrorKind::WouldBlock {
                    2
                } else {
                    3
                };
                send_fault(&client, Kind::Refused, code)?;
                return Err(error);
            }
        };
    let worker = match launch_generation(worker_path, data_dir, &mut ledger) {
        Ok(worker) => worker,
        Err(error) => {
            let _ = ledger.quarantine();
            send_fault(&client, Kind::Refused, 1)?;
            return Err(error);
        }
    };
    ledger.record.state = DurableState::Admitted;
    ledger.persist()?;
    client.send(&Frame::new(Kind::Admitted, Vec::new())?)?;
    let mut correspondence =
        Correspondence::new(ledger.record.generation, ledger.record.next_sequence);
    run_active_session(client, worker, ledger, &mut correspondence)
}

fn run_active_session(
    client: SeqPacket,
    worker: GenerationWorker,
    mut ledger: DurableLedger,
    correspondence: &mut Correspondence,
) -> io::Result<()> {
    loop {
        let request = match client.recv(0) {
            Ok(request) => request,
            Err(_) => {
                contain_generation(&mut ledger, &worker)?;
                return Ok(());
            }
        };
        match request.kind {
            Kind::ExecuteStartup | Kind::ExecuteProtocol | Kind::ExecuteShutdown | Kind::Retry => {
                if !execute(&client, &worker, &mut ledger, correspondence, request)? {
                    return Ok(());
                }
            }
            Kind::Shutdown => {
                contain_generation(&mut ledger, &worker)?;
                return Ok(());
            }
            _ => {
                ledger.quarantine()?;
                send_fault(&client, Kind::Indeterminate, 1)?;
                contain_generation(&mut ledger, &worker)?;
                return Ok(());
            }
        }
    }
}

fn recover_client(
    client: SeqPacket,
    data_dir: &Path,
    worker_path: &Path,
    boot_id: &str,
    broker_invocation: &str,
) -> io::Result<()> {
    let Some(mut ledger) = DurableLedger::recover(data_dir)? else {
        send_fault(&client, Kind::Quarantine, 6)?;
        return Ok(());
    };
    if ledger.record.state != DurableState::Completed || !ledger.record.terminal_absence {
        ledger.quarantine()?;
        send_fault(&client, Kind::Quarantine, 6)?;
        return Ok(());
    }
    let output = match ledger.completed_output() {
        Ok(output) => output,
        Err(error) => {
            ledger.quarantine()?;
            send_fault(&client, Kind::Quarantine, 6)?;
            return Err(error);
        }
    };
    ledger.prepare_successor(boot_id.to_owned(), broker_invocation.to_owned())?;
    let worker = match launch_generation(worker_path, data_dir, &mut ledger) {
        Ok(worker) => worker,
        Err(error) => {
            ledger.quarantine()?;
            send_fault(&client, Kind::Quarantine, 6)?;
            return Err(error);
        }
    };
    ledger.record.state = DurableState::Admitted;
    ledger.persist()?;
    if let Err(error) = client.send(&Frame::new(Kind::Completed, output)?) {
        contain_generation(&mut ledger, &worker)?;
        return Err(error);
    }
    let mut correspondence =
        Correspondence::new(ledger.record.generation, ledger.record.next_sequence);
    run_active_session(client, worker, ledger, &mut correspondence)
}

fn execute(
    client: &SeqPacket,
    worker: &GenerationWorker,
    ledger: &mut DurableLedger,
    correspondence: &mut Correspondence,
    request: Frame,
) -> io::Result<bool> {
    if request.kind == Kind::Retry && ledger.record.state != DurableState::Reserved {
        quarantine_and_contain(ledger, worker)?;
        let _ = send_fault(client, Kind::Indeterminate, 1);
        return Ok(false);
    }
    let (operation_kind, work_payload) = match decode_client_work(&request) {
        Ok(work) => work,
        Err(_) => {
            return retain_or_contain(client, ledger, worker, 1, false);
        }
    };
    let digest_bytes = work_digest(operation_kind, work_payload);
    let digest = hex_bytes(&digest_bytes);
    let sequence = if request.kind == Kind::Retry {
        if digest != ledger.record.work_digest || ledger.record.work_kind != operation_kind as u16 {
            quarantine_and_contain(ledger, worker)?;
            let _ = send_fault(client, Kind::Indeterminate, 1);
            return Ok(false);
        }
        match correspondence.retry(digest_bytes) {
            Ok(sequence) => sequence,
            Err(_) => {
                quarantine_and_contain(ledger, worker)?;
                let _ = send_fault(client, Kind::Indeterminate, 1);
                return Ok(false);
            }
        }
    } else {
        let model_sequence = match correspondence.reserve(digest_bytes) {
            Ok(sequence) => sequence,
            Err(_) if ledger.record.state == DurableState::Admitted => {
                return retain_or_contain(client, ledger, worker, 1, false);
            }
            Err(_) => {
                quarantine_and_contain(ledger, worker)?;
                let _ = send_fault(client, Kind::Indeterminate, 1);
                return Ok(false);
            }
        };
        match ledger.reserve(digest.clone(), operation_kind as u16) {
            Ok(sequence) if sequence == model_sequence => sequence,
            Ok(_) => {
                quarantine_and_contain(ledger, worker)?;
                let _ = send_fault(client, Kind::Indeterminate, 1);
                return Ok(false);
            }
            Err(error) => {
                quarantine_and_contain(ledger, worker)?;
                let _ = send_fault(client, Kind::Indeterminate, 5);
                return Err(error);
            }
        }
    };
    let mut command_tail = Vec::with_capacity(2 + 32 + work_payload.len());
    command_tail.extend_from_slice(&(operation_kind as u16).to_be_bytes());
    command_tail.extend_from_slice(&worker.capability);
    command_tail.extend_from_slice(work_payload);
    let command = match encode_u64_pair(ledger.record.generation, sequence, &command_tail)
        .and_then(|payload| Frame::new(Kind::WorkerCommand, payload))
    {
        Ok(command) => command,
        Err(_) => {
            return retain_or_contain(client, ledger, worker, 1, true);
        }
    };
    if correspondence
        .commit_dispatch(ledger.record.generation, sequence)
        .is_err()
    {
        quarantine_and_contain(ledger, worker)?;
        let _ = send_fault(client, Kind::Indeterminate, 1);
        return Ok(false);
    }
    if let Err(error) = ledger.dispatch() {
        quarantine_and_contain(ledger, worker)?;
        let _ = send_fault(client, Kind::Indeterminate, 5);
        return Err(error);
    }
    if let Err(error) = worker.channel.send(&command) {
        quarantine_and_contain(ledger, worker)?;
        let _ = send_fault(client, Kind::Indeterminate, 2);
        return Err(error);
    }
    let mut client_alive = client
        .send(&Frame::new(Kind::Accepted, Vec::new())?)
        .is_ok();
    let custody_deadline = Instant::now() + Duration::from_secs(300);

    loop {
        let mut fds = [
            libc::pollfd {
                fd: worker.channel.raw_fd(),
                events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
                revents: 0,
            },
            libc::pollfd {
                fd: if client_alive { client.raw_fd() } else { -1 },
                events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
                revents: 0,
            },
        ];
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 100) };
        if rc < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            quarantine_and_contain(ledger, worker)?;
            if client_alive {
                let _ = send_fault(client, Kind::Indeterminate, 2);
            }
            return Err(error);
        }
        if Instant::now() >= custody_deadline {
            quarantine_and_contain(ledger, worker)?;
            if client_alive {
                let _ = send_fault(client, Kind::Indeterminate, 6);
            }
            return Ok(false);
        }
        if fds[0].revents & libc::POLLIN != 0 {
            let frame = match worker.channel.recv(libc::MSG_DONTWAIT) {
                Ok(frame) => frame,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(_) => {
                    quarantine_and_contain(ledger, worker)?;
                    if client_alive {
                        let _ = send_fault(client, Kind::Indeterminate, 2);
                    }
                    return Ok(false);
                }
            };
            match process_worker_frame(
                client_alive.then_some(client),
                frame,
                ledger,
                correspondence,
                sequence,
                digest_bytes,
            ) {
                Ok(false) => continue,
                Ok(true) if client_alive => return Ok(true),
                Ok(true) => {
                    contain_generation(ledger, worker)?;
                    return Ok(false);
                }
                Err(error) => {
                    let code = if error.kind() == io::ErrorKind::FileTooLarge {
                        4
                    } else {
                        2
                    };
                    if ledger.record.state == DurableState::Completed
                        && matches!(
                            error.kind(),
                            io::ErrorKind::BrokenPipe
                                | io::ErrorKind::ConnectionAborted
                                | io::ErrorKind::ConnectionReset
                                | io::ErrorKind::NotConnected
                        )
                    {
                        contain_generation(ledger, worker)?;
                    } else {
                        quarantine_and_contain(ledger, worker)?;
                    }
                    if client_alive {
                        let _ = send_fault(client, Kind::Indeterminate, code);
                    }
                    return Ok(false);
                }
            }
        }
        if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            quarantine_and_contain(ledger, worker)?;
            if client_alive {
                let _ = send_fault(client, Kind::Indeterminate, 2);
            }
            return Ok(false);
        }
        if client_alive && fds[1].revents & libc::POLLIN != 0 {
            match client.recv(libc::MSG_DONTWAIT) {
                Ok(frame) if frame.kind == Kind::Cancel || frame.kind == Kind::Shutdown => {
                    if correspondence.cancel() != CancellationDisposition::Indeterminate {
                        quarantine_and_contain(ledger, worker)?;
                        let _ = send_fault(client, Kind::Indeterminate, 1);
                        return Ok(false);
                    }
                    quarantine_and_contain(ledger, worker)?;
                    let _ = send_fault(client, Kind::Indeterminate, 6);
                    return Ok(false);
                }
                Ok(_) => {
                    quarantine_and_contain(ledger, worker)?;
                    let _ = send_fault(client, Kind::Indeterminate, 1);
                    return Ok(false);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => client_alive = false,
            }
        }
        if client_alive && fds[1].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            client_alive = false;
        }
    }
}

fn decode_client_work(request: &Frame) -> io::Result<(Kind, &[u8])> {
    match request.kind {
        Kind::ExecuteStartup | Kind::ExecuteProtocol | Kind::ExecuteShutdown => {
            Ok((request.kind, &request.payload))
        }
        Kind::Retry if request.payload.len() >= 2 => {
            let operation =
                Kind::try_from(u16::from_be_bytes([request.payload[0], request.payload[1]]))?;
            if !matches!(
                operation,
                Kind::ExecuteStartup | Kind::ExecuteProtocol | Kind::ExecuteShutdown
            ) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "retry operation is not executable",
                ));
            }
            Ok((operation, &request.payload[2..]))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid client work frame",
        )),
    }
}

fn work_digest(operation: Kind, payload: &[u8]) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update((operation as u16).to_be_bytes());
    digest.update(payload);
    digest.finalize().into()
}

fn process_worker_frame(
    client: Option<&SeqPacket>,
    reply: Frame,
    ledger: &mut DurableLedger,
    correspondence: &mut Correspondence,
    sequence: u64,
    digest: [u8; 32],
) -> io::Result<bool> {
    let (generation, reply_sequence, tail) = decode_u64_pair(&reply.payload)?;
    if generation != ledger.record.generation || reply_sequence != sequence {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "worker correspondence mismatch",
        ));
    }
    if reply.kind == Kind::WorkerOutput {
        let (&stream, output) = tail
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty output frame"))?;
        ledger.append_output(stream, output, OUTPUT_SPOOL_LIMIT)?;
        return Ok(false);
    }
    if reply.kind == Kind::WorkerRefusal {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "worker refused dispatched work",
        ));
    }
    if reply.kind != Kind::WorkerCompletion
        || !tail.is_empty()
        || hex_bytes(&digest) != ledger.record.work_digest
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed worker completion",
        ));
    }
    if correspondence
        .complete(
            generation,
            reply_sequence,
            digest,
            tail.len(),
            OUTPUT_SPOOL_LIMIT,
        )
        .is_err()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "completion correspondence refused",
        ));
    }
    ledger.complete()?;
    let output = ledger.completed_output()?;
    if let Some(client) = client {
        client.send(&Frame::new(Kind::Completed, output)?)?;
    }
    correspondence
        .release_output()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "completion released twice"))?;
    Ok(true)
}

fn quarantine_and_contain(ledger: &mut DurableLedger, worker: &GenerationWorker) -> io::Result<()> {
    let quarantine = ledger.quarantine();
    let containment = contain_generation(ledger, worker);
    match (quarantine, containment) {
        (_, Err(error)) | (Err(error), Ok(())) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

#[derive(Debug)]
struct GenerationWorker {
    channel: SeqPacket,
    capability: [u8; 32],
    pidfd: OwnedFd,
    cgroup_path: PathBuf,
}

fn launch_generation(
    worker_path: &Path,
    data_dir: &Path,
    ledger: &mut DurableLedger,
) -> io::Result<GenerationWorker> {
    let (worker_uid, worker_gid) = worker_identity()?;
    let data_metadata = fs::metadata(data_dir)?;
    use std::os::unix::fs::MetadataExt;
    if data_metadata.uid() != worker_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "data directory is not owned by the confined worker account",
        ));
    }
    let mut capability = [0_u8; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut capability)?;
    let mut unit_nonce = [0_u8; 8];
    fs::File::open("/dev/urandom")?.read_exact(&mut unit_nonce)?;
    let private_dir = data_dir.join(".libpglite-native");
    fs::set_permissions(&private_dir, fs::Permissions::from_mode(0o750))?;
    chown(&private_dir, 0, worker_gid)?;
    let worker_socket = private_dir.join(format!("worker-{}.sock", ledger.record.generation));
    let _ = fs::remove_file(&worker_socket);
    let listener = SeqPacketListener::bind(&worker_socket)?;
    fs::set_permissions(&worker_socket, fs::Permissions::from_mode(0o660))?;
    chown(&worker_socket, 0, worker_gid)?;
    let capability_path = private_dir.join(format!("capability-{}", ledger.record.generation));
    let mut capability_file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o400)
        .open(&capability_path)?;
    use std::io::Write;
    capability_file.write_all(&capability)?;
    capability_file.sync_all()?;
    chown(&capability_path, worker_uid, worker_gid)?;
    fs::File::open(&private_dir)?.sync_all()?;
    let unit = format!(
        "libpglite-native-generation-{}-{}.service",
        ledger.record.generation,
        hex_bytes(&unit_nonce)
    );
    let mut launch = Command::new("systemd-run");
    launch
        .arg("--quiet")
        .arg("--collect")
        .arg(format!("--unit={unit}"))
        .args(transient_unit_properties());
    if std::env::var_os("LIBPGLITE_POSTGRES_PREFIX").is_some() {
        launch.arg("--setenv=LIBPGLITE_POSTGRES_PREFIX");
    }
    launch
        .arg(worker_path)
        .arg("serve-generation")
        .arg(&worker_socket)
        .arg(data_dir)
        .arg(ledger.record.generation.to_string())
        .arg(&capability_path);
    let status = launch.status()?;
    if !status.success() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "systemd refused generation",
        ));
    }
    let channel = listener.accept()?;
    let hello = channel.recv(0)?;
    let (hello_generation, _, hello_tail) = decode_u64_pair(&hello.payload)?;
    if hello.kind != Kind::WorkerCommand
        || hello_generation != ledger.record.generation
        || hello_tail != capability
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worker capability mismatch",
        ));
    }
    remove_capability_file(&capability_path)?;
    let pid: i32 = systemctl_property(&unit, "MainPID")?
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid systemd MainPID"))?;
    let cgroup = systemctl_property(&unit, "ControlGroup")?;
    let service_invocation = systemctl_property(&unit, "InvocationID")?;
    let cgroup_path = Path::new("/sys/fs/cgroup").join(cgroup.trim_start_matches('/'));
    require_cgroup_controls(&cgroup_path)?;
    let pidfd_raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as libc::c_int };
    if pidfd_raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd_raw) };
    ledger.record.service_unit = unit;
    ledger.record.service_invocation = service_invocation;
    ledger.record.worker_pid = pid;
    ledger.record.cgroup = cgroup;
    ledger.persist()?;
    Ok(GenerationWorker {
        channel,
        capability,
        pidfd,
        cgroup_path,
    })
}

fn transient_unit_properties() -> &'static [&'static str] {
    TRANSIENT_UNIT_PROPERTIES
}

fn remove_capability_file(path: &Path) -> io::Result<()> {
    fs::remove_file(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "capability has no parent"))?;
    fs::File::open(parent)?.sync_all()?;
    if path.exists() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worker capability file remains visible",
        ));
    }
    Ok(())
}

fn worker_identity() -> io::Result<(libc::uid_t, libc::gid_t)> {
    let account = CString::new(WORKER_ACCOUNT).expect("worker account has no NUL");
    let entry = unsafe { libc::getpwnam(account.as_ptr()) };
    if entry.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "confined worker account is absent",
        ));
    }
    let entry = unsafe { &*entry };
    Ok((entry.pw_uid, entry.pw_gid))
}

fn chown(path: &Path, uid: libc::uid_t, gid: libc::gid_t) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    if unsafe { libc::chown(path.as_ptr(), uid, gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn contain_generation(ledger: &mut DurableLedger, worker: &GenerationWorker) -> io::Result<()> {
    let closing = ledger.closing();
    let kill = fs::write(worker.cgroup_path.join("cgroup.kill"), b"1\n");
    let absence = if kill.is_ok() {
        await_terminal_absence(ledger, &worker.pidfd, &worker.cgroup_path)
    } else {
        kill
    };
    match (closing, absence) {
        (_, Err(error)) | (Err(error), Ok(())) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn await_terminal_absence(
    ledger: &mut DurableLedger,
    pidfd: &OwnedFd,
    cgroup_path: &Path,
) -> io::Result<()> {
    let deadline = Instant::now() + TERMINATION_TIMEOUT;
    loop {
        let mut pollfd = libc::pollfd {
            fd: std::os::fd::AsRawFd::as_raw_fd(pidfd),
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pollfd, 1, 100) };
        if rc > 0 && pollfd.revents & libc::POLLIN != 0 {
            break;
        }
        if Instant::now() >= deadline {
            ledger.quarantine()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "pidfd exit not observed",
            ));
        }
    }
    while Instant::now() < deadline {
        let events = fs::read_to_string(cgroup_path.join("cgroup.events"))?;
        if events.lines().any(|line| line == "populated 0") {
            prove_terminal_absence(true, true)
                .map_err(|_| io::Error::other("terminal absence proof rejected"))?;
            return ledger.terminal();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    ledger.quarantine()?;
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "cgroup populated zero not observed",
    ))
}

fn recover_nonterminal_generation(data_dir: &Path, current_boot_id: &str) -> io::Result<()> {
    let Some(mut ledger) = DurableLedger::recover(data_dir)? else {
        return Ok(());
    };
    if ledger.record.state == DurableState::Completed && ledger.record.terminal_absence {
        ledger.completed_output()?;
        return Ok(());
    }
    if ledger.record.state == DurableState::Completed {
        if let Err(error) = ledger.completed_output() {
            ledger.quarantine()?;
            return Err(error);
        }
    } else {
        ledger.quarantine()?;
    }
    if ledger.record.boot_id != current_boot_id {
        ledger.quarantine()?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "recorded generation belongs to another boot",
        ));
    }
    let unit = ledger.record.service_unit.clone();
    let invocation = match systemctl_property(&unit, "InvocationID") {
        Ok(value) if !value.is_empty() => value,
        Ok(_) | Err(_) => {
            ledger.quarantine()?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "recorded systemd invocation is missing",
            ));
        }
    };
    let cgroup = match systemctl_property(&unit, "ControlGroup") {
        Ok(value) if !value.is_empty() => value,
        Ok(_) | Err(_) => {
            ledger.quarantine()?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "recorded generation cgroup is missing",
            ));
        }
    };
    let pid: i32 = match systemctl_property(&unit, "MainPID").and_then(|value| {
        value
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid recovered MainPID"))
    }) {
        Ok(pid) => pid,
        Err(error) => {
            ledger.quarantine()?;
            return Err(error);
        }
    };
    if let Err(error) = validate_recovered_service_identity(
        &ledger.record.service_invocation,
        &ledger.record.cgroup,
        ledger.record.worker_pid,
        &invocation,
        &cgroup,
        pid,
    ) {
        ledger.quarantine()?;
        return Err(error);
    }
    let pidfd_raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as libc::c_int };
    if pidfd_raw < 0 {
        ledger.quarantine()?;
        return Err(io::Error::last_os_error());
    }
    let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd_raw) };
    let cgroup_path = Path::new("/sys/fs/cgroup").join(cgroup.trim_start_matches('/'));
    if let Err(error) = require_cgroup_controls(&cgroup_path) {
        ledger.quarantine()?;
        return Err(error);
    }
    ledger.closing()?;
    fs::write(cgroup_path.join("cgroup.kill"), b"1\n")?;
    await_terminal_absence(&mut ledger, &pidfd, &cgroup_path)
}

fn validate_recovered_service_identity(
    expected_invocation: &str,
    expected_cgroup: &str,
    expected_pid: i32,
    invocation: &str,
    cgroup: &str,
    pid: i32,
) -> io::Result<()> {
    if invocation != expected_invocation || cgroup != expected_cgroup {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "systemd generation correspondence changed",
        ));
    }
    if pid != expected_pid || pid <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "direct worker identity changed",
        ));
    }
    Ok(())
}

fn fixture_probe(socket: &Path) -> io::Result<()> {
    let client = SeqPacket::connect(socket)?;
    client.set_timeout(Duration::from_secs(30))?;
    client.send(&Frame::new(Kind::Admit, Vec::new())?)?;
    let admitted = client.recv(0)?;
    if admitted.kind != Kind::Admitted {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "admission refused",
        ));
    }
    client.send(&Frame::new(Kind::Shutdown, Vec::new())?)
}

fn systemd_preflight(worker_path: &Path) -> io::Result<String> {
    if fs::read_to_string("/proc/self/cgroup")?
        .lines()
        .any(|line| !line.starts_with("0::"))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unified cgroup v2 required",
        ));
    }
    let invocation = std::env::var("INVOCATION_ID").map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "broker is not systemd-owned",
        )
    })?;
    if invocation.len() != 32 || std::env::var_os("NOTIFY_SOCKET").is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "systemd service identity missing",
        ));
    }
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, std::process::id(), 0) };
    if pidfd < 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pidfd unavailable",
        ));
    }
    unsafe { libc::close(pidfd as libc::c_int) };
    let status = Command::new(worker_path)
        .arg("probe-linked-runtime")
        .status()?;
    if !status.success() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "linked worker runtime unavailable",
        ));
    }
    Ok(invocation)
}

fn require_cgroup_controls(cgroup: &Path) -> io::Result<()> {
    fs::metadata(cgroup.join("cgroup.kill"))?;
    fs::read_to_string(cgroup.join("cgroup.events"))?;
    Ok(())
}

fn authenticate_client(client: &SeqPacket) -> io::Result<()> {
    let (_, uid, _) = client.peer_credentials()?;
    let broker_uid = unsafe { libc::geteuid() };
    if uid != broker_uid && broker_uid != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "client credentials refused",
        ));
    }
    Ok(())
}

fn systemctl_property(unit: &str, property: &str) -> io::Result<String> {
    let output = Command::new("systemctl")
        .args(["show", unit, "--value", "--property", property])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "generation unit disappeared",
        ));
    }
    String::from_utf8(output.stdout)
        .map(|value| value.trim().to_owned())
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "systemd returned non-UTF8 property",
            )
        })
}

fn notify_ready() -> io::Result<()> {
    let socket = std::env::var_os("NOTIFY_SOCKET")
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "NOTIFY_SOCKET absent"))?;
    let socket_bytes = std::os::unix::ffi::OsStrExt::as_bytes(socket.as_os_str());
    let datagram = UnixDatagram::unbound()?;
    if socket_bytes.first() == Some(&b'@') {
        let address = <std::os::unix::net::SocketAddr as std::os::linux::net::SocketAddrExt>::from_abstract_name(&socket_bytes[1..])?;
        datagram.send_to_addr(b"READY=1", &address)?;
    } else {
        datagram.send_to(b"READY=1", Path::new(&socket))?;
    }
    Ok(())
}

fn send_fault(socket: &SeqPacket, kind: Kind, code: u8) -> io::Result<()> {
    socket.send(&Frame::new(kind, vec![code])?)
}

fn send_retaining(socket: &SeqPacket, code: u8, broker_reserved: bool) -> io::Result<()> {
    socket.send(&Frame::new(
        Kind::Retaining,
        vec![code, u8::from(broker_reserved)],
    )?)
}

fn retain_or_contain(
    client: &SeqPacket,
    ledger: &mut DurableLedger,
    worker: &GenerationWorker,
    code: u8,
    broker_reserved: bool,
) -> io::Result<bool> {
    match send_retaining(client, code, broker_reserved) {
        Ok(()) => Ok(true),
        Err(error) => {
            contain_generation(ledger, worker)?;
            Err(error)
        }
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn required_path(value: Option<OsString>, name: &'static str) -> io::Result<PathBuf> {
    value
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_data_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "libpglite-broker-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ))
    }

    fn admitted_ledger(data_dir: &Path) -> DurableLedger {
        fs::create_dir_all(data_dir).unwrap();
        let mut ledger = DurableLedger::admit(data_dir, "boot".into(), "broker".into()).unwrap();
        ledger.record.state = DurableState::Admitted;
        ledger.persist().unwrap();
        ledger
    }

    #[test]
    fn completion_is_durable_before_disconnected_client_reply() {
        let data_dir = temp_data_dir("completion-before-reply");
        let mut ledger = admitted_ledger(&data_dir);
        let digest = [7_u8; 32];
        ledger.reserve(hex_bytes(&digest), 4).unwrap();
        ledger.dispatch().unwrap();
        ledger
            .append_output(0, b"recoverable output", OUTPUT_SPOOL_LIMIT)
            .unwrap();
        let mut correspondence = Correspondence::new(1, 1);
        correspondence.reserve(digest).unwrap();
        correspondence.commit_dispatch(1, 1).unwrap();
        let (client, disconnected_peer) = SeqPacket::pair().unwrap();
        drop(disconnected_peer);
        let completion =
            Frame::new(Kind::WorkerCompletion, encode_u64_pair(1, 1, &[]).unwrap()).unwrap();

        assert!(
            process_worker_frame(
                Some(&client),
                completion,
                &mut ledger,
                &mut correspondence,
                1,
                digest,
            )
            .is_err()
        );
        assert_eq!(ledger.record.state, DurableState::Completed);
        assert_eq!(ledger.completed_output().unwrap(), b"recoverable output");
        drop(ledger);
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn quarantine_survives_containment_and_terminal_absence_proof() {
        let data_dir = temp_data_dir("quarantine-containment");
        let cgroup_path = data_dir.join("fake-cgroup");
        let mut ledger = admitted_ledger(&data_dir);
        fs::create_dir_all(&cgroup_path).unwrap();
        fs::write(cgroup_path.join("cgroup.events"), b"populated 0\n").unwrap();

        let mut child = Command::new("sh")
            .args(["-c", "sleep 0.05"])
            .spawn()
            .unwrap();
        let pidfd_raw = unsafe {
            libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) as libc::c_int
        };
        assert!(pidfd_raw >= 0);
        let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd_raw) };
        child.wait().unwrap();
        let (channel, peer) = SeqPacket::pair().unwrap();
        drop(peer);
        let worker = GenerationWorker {
            channel,
            capability: [0; 32],
            pidfd,
            cgroup_path,
        };

        quarantine_and_contain(&mut ledger, &worker).unwrap();
        assert_eq!(ledger.record.state, DurableState::Quarantined);
        assert!(ledger.record.terminal_absence);
        drop(worker);
        drop(ledger);
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn transient_worker_properties_confine_identity_capabilities_and_namespaces() {
        let properties = transient_unit_properties();
        for required in [
            "--property=User=libpglite-native",
            "--property=Group=libpglite-native",
            "--property=CapabilityBoundingSet=",
            "--property=AmbientCapabilities=",
            "--property=RestrictAddressFamilies=AF_UNIX",
            "--property=RestrictNamespaces=yes",
            "--property=ProtectControlGroups=yes",
            "--property=Delegate=no",
        ] {
            assert!(properties.contains(&required), "missing {required}");
        }
    }

    #[test]
    fn capability_file_is_removed_and_directory_entry_is_durable() {
        let data_dir = temp_data_dir("capability-removal");
        fs::create_dir_all(&data_dir).unwrap();
        let capability = data_dir.join("capability");
        fs::write(&capability, [9_u8; 32]).unwrap();

        remove_capability_file(&capability).unwrap();
        assert!(!capability.exists());
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn recovered_service_identity_rejects_replacement_pid_and_foreign_service_facts() {
        assert!(
            validate_recovered_service_identity(
                "invocation",
                "/generation",
                41,
                "invocation",
                "/generation",
                41,
            )
            .is_ok()
        );
        assert!(
            validate_recovered_service_identity(
                "invocation",
                "/generation",
                41,
                "invocation",
                "/generation",
                42,
            )
            .is_err()
        );
        assert!(
            validate_recovered_service_identity(
                "invocation",
                "/generation",
                41,
                "foreign",
                "/generation",
                41,
            )
            .is_err()
        );
    }
}
