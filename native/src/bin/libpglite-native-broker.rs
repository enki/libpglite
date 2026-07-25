#[path = "libpglite-native-broker/ledger.rs"]
mod broker_ledger;
#[path = "../seqpacket.rs"]
mod seqpacket;
#[path = "../supervisor_state.rs"]
mod supervisor_state;
#[path = "../wire.rs"]
mod wire;

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::os::fd::{FromRawFd, OwnedFd};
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
    let mut worker = match launch_generation(worker_path, data_dir, &mut ledger) {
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
                execute(
                    &client,
                    &mut worker,
                    &mut ledger,
                    &mut correspondence,
                    request,
                )?;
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

fn execute(
    client: &SeqPacket,
    worker: &mut GenerationWorker,
    ledger: &mut DurableLedger,
    correspondence: &mut Correspondence,
    request: Frame,
) -> io::Result<()> {
    if request.kind == Kind::Retry && ledger.record.state != DurableState::Reserved {
        send_fault(client, Kind::Indeterminate, 1)?;
        return Ok(());
    }
    let digest_bytes: [u8; 32] = Sha256::digest(&request.payload).into();
    let digest = hex_bytes(&digest_bytes);
    let sequence = if request.kind == Kind::Retry {
        if digest != ledger.record.work_digest {
            send_fault(client, Kind::Indeterminate, 1)?;
            return Ok(());
        }
        correspondence.retry(digest_bytes).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "retry correspondence refused")
        })?
    } else {
        let model_sequence = correspondence
            .reserve(digest_bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "duplicate reservation"))?;
        match ledger.reserve(digest.clone()) {
            Ok(sequence) if sequence == model_sequence => sequence,
            Ok(_) => {
                ledger.quarantine()?;
                send_fault(client, Kind::Indeterminate, 1)?;
                return Ok(());
            }
            Err(error) => {
                ledger.quarantine()?;
                send_fault(client, Kind::Indeterminate, 5)?;
                return Err(error);
            }
        }
    };
    let mut command_tail = Vec::with_capacity(2 + 32 + request.payload.len());
    command_tail.extend_from_slice(&(request.kind as u16).to_be_bytes());
    command_tail.extend_from_slice(&worker.capability);
    command_tail.extend_from_slice(&request.payload);
    let command = Frame::new(
        Kind::WorkerCommand,
        encode_u64_pair(ledger.record.generation, sequence, &command_tail)?,
    )?;
    if let Err(error) = worker.channel.send(&command) {
        ledger.quarantine()?;
        send_fault(client, Kind::Indeterminate, 2)?;
        contain_generation(ledger, worker)?;
        return Err(error);
    }
    correspondence
        .commit_dispatch(ledger.record.generation, sequence)
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "dispatch correspondence refused",
            )
        })?;
    if let Err(error) = ledger.dispatch() {
        ledger.quarantine()?;
        send_fault(client, Kind::Indeterminate, 5)?;
        contain_generation(ledger, worker)?;
        return Err(error);
    }
    client.send(&Frame::new(Kind::Accepted, Vec::new())?)?;

    loop {
        let mut fds = [
            libc::pollfd {
                fd: worker.channel.raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: client.raw_fd(),
                events: libc::POLLIN | libc::POLLHUP,
                revents: 0,
            },
        ];
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        if fds[0].revents & libc::POLLIN != 0 {
            return finish_worker_reply(
                client,
                worker,
                ledger,
                correspondence,
                sequence,
                digest_bytes,
            );
        }
        if fds[1].revents & libc::POLLIN != 0 {
            match client.recv(libc::MSG_DONTWAIT) {
                Ok(frame) if frame.kind == Kind::Cancel || frame.kind == Kind::Shutdown => {
                    if correspondence.cancel() != CancellationDisposition::Indeterminate {
                        ledger.quarantine()?;
                        send_fault(client, Kind::Indeterminate, 1)?;
                        return Ok(());
                    }
                    ledger.quarantine()?;
                    contain_generation(ledger, worker)?;
                    send_fault(client, Kind::Indeterminate, 6)?;
                    return Ok(());
                }
                Ok(_) => {
                    ledger.quarantine()?;
                    contain_generation(ledger, worker)?;
                    send_fault(client, Kind::Indeterminate, 1)?;
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => {
                    let reply = worker.channel.recv(0)?;
                    return commit_worker_reply(
                        None,
                        reply,
                        ledger,
                        correspondence,
                        sequence,
                        digest_bytes,
                    );
                }
            }
        }
        if fds[1].revents & libc::POLLHUP != 0 {
            let reply = worker.channel.recv(0)?;
            return commit_worker_reply(
                None,
                reply,
                ledger,
                correspondence,
                sequence,
                digest_bytes,
            );
        }
    }
}

fn finish_worker_reply(
    client: &SeqPacket,
    worker: &GenerationWorker,
    ledger: &mut DurableLedger,
    correspondence: &mut Correspondence,
    sequence: u64,
    digest: [u8; 32],
) -> io::Result<()> {
    let reply = worker.channel.recv(0)?;
    commit_worker_reply(
        Some(client),
        reply,
        ledger,
        correspondence,
        sequence,
        digest,
    )
}

fn commit_worker_reply(
    client: Option<&SeqPacket>,
    reply: Frame,
    ledger: &mut DurableLedger,
    correspondence: &mut Correspondence,
    sequence: u64,
    digest: [u8; 32],
) -> io::Result<()> {
    let (generation, reply_sequence, tail) = decode_u64_pair(&reply.payload)?;
    if reply.kind == Kind::WorkerRefusal {
        ledger.quarantine()?;
        if let Some(client) = client {
            let code = tail.first().copied().unwrap_or(2);
            send_fault(client, Kind::Indeterminate, code)?;
        }
        return Ok(());
    }
    if reply.kind != Kind::WorkerCompletion
        || generation != ledger.record.generation
        || reply_sequence != sequence
        || hex_bytes(&digest) != ledger.record.work_digest
    {
        ledger.quarantine()?;
        if let Some(client) = client {
            send_fault(client, Kind::Indeterminate, 1)?;
        }
        return Ok(());
    }
    if tail.len() > OUTPUT_SPOOL_LIMIT {
        ledger.quarantine()?;
        if let Some(client) = client {
            send_fault(client, Kind::Indeterminate, 4)?;
        }
        return Ok(());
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
        ledger.quarantine()?;
        if let Some(client) = client {
            send_fault(client, Kind::Indeterminate, 1)?;
        }
        return Ok(());
    }
    ledger.complete(tail.len())?;
    if let Some(client) = client {
        client.send(&Frame::new(Kind::Completed, tail.to_vec())?)?;
    }
    correspondence
        .release_output()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "completion released twice"))?;
    Ok(())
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
    let mut capability = [0_u8; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut capability)?;
    let capability_hex = hex_bytes(&capability);
    let private_dir = data_dir.join(".libpglite-native");
    let worker_socket = private_dir.join(format!("worker-{}.sock", ledger.record.generation));
    let _ = fs::remove_file(&worker_socket);
    let listener = SeqPacketListener::bind(&worker_socket)?;
    let unit = format!(
        "libpglite-native-generation-{}-{}.service",
        ledger.record.generation,
        &capability_hex[..16]
    );
    let mut launch = Command::new("systemd-run");
    launch
        .arg("--quiet")
        .arg("--collect")
        .arg(format!("--unit={unit}"))
        .args([
            "--property=Type=exec",
            "--property=KillMode=control-group",
            "--property=Delegate=no",
            "--property=ProtectControlGroups=yes",
            "--property=NoNewPrivileges=yes",
            "--property=PrivateTmp=yes",
        ]);
    if std::env::var_os("LIBPGLITE_POSTGRES_PREFIX").is_some() {
        launch.arg("--setenv=LIBPGLITE_POSTGRES_PREFIX");
    }
    launch
        .arg(worker_path)
        .arg("serve-generation")
        .arg(&worker_socket)
        .arg(data_dir)
        .arg(ledger.record.generation.to_string())
        .arg(&capability_hex);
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

fn contain_generation(ledger: &mut DurableLedger, worker: &GenerationWorker) -> io::Result<()> {
    ledger.record.state = DurableState::Closing;
    ledger.persist()?;
    fs::write(worker.cgroup_path.join("cgroup.kill"), b"1\n")?;
    await_terminal_absence(ledger, &worker.pidfd, &worker.cgroup_path)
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
    if ledger.record.boot_id != current_boot_id {
        ledger.quarantine()?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "recorded generation belongs to another boot",
        ));
    }
    let unit = ledger.record.service_unit.clone();
    let invocation = systemctl_property(&unit, "InvocationID")?;
    let cgroup = systemctl_property(&unit, "ControlGroup")?;
    if invocation != ledger.record.service_invocation || cgroup != ledger.record.cgroup {
        ledger.quarantine()?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "systemd generation correspondence changed",
        ));
    }
    let pid: i32 = systemctl_property(&unit, "MainPID")?
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid recovered MainPID"))?;
    if pid != ledger.record.worker_pid || pid <= 0 {
        ledger.quarantine()?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "direct worker identity changed",
        ));
    }
    let pidfd_raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as libc::c_int };
    if pidfd_raw < 0 {
        ledger.quarantine()?;
        return Err(io::Error::last_os_error());
    }
    let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd_raw) };
    let cgroup_path = Path::new("/sys/fs/cgroup").join(cgroup.trim_start_matches('/'));
    require_cgroup_controls(&cgroup_path)?;
    ledger.record.state = DurableState::Closing;
    ledger.persist()?;
    fs::write(cgroup_path.join("cgroup.kill"), b"1\n")?;
    await_terminal_absence(&mut ledger, &pidfd, &cgroup_path)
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
