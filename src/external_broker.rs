//! Long-lived external broker: exact host binding, generation minting, static
//! takeover custody, and the sole normal settlement router.

#![allow(dead_code)]

use crate::broker_protocol::*;
use crate::bundle::RuntimeBundle;
use crate::generation_domain::*;
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// The broker owns this closed lifecycle.  Every variant retains the same
/// generation/domain/storage/journal authority; the state only records which
/// finite transition may lawfully run next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrokerGenerationState {
    Arming,
    Active,
    TerminalSelected(TerminalReason),
    QuarantinePending {
        reason: TerminalReason,
        phase: QuarantinePhase,
        fault: ProtocolFault,
    },
    Quarantined(ProtocolFault),
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalReason {
    Cancel,
    Retire,
    HostLost,
    SupervisorLost,
    Shutdown,
    ArmFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum QuarantinePhase {
    Selected,
    Containing,
    LiveEmpty,
    Reaped,
    Durable,
}

struct SupervisorCustody {
    control: OwnedFd,
    pidfd: OwnedFd,
    executor_pidfd: Option<OwnedFd>,
    takeover_transport: Option<OwnedFd>,
}

struct BrokerGeneration {
    generation: u64,
    supervisor: Option<SupervisorCustody>,
    storage: OwnedFd,
    domain: GenerationDomain,
    journal: Journal,
    last_correlation: u64,
    state: BrokerGenerationState,
}

struct NativeSessionBroker {
    client: OwnedFd,
    host_pidfd: Option<OwnedFd>,
    next_generation: u64,
    generations: HashMap<u64, BrokerGeneration>,
    host_lost: bool,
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
        host_lost: false,
    }
    .run()
}

impl NativeSessionBroker {
    fn run(&mut self) -> io::Result<()> {
        loop {
            if self.host_lost
                && self.generations.values().all(|generation| {
                    matches!(
                        generation.state,
                        BrokerGenerationState::Quarantined(_) | BrokerGenerationState::Retired
                    )
                })
            {
                return Ok(());
            }
            let mut pollfds = Vec::with_capacity(2 + self.generations.len());
            pollfds.push(libc::pollfd {
                fd: if self.host_lost {
                    -1
                } else {
                    self.client.as_raw_fd()
                },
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
            let generation_order: Vec<u64> = self
                .generations
                .iter()
                .filter_map(|(generation, owned)| owned.supervisor.as_ref().map(|_| *generation))
                .collect();
            for generation in &generation_order {
                pollfds.push(libc::pollfd {
                    fd: self.generations[generation]
                        .supervisor
                        .as_ref()
                        .expect("generation order only contains armed supervisors")
                        .pidfd
                        .as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            let timeout =
                if self.generations.values().any(|owned| {
                    matches!(owned.state, BrokerGenerationState::QuarantinePending { .. })
                }) {
                    20
                } else {
                    -1
                };
            cvt(unsafe {
                libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, timeout)
            })?;
            // Host readiness always wins over queued commands.
            if self.host_pidfd.is_some() && ready(&pollfds[1]) {
                self.host_lost = true;
                self.host_pidfd = None;
                self.settle_all_after_host_loss();
                continue;
            }
            for (index, generation) in generation_order.into_iter().enumerate() {
                if ready(&pollfds[offset + index]) {
                    self.retain_takeover_result(generation);
                }
            }
            let pending: Vec<u64> = self
                .generations
                .iter()
                .filter_map(|(generation, owned)| {
                    matches!(owned.state, BrokerGenerationState::QuarantinePending { .. })
                        .then_some(*generation)
                })
                .collect();
            for generation in pending {
                self.retain_takeover_result(generation);
            }
            if !self.host_lost && ready(&pollfds[0]) {
                let packet = match recv_packet(self.client.as_raw_fd(), CONTROL_MAGIC) {
                    Ok(packet) => packet,
                    Err(_) => {
                        self.host_lost = true;
                        self.host_pidfd = None;
                        self.settle_all_after_host_loss();
                        continue;
                    }
                };
                if let Some(host) = &self.host_pidfd {
                    if pidfd_ready(host.as_raw_fd())? {
                        self.host_lost = true;
                        self.host_pidfd = None;
                        self.settle_all_after_host_loss();
                        continue;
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
        if let Some(fault) = generation.terminal_fault() {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::indeterminate(
                    request,
                    if fault.domain == FAULT_SUPERVISOR {
                        fault.code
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
        let supervisor = generation.supervisor.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "active generation lacks armed supervisor custody",
            )
        })?;
        send_packet(supervisor.control.as_raw_fd(), request, &right_fds)?;
        generation.last_correlation = request.correlation;
        generation.state = match request.operation {
            OP_CANCEL => BrokerGenerationState::TerminalSelected(TerminalReason::Cancel),
            OP_RETIRE => BrokerGenerationState::TerminalSelected(TerminalReason::Retire),
            OP_SHUTDOWN => BrokerGenerationState::TerminalSelected(TerminalReason::Shutdown),
            _ => generation.state,
        };
        let response = recv_supervisor_with_host_priority(
            supervisor.control.as_raw_fd(),
            self.host_pidfd.as_ref().expect("host bound").as_raw_fd(),
            supervisor.pidfd.as_raw_fd(),
        );
        let response = match response {
            Ok(response) => response,
            Err(OwnerEvent::HostLost) => {
                self.host_lost = true;
                self.host_pidfd = None;
                self.settle_all_after_host_loss();
                return Ok(());
            }
            Err(OwnerEvent::SupervisorLost) => {
                self.retain_takeover_result(request.generation);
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
        if !same_live_process(supervisor.pidfd.as_raw_fd(), sender.as_raw_fd())? {
            return send_packet(
                self.client.as_raw_fd(),
                Frame::refused(request, FAULT_SESSION, SESSION_FOREIGN_HOST),
                &[],
            );
        }
        generation.last_correlation = request.correlation;
        let response_fds: Vec<_> = response.rights.iter().map(AsRawFd::as_raw_fd).collect();
        send_packet(self.client.as_raw_fd(), response.frame, &response_fds)?;
        if releases_generation_custody(response.frame.disposition) {
            generation.state = BrokerGenerationState::Retired;
            self.generations.remove(&request.generation);
        } else if response.frame.disposition == DISPOSITION_INDETERMINATE {
            generation.state = BrokerGenerationState::Quarantined(ProtocolFault::new(
                response.frame.fault_domain,
                response.frame.fault_code,
            ));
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
        let seal = PreparedAdmissionSeal::mint(sender_pidfd, storage, generation)?;
        let admitting = seal.select(domain, journal);
        let staged = self.arm_external_generation(request, &admitting);
        match staged {
            Ok(supervisor) => {
                let mut owned = BrokerGeneration::from_admitting(
                    admitting,
                    Some(supervisor),
                    BrokerGenerationState::Arming,
                    request.correlation,
                );
                // This is the sole ACTIVE publication commit.  Supervisor,
                // worker, domain, storage, journal, and takeover transport are
                // all already armed, and `owned` retains every fact if fsync
                // fails after the xattr write.
                if persist_admitted(owned.storage.as_raw_fd(), generation).is_err() {
                    owned.begin_quarantine(
                        TerminalReason::ArmFailed,
                        ProtocolFault::new(FAULT_ADMISSION, ADMISSION_RESOURCE),
                    );
                    self.generations.insert(generation, owned);
                    self.retain_takeover_result(generation);
                    let mut response = Frame::indeterminate(request, SUPERVISOR_CHANNEL_TERMINAL);
                    response.generation = generation;
                    return send_packet(self.client.as_raw_fd(), response, &[]);
                }
                owned.state = BrokerGenerationState::Active;
                let mut response = Frame::response(request, DISPOSITION_STARTED);
                response.generation = generation;
                owned.last_correlation = request.correlation;
                self.generations.insert(generation, owned);
                send_packet(self.client.as_raw_fd(), response, &[])
            }
            Err(failure) => {
                let mut owned = BrokerGeneration::from_admitting(
                    admitting,
                    failure.supervisor,
                    BrokerGenerationState::Arming,
                    request.correlation,
                );
                owned.begin_quarantine(
                    TerminalReason::ArmFailed,
                    ProtocolFault::new(FAULT_SUPERVISOR, SUPERVISOR_CHANNEL_TERMINAL),
                );
                self.generations.insert(generation, owned);
                self.retain_takeover_result(generation);
                let mut response = Frame::indeterminate(request, SUPERVISOR_CHANNEL_TERMINAL);
                response.generation = generation;
                send_packet(self.client.as_raw_fd(), response, &[])
            }
        }
    }

    fn arm_external_generation(
        &self,
        request: Frame,
        admitting: &AdmittingGeneration,
    ) -> Result<SupervisorCustody, ArmFailure> {
        let supervisor = RuntimeBundle::resolve()
            .and_then(|bundle| bundle.supervisor())
            .map_err(ArmFailure::before_spawn)?;
        let (broker_control, supervisor_control) = socketpair_seqpacket()?;
        require_kernel_sender_identity(broker_control.as_raw_fd())?;
        let supervisor_pidfd = fork_exec_with_control(&supervisor, supervisor_control.as_raw_fd())?;
        drop(supervisor_control);
        let mut staged = SupervisorCustody {
            control: broker_control,
            pidfd: supervisor_pidfd,
            executor_pidfd: None,
            takeover_transport: None,
        };
        let ready_packet = match recv_arm_packet(
            staged.control.as_raw_fd(),
            admitting.host_pidfd.as_raw_fd(),
            staged.pidfd.as_raw_fd(),
            request.deadline_mono_ns,
        ) {
            Ok(packet) => packet,
            Err(error) => return Err(ArmFailure::after_spawn(error, staged)),
        };
        if ready_packet.frame.operation != OP_ARM
            || ready_packet.frame.disposition != DISPOSITION_STARTED
        {
            return Err(ArmFailure::after_spawn(
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "generation supervisor handshake failed",
                ),
                staged,
            ));
        }
        let custody = match admitting.domain.duplicated_custody() {
            Ok(custody) => custody,
            Err(error) => return Err(ArmFailure::after_spawn(error, staged)),
        };
        let host_for_supervisor = match duplicate(admitting.host_pidfd.as_raw_fd()) {
            Ok(host) => host,
            Err(error) => return Err(ArmFailure::after_spawn(error, staged)),
        };
        let storage_for_supervisor = match duplicate(admitting.storage_lease.as_raw_fd()) {
            Ok(storage) => storage,
            Err(error) => return Err(ArmFailure::after_spawn(error, staged)),
        };
        let journal_for_supervisor = match admitting.journal.duplicate() {
            Ok(journal) => journal,
            Err(error) => return Err(ArmFailure::after_spawn(error, staged)),
        };
        let mut arm = Frame::request(
            OP_ARM,
            admitting.generation,
            request.correlation,
            request.deadline_mono_ns,
        );
        arm.generation = admitting.generation;
        if let Err(error) = send_packet(
            staged.control.as_raw_fd(),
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
        ) {
            return Err(ArmFailure::after_spawn(error, staged));
        }
        let armed = match recv_arm_packet(
            staged.control.as_raw_fd(),
            admitting.host_pidfd.as_raw_fd(),
            staged.pidfd.as_raw_fd(),
            request.deadline_mono_ns,
        ) {
            Ok(packet) => packet,
            Err(error) => return Err(ArmFailure::after_spawn(error, staged)),
        };
        let sender = match armed.sender_pidfd.as_ref() {
            Some(sender) => sender,
            None => {
                return Err(ArmFailure::after_spawn(
                    io::Error::new(io::ErrorKind::InvalidData, "supervisor arm lacks identity"),
                    staged,
                ));
            }
        };
        let exact_supervisor = match same_live_process(staged.pidfd.as_raw_fd(), sender.as_raw_fd())
        {
            Ok(exact) => exact,
            Err(error) => return Err(ArmFailure::after_spawn(error, staged)),
        };
        if !exact_supervisor
            || armed.frame.disposition != DISPOSITION_STARTED
            || armed.rights.len() != 2
        {
            return Err(ArmFailure::after_spawn(
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "supervisor did not establish dual custody",
                ),
                staged,
            ));
        }
        let mut returned = armed.rights;
        staged.executor_pidfd = Some(returned.remove(0));
        staged.takeover_transport = Some(returned.remove(0));
        Ok(staged)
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

    fn retain_takeover_result(&mut self, generation: u64) {
        // Failure is represented by the retained QuarantinePending state and
        // retried by the owner loop.  No error path releases the generation.
        if let Err(error) = self.advance_quarantine(generation) {
            let raw = error.raw_os_error().unwrap_or(libc::EIO) as u32;
            if let Some(owned) = self.generations.get_mut(&generation)
                && !matches!(owned.state, BrokerGenerationState::QuarantinePending { .. })
            {
                owned.begin_quarantine(
                    TerminalReason::SupervisorLost,
                    ProtocolFault::new(FAULT_INTERNAL, raw),
                );
            }
        }
    }

    fn advance_quarantine(&mut self, generation: u64) -> io::Result<()> {
        let (reason, fault, phase, correlation) = {
            let Some(owned) = self.generations.get_mut(&generation) else {
                return Ok(());
            };
            match owned.state {
                BrokerGenerationState::Quarantined(_) | BrokerGenerationState::Retired => {
                    return Ok(());
                }
                BrokerGenerationState::QuarantinePending {
                    reason,
                    phase,
                    fault,
                } => (reason, fault, phase, owned.last_correlation),
                _ => {
                    let fault = ProtocolFault::new(FAULT_SUPERVISOR, SUPERVISOR_CHANNEL_TERMINAL);
                    owned.begin_quarantine(TerminalReason::SupervisorLost, fault);
                    (
                        TerminalReason::SupervisorLost,
                        fault,
                        QuarantinePhase::Selected,
                        owned.last_correlation,
                    )
                }
            }
        };

        if phase < QuarantinePhase::Containing {
            let owned = self
                .generations
                .get_mut(&generation)
                .expect("retained generation");
            owned.journal.record(
                generation,
                correlation,
                OP_CANCEL,
                JournalPhase::Containing,
                fault.code as u64,
            )?;
            if reason == TerminalReason::ArmFailed
                && let Some(supervisor) = &owned.supervisor
            {
                signal_pidfd(supervisor.pidfd.as_raw_fd(), libc::SIGKILL)?;
            }
            owned.domain.contain()?;
            owned.state = BrokerGenerationState::QuarantinePending {
                reason,
                phase: QuarantinePhase::Containing,
                fault,
            };
        }

        let deadline = monotonic_now_ns()?.saturating_add(5_000_000_000);
        let phase = self.generations[&generation].quarantine_phase();
        if phase < QuarantinePhase::LiveEmpty {
            let owned = self
                .generations
                .get_mut(&generation)
                .expect("retained generation");
            if !owned.domain.wait_live_empty(deadline)? {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "generation domain remained populated during broker containment",
                ));
            }
            owned.state = BrokerGenerationState::QuarantinePending {
                reason,
                phase: QuarantinePhase::LiveEmpty,
                fault,
            };
        }

        let phase = self.generations[&generation].quarantine_phase();
        if phase < QuarantinePhase::Reaped {
            self.reap_routed_generation(generation, deadline)?;
            let owned = self
                .generations
                .get_mut(&generation)
                .expect("retained generation");
            owned.journal.record(
                generation,
                correlation,
                OP_CANCEL,
                JournalPhase::Reaped,
                fault.code as u64,
            )?;
            owned.state = BrokerGenerationState::QuarantinePending {
                reason,
                phase: QuarantinePhase::Reaped,
                fault,
            };
        }

        let phase = self.generations[&generation].quarantine_phase();
        if phase < QuarantinePhase::Durable {
            let owned = self
                .generations
                .get_mut(&generation)
                .expect("retained generation");
            let persisted = persist_terminal(
                owned.storage.as_raw_fd(),
                generation,
                correlation,
                TerminalDisposition::Quarantined,
                fault.domain,
                fault.code,
            );
            mark_quarantine_durable(&mut owned.state, reason, fault, persisted)?;
        }

        let owned = self
            .generations
            .get_mut(&generation)
            .expect("retained generation");
        owned.journal.record(
            generation,
            correlation,
            OP_CANCEL,
            JournalPhase::Quarantined,
            fault.code as u64,
        )?;
        owned.state = BrokerGenerationState::Quarantined(fault);
        Ok(())
    }

    fn settle_all_after_host_loss(&mut self) {
        let generations: Vec<u64> = self.generations.keys().copied().collect();
        for generation in generations {
            let outcome = (|| -> io::Result<bool> {
                let owned = self
                    .generations
                    .get_mut(&generation)
                    .ok_or_else(|| io::Error::other("retained generation disappeared"))?;
                if matches!(
                    owned.state,
                    BrokerGenerationState::Quarantined(_) | BrokerGenerationState::Retired
                ) {
                    return Ok(true);
                }
                owned.state = BrokerGenerationState::TerminalSelected(TerminalReason::HostLost);
                let correlation = owned
                    .last_correlation
                    .checked_add(1)
                    .filter(|correlation| *correlation != 0)
                    .ok_or_else(|| io::Error::other("host-loss correlation exhausted"))?;
                let deadline = monotonic_now_ns()?.saturating_add(5_000_000_000);
                let request = Frame::request(OP_SHUTDOWN, generation, correlation, deadline);
                let Some(supervisor) = owned.supervisor.as_ref() else {
                    return Ok(false);
                };
                if send_packet(supervisor.control.as_raw_fd(), request, &[]).is_err() {
                    return Ok(false);
                }
                let mut pollfds = [
                    libc::pollfd {
                        fd: supervisor.pidfd.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: supervisor.control.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                let polled = unsafe { libc::poll(pollfds.as_mut_ptr(), 2, 5000) };
                if polled < 0 {
                    return Err(io::Error::last_os_error());
                }
                if polled == 0 || ready(&pollfds[0]) || !ready(&pollfds[1]) {
                    return Ok(false);
                }
                let packet = match recv_packet(supervisor.control.as_raw_fd(), CONTROL_MAGIC) {
                    Ok(packet) => packet,
                    Err(_) => return Ok(false),
                };
                let Some(sender) = packet.sender_pidfd.as_ref() else {
                    return Ok(false);
                };
                if !same_live_process(supervisor.pidfd.as_raw_fd(), sender.as_raw_fd())? {
                    return Ok(false);
                }
                Ok(packet.frame.operation == OP_SHUTDOWN
                    && packet.frame.generation == generation
                    && packet.frame.correlation == correlation
                    && packet.frame.disposition == DISPOSITION_INDETERMINATE
                    && packet.frame.flags & FLAG_TERMINAL != 0)
            })();
            if matches!(outcome, Ok(true)) {
                if let Some(owned) = self.generations.get_mut(&generation) {
                    owned.state = BrokerGenerationState::Quarantined(ProtocolFault::new(
                        FAULT_SUPERVISOR,
                        SUPERVISOR_CHANNEL_TERMINAL,
                    ));
                }
            } else {
                if let Some(owned) = self.generations.get_mut(&generation) {
                    let fault = match outcome {
                        Err(error) => ProtocolFault::new(
                            FAULT_INTERNAL,
                            error.raw_os_error().unwrap_or(libc::EIO) as u32,
                        ),
                        Ok(false) => {
                            ProtocolFault::new(FAULT_SUPERVISOR, SUPERVISOR_CHANNEL_TERMINAL)
                        }
                        Ok(true) => unreachable!("durable outcome handled above"),
                    };
                    owned.begin_quarantine(TerminalReason::HostLost, fault);
                }
                self.retain_takeover_result(generation);
            }
        }
    }

    fn reap_routed_generation(&mut self, generation: u64, deadline: u64) -> io::Result<()> {
        if let Some(supervisor) = self.generations[&generation].supervisor.as_ref() {
            reap_exact_child(supervisor.pidfd.as_raw_fd(), deadline)?;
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
                if process == 0 {
                    return Ok(());
                }
                let mut candidates = Vec::with_capacity(self.generations.len());
                for (candidate, owned) in &self.generations {
                    let supervisor_match = match &owned.supervisor {
                        Some(supervisor) => {
                            waitable_pid(supervisor.pidfd.as_raw_fd())? == Some(process)
                        }
                        None => false,
                    };
                    let domain_match = owned.domain.owns_waitable_process(process)?;
                    candidates.push((*candidate, Ok(supervisor_match || domain_match)));
                }
                let owner = select_waitable_owner(candidates)?.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "waitable child has no retained generation owner",
                    )
                })?;
                let mut settled = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
                cvt(unsafe {
                    libc::waitid(
                        libc::P_PID,
                        process as libc::id_t,
                        settled.as_mut_ptr(),
                        libc::WEXITED,
                    )
                })?;
                let routed = self
                    .generations
                    .get_mut(&owner)
                    .expect("classified owner retained");
                routed.journal.record(
                    owner,
                    routed.last_correlation,
                    OP_CANCEL,
                    JournalPhase::Reaped,
                    process as u64,
                )?;
                continue;
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ECHILD) {
                return Ok(());
            }
            if error.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            if monotonic_now_ns()? >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "adopted generation children remained unreaped",
                ));
            }
            return Err(error);
        }
    }
}

impl BrokerGeneration {
    fn from_admitting(
        admitting: AdmittingGeneration,
        supervisor: Option<SupervisorCustody>,
        state: BrokerGenerationState,
        last_correlation: u64,
    ) -> Self {
        Self {
            generation: admitting.generation,
            supervisor,
            storage: admitting.storage_lease,
            domain: admitting.domain,
            journal: admitting.journal,
            last_correlation,
            state,
        }
    }

    fn begin_quarantine(&mut self, reason: TerminalReason, fault: ProtocolFault) {
        self.state = BrokerGenerationState::TerminalSelected(reason);
        self.state = BrokerGenerationState::QuarantinePending {
            reason,
            phase: QuarantinePhase::Selected,
            fault,
        };
    }

    fn quarantine_phase(&self) -> QuarantinePhase {
        match self.state {
            BrokerGenerationState::QuarantinePending { phase, .. } => phase,
            BrokerGenerationState::Quarantined(_) => QuarantinePhase::Durable,
            _ => QuarantinePhase::Selected,
        }
    }

    fn terminal_fault(&self) -> Option<ProtocolFault> {
        match self.state {
            BrokerGenerationState::QuarantinePending { fault, .. }
            | BrokerGenerationState::Quarantined(fault) => Some(fault),
            _ => None,
        }
    }
}

struct ArmFailure {
    #[allow(dead_code)]
    error: io::Error,
    supervisor: Option<SupervisorCustody>,
}

impl ArmFailure {
    fn before_spawn(error: io::Error) -> Self {
        Self {
            error,
            supervisor: None,
        }
    }

    fn after_spawn(error: io::Error, supervisor: SupervisorCustody) -> Self {
        Self {
            error,
            supervisor: Some(supervisor),
        }
    }
}

impl From<io::Error> for ArmFailure {
    fn from(error: io::Error) -> Self {
        Self::before_spawn(error)
    }
}

enum OwnerEvent {
    HostLost,
    SupervisorLost,
    Io(io::Error),
}

fn recv_arm_packet(
    control: RawFd,
    host: RawFd,
    supervisor: RawFd,
    deadline: u64,
) -> io::Result<ReceivedPacket> {
    loop {
        let now = monotonic_now_ns()?;
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "generation arming deadline elapsed",
            ));
        }
        let remaining_ms = deadline.saturating_sub(now).saturating_add(999_999) / 1_000_000;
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
        let result = unsafe {
            libc::poll(
                pollfds.as_mut_ptr(),
                pollfds.len() as libc::nfds_t,
                remaining_ms.min(i32::MAX as u64) as i32,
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
                "generation arming deadline elapsed",
            ));
        }
        if ready(&pollfds[0]) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "host lost while arming generation",
            ));
        }
        if ready(&pollfds[1]) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "supervisor lost while arming generation",
            ));
        }
        if ready(&pollfds[2]) {
            return recv_packet(control, CONTROL_MAGIC).map_err(protocol_io);
        }
    }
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

fn reap_exact_child(pidfd: RawFd, deadline: u64) -> io::Result<()> {
    loop {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let result = unsafe {
            libc::waitid(
                libc::P_PIDFD,
                pidfd as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG,
            )
        };
        if result == 0 && unsafe { info.assume_init().si_pid() } != 0 {
            return Ok(());
        }
        if result < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
            return Ok(());
        }
        if monotonic_now_ns()? >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "exact generation child remained unreaped",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn signal_pidfd(pidfd: RawFd, signal: libc::c_int) -> io::Result<()> {
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pidfd,
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        ) as libc::c_int
    };
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    Ok(())
}

fn waitable_pid(pidfd: RawFd) -> io::Result<Option<libc::pid_t>> {
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    let result = unsafe {
        libc::waitid(
            libc::P_PIDFD,
            pidfd as libc::id_t,
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result == 0 {
        let process = unsafe { info.assume_init().si_pid() };
        return Ok((process != 0).then_some(process));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ECHILD) {
        Ok(None)
    } else {
        Err(error)
    }
}

fn select_waitable_owner(
    candidates: impl IntoIterator<Item = (u64, io::Result<bool>)>,
) -> io::Result<Option<u64>> {
    let mut selected = None;
    for (generation, owns) in candidates {
        if owns? && selected.replace(generation).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "waitable child belongs to multiple retained generations",
            ));
        }
    }
    Ok(selected)
}

fn releases_generation_custody(disposition: u16) -> bool {
    disposition == DISPOSITION_RETIRED
}

fn mark_quarantine_durable(
    state: &mut BrokerGenerationState,
    reason: TerminalReason,
    fault: ProtocolFault,
    persisted: io::Result<()>,
) -> io::Result<()> {
    persisted?;
    *state = BrokerGenerationState::QuarantinePending {
        reason,
        phase: QuarantinePhase::Durable,
        fault,
    };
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

    #[test]
    fn zombie_router_skips_other_generation_and_finds_exact_owner() {
        let owner = select_waitable_owner([(41, Ok(false)), (17, Ok(true)), (99, Ok(false))])
            .expect("classification")
            .expect("owner");
        assert_eq!(owner, 17);
    }

    #[test]
    fn indeterminate_and_failed_persistence_retain_generation_custody() {
        assert!(releases_generation_custody(DISPOSITION_RETIRED));
        assert!(!releases_generation_custody(DISPOSITION_INDETERMINATE));
        let fault = ProtocolFault::new(FAULT_SUPERVISOR, SUPERVISOR_CONTAINMENT_ACTION);
        let mut state = BrokerGenerationState::QuarantinePending {
            reason: TerminalReason::SupervisorLost,
            phase: QuarantinePhase::Reaped,
            fault,
        };
        let failure = io::Error::from_raw_os_error(libc::EIO);
        assert!(
            mark_quarantine_durable(
                &mut state,
                TerminalReason::SupervisorLost,
                fault,
                Err(failure),
            )
            .is_err()
        );
        assert_eq!(
            state,
            BrokerGenerationState::QuarantinePending {
                reason: TerminalReason::SupervisorLost,
                phase: QuarantinePhase::Reaped,
                fault,
            }
        );
    }

    #[test]
    fn exact_pidfd_reaper_settles_a_real_hostile_child() {
        let child = unsafe { libc::fork() };
        assert!(child >= 0, "fork failed: {}", io::Error::last_os_error());
        if child == 0 {
            unsafe { libc::_exit(23) }
        }
        let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, child, 0) as libc::c_int };
        assert!(
            pidfd >= 0,
            "pidfd_open failed: {}",
            io::Error::last_os_error()
        );
        let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd) };
        let deadline = monotonic_now_ns().unwrap().saturating_add(2_000_000_000);
        reap_exact_child(pidfd.as_raw_fd(), deadline).expect("exact child reaped");
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(child, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn arm_wait_is_bounded_and_keeps_exact_child_custody() {
        let (control, _peer) = socketpair_seqpacket().expect("arm control");
        let host_pidfd =
            unsafe { libc::syscall(libc::SYS_pidfd_open, libc::getpid(), 0) as libc::c_int };
        assert!(
            host_pidfd >= 0,
            "host pidfd: {}",
            io::Error::last_os_error()
        );
        let host_pidfd = unsafe { OwnedFd::from_raw_fd(host_pidfd) };
        let child = unsafe { libc::fork() };
        assert!(child >= 0, "fork failed: {}", io::Error::last_os_error());
        if child == 0 {
            unsafe {
                libc::usleep(500_000);
                libc::_exit(0);
            }
        }
        let child_pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, child, 0) as libc::c_int };
        assert!(
            child_pidfd >= 0,
            "child pidfd: {}",
            io::Error::last_os_error()
        );
        let child_pidfd = unsafe { OwnedFd::from_raw_fd(child_pidfd) };
        let deadline = monotonic_now_ns().unwrap().saturating_add(5_000_000);
        let error = recv_arm_packet(
            control.as_raw_fd(),
            host_pidfd.as_raw_fd(),
            child_pidfd.as_raw_fd(),
            deadline,
        )
        .err()
        .expect("silent supervisor must fail arming");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        signal_pidfd(child_pidfd.as_raw_fd(), libc::SIGKILL).expect("kill retained child");
        reap_exact_child(
            child_pidfd.as_raw_fd(),
            monotonic_now_ns().unwrap().saturating_add(1_000_000_000),
        )
        .expect("reap retained child");
    }
}
