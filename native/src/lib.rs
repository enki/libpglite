//! Affine client boundary for externally supervised native PGlite generations.

#![allow(dead_code)]

mod seqpacket;
mod supervisor_state;
mod wire;

use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use seqpacket::SeqPacket;
use wire::{Frame, Kind};

const SYSTEM_BROKER_SOCKET: &str = "/run/libpglite-native/broker.sock";
const MAX_SELECTED_WORK_BYTES: usize = 512 * 1024;

#[derive(Debug)]
pub struct NativeDeadline {
    at: Instant,
}

impl NativeDeadline {
    pub fn after(duration: Duration) -> Self {
        Self {
            at: Instant::now() + duration,
        }
    }

    fn remaining(&self) -> Result<Duration, NativeExecutionFault> {
        self.at
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or(NativeExecutionFault::DeadlineExpired)
    }
}

#[derive(Debug)]
pub enum NativeWorkRequest {
    StartupPacket(Vec<u8>),
    ProtocolMessage(Vec<u8>),
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeWorkSelectionFault {
    EmptyProtocolMessage,
    WorkLimitExceeded,
}

#[derive(Debug)]
pub struct NativeSelectedWork {
    request: NativeWorkRequest,
}

impl NativeSelectedWork {
    pub fn select(request: NativeWorkRequest) -> Result<Self, NativeWorkSelectionFault> {
        let length = match &request {
            NativeWorkRequest::StartupPacket(bytes) | NativeWorkRequest::ProtocolMessage(bytes) => {
                bytes.len()
            }
            NativeWorkRequest::Shutdown => 0,
        };
        if matches!(&request, NativeWorkRequest::ProtocolMessage(bytes) if bytes.is_empty()) {
            return Err(NativeWorkSelectionFault::EmptyProtocolMessage);
        }
        if length > MAX_SELECTED_WORK_BYTES {
            return Err(NativeWorkSelectionFault::WorkLimitExceeded);
        }
        Ok(Self { request })
    }

    fn operation_kind(&self) -> Kind {
        match &self.request {
            NativeWorkRequest::StartupPacket(_) => Kind::ExecuteStartup,
            NativeWorkRequest::ProtocolMessage(_) => Kind::ExecuteProtocol,
            NativeWorkRequest::Shutdown => Kind::ExecuteShutdown,
        }
    }

    fn wire_kind_and_payload(&self, retry: bool) -> (Kind, Vec<u8>) {
        if retry {
            let mut payload = Vec::with_capacity(2 + self.payload().len());
            payload.extend_from_slice(&(self.operation_kind() as u16).to_be_bytes());
            payload.extend_from_slice(self.payload());
            return (Kind::Retry, payload);
        }
        (self.operation_kind(), self.payload().to_vec())
    }

    fn payload(&self) -> &[u8] {
        match &self.request {
            NativeWorkRequest::StartupPacket(payload)
            | NativeWorkRequest::ProtocolMessage(payload) => payload,
            NativeWorkRequest::Shutdown => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeAdmissionFault {
    UnsupportedPlatform,
    BrokerUnavailable,
    BrokerAuthenticationRefused,
    SupervisorPreflightRefused,
    LedgerBusy,
    QuarantinePresent,
    DeadlineExpired,
    ProtocolViolation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeExecutionFault {
    DeadlineExpired,
    BrokerDisconnected,
    ProtocolViolation,
    CorrespondenceRefused,
    WorkerCrashed,
    ContainmentFailed,
    OutputLimitExceeded,
    DurabilityFailed,
    Quarantined,
}

#[derive(Debug)]
pub struct ActiveNativeSession {
    broker: SeqPacket,
}

impl ActiveNativeSession {
    pub fn admit(deadline: NativeDeadline) -> Result<Self, NativeAdmissionFault> {
        Self::admit_at(Path::new(SYSTEM_BROKER_SOCKET), deadline)
    }

    fn admit_at(path: &Path, deadline: NativeDeadline) -> Result<Self, NativeAdmissionFault> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (path, deadline);
            return Err(NativeAdmissionFault::UnsupportedPlatform);
        }
        #[cfg(target_os = "linux")]
        {
            let broker =
                SeqPacket::connect(path).map_err(|_| NativeAdmissionFault::BrokerUnavailable)?;
            broker
                .set_timeout(
                    deadline
                        .remaining()
                        .map_err(|_| NativeAdmissionFault::DeadlineExpired)?,
                )
                .map_err(|_| NativeAdmissionFault::BrokerUnavailable)?;
            let (_, peer_uid, _) = broker
                .peer_credentials()
                .map_err(|_| NativeAdmissionFault::BrokerAuthenticationRefused)?;
            if !broker_peer_is_authorized(peer_uid) {
                return Err(NativeAdmissionFault::BrokerAuthenticationRefused);
            }
            broker
                .send(
                    &Frame::new(Kind::Admit, Vec::new()).expect("empty admission frame is bounded"),
                )
                .map_err(|_| NativeAdmissionFault::BrokerUnavailable)?;
            let response = broker
                .recv(0)
                .map_err(|_| NativeAdmissionFault::BrokerUnavailable)?;
            match response.kind {
                Kind::Admitted if response.payload.is_empty() => Ok(Self { broker }),
                Kind::Refused => Err(decode_admission_fault(&response.payload)),
                _ => Err(NativeAdmissionFault::ProtocolViolation),
            }
        }
    }

    pub fn execute_once(
        self,
        work: NativeSelectedWork,
        deadline: NativeDeadline,
    ) -> NativeExecutionFuture {
        self.execute(work, deadline, false)
    }

    fn execute(
        self,
        work: NativeSelectedWork,
        deadline: NativeDeadline,
        retry: bool,
    ) -> NativeExecutionFuture {
        let timeout = match deadline.remaining() {
            Ok(timeout) => timeout,
            Err(fault) => {
                return NativeExecutionFuture::ready(NativeExecutionSettlement::Retaining(
                    NativeRetainingExecution {
                        session: self,
                        work,
                        fault,
                        broker_reserved: false,
                    },
                ));
            }
        };
        if self.broker.set_timeout(timeout).is_err() {
            return indeterminate_future_with_session(
                NativeExecutionFault::BrokerDisconnected,
                self,
            );
        }
        let (kind, payload) = work.wire_kind_and_payload(retry);
        let frame = match Frame::new(kind, payload) {
            Ok(frame) => frame,
            Err(_) => {
                return NativeExecutionFuture::ready(NativeExecutionSettlement::Retaining(
                    NativeRetainingExecution {
                        session: self,
                        work,
                        fault: NativeExecutionFault::ProtocolViolation,
                        broker_reserved: false,
                    },
                ));
            }
        };
        if self.broker.send(&frame).is_err() {
            return indeterminate_future_with_session(
                NativeExecutionFault::BrokerDisconnected,
                self,
            );
        }
        let acknowledgement = match self.broker.recv(0) {
            Ok(frame) => frame,
            Err(_) => {
                return indeterminate_future_with_session(
                    NativeExecutionFault::BrokerDisconnected,
                    self,
                );
            }
        };
        match acknowledgement.kind {
            Kind::Accepted if acknowledgement.payload.is_empty() => {
                NativeExecutionFuture::waiting(self, deadline)
            }
            Kind::Retaining
                if acknowledgement.payload.len() == 2 && acknowledgement.payload[1] <= 1 =>
            {
                NativeExecutionFuture::ready(NativeExecutionSettlement::Retaining(
                    NativeRetainingExecution {
                        session: self,
                        work,
                        fault: decode_execution_fault(&acknowledgement.payload),
                        broker_reserved: acknowledgement.payload[1] == 1,
                    },
                ))
            }
            Kind::Indeterminate | Kind::Quarantine => indeterminate_future_with_session(
                decode_execution_fault(&acknowledgement.payload),
                self,
            ),
            _ => indeterminate_future_with_session(NativeExecutionFault::ProtocolViolation, self),
        }
    }

    fn into_recovery_custody(self) -> NativeRecoveryCustody {
        let session = std::mem::ManuallyDrop::new(self);
        let broker = unsafe { std::ptr::read(&session.broker) };
        NativeRecoveryCustody {
            broker: Some(broker),
        }
    }
}

impl Drop for ActiveNativeSession {
    fn drop(&mut self) {
        if let Ok(frame) = Frame::new(Kind::Shutdown, Vec::new()) {
            let _ = self.broker.send(&frame);
        }
    }
}

#[derive(Debug)]
pub struct NativeExecutionOutput {
    bytes: Vec<u8>,
}

impl NativeExecutionOutput {
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Debug)]
pub struct NativeCompletedExecution {
    session: ActiveNativeSession,
    output: NativeExecutionOutput,
}

impl NativeCompletedExecution {
    pub fn output(&self) -> &NativeExecutionOutput {
        &self.output
    }

    pub fn continue_session(self) -> ActiveNativeSession {
        self.session
    }
}

#[derive(Debug)]
pub struct NativeRetainingExecution {
    session: ActiveNativeSession,
    work: NativeSelectedWork,
    fault: NativeExecutionFault,
    broker_reserved: bool,
}

impl NativeRetainingExecution {
    pub fn fault(&self) -> NativeExecutionFault {
        self.fault
    }

    pub fn retry(self, deadline: NativeDeadline) -> NativeExecutionFuture {
        self.session
            .execute(self.work, deadline, self.broker_reserved)
    }
}

#[derive(Debug)]
pub struct NativeIndeterminateExecution {
    fault: NativeExecutionFault,
    recovery: NativeRecoveryCustody,
}

impl NativeIndeterminateExecution {
    pub fn fault(&self) -> NativeExecutionFault {
        self.fault
    }

    pub fn recover(self, deadline: NativeDeadline) -> NativeRecoveryFuture {
        NativeRecoveryFuture::begin(self.recovery, deadline)
    }
}

#[derive(Debug)]
struct NativeRecoveryCustody {
    broker: Option<SeqPacket>,
}

#[derive(Debug)]
pub enum NativeRecoverySettlement {
    Completed(NativeCompletedExecution),
    Indeterminate(NativeIndeterminateExecution),
}

#[derive(Debug)]
pub struct NativeRecoveryFuture {
    settlement: Option<NativeRecoverySettlement>,
}

impl NativeRecoveryFuture {
    fn begin(mut custody: NativeRecoveryCustody, deadline: NativeDeadline) -> Self {
        let settlement = recover_custody(&mut custody, deadline);
        Self {
            settlement: Some(settlement),
        }
    }
}

impl Future for NativeRecoveryFuture {
    type Output = NativeRecoverySettlement;

    fn poll(mut self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Ready(self.settlement.take().unwrap_or_else(|| {
            NativeRecoverySettlement::Indeterminate(NativeIndeterminateExecution {
                fault: NativeExecutionFault::ProtocolViolation,
                recovery: NativeRecoveryCustody { broker: None },
            })
        }))
    }
}

#[derive(Debug)]
pub enum NativeExecutionSettlement {
    Completed(NativeCompletedExecution),
    Retaining(NativeRetainingExecution),
    Indeterminate(NativeIndeterminateExecution),
}

#[derive(Debug)]
enum ExecutionFutureState {
    Waiting {
        session: ActiveNativeSession,
        deadline: NativeDeadline,
    },
    Ready(NativeExecutionSettlement),
    Finished,
}

#[derive(Debug)]
pub struct NativeExecutionFuture {
    state: ExecutionFutureState,
}

impl NativeExecutionFuture {
    fn waiting(session: ActiveNativeSession, deadline: NativeDeadline) -> Self {
        Self {
            state: ExecutionFutureState::Waiting { session, deadline },
        }
    }

    fn ready(settlement: NativeExecutionSettlement) -> Self {
        Self {
            state: ExecutionFutureState::Ready(settlement),
        }
    }

    pub fn cancel(mut self, deadline: NativeDeadline) -> NativeExecutionSettlement {
        let state = std::mem::replace(&mut self.state, ExecutionFutureState::Finished);
        match state {
            ExecutionFutureState::Ready(settlement) => settlement,
            ExecutionFutureState::Waiting { session, .. } => {
                if let Ok(timeout) = deadline.remaining() {
                    let _ = session.broker.set_timeout(timeout);
                }
                if session
                    .broker
                    .send(&Frame::new(Kind::Cancel, Vec::new()).expect("empty cancel is bounded"))
                    .is_err()
                {
                    return indeterminate_with_session(
                        NativeExecutionFault::BrokerDisconnected,
                        session,
                    );
                }
                match session.broker.recv(0) {
                    Ok(frame) => settlement_from_frame(session, frame),
                    Err(_) => indeterminate_with_session(
                        NativeExecutionFault::BrokerDisconnected,
                        session,
                    ),
                }
            }
            ExecutionFutureState::Finished => {
                indeterminate(NativeExecutionFault::ProtocolViolation)
            }
        }
    }
}

impl Future for NativeExecutionFuture {
    type Output = NativeExecutionSettlement;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let state = std::mem::replace(&mut self.state, ExecutionFutureState::Finished);
        match state {
            ExecutionFutureState::Ready(settlement) => Poll::Ready(settlement),
            ExecutionFutureState::Waiting { session, deadline } => {
                if deadline.remaining().is_err() {
                    return Poll::Ready(indeterminate_with_session(
                        NativeExecutionFault::DeadlineExpired,
                        session,
                    ));
                }
                match session.broker.recv(libc::MSG_DONTWAIT) {
                    Ok(frame) => Poll::Ready(settlement_from_frame(session, frame)),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        self.state = ExecutionFutureState::Waiting { session, deadline };
                        context.waker().wake_by_ref();
                        Poll::Pending
                    }
                    Err(_) => Poll::Ready(indeterminate_with_session(
                        NativeExecutionFault::BrokerDisconnected,
                        session,
                    )),
                }
            }
            ExecutionFutureState::Finished => {
                Poll::Ready(indeterminate(NativeExecutionFault::ProtocolViolation))
            }
        }
    }
}

fn settlement_from_frame(session: ActiveNativeSession, frame: Frame) -> NativeExecutionSettlement {
    match frame.kind {
        Kind::Completed => NativeExecutionSettlement::Completed(NativeCompletedExecution {
            session,
            output: NativeExecutionOutput {
                bytes: frame.payload,
            },
        }),
        Kind::Indeterminate | Kind::Quarantine => {
            indeterminate_with_session(decode_execution_fault(&frame.payload), session)
        }
        _ => indeterminate_with_session(NativeExecutionFault::ProtocolViolation, session),
    }
}

fn indeterminate_future_with_session(
    fault: NativeExecutionFault,
    session: ActiveNativeSession,
) -> NativeExecutionFuture {
    NativeExecutionFuture::ready(indeterminate_with_session(fault, session))
}

fn indeterminate_with_session(
    fault: NativeExecutionFault,
    session: ActiveNativeSession,
) -> NativeExecutionSettlement {
    NativeExecutionSettlement::Indeterminate(NativeIndeterminateExecution {
        fault,
        recovery: session.into_recovery_custody(),
    })
}

fn indeterminate(fault: NativeExecutionFault) -> NativeExecutionSettlement {
    NativeExecutionSettlement::Indeterminate(NativeIndeterminateExecution {
        fault,
        recovery: NativeRecoveryCustody { broker: None },
    })
}

fn recover_custody(
    custody: &mut NativeRecoveryCustody,
    deadline: NativeDeadline,
) -> NativeRecoverySettlement {
    recover_custody_at(custody, deadline, Path::new(SYSTEM_BROKER_SOCKET))
}

fn recover_custody_at(
    custody: &mut NativeRecoveryCustody,
    deadline: NativeDeadline,
    broker_path: &Path,
) -> NativeRecoverySettlement {
    match deadline.remaining() {
        Ok(_) => {}
        Err(fault) => {
            return NativeRecoverySettlement::Indeterminate(NativeIndeterminateExecution {
                fault,
                recovery: NativeRecoveryCustody {
                    broker: custody.broker.take(),
                },
            });
        }
    }

    if let Some(broker) = custody.broker.take()
        && let Ok((broker, frame)) = recovery_exchange(broker, &deadline)
    {
        return recovery_settlement(broker, frame);
    }

    let broker = match connect_recovery_broker(broker_path, &deadline) {
        Ok(broker) => broker,
        Err(fault) => {
            return NativeRecoverySettlement::Indeterminate(NativeIndeterminateExecution {
                fault,
                recovery: NativeRecoveryCustody { broker: None },
            });
        }
    };
    match recovery_exchange(broker, &deadline) {
        Ok((broker, frame)) => recovery_settlement(broker, frame),
        Err(fault) => NativeRecoverySettlement::Indeterminate(NativeIndeterminateExecution {
            fault,
            recovery: NativeRecoveryCustody { broker: None },
        }),
    }
}

fn connect_recovery_broker(
    path: &Path,
    deadline: &NativeDeadline,
) -> Result<SeqPacket, NativeExecutionFault> {
    let broker = SeqPacket::connect(path).map_err(|_| NativeExecutionFault::BrokerDisconnected)?;
    authenticate_recovery_broker(&broker)?;
    broker
        .set_timeout(deadline.remaining()?)
        .map_err(|_| NativeExecutionFault::BrokerDisconnected)?;
    Ok(broker)
}

fn recovery_exchange(
    broker: SeqPacket,
    deadline: &NativeDeadline,
) -> Result<(SeqPacket, Frame), NativeExecutionFault> {
    broker
        .set_timeout(deadline.remaining()?)
        .map_err(|_| NativeExecutionFault::BrokerDisconnected)?;
    authenticate_recovery_broker(&broker)?;
    let request = Frame::new(Kind::Recover, Vec::new()).expect("empty recovery frame is bounded");
    broker
        .send(&request)
        .map_err(|_| NativeExecutionFault::BrokerDisconnected)?;
    let frame = broker
        .recv(0)
        .map_err(|_| NativeExecutionFault::BrokerDisconnected)?;
    Ok((broker, frame))
}

fn authenticate_recovery_broker(broker: &SeqPacket) -> Result<(), NativeExecutionFault> {
    let (_, peer_uid, _) = broker
        .peer_credentials()
        .map_err(|_| NativeExecutionFault::ProtocolViolation)?;
    if broker_peer_is_authorized(peer_uid) {
        Ok(())
    } else {
        Err(NativeExecutionFault::ProtocolViolation)
    }
}

fn broker_peer_is_authorized(peer_uid: libc::uid_t) -> bool {
    peer_uid == 0 || peer_uid == unsafe { libc::geteuid() }
}

fn recovery_settlement(broker: SeqPacket, frame: Frame) -> NativeRecoverySettlement {
    match frame.kind {
        Kind::Completed => NativeRecoverySettlement::Completed(NativeCompletedExecution {
            session: ActiveNativeSession { broker },
            output: NativeExecutionOutput {
                bytes: frame.payload,
            },
        }),
        Kind::Indeterminate | Kind::Quarantine => {
            NativeRecoverySettlement::Indeterminate(NativeIndeterminateExecution {
                fault: decode_execution_fault(&frame.payload),
                recovery: NativeRecoveryCustody {
                    broker: Some(broker),
                },
            })
        }
        _ => NativeRecoverySettlement::Indeterminate(NativeIndeterminateExecution {
            fault: NativeExecutionFault::ProtocolViolation,
            recovery: NativeRecoveryCustody {
                broker: Some(broker),
            },
        }),
    }
}

fn decode_admission_fault(payload: &[u8]) -> NativeAdmissionFault {
    match payload.first().copied() {
        Some(1) => NativeAdmissionFault::SupervisorPreflightRefused,
        Some(2) => NativeAdmissionFault::LedgerBusy,
        Some(3) => NativeAdmissionFault::QuarantinePresent,
        Some(4) => NativeAdmissionFault::BrokerAuthenticationRefused,
        _ => NativeAdmissionFault::ProtocolViolation,
    }
}

fn decode_execution_fault(payload: &[u8]) -> NativeExecutionFault {
    match payload.first().copied() {
        Some(1) => NativeExecutionFault::CorrespondenceRefused,
        Some(2) => NativeExecutionFault::WorkerCrashed,
        Some(3) => NativeExecutionFault::ContainmentFailed,
        Some(4) => NativeExecutionFault::OutputLimitExceeded,
        Some(5) => NativeExecutionFault::DurabilityFailed,
        Some(6) => NativeExecutionFault::Quarantined,
        _ => NativeExecutionFault::ProtocolViolation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use static_assertions::assert_not_impl_any;

    assert_not_impl_any!(ActiveNativeSession: Clone, Copy);
    assert_not_impl_any!(NativeSelectedWork: Clone, Copy);
    assert_not_impl_any!(NativeExecutionFuture: Clone, Copy);
    assert_not_impl_any!(NativeCompletedExecution: Clone, Copy);
    assert_not_impl_any!(NativeRetainingExecution: Clone, Copy);
    assert_not_impl_any!(NativeIndeterminateExecution: Clone, Copy);

    #[test]
    fn selected_work_is_bounded_before_admission() {
        assert_eq!(
            NativeSelectedWork::select(NativeWorkRequest::ProtocolMessage(Vec::new()))
                .expect_err("empty protocol work is refused"),
            NativeWorkSelectionFault::EmptyProtocolMessage
        );
        assert_eq!(
            NativeSelectedWork::select(NativeWorkRequest::ProtocolMessage(vec![
                0;
                MAX_SELECTED_WORK_BYTES
                    + 1
            ]))
            .expect_err("oversized protocol work is refused"),
            NativeWorkSelectionFault::WorkLimitExceeded
        );
    }

    #[test]
    fn future_unwind_and_drop_leave_accepted_work_in_broker_custody() {
        let (client, broker) = SeqPacket::pair().expect("create private broker channel");
        let future = NativeExecutionFuture::waiting(
            ActiveNativeSession { broker: client },
            NativeDeadline::after(Duration::from_secs(1)),
        );

        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _accepted = future;
            panic!("fixture unwind after broker acceptance");
        }));

        assert!(unwind.is_err());
        let control = broker
            .recv(0)
            .expect("session drop requests broker shutdown");
        assert_eq!(control.kind, Kind::Shutdown);
        assert!(control.payload.is_empty());
    }

    #[test]
    fn unsupported_platform_and_refused_linux_preflight_accept_no_selected_work() {
        let _: fn(NativeDeadline) -> Result<ActiveNativeSession, NativeAdmissionFault> =
            ActiveNativeSession::admit;
        let admission = ActiveNativeSession::admit(NativeDeadline::after(Duration::from_millis(5)));
        assert!(matches!(
            admission,
            Err(NativeAdmissionFault::UnsupportedPlatform | NativeAdmissionFault::BrokerUnavailable)
        ));
    }

    #[test]
    fn recovery_reauthenticates_and_reconnects_after_retained_channel_failure() {
        let directory = std::env::temp_dir().join(format!(
            "libpglite-recovery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let socket_path = directory.join("broker.sock");
        let listener = seqpacket::SeqPacketListener::bind(&socket_path).unwrap();
        let server = std::thread::spawn(move || {
            let broker = listener.accept().unwrap();
            let request = broker.recv(0).unwrap();
            assert_eq!(request.kind, Kind::Recover);
            assert!(request.payload.is_empty());
            broker
                .send(&Frame::new(Kind::Completed, b"recovered".to_vec()).unwrap())
                .unwrap();
        });
        let (retained, failed_peer) = SeqPacket::pair().unwrap();
        drop(failed_peer);
        let mut custody = NativeRecoveryCustody {
            broker: Some(retained),
        };

        let settlement = recover_custody_at(
            &mut custody,
            NativeDeadline::after(Duration::from_secs(2)),
            &socket_path,
        );
        match settlement {
            NativeRecoverySettlement::Completed(completed) => {
                assert_eq!(completed.output().as_bytes(), b"recovered");
            }
            NativeRecoverySettlement::Indeterminate(_) => panic!("recovery stayed indeterminate"),
        }
        server.join().unwrap();
        let _ = std::fs::remove_file(&socket_path);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn broker_authentication_accepts_only_root_or_the_calling_identity() {
        let caller = unsafe { libc::geteuid() };
        assert!(broker_peer_is_authorized(0));
        assert!(broker_peer_is_authorized(caller));
        let foreign = if caller == 1 { 2 } else { 1 };
        assert!(!broker_peer_is_authorized(foreign));
    }
}
