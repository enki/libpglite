//! Long-lived external broker: exact host binding, generation minting, static
//! takeover custody, and the sole normal settlement router.

#![allow(dead_code)]

use crate::broker_protocol::*;
use crate::bundle::RuntimeBundle;
use crate::generation_domain::*;
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

struct BrokerGeneration {
    generation: u64,
    supervisor_control: OwnedFd,
    supervisor_pidfd: OwnedFd,
    executor_pidfd: OwnedFd,
    takeover_transport: OwnedFd,
    storage: OwnedFd,
    domain: GenerationDomain,
    journal: Journal,
    last_correlation: u64,
    terminal_fault: Option<(u16, u32)>,
}

struct NativeSessionBroker {
    client: OwnedFd,
    host_pidfd: Option<OwnedFd>,
    next_generation: u64,
    generations: HashMap<u64, BrokerGeneration>,
}

pub fn run_from_inherited_control() -> io::Result<()> {
    set_subreaper()?;
    cvt(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) })?;
    let client = unsafe { OwnedFd::from_raw_fd(INHERITED_CONTROL_FD) };
    require_kernel_sender_identity(client.as_raw_fd())?;
    let ready = Frame::response(Frame::request(OP_ARM, 0, 0, 0), DISPOSITION_STARTED);
    send_packet(client.as_raw_fd(), ready, &[])?;
    NativeSessionBroker {
        client,
        host_pidfd: None,
        next_generation: 1,
        generations: HashMap::new(),
    }
    .run()
}

impl NativeSessionBroker {
    fn run(&mut self) -> io::Result<()> {
        loop {
            let mut pollfds = Vec::with_capacity(2 + self.generations.len());
            pollfds.push(libc::pollfd {
                fd: self.client.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            if let Some(host) = &self.host_pidfd {
                pollfds.push(libc::pollfd {
                    fd: host.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            let offset = pollfds.len();
            let generation_order: Vec<u64> = self.generations.keys().copied().collect();
            for generation in &generation_order {
                pollfds.push(libc::pollfd {
                    fd: self.generations[generation].supervisor_pidfd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            cvt(unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, -1) })?;
            // Host readiness always wins over queued commands.
            if self.host_pidfd.is_some() && ready(&pollfds[1]) {
                self.settle_all_after_host_loss();
                return Ok(());
            }
            for (index, generation) in generation_order.into_iter().enumerate() {
                if ready(&pollfds[offset + index]) {
                    self.take_over_dead_supervisor(generation);
                }
            }
            if ready(&pollfds[0]) {
                let packet = match recv_packet(self.client.as_raw_fd(), CONTROL_MAGIC) {
                    Ok(packet) => packet,
                    Err(_) => {
                        self.settle_all_after_host_loss();
                        return Ok(());
                    }
                };
                if let Some(host) = &self.host_pidfd {
                    if pidfd_ready(host.as_raw_fd())? {
                        self.settle_all_after_host_loss();
                        return Ok(());
                    }
                    let Some(sender) = packet.sender_pidfd.as_ref() else {
                        let refused =
                            Frame::refused(packet.frame, FAULT_ADMISSION, ADMISSION_HOST_BINDING);
                        send_packet(self.client.as_raw_fd(), refused, &[])?;
                        continue;
                    };
                    if !same_live_process(host.as_raw_fd(), sender.as_raw_fd())? {
                        let refused =
                            Frame::refused(packet.frame, FAULT_SESSION, SESSION_FOREIGN_HOST);
                        send_packet(self.client.as_raw_fd(), refused, &[])?;
                        continue;
                    }
                }
                self.handle_client(packet)?;
            }
        }
    }

    fn handle_client(&mut self, packet: ReceivedPacket) -> io::Result<()> {
        let request = packet.frame;
        if let Err(fault) = request.validate_request() {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, fault.domain, fault.code),
                &[],
            );
        }
        if monotonic_now_ns()? >= request.deadline_mono_ns {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, FAULT_SESSION, SESSION_DEADLINE_BEFORE_COMMIT),
                &[],
            );
        }
        if request.operation == OP_OPEN {
            return self.start_generation(request, packet.rights, packet.sender_pidfd);
        }
        let Some(generation) = self.generations.get_mut(&request.generation) else {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, FAULT_SESSION, SESSION_STALE_GENERATION),
                &[],
            );
        };
        if let Some((domain, code)) = generation.terminal_fault {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::indeterminate(
                    request,
                    if domain == FAULT_SUPERVISOR {
                        code
                    } else {
                        SUPERVISOR_CHANNEL_TERMINAL
                    },
                ),
                &[],
            );
        }
        if request.correlation == 0 || request.correlation <= generation.last_correlation {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, FAULT_SESSION, SESSION_CORRELATION_REPLAY),
                &[],
            );
        }
        let right_fds: Vec<_> = packet.rights.iter().map(AsRawFd::as_raw_fd).collect();
        send_packet(
            generation.supervisor_control.as_raw_fd(),
            request,
            &right_fds,
        )?;
        let response = recv_supervisor_with_host_priority(
            generation.supervisor_control.as_raw_fd(),
            self.host_pidfd.as_ref().expect("host bound").as_raw_fd(),
            generation.supervisor_pidfd.as_raw_fd(),
        );
        let response = match response {
            Ok(response) => response,
            Err(OwnerEvent::HostLost) => {
                self.settle_all_after_host_loss();
                return Ok(());
            }
            Err(OwnerEvent::SupervisorLost) => {
                self.take_over_dead_supervisor(request.generation);
                return send_packet(
                    self.client.as_raw_fd(),
                    Frame::indeterminate(request, SUPERVISOR_CHANNEL_TERMINAL),
                    &[],
                );
            }
            Err(OwnerEvent::Io(error)) => return Err(error),
        };
        let sender = response.sender_pidfd.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "supervisor response lacks sender capability",
            )
        })?;
        if !same_live_process(generation.supervisor_pidfd.as_raw_fd(), sender.as_raw_fd())? {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, FAULT_SESSION, SESSION_FOREIGN_HOST),
                &[],
            );
        }
        generation.last_correlation = request.correlation;
        let response_fds: Vec<_> = response.rights.iter().map(AsRawFd::as_raw_fd).collect();
        send_packet(self.client.as_raw_fd(), response.frame, &response_fds)?;
        if matches!(
            response.frame.disposition,
            DISPOSITION_RETIRED | DISPOSITION_INDETERMINATE
        ) {
            self.generations.remove(&request.generation);
        }
        Ok(())
    }

    fn start_generation(
        &mut self,
        request: Frame,
        mut rights: Vec<OwnedFd>,
        sender_pidfd: Option<OwnedFd>,
    ) -> io::Result<()> {
        if request.generation != 0
            || request.correlation == 0
            || request.body_len != 0
            || rights.len() != 1
        {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, FAULT_TRANSPORT, TRANSPORT_BAD_FLAGS),
                &[],
            );
        }
        let Some(sender_pidfd) = sender_pidfd else {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, FAULT_ADMISSION, ADMISSION_HOST_BINDING),
                &[],
            );
        };
        if self.host_pidfd.is_none() {
            self.host_pidfd = Some(duplicate(sender_pidfd.as_raw_fd())?);
        }
        let storage = rights.remove(0);
        if validate_directory_fd(storage.as_raw_fd()).is_err() {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, FAULT_ADMISSION, ADMISSION_DATA_DIR_NOT_DIR),
                &[],
            );
        }
        if let Some(orphaned) = unresolved_admitted_generation(storage.as_raw_fd())? {
            persist_terminal(
                storage.as_raw_fd(),
                orphaned,
                request.correlation,
                TerminalDisposition::Unrecoverable,
                FAULT_SUPERVISOR,
                SUPERVISOR_OWNER_LOST,
            )?;
            let mut response = Frame::indeterminate(request, SUPERVISOR_OWNER_LOST);
            response.generation = orphaned;
            return send_packet(self.client.as_raw_fd(), response, &[]);
        }
        let generation = match self.allocate_generation(storage.as_raw_fd()) {
            Ok(generation) => generation,
            Err(_) => {
                return send_packet(
                    self.client.as_raw_fd(),
                    Frame::refused(request, FAULT_ADMISSION, ADMISSION_RESOURCE),
                    &[],
                );
            }
        };
        let domain = match GenerationDomain::provision(generation) {
            Ok(domain) => domain,
            Err(_) => {
                return send_packet(
                    self.client.as_raw_fd(),
                    Frame::refused(request, FAULT_ADMISSION, ADMISSION_CONTAINMENT_UNAVAILABLE),
                    &[],
                );
            }
        };
        let mut journal = Journal::create()?;
        journal.record(
            generation,
            request.correlation,
            OP_OPEN,
            JournalPhase::Admitting,
            0,
        )?;
        persist_admitted(storage.as_raw_fd(), generation)?;
        let seal = PreparedAdmissionSeal::mint(sender_pidfd, storage, generation)?;
        let admitting = seal.select(domain, journal);
        match self.arm_external_generation(request, admitting) {
            Ok(mut owned) => {
                let mut response = Frame::response(request, DISPOSITION_STARTED);
                response.generation = generation;
                owned.last_correlation = request.correlation;
                self.generations.insert(generation, owned);
                send_packet(self.client.as_raw_fd(), response, &[])
            }
            Err(_) => send_packet(
                self.client.as_raw_fd(),
                Frame::indeterminate(request, SUPERVISOR_CHANNEL_TERMINAL),
                &[],
            ),
        }
    }

    fn arm_external_generation(
        &self,
        request: Frame,
        admitting: AdmittingGeneration,
    ) -> io::Result<BrokerGeneration> {
        let supervisor = RuntimeBundle::resolve()?.supervisor()?;
        let (broker_control, supervisor_control) = socketpair_seqpacket()?;
        require_kernel_sender_identity(broker_control.as_raw_fd())?;
        let supervisor_pidfd = fork_exec_with_control(&supervisor, supervisor_control.as_raw_fd())?;
        drop(supervisor_control);
        let ready_packet =
            recv_packet(broker_control.as_raw_fd(), CONTROL_MAGIC).map_err(protocol_io)?;
        if ready_packet.frame.operation != OP_ARM
            || ready_packet.frame.disposition != DISPOSITION_STARTED
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "generation supervisor handshake failed",
            ));
        }
        let custody = admitting.domain.duplicated_custody()?;
        let host_for_supervisor = duplicate(admitting.host_pidfd.as_raw_fd())?;
        let storage_for_supervisor = duplicate(admitting.storage_lease.as_raw_fd())?;
        let journal_for_supervisor = admitting.journal.duplicate()?;
        let mut arm = Frame::request(
            OP_ARM,
            admitting.generation,
            request.correlation,
            request.deadline_mono_ns,
        );
        arm.generation = admitting.generation;
        send_packet(
            broker_control.as_raw_fd(),
            arm,
            &[
                host_for_supervisor.as_raw_fd(),
                storage_for_supervisor.as_raw_fd(),
                custody.directory.as_raw_fd(),
                custody.kill.as_raw_fd(),
                custody.events.as_raw_fd(),
                custody.procs.as_raw_fd(),
                journal_for_supervisor.as_raw_fd(),
            ],
        )?;
        let armed = recv_packet(broker_control.as_raw_fd(), CONTROL_MAGIC).map_err(protocol_io)?;
        let sender = armed.sender_pidfd.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "supervisor arm lacks identity")
        })?;
        if !same_live_process(supervisor_pidfd.as_raw_fd(), sender.as_raw_fd())?
            || armed.frame.disposition != DISPOSITION_STARTED
            || armed.rights.len() != 2
        {
            let _ = admitting.domain.contain();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "supervisor did not establish dual custody",
            ));
        }
        let mut returned = armed.rights;
        let executor_pidfd = returned.remove(0);
        let takeover_transport = returned.remove(0);
        Ok(BrokerGeneration {
            generation: admitting.generation,
            supervisor_control: broker_control,
            supervisor_pidfd,
            executor_pidfd,
            takeover_transport,
            storage: admitting.storage_lease,
            domain: admitting.domain,
            journal: admitting.journal,
            last_correlation: request.correlation,
            terminal_fault: None,
        })
    }

    fn allocate_generation(&mut self, storage: i32) -> io::Result<u64> {
        let generation = next_storage_generation(storage, self.next_generation)?;
        self.next_generation = self
            .next_generation
            .checked_add(1)
            .filter(|next| *next != 0)
            .ok_or_else(|| io::Error::other("generation space exhausted"))?;
        self.next_generation = self.next_generation.max(generation.saturating_add(1));
        Ok(generation)
    }

    fn take_over_dead_supervisor(&mut self, generation: u64) {
        let Some(owned) = self.generations.get_mut(&generation) else {
            return;
        };
        if owned.terminal_fault.is_some() {
            return;
        }
        let correlation = owned.last_correlation;
        let _ = owned.journal.record(
            generation,
            correlation,
            OP_CANCEL,
            JournalPhase::Containing,
            SUPERVISOR_OWNER_LOST as u64,
        );
        let _ = owned.domain.contain();
        let deadline = monotonic_now_ns()
            .unwrap_or(0)
            .saturating_add(5_000_000_000);
        let _ = owned.domain.wait_live_empty(deadline);
        let _ = reap_adopted_children(&owned.domain, owned.supervisor_pidfd.as_raw_fd(), deadline);
        let _ = persist_terminal(
            owned.storage.as_raw_fd(),
            generation,
            correlation,
            TerminalDisposition::Quarantined,
            FAULT_SUPERVISOR,
            SUPERVISOR_CHANNEL_TERMINAL,
        );
        let _ = owned.journal.record(
            generation,
            correlation,
            OP_CANCEL,
            JournalPhase::Quarantined,
            SUPERVISOR_CHANNEL_TERMINAL as u64,
        );
        owned.terminal_fault = Some((FAULT_SUPERVISOR, SUPERVISOR_CHANNEL_TERMINAL));
    }

    fn settle_all_after_host_loss(&mut self) {
        let generations: Vec<u64> = self.generations.keys().copied().collect();
        for generation in generations {
            let outcome = (|| -> Option<ReceivedPacket> {
                let owned = self.generations.get_mut(&generation)?;
                let correlation = owned
                    .last_correlation
                    .checked_add(1)
                    .filter(|correlation| *correlation != 0)?;
                let deadline = monotonic_now_ns()
                    .unwrap_or(0)
                    .saturating_add(5_000_000_000);
                let request = Frame::request(OP_SHUTDOWN, generation, correlation, deadline);
                if send_packet(owned.supervisor_control.as_raw_fd(), request, &[]).is_err() {
                    None
                } else {
                    let mut pollfds = [
                        libc::pollfd {
                            fd: owned.supervisor_pidfd.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: owned.supervisor_control.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    if unsafe { libc::poll(pollfds.as_mut_ptr(), 2, 5000) } > 0
                        && !ready(&pollfds[0])
                        && ready(&pollfds[1])
                    {
                        recv_packet(owned.supervisor_control.as_raw_fd(), CONTROL_MAGIC)
                            .ok()
                            .filter(|packet| {
                                packet.frame.disposition == DISPOSITION_INDETERMINATE
                                    && packet.frame.flags & FLAG_TERMINAL != 0
                            })
                    } else {
                        None
                    }
                }
            })();
            if outcome.is_none() {
                self.take_over_dead_supervisor(generation);
            }
        }
        self.generations.clear();
    }
}

enum OwnerEvent {
    HostLost,
    SupervisorLost,
    Io(io::Error),
}

fn recv_supervisor_with_host_priority(
    control: i32,
    host: i32,
    supervisor: i32,
) -> Result<ReceivedPacket, OwnerEvent> {
    loop {
        let mut pollfds = [
            libc::pollfd {
                fd: host,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: supervisor,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: control,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        if unsafe { libc::poll(pollfds.as_mut_ptr(), 3, -1) } < 0 {
            return Err(OwnerEvent::Io(io::Error::last_os_error()));
        }
        if ready(&pollfds[0]) {
            return Err(OwnerEvent::HostLost);
        }
        if ready(&pollfds[1]) {
            return Err(OwnerEvent::SupervisorLost);
        }
        if ready(&pollfds[2]) {
            return recv_packet(control, CONTROL_MAGIC)
                .map_err(|fault| OwnerEvent::Io(protocol_io(fault)));
        }
    }
}

fn reap_adopted_children(
    domain: &GenerationDomain,
    supervisor_pidfd: i32,
    deadline: u64,
) -> io::Result<()> {
    loop {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let result = unsafe {
            libc::waitid(
                libc::P_PIDFD,
                supervisor_pidfd as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG,
            )
        };
        if result == 0 && unsafe { info.assume_init().si_pid() } != 0 {
            break;
        }
        if result < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
            break;
        }
        if monotonic_now_ns()? >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "generation supervisor remained unreaped",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    loop {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let result = unsafe {
            libc::waitid(
                libc::P_ALL,
                0,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == 0 {
            let process = unsafe { info.assume_init().si_pid() };
            if process != 0 {
                if !domain.owns_waitable_process(process)? {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "waitable child belongs to a different retained generation",
                    ));
                }
                let mut settled = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
                if unsafe {
                    libc::waitid(
                        libc::P_PID,
                        process as libc::id_t,
                        settled.as_mut_ptr(),
                        libc::WEXITED,
                    )
                } != 0
                {
                    return Err(io::Error::last_os_error());
                }
                continue;
            }
            if monotonic_now_ns()? >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "generation descendants remained unreaped",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            continue;
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ECHILD) {
            return Ok(());
        }
        if error.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(error);
    }
}

fn ready(pollfd: &libc::pollfd) -> bool {
    pollfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0
}
fn protocol_io(fault: ProtocolFault) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, fault)
}
