//! Affine client for the external native generation owner.
//!
//! This module owns no executor, execution domain, transport reader, storage
//! lease, or terminal proof source.  Start duplicates the borrowed directory
//! capability and consumes the broker-minted generation response into one
//! opaque client session.

#![cfg(unix)]

use crate::broker_protocol::*;
use crate::bundle::RuntimeBundle;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Debug)]
pub(crate) struct NativeBrokerClient {
    connection: Arc<BrokerConnection>,
}

impl NativeBrokerClient {
    pub(crate) fn start(
        data_dir_fd: RawFd,
        correlation: u64,
        deadline_mono_ns: u64,
    ) -> Result<NativeBrokerSession, NativeClientFault> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (data_dir_fd, correlation, deadline_mono_ns);
            return Err(NativeClientFault::refused(
                FAULT_ADMISSION,
                ADMISSION_CONTAINMENT_UNAVAILABLE,
            ));
        }
        #[cfg(target_os = "linux")]
        {
            validate_directory_fd(data_dir_fd).map_err(|error| {
                if error.raw_os_error() == Some(libc::ENOTDIR) {
                    NativeClientFault::refused(FAULT_ADMISSION, ADMISSION_DATA_DIR_NOT_DIR)
                } else {
                    NativeClientFault::refused(FAULT_ABI, 10)
                }
            })?;
            let storage = duplicate(data_dir_fd)
                .map_err(|_| NativeClientFault::refused(FAULT_ADMISSION, ADMISSION_DATA_DIR_DUP))?;
            let connection = shared_connection()?;
            let request = Frame::request(OP_OPEN, 0, correlation, deadline_mono_ns);
            let packet = connection.exchange(request, &[storage.as_raw_fd()], &[])?;
            if packet.frame.disposition != DISPOSITION_STARTED || packet.frame.generation == 0 {
                return Err(NativeClientFault::from_response(packet.frame));
            }
            Ok(NativeBrokerSession {
                client: Self { connection },
                generation: packet.frame.generation,
                last_correlation: correlation,
                terminal: false,
            })
        }
    }
}

#[derive(Debug)]
pub(crate) struct NativeBrokerSession {
    client: NativeBrokerClient,
    generation: u64,
    last_correlation: u64,
    terminal: bool,
}

impl NativeBrokerSession {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn execute(
        &mut self,
        correlation: u64,
        deadline_mono_ns: u64,
        postgres_bytes: &[u8],
    ) -> Result<Vec<u8>, NativeClientFault> {
        self.ensure_correlation(correlation)?;
        let request = Frame::request(OP_EXECUTE, self.generation, correlation, deadline_mono_ns);
        let packet = self
            .client
            .connection
            .exchange(request, &[], postgres_bytes)?;
        self.accept_nonterminal(packet, correlation)
    }

    pub(crate) fn retire(
        &mut self,
        correlation: u64,
        deadline_mono_ns: u64,
    ) -> Result<NativeTerminal, NativeClientFault> {
        self.terminal_transition(OP_RETIRE, correlation, deadline_mono_ns)
    }

    pub(crate) fn cancel(
        &mut self,
        correlation: u64,
        deadline_mono_ns: u64,
    ) -> Result<NativeTerminal, NativeClientFault> {
        self.terminal_transition(OP_CANCEL, correlation, deadline_mono_ns)
    }

    fn ensure_correlation(&self, correlation: u64) -> Result<(), NativeClientFault> {
        if correlation == 0 || correlation <= self.last_correlation {
            return Err(NativeClientFault::refused(
                FAULT_SESSION,
                SESSION_CORRELATION_REPLAY,
            ));
        }
        if self.terminal {
            return Err(NativeClientFault::refused(FAULT_SESSION, 3));
        }
        Ok(())
    }

    fn accept_nonterminal(
        &mut self,
        packet: ReceivedPacket,
        correlation: u64,
    ) -> Result<Vec<u8>, NativeClientFault> {
        if packet.frame.disposition != DISPOSITION_EXECUTED {
            if packet.frame.disposition == DISPOSITION_INDETERMINATE {
                self.terminal = true;
            }
            return Err(NativeClientFault::from_response(packet.frame));
        }
        self.last_correlation = correlation;
        if packet.frame.body_len == 0 {
            if !packet.rights.is_empty() {
                return Err(NativeClientFault::quarantined(
                    FAULT_INTERNAL,
                    INTERNAL_INVARIANT,
                ));
            }
            return Ok(Vec::new());
        }
        let [body] = packet.rights.as_slice() else {
            return Err(NativeClientFault::quarantined(
                FAULT_TRANSPORT,
                TRANSPORT_TRUNCATED_BODY,
            ));
        };
        read_body(body.as_raw_fd(), packet.frame.body_len as usize)
            .map_err(|fault| NativeClientFault::quarantined(fault.domain, fault.code))
    }

    fn terminal_transition(
        &mut self,
        operation: u16,
        correlation: u64,
        deadline_mono_ns: u64,
    ) -> Result<NativeTerminal, NativeClientFault> {
        self.ensure_correlation(correlation)?;
        let request = Frame::request(operation, self.generation, correlation, deadline_mono_ns);
        let packet = self.client.connection.exchange(request, &[], &[])?;
        match packet.frame.disposition {
            DISPOSITION_RETIRED if packet.frame.proof == RETIRED_PROOF => {
                self.last_correlation = correlation;
                self.terminal = true;
                Ok(NativeTerminal::Retired)
            }
            DISPOSITION_RETAINING => Err(NativeClientFault::from_response(packet.frame)),
            DISPOSITION_INDETERMINATE => {
                self.terminal = true;
                Err(NativeClientFault::from_response(packet.frame))
            }
            _ => {
                self.terminal = true;
                Err(NativeClientFault::quarantined(
                    FAULT_INTERNAL,
                    INTERNAL_INVARIANT,
                ))
            }
        }
    }
}

impl Drop for NativeBrokerSession {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        let correlation = self
            .last_correlation
            .checked_add(1)
            .filter(|value| *value != 0);
        let deadline = monotonic_now_ns()
            .ok()
            .and_then(|now| now.checked_add(1_000_000_000));
        if let (Some(correlation), Some(deadline)) = (correlation, deadline) {
            let request = Frame::request(OP_CANCEL, self.generation, correlation, deadline);
            let _ = self.client.connection.exchange(request, &[], &[]);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeTerminal {
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NativeClientFault {
    pub disposition: u16,
    pub domain: u16,
    pub code: u32,
    pub supervised: bool,
}

impl NativeClientFault {
    fn refused(domain: u16, code: u32) -> Self {
        Self {
            disposition: DISPOSITION_REFUSED,
            domain,
            code,
            supervised: false,
        }
    }

    fn quarantined(domain: u16, code: u32) -> Self {
        Self {
            disposition: DISPOSITION_INDETERMINATE,
            domain,
            code,
            supervised: true,
        }
    }

    fn from_response(frame: Frame) -> Self {
        let supervised = frame.disposition == DISPOSITION_INDETERMINATE
            && !(frame.fault_domain == FAULT_SUPERVISOR
                && frame.fault_code == SUPERVISOR_OWNER_LOST);
        Self {
            disposition: frame.disposition,
            domain: frame.fault_domain,
            code: frame.fault_code,
            supervised,
        }
    }
}

struct BrokerConnection {
    socket: OwnedFd,
    exchange_lock: Mutex<()>,
}

impl std::fmt::Debug for BrokerConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BrokerConnection")
            .finish_non_exhaustive()
    }
}

impl BrokerConnection {
    fn launch() -> Result<Arc<Self>, NativeClientFault> {
        let bundle = RuntimeBundle::resolve()
            .and_then(|bundle| bundle.broker())
            .map_err(|_| {
                NativeClientFault::refused(FAULT_ADMISSION, ADMISSION_OWNER_UNAVAILABLE)
            })?;
        let (client, broker) = socketpair_seqpacket()
            .map_err(|_| NativeClientFault::refused(FAULT_ADMISSION, ADMISSION_RESOURCE))?;
        let broker_witness = fork_exec_with_control(&bundle, broker.as_raw_fd()).map_err(|_| {
            NativeClientFault::refused(FAULT_ADMISSION, ADMISSION_OWNER_UNAVAILABLE)
        })?;
        drop(broker);
        drop(broker_witness);
        let ready = recv_packet(client.as_raw_fd(), CONTROL_MAGIC)
            .map_err(|fault| NativeClientFault::refused(fault.domain, fault.code))?;
        if ready.frame.operation != OP_ARM
            || ready.frame.flags != FLAG_RESPONSE
            || ready.frame.disposition != DISPOSITION_STARTED
        {
            return Err(NativeClientFault::refused(
                FAULT_ADMISSION,
                ADMISSION_OWNER_UNAVAILABLE,
            ));
        }
        Ok(Arc::new(Self {
            socket: client,
            exchange_lock: Mutex::new(()),
        }))
    }

    fn exchange(
        &self,
        mut request: Frame,
        extra_rights: &[RawFd],
        body: &[u8],
    ) -> Result<ReceivedPacket, NativeClientFault> {
        let _guard = self
            .exchange_lock
            .lock()
            .map_err(|_| NativeClientFault::quarantined(FAULT_INTERNAL, INTERNAL_CUSTODY_LOST))?;
        let body_fd = if body.is_empty() {
            None
        } else {
            let name = c"libpglite-client-body";
            request.body_len = body.len().try_into().map_err(|_| {
                NativeClientFault::refused(FAULT_TRANSPORT, TRANSPORT_BODY_OVERSIZE)
            })?;
            Some(
                memfd_from_bytes(name, body)
                    .map_err(|_| NativeClientFault::refused(FAULT_ADMISSION, ADMISSION_RESOURCE))?,
            )
        };
        let mut rights = Vec::with_capacity(extra_rights.len() + usize::from(body_fd.is_some()));
        rights.extend_from_slice(extra_rights);
        if let Some(body_fd) = &body_fd {
            rights.push(body_fd.as_raw_fd());
        }
        send_packet(self.socket.as_raw_fd(), request, &rights).map_err(|_| {
            NativeClientFault::quarantined(FAULT_SUPERVISOR, SUPERVISOR_CHANNEL_TERMINAL)
        })?;
        let packet = recv_packet(self.socket.as_raw_fd(), CONTROL_MAGIC).map_err(|_| {
            NativeClientFault::quarantined(FAULT_SUPERVISOR, SUPERVISOR_CHANNEL_TERMINAL)
        })?;
        if packet.frame.operation != request.operation
            || packet.frame.generation != request.generation && request.operation != OP_OPEN
            || packet.frame.correlation != request.correlation
            || packet.frame.flags & FLAG_RESPONSE == 0
        {
            return Err(NativeClientFault::quarantined(
                FAULT_TRANSPORT,
                TRANSPORT_CORRELATION_MISMATCH,
            ));
        }
        Ok(packet)
    }
}

fn shared_connection() -> Result<Arc<BrokerConnection>, NativeClientFault> {
    static CONNECTION: OnceLock<Mutex<Weak<BrokerConnection>>> = OnceLock::new();
    let slot = CONNECTION.get_or_init(|| Mutex::new(Weak::new()));
    let mut slot = slot
        .lock()
        .map_err(|_| NativeClientFault::refused(FAULT_INTERNAL, INTERNAL_CUSTODY_LOST))?;
    if let Some(connection) = slot.upgrade() {
        return Ok(connection);
    }
    let connection = BrokerConnection::launch()?;
    *slot = Arc::downgrade(&connection);
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use static_assertions::assert_not_impl_any;

    assert_not_impl_any!(NativeBrokerSession: Clone, Copy, Default, serde::Serialize, serde::de::DeserializeOwned);

    #[test]
    fn session_authority_is_affine_and_drop_bearing() {
        assert!(std::mem::needs_drop::<NativeBrokerSession>());
    }

    #[test]
    fn source_contains_only_external_client_owner() {
        let source = include_str!("native_session.rs");
        for forbidden in [
            concat!("Command", "::new"),
            concat!("process_", "group"),
            concat!("NativeProcess", "Custody"),
            concat!("wait_for_", "process_", "group_", "absence"),
            concat!("NativeSession", "Supervisor"),
        ] {
            assert!(
                !source.contains(forbidden),
                "obsolete authority shape remains: {forbidden}"
            );
        }
        assert!(source.contains("NativeBrokerClient"));
    }
}
