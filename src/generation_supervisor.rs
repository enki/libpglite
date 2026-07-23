//! One exec'd supervisor owns one generation. It is the active journaled
//! reader while healthy and independently contains/persists after broker loss.

#![allow(dead_code)]

use crate::broker_protocol::*;
use crate::bundle::RuntimeBundle;
use crate::generation_domain::*;
use std::ffi::CString;
use std::io;
use std::mem::{self, MaybeUninit};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;

const STORAGE_FD: RawFd = 4;
const CLONE_PIDFD_FLAG: u64 = 0x0000_1000;
const CLONE_INTO_CGROUP_FLAG: u64 = 0x2_0000_0000;

#[repr(C)]
#[derive(Default)]
struct CloneArgs {
    flags: u64,
    pidfd: u64,
    child_tid: u64,
    parent_tid: u64,
    exit_signal: u64,
    stack: u64,
    stack_size: u64,
    tls: u64,
    set_tid: u64,
    set_tid_size: u64,
    cgroup: u64,
}

struct Supervisor {
    control: OwnedFd,
    broker_pidfd: OwnedFd,
    host_pidfd: OwnedFd,
    storage: OwnedFd,
    domain: DomainCustody,
    journal: Journal,
    generation: u64,
    worker_transport: OwnedFd,
    worker_pidfd: OwnedFd,
    last_correlation: u64,
    terminal: bool,
    host_lost: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExchangeEvent {
    HostLost,
    BrokerLost,
    WorkerLost,
    ControlSelected,
    WorkerReady,
    WorkerTerminal,
    None,
}

pub fn run_from_inherited_control() -> io::Result<()> {
    set_subreaper()?;
    cvt(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) })?;
    // SAFETY: fd 3 is installed without CLOEXEC by the launching broker.
    let control = unsafe { OwnedFd::from_raw_fd(INHERITED_CONTROL_FD) };
    require_kernel_sender_identity(control.as_raw_fd())?;
    let ready = Frame::response(Frame::request(OP_ARM, 0, 0, 0), DISPOSITION_STARTED);
    send_packet(control.as_raw_fd(), ready, &[])?;
    let packet = recv_packet(control.as_raw_fd(), CONTROL_MAGIC).map_err(protocol_io)?;
    packet.frame.validate_request().map_err(protocol_io)?;
    if packet.frame.operation != OP_ARM || packet.frame.generation == 0 || packet.rights.len() != 7
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid supervisor arming custody",
        ));
    }
    let broker_pidfd = packet.sender_pidfd.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "broker sender pidfd unavailable",
        )
    })?;
    let mut rights = packet.rights;
    let host_pidfd = rights.remove(0);
    let storage = rights.remove(0);
    let domain = DomainCustody::from_rights(rights.drain(0..4).collect())?;
    let journal = Journal::from_fd(rights.remove(0))?;
    let worker = RuntimeBundle::resolve()?.worker()?;
    let (worker_transport, worker_pidfd) = spawn_worker_directly_in_domain(
        &worker,
        storage.as_raw_fd(),
        domain.directory.as_raw_fd(),
    )?;

    let mut supervisor = Supervisor {
        control,
        broker_pidfd,
        host_pidfd,
        storage,
        domain,
        journal,
        generation: packet.frame.generation,
        worker_transport,
        worker_pidfd,
        last_correlation: packet.frame.correlation,
        terminal: false,
        host_lost: false,
    };
    supervisor.journal.record(
        supervisor.generation,
        packet.frame.correlation,
        OP_ARM,
        JournalPhase::Armed,
        0,
    )?;
    let open = Frame::request(
        OP_OPEN,
        supervisor.generation,
        packet.frame.correlation,
        packet.frame.deadline_mono_ns,
    );
    let opened = match supervisor.worker_exchange(open, &[]) {
        Ok(opened) => opened,
        Err(_) => {
            supervisor.contain_and_persist(
                packet.frame.correlation,
                TerminalDisposition::Quarantined,
                FAULT_WORKER,
                WORKER_ENGINE_START,
            )?;
            let response = Frame::indeterminate(packet.frame, SUPERVISOR_CHANNEL_TERMINAL);
            send_packet(supervisor.control.as_raw_fd(), response, &[])?;
            return Ok(());
        }
    };
    if opened.disposition != DISPOSITION_STARTED {
        supervisor.contain_and_persist(
            packet.frame.correlation,
            TerminalDisposition::Quarantined,
            FAULT_WORKER,
            WORKER_ENGINE_START,
        )?;
        let response = Frame::indeterminate(packet.frame, SUPERVISOR_CHANNEL_TERMINAL);
        send_packet(supervisor.control.as_raw_fd(), response, &[])?;
        return Ok(());
    }
    let takeover_transport = duplicate(supervisor.worker_transport.as_raw_fd())?;
    let response = Frame::response(packet.frame, DISPOSITION_STARTED);
    send_packet(
        supervisor.control.as_raw_fd(),
        response,
        &[
            supervisor.worker_pidfd.as_raw_fd(),
            takeover_transport.as_raw_fd(),
        ],
    )?;
    supervisor.run()
}

impl Supervisor {
    fn run(&mut self) -> io::Result<()> {
        while !self.terminal {
            let mut pollfds = [
                libc::pollfd {
                    fd: if self.host_lost {
                        -1
                    } else {
                        self.host_pidfd.as_raw_fd()
                    },
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.broker_pidfd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.worker_pidfd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.control.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            cvt(unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, -1) })?;
            if ready(&pollfds[0]) {
                self.host_lost = true;
                self.contain_and_persist(
                    self.last_correlation,
                    TerminalDisposition::Quarantined,
                    FAULT_SUPERVISOR,
                    SUPERVISOR_OWNER_LOST,
                )?;
                self.terminal = true;
                continue;
            }
            if ready(&pollfds[1]) {
                self.contain_and_persist(
                    self.last_correlation,
                    TerminalDisposition::Quarantined,
                    FAULT_SUPERVISOR,
                    SUPERVISOR_OWNER_LOST,
                )?;
                self.terminal = true;
                continue;
            }
            if ready(&pollfds[2]) {
                self.contain_and_persist(
                    self.last_correlation,
                    TerminalDisposition::Quarantined,
                    FAULT_SUPERVISOR,
                    SUPERVISOR_PRIMARY_EXITED_EARLY,
                )?;
                let request = Frame::request(
                    OP_CANCEL,
                    self.generation,
                    self.last_correlation.saturating_add(1),
                    monotonic_now_ns()?.saturating_add(1_000_000_000),
                );
                let response = Frame::indeterminate(request, SUPERVISOR_PRIMARY_EXITED_EARLY);
                send_packet(self.control.as_raw_fd(), response, &[])?;
                self.terminal = true;
                continue;
            }
            if ready(&pollfds[3]) {
                let packet = match recv_packet(self.control.as_raw_fd(), CONTROL_MAGIC) {
                    Ok(packet) => packet,
                    Err(_) => {
                        self.contain_and_persist(
                            self.last_correlation,
                            TerminalDisposition::Quarantined,
                            FAULT_TRANSPORT,
                            TRANSPORT_TRUNCATED_HEADER,
                        )?;
                        self.terminal = true;
                        continue;
                    }
                };
                if !same_live_process(
                    self.broker_pidfd.as_raw_fd(),
                    packet.sender_pidfd.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                )? {
                    let refused = Frame::refused(packet.frame, FAULT_SESSION, SESSION_FOREIGN_HOST);
                    send_packet(self.control.as_raw_fd(), refused, &[])?;
                    continue;
                }
                self.handle(packet.frame, packet.rights)?;
            }
        }
        Ok(())
    }

    fn handle(&mut self, request: Frame, rights: Vec<OwnedFd>) -> io::Result<()> {
        if let Err(fault) = request.validate_request() {
            return send_packet(
                self.control.as_raw_fd(),
                preselection_response(request, fault.domain, fault.code),
                &[],
            );
        }
        if request.generation != self.generation {
            return send_packet(
                self.control.as_raw_fd(),
                Frame::refused(request, FAULT_SESSION, SESSION_STALE_GENERATION),
                &[],
            );
        }
        if request.correlation == 0 || request.correlation <= self.last_correlation {
            return send_packet(
                self.control.as_raw_fd(),
                preselection_response(request, FAULT_SESSION, SESSION_CORRELATION_REPLAY),
                &[],
            );
        }
        if monotonic_now_ns()? >= request.deadline_mono_ns {
            return send_packet(
                self.control.as_raw_fd(),
                preselection_response(request, FAULT_SESSION, SESSION_DEADLINE_BEFORE_COMMIT),
                &[],
            );
        }
        match request.operation {
            OP_EXECUTE => {
                let body = receive_exact_body(&request, &rights)?;
                self.journal.record(
                    self.generation,
                    request.correlation,
                    request.operation,
                    JournalPhase::Selected,
                    request.body_len as u64,
                )?;
                let mut worker_request = request;
                worker_request.magic = WORKER_MAGIC;
                worker_request.body_len = body.len() as u32;
                let response = match self.worker_exchange(worker_request, &body) {
                    Ok(response) => response,
                    Err(_) => {
                        self.contain_and_persist(
                            request.correlation,
                            TerminalDisposition::Quarantined,
                            FAULT_TRANSPORT,
                            TRANSPORT_TRUNCATED_BODY,
                        )?;
                        self.terminal = true;
                        return send_packet(
                            self.control.as_raw_fd(),
                            Frame::indeterminate(request, SUPERVISOR_CHANNEL_TERMINAL),
                            &[],
                        );
                    }
                };
                self.journal.record(
                    self.generation,
                    request.correlation,
                    request.operation,
                    JournalPhase::FrameComplete,
                    response.body_len as u64,
                )?;
                self.last_correlation = request.correlation;
                let body = take_worker_body()?;
                let mut broker_response = response;
                broker_response.magic = CONTROL_MAGIC;
                if body.is_empty() {
                    send_packet(self.control.as_raw_fd(), broker_response, &[])
                } else {
                    let name = c"libpglite-worker-response";
                    let body_fd = memfd_from_bytes(name, &body)?;
                    send_packet(
                        self.control.as_raw_fd(),
                        broker_response,
                        &[body_fd.as_raw_fd()],
                    )
                }
            }
            OP_RETIRE => {
                if !rights.is_empty() || request.body_len != 0 {
                    return send_packet(
                        self.control.as_raw_fd(),
                        preselection_response(request, FAULT_TRANSPORT, TRANSPORT_BAD_FLAGS),
                        &[],
                    );
                }
                self.journal.record(
                    self.generation,
                    request.correlation,
                    request.operation,
                    JournalPhase::Selected,
                    0,
                )?;
                let mut worker_request = request;
                worker_request.magic = WORKER_MAGIC;
                let worker_response = self.worker_exchange(worker_request, &[]);
                if !matches!(worker_response.as_ref(), Ok(response) if response.disposition == DISPOSITION_RETIRED)
                {
                    self.contain_and_persist(
                        request.correlation,
                        TerminalDisposition::Quarantined,
                        FAULT_WORKER,
                        WORKER_ENGINE_RETIRE,
                    )?;
                    self.terminal = true;
                    return send_packet(
                        self.control.as_raw_fd(),
                        Frame::indeterminate(request, SUPERVISOR_CHANNEL_TERMINAL),
                        &[],
                    );
                }
                self.finish_terminal(request)
            }
            OP_CANCEL => {
                if !rights.is_empty() || request.body_len != 0 {
                    return send_packet(
                        self.control.as_raw_fd(),
                        preselection_response(request, FAULT_TRANSPORT, TRANSPORT_BAD_FLAGS),
                        &[],
                    );
                }
                self.journal.record(
                    self.generation,
                    request.correlation,
                    request.operation,
                    JournalPhase::Selected,
                    0,
                )?;
                self.finish_terminal(request)
            }
            OP_SHUTDOWN => {
                if !rights.is_empty()
                    || request.body_len != 0
                    || (!self.host_lost && !pidfd_ready(self.host_pidfd.as_raw_fd())?)
                {
                    return send_packet(
                        self.control.as_raw_fd(),
                        Frame::refused(request, FAULT_TRANSPORT, TRANSPORT_BAD_FLAGS),
                        &[],
                    );
                }
                self.host_lost = true;
                self.journal.record(
                    self.generation,
                    request.correlation,
                    request.operation,
                    JournalPhase::Selected,
                    0,
                )?;
                self.contain_and_persist(
                    request.correlation,
                    TerminalDisposition::Quarantined,
                    FAULT_SUPERVISOR,
                    SUPERVISOR_CHANNEL_TERMINAL,
                )?;
                let response = Frame::indeterminate(request, SUPERVISOR_CHANNEL_TERMINAL);
                send_packet(self.control.as_raw_fd(), response, &[])?;
                self.terminal = true;
                Ok(())
            }
            _ => send_packet(
                self.control.as_raw_fd(),
                Frame::refused(request, FAULT_TRANSPORT, TRANSPORT_BAD_OPERATION),
                &[],
            ),
        }
    }

    fn finish_terminal(&mut self, request: Frame) -> io::Result<()> {
        self.journal.record(
            self.generation,
            request.correlation,
            request.operation,
            JournalPhase::Containing,
            0,
        )?;
        self.domain.contain()?;
        if !wait_domain_empty(&self.domain, request.deadline_mono_ns)? {
            self.contain_and_persist(
                request.correlation,
                TerminalDisposition::Quarantined,
                FAULT_SUPERVISOR,
                SUPERVISOR_EXECUTION_DOMAIN_PRESENT,
            )?;
            self.terminal = true;
            return send_packet(
                self.control.as_raw_fd(),
                Frame::indeterminate(request, SUPERVISOR_EXECUTION_DOMAIN_PRESENT),
                &[],
            );
        }
        self.journal.record(
            self.generation,
            request.correlation,
            request.operation,
            JournalPhase::LiveEmpty,
            0,
        )?;
        if !reap_all_generation_children(request.deadline_mono_ns)? {
            self.contain_and_persist(
                request.correlation,
                TerminalDisposition::Quarantined,
                FAULT_SUPERVISOR,
                SUPERVISOR_DESCENDANT_SETTLEMENT,
            )?;
            self.terminal = true;
            return send_packet(
                self.control.as_raw_fd(),
                Frame::indeterminate(request, SUPERVISOR_DESCENDANT_SETTLEMENT),
                &[],
            );
        }
        self.journal.record(
            self.generation,
            request.correlation,
            request.operation,
            JournalPhase::Reaped,
            0,
        )?;
        // Closing the sole worker transport proves request/response terminal;
        // the same socket carries bounded worker diagnostics.
        let replacement = socketpair_seqpacket()?.0;
        let old = mem::replace(&mut self.worker_transport, replacement);
        drop(old);
        self.journal.record(
            self.generation,
            request.correlation,
            request.operation,
            JournalPhase::ChannelsTerminal,
            0,
        )?;
        persist_terminal(
            self.storage.as_raw_fd(),
            self.generation,
            request.correlation,
            TerminalDisposition::Retired,
            0,
            0,
        )?;
        self.journal.record(
            self.generation,
            request.correlation,
            request.operation,
            JournalPhase::Retired,
            RETIRED_PROOF,
        )?;
        let mut response = Frame::response(request, DISPOSITION_RETIRED);
        response.flags |= FLAG_TERMINAL;
        response.proof = RETIRED_PROOF;
        send_packet(self.control.as_raw_fd(), response, &[])?;
        self.terminal = true;
        Ok(())
    }

    fn contain_and_persist(
        &mut self,
        correlation: u64,
        disposition: TerminalDisposition,
        domain: u16,
        code: u32,
    ) -> io::Result<()> {
        self.journal.record(
            self.generation,
            correlation,
            OP_CANCEL,
            JournalPhase::Containing,
            code as u64,
        )?;
        self.domain.contain()?;
        let deadline = monotonic_now_ns()?.saturating_add(5_000_000_000);
        if !wait_domain_empty(&self.domain, deadline)? {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "generation remained populated while quarantining",
            ));
        }
        self.journal.record(
            self.generation,
            correlation,
            OP_CANCEL,
            JournalPhase::LiveEmpty,
            code as u64,
        )?;
        if !reap_all_generation_children(deadline)? {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "generation descendants remained unreaped while quarantining",
            ));
        }
        self.journal.record(
            self.generation,
            correlation,
            OP_CANCEL,
            JournalPhase::Reaped,
            code as u64,
        )?;
        persist_terminal(
            self.storage.as_raw_fd(),
            self.generation,
            correlation,
            disposition,
            domain,
            code,
        )?;
        let phase = match disposition {
            TerminalDisposition::Retired => JournalPhase::Retired,
            TerminalDisposition::Quarantined => JournalPhase::Quarantined,
            TerminalDisposition::Unrecoverable => JournalPhase::Unrecoverable,
        };
        self.journal
            .record(self.generation, correlation, OP_CANCEL, phase, code as u64)?;
        Ok(())
    }

    fn worker_exchange(&mut self, mut request: Frame, body: &[u8]) -> io::Result<Frame> {
        request.magic = WORKER_MAGIC;
        request.body_len = body.len() as u32;
        set_nonblocking(self.worker_transport.as_raw_fd())?;
        self.write_worker_frame(&request.encode(), request.deadline_mono_ns)?;
        self.write_worker_frame(body, request.deadline_mono_ns)?;
        let mut header = [0_u8; FRAME_SIZE];
        self.read_worker_frame(&mut header, request.deadline_mono_ns)?;
        let response = Frame::decode(&header, WORKER_MAGIC).map_err(protocol_io)?;
        if response.operation != request.operation
            || response.generation != request.generation
            || response.correlation != request.correlation
            || response.flags & FLAG_RESPONSE == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "worker response correspondence mismatch",
            ));
        }
        if response.body_len > 0 {
            let mut body = vec![0_u8; response.body_len as usize];
            self.read_worker_frame(&mut body, request.deadline_mono_ns)?;
            set_worker_body(body)?;
        } else {
            set_worker_body(Vec::new())?;
        }
        Ok(response)
    }

    fn write_worker_frame(&mut self, bytes: &[u8], deadline: u64) -> io::Result<()> {
        let mut offset = 0;
        while offset < bytes.len() {
            self.poll_worker(libc::POLLOUT, deadline)?;
            let written = unsafe {
                libc::write(
                    self.worker_transport.as_raw_fd(),
                    bytes[offset..].as_ptr().cast(),
                    bytes.len() - offset,
                )
            };
            if written > 0 {
                offset += written as usize;
                continue;
            }
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "worker transport stalled during frame",
                ));
            }
            let error = io::Error::last_os_error();
            if matches!(error.raw_os_error(), Some(libc::EINTR) | Some(libc::EAGAIN)) {
                continue;
            }
            return Err(error);
        }
        Ok(())
    }

    fn read_worker_frame(&mut self, bytes: &mut [u8], deadline: u64) -> io::Result<()> {
        let mut offset = 0;
        while offset < bytes.len() {
            self.poll_worker(libc::POLLIN, deadline)?;
            match read_worker_chunk(self.worker_transport.as_raw_fd(), &mut bytes[offset..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "partial worker frame",
                    ));
                }
                Ok(received) => {
                    offset += received;
                    continue;
                }
                Err(error)
                    if matches!(error.raw_os_error(), Some(libc::EINTR) | Some(libc::EAGAIN)) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn poll_worker(&mut self, worker_events: i16, deadline: u64) -> io::Result<()> {
        loop {
            let now = monotonic_now_ns()?;
            if now >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "selected worker exchange exceeded its deadline",
                ));
            }
            let timeout = deadline.saturating_sub(now).saturating_add(999_999) / 1_000_000;
            let mut pollfds = [
                libc::pollfd {
                    fd: if self.host_lost {
                        -1
                    } else {
                        self.host_pidfd.as_raw_fd()
                    },
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.broker_pidfd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.worker_pidfd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.control.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.worker_transport.as_raw_fd(),
                    events: worker_events,
                    revents: 0,
                },
            ];
            let result = unsafe {
                libc::poll(
                    pollfds.as_mut_ptr(),
                    pollfds.len() as libc::nfds_t,
                    timeout.min(i32::MAX as u64) as i32,
                )
            };
            if result < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(error);
            }
            if result == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "selected worker exchange exceeded its deadline",
                ));
            }
            // Owner loss and cancellation/control readiness win over a worker
            // byte becoming ready in the same poll cycle.
            match classify_exchange_event(&pollfds, worker_events) {
                ExchangeEvent::HostLost => {
                    self.host_lost = true;
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "host lost during selected worker exchange",
                    ));
                }
                ExchangeEvent::BrokerLost => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "broker lost during selected worker exchange",
                    ));
                }
                ExchangeEvent::WorkerLost => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "worker exited during selected exchange",
                    ));
                }
                ExchangeEvent::ControlSelected => {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "terminal control selected during worker exchange",
                    ));
                }
                ExchangeEvent::WorkerReady => return Ok(()),
                ExchangeEvent::WorkerTerminal => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "worker transport became terminal during frame",
                    ));
                }
                ExchangeEvent::None => continue,
            }
        }
    }
}

fn classify_exchange_event(pollfds: &[libc::pollfd; 5], worker_events: i16) -> ExchangeEvent {
    if ready(&pollfds[0]) {
        ExchangeEvent::HostLost
    } else if ready(&pollfds[1]) {
        ExchangeEvent::BrokerLost
    } else if ready(&pollfds[2]) {
        ExchangeEvent::WorkerLost
    } else if ready(&pollfds[3]) {
        ExchangeEvent::ControlSelected
    } else if pollfds[4].revents & worker_events != 0 {
        ExchangeEvent::WorkerReady
    } else if ready(&pollfds[4]) {
        ExchangeEvent::WorkerTerminal
    } else {
        ExchangeEvent::None
    }
}

fn read_worker_chunk(fd: RawFd, bytes: &mut [u8]) -> io::Result<usize> {
    let received = unsafe { libc::read(fd, bytes.as_mut_ptr().cast(), bytes.len()) };
    if received < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(received as usize)
    }
}

thread_local! { static WORKER_BODY: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) }; }
fn set_worker_body(body: Vec<u8>) -> io::Result<()> {
    WORKER_BODY.with(|slot| *slot.borrow_mut() = body);
    Ok(())
}
fn take_worker_body() -> io::Result<Vec<u8>> {
    Ok(WORKER_BODY.with(|slot| mem::take(&mut *slot.borrow_mut())))
}

#[cfg(target_os = "linux")]
fn spawn_worker_directly_in_domain(
    worker: &Path,
    storage: RawFd,
    cgroup: RawFd,
) -> io::Result<(OwnedFd, OwnedFd)> {
    let (supervisor_socket, worker_socket) = stream_socketpair()?;
    let worker_path = CString::new(worker.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let mut pidfd: libc::c_int = -1;
    let mut args = CloneArgs {
        flags: CLONE_PIDFD_FLAG | CLONE_INTO_CGROUP_FLAG,
        pidfd: (&mut pidfd as *mut libc::c_int) as u64,
        exit_signal: libc::SIGCHLD as u64,
        cgroup: cgroup as u64,
        ..Default::default()
    };
    let result = unsafe {
        libc::syscall(libc::SYS_clone3, &mut args, mem::size_of::<CloneArgs>()) as libc::pid_t
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if result == 0 {
        drop(supervisor_socket);
        if unsafe { libc::dup3(worker_socket.as_raw_fd(), INHERITED_CONTROL_FD, 0) } < 0 {
            unsafe { libc::_exit(126) }
        }
        if unsafe { libc::dup3(storage, STORAGE_FD, 0) } < 0 {
            unsafe { libc::_exit(126) }
        }
        unsafe {
            libc::fcntl(INHERITED_CONTROL_FD, libc::F_SETFD, 0);
            libc::fcntl(STORAGE_FD, libc::F_SETFD, 0);
        }
        unsafe {
            let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
            if null >= 0 {
                libc::dup2(null, 0);
                libc::dup2(null, 1);
                libc::dup2(null, 2);
                if null > 4 {
                    libc::close(null);
                }
            }
        }
        if unsafe { libc::fchdir(STORAGE_FD) } != 0 {
            unsafe { libc::_exit(126) }
        }
        if apply_leave_side_seal(STORAGE_FD, worker).is_err() {
            unsafe { libc::_exit(126) }
        }
        unsafe {
            libc::syscall(libc::SYS_close_range, 5_u32, u32::MAX, 0_u32);
            let argv = [worker_path.as_ptr(), std::ptr::null()];
            let env = CString::new("LIBPGLITE_EXTERNAL_WORKER=1").unwrap();
            let envp = [env.as_ptr(), std::ptr::null()];
            libc::execve(worker_path.as_ptr(), argv.as_ptr(), envp.as_ptr());
            libc::_exit(126);
        }
    }
    drop(worker_socket);
    if pidfd < 0 {
        return Err(io::Error::other("clone3 omitted worker pidfd"));
    }
    Ok((supervisor_socket, unsafe { OwnedFd::from_raw_fd(pidfd) }))
}

#[cfg(not(target_os = "linux"))]
fn spawn_worker_directly_in_domain(
    _worker: &Path,
    _storage: RawFd,
    _cgroup: RawFd,
) -> io::Result<(OwnedFd, OwnedFd)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "native generation containment is Linux-only",
    ))
}

fn stream_socketpair() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut pair = [-1; 2];
    cvt(unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
            0,
            pair.as_mut_ptr(),
        )
    })?;
    Ok(unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) })
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = cvt(unsafe { libc::fcntl(fd, libc::F_GETFL) })?;
    cvt(unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) })?;
    Ok(())
}

fn receive_exact_body(request: &Frame, rights: &[OwnedFd]) -> io::Result<Vec<u8>> {
    if request.body_len == 0 {
        if rights.is_empty() {
            return Ok(Vec::new());
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected request descriptor",
        ));
    }
    let [body] = rights else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing request body capability",
        ));
    };
    read_body(body.as_raw_fd(), request.body_len as usize).map_err(protocol_io)
}

fn preselection_response(request: Frame, domain: u16, code: u32) -> Frame {
    if request.operation == OP_CANCEL {
        // Cancellation has consumed no generation fact at this point.  The
        // affine client therefore keeps the bitwise-identical authority and
        // may retry with a fresh correlation.
        Frame::retaining(request, domain, code)
    } else {
        Frame::refused(request, domain, code)
    }
}

fn wait_domain_empty(domain: &DomainCustody, deadline: u64) -> io::Result<bool> {
    loop {
        if domain.live_empty()? {
            return Ok(true);
        }
        if monotonic_now_ns()? >= deadline {
            return Ok(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn reap_all_generation_children(deadline: u64) -> io::Result<bool> {
    loop {
        let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
        let result = unsafe {
            libc::waitid(
                libc::P_ALL,
                0,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG,
            )
        };
        if result == 0 {
            let info = unsafe { info.assume_init() };
            if unsafe { info.si_pid() } == 0 {
                return Ok(true);
            }
            continue;
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ECHILD) {
            return Ok(true);
        }
        if monotonic_now_ns()? >= deadline {
            return Ok(false);
        }
        if error.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(error);
    }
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
                "worker transport stalled",
            ));
        }
        offset += written as usize;
    }
    Ok(())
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
                "partial worker frame",
            ));
        }
        offset += read as usize;
    }
    Ok(())
}

fn ready(pollfd: &libc::pollfd) -> bool {
    pollfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0
}
fn protocol_io(fault: ProtocolFault) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, fault)
}

#[cfg(test)]
mod hostile_tests {
    use super::*;

    fn pollfds(revents: [i16; 5]) -> [libc::pollfd; 5] {
        revents.map(|revents| libc::pollfd {
            fd: -1,
            events: 0,
            revents,
        })
    }

    #[test]
    fn cancellation_refusal_before_selection_is_affine_retaining() {
        let cancel = Frame::request(OP_CANCEL, 7, 11, 13);
        let response = preselection_response(cancel, FAULT_SESSION, SESSION_CORRELATION_REPLAY);
        assert_eq!(response.disposition, DISPOSITION_RETAINING);
        assert_eq!(response.generation, cancel.generation);
        assert_eq!(response.correlation, cancel.correlation);
        assert_eq!(response.flags, FLAG_RESPONSE);
    }

    #[test]
    fn owner_loss_and_cancel_win_over_simultaneous_worker_readiness() {
        let all_ready = pollfds([
            libc::POLLIN,
            libc::POLLIN,
            libc::POLLIN,
            libc::POLLIN,
            libc::POLLIN,
        ]);
        assert_eq!(
            classify_exchange_event(&all_ready, libc::POLLIN),
            ExchangeEvent::HostLost
        );
        let broker_and_worker = pollfds([0, libc::POLLIN, 0, 0, libc::POLLIN]);
        assert_eq!(
            classify_exchange_event(&broker_and_worker, libc::POLLIN),
            ExchangeEvent::BrokerLost
        );
        let cancel_and_worker = pollfds([0, 0, 0, libc::POLLIN, libc::POLLIN]);
        assert_eq!(
            classify_exchange_event(&cancel_and_worker, libc::POLLIN),
            ExchangeEvent::ControlSelected
        );
    }

    #[test]
    fn partial_worker_frame_never_becomes_a_complete_frame() {
        let (reader, writer) = stream_socketpair().expect("worker transport");
        set_nonblocking(reader.as_raw_fd()).expect("nonblocking reader");
        let fragment = &Frame::request(OP_EXECUTE, 3, 9, u64::MAX).encode()[..17];
        assert_eq!(
            unsafe { libc::write(writer.as_raw_fd(), fragment.as_ptr().cast(), fragment.len()) },
            fragment.len() as isize
        );
        let mut header = [0_u8; FRAME_SIZE];
        let received = read_worker_chunk(reader.as_raw_fd(), &mut header).expect("fragment");
        assert_eq!(received, fragment.len());
        assert!(Frame::decode(&header[..received], WORKER_MAGIC).is_err());
        drop(writer);
        assert_eq!(
            read_worker_chunk(reader.as_raw_fd(), &mut header[received..]).unwrap(),
            0
        );
    }
}
