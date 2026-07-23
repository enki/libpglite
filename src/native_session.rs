//! Private host custody for one supervised native PGlite worker process.
//!
//! The process session is opaque and affine. The exact child, its dedicated
//! process group, its output driver, and both output streams move together.
//! Only [`ActiveNativePgliteProcessSession::retire_once`] can mint retirement.

#![cfg(unix)]

use std::collections::HashMap;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::panic::{self, AssertUnwindSafe};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const NATIVE_WORKER_PROGRAM: &str = "libpglite-native-worker";
const DRIVER_POLL: Duration = Duration::from_millis(10);
const SUPERVISOR_ATTEMPT: Duration = Duration::from_millis(250);
const MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM: usize = 64 * 1024;

#[derive(Debug, Default)]
struct NativeSessionOwner;

impl NativeSessionOwner {
    fn spawn_native(&self) -> Result<ActiveNativePgliteProcessSession, NativeSessionStartFault> {
        self.spawn(WorkerLaunch::Native)
    }

    fn spawn(
        &self,
        launch: WorkerLaunch,
    ) -> Result<ActiveNativePgliteProcessSession, NativeSessionStartFault> {
        let (mut command, control) = launch.into_command();
        command
            .stdin(Stdio::null())
            .stdout(if control.capture_stdout {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(if control.capture_stderr {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .process_group(0);

        let child = command
            .spawn()
            .map_err(|source| NativeSessionStartFault::Spawn { source })?;
        let generation = supervisor().next_generation();
        // This guard is the first owner installed after spawn. No later
        // fallible operation can lose the child, group, or partial pipes.
        let mut guard = PostSpawnProcessGroupGuard::seal(child, generation, control);

        if guard.custody().stdout.is_none() {
            return Err(
                guard.quarantine_setup_fault(NativeSessionSetupFault::MissingPipedOutput(
                    NativeOutputStream::Stdout,
                )),
            );
        }
        if guard.custody().stderr.is_none() {
            return Err(
                guard.quarantine_setup_fault(NativeSessionSetupFault::MissingPipedOutput(
                    NativeOutputStream::Stderr,
                )),
            );
        }
        if let Err(source) = guard.custody_mut().admit_output_driver() {
            return Err(guard.quarantine_setup_fault(
                NativeSessionSetupFault::OutputDriverAdmission { source },
            ));
        }

        Ok(ActiveNativePgliteProcessSession {
            custody: Some(guard.release()),
        })
    }
}

#[derive(Debug)]
enum WorkerLaunch {
    Native,
    #[cfg(test)]
    Fixture {
        command: Box<Command>,
        control: LaunchControl,
    },
}

impl WorkerLaunch {
    fn into_command(self) -> (Command, LaunchControl) {
        match self {
            Self::Native => (
                Command::new(NATIVE_WORKER_PROGRAM),
                LaunchControl::production(),
            ),
            #[cfg(test)]
            Self::Fixture { command, control } => (*command, control),
        }
    }
}

#[derive(Debug)]
struct LaunchControl {
    capture_stdout: bool,
    capture_stderr: bool,
    pre_destructive_refusals: u8,
    driver_completion_delay: Duration,
    driver_panics: bool,
    output_driver_spawn_failures: u8,
    supervisor_spawn_failures: u8,
    injected_reap_failures: u8,
    retirement_panics: u8,
}

impl LaunchControl {
    fn production() -> Self {
        Self {
            capture_stdout: true,
            capture_stderr: true,
            pre_destructive_refusals: 0,
            driver_completion_delay: Duration::ZERO,
            driver_panics: false,
            output_driver_spawn_failures: 0,
            supervisor_spawn_failures: 0,
            injected_reap_failures: 0,
            retirement_panics: 0,
        }
    }
}

#[derive(Debug)]
struct ActiveNativePgliteProcessSession {
    custody: Option<NativeProcessCustody>,
}

impl ActiveNativePgliteProcessSession {
    /// Consumes the only active authority and produces the closed lifecycle
    /// disposition. A pre-destructive refusal returns this exact session.
    fn retire_once(mut self, timeout: Duration) -> NativeSessionDisposition {
        let custody = self
            .custody
            .take()
            .expect("active native session owns custody exactly once");
        let mut guard = RetirementCustodyGuard::new(custody);
        match panic::catch_unwind(AssertUnwindSafe(|| {
            retire_guarded(&mut guard, NativeRetirementDeadline::after(timeout))
        })) {
            Ok(disposition) => disposition,
            Err(_) => NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::OwnerUnwound),
            ),
        }
    }

    /// Explicit cancellation is the same consuming owner transition with no
    /// grace interval. It cannot detach the child or driver.
    fn cancel(mut self, timeout: Duration) -> NativeSessionDisposition {
        let custody = self
            .custody
            .take()
            .expect("active native session owns custody exactly once");
        let mut guard = RetirementCustodyGuard::new(custody);
        match panic::catch_unwind(AssertUnwindSafe(|| {
            cancel_guarded(&mut guard, NativeRetirementDeadline::after(timeout))
        })) {
            Ok(disposition) => disposition,
            Err(_) => NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::OwnerUnwound),
            ),
        }
    }

    #[cfg(test)]
    fn generation(&self) -> u64 {
        self.custody.as_ref().expect("active custody").generation
    }
}

impl Drop for ActiveNativePgliteProcessSession {
    fn drop(&mut self) {
        if let Some(custody) = self.custody.take() {
            let _ = supervisor().submit(custody);
        }
    }
}

#[derive(Debug)]
enum NativeSessionDisposition {
    Retired(NativeRetiredSession),
    Retaining(NativeRetainingSession),
    Indeterminate(NativeIndeterminateSession),
}

#[derive(Debug)]
struct NativeRetiredSession {
    sealed_receipt: NativeRetirementReceipt,
    final_output: NativeSessionOutput,
    worker_terminal: NativeWorkerTerminal,
    reaped_exit: ExitStatus,
}

#[derive(Debug)]
struct NativeRetainingSession {
    same_session: ActiveNativePgliteProcessSession,
    typed_refusal: NativePreDestructiveFault,
}

impl NativeRetainingSession {
    /// The only production retry path consumes the exact session returned by
    /// the refusal. No raw reconstruction or replacement driver is possible.
    fn retry(self, timeout: Duration) -> NativeSessionDisposition {
        self.same_session.retire_once(timeout)
    }
}

#[derive(Debug)]
struct NativeIndeterminateSession {
    typed_fault: NativeIndeterminateFault,
    quarantine: NativeQuarantineEvidence,
}

#[derive(Debug)]
struct NativeRetirementReceipt {
    generation: u64,
    _sealed: (),
}

#[derive(Debug)]
struct NativeWorkerTerminal {
    stdout_eof: bool,
    stderr_eof: bool,
    channel_closed: bool,
    driver_joined: bool,
    _sealed: (),
}

#[derive(Debug)]
enum NativePreDestructiveFault {
    WorkerRefusedRetirement,
    DeadlineExpired,
    ChildObservation { source: io::Error },
    ProcessGroupSignal(NativeProcessGroupSignalFault),
}

#[derive(Debug)]
enum NativeIndeterminateFault {
    ChildExitedBeforeRetirement { exit: ExitStatus },
    DeadlineAfterTerminationSignal,
    ProcessCleanup(NativeCleanupFault),
    DriverTerminal(NativeDriverFault),
    OwnerUnwound,
}

#[derive(Debug, Clone, Copy)]
struct NativeQuarantineEvidence {
    ticket: u64,
    generation: u64,
}

#[derive(Debug)]
enum NativeSessionStartFault {
    Spawn {
        source: io::Error,
    },
    PostSpawnSetup {
        fault: NativeSessionSetupFault,
        quarantine: NativeQuarantineEvidence,
    },
}

#[derive(Debug)]
enum NativeSessionSetupFault {
    MissingPipedOutput(NativeOutputStream),
    OutputDriverAdmission { source: io::Error },
}

#[derive(Debug, Clone, Copy)]
enum NativeOutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Default)]
struct NativeSessionOutput {
    stdout: Option<NativeCapturedOutput>,
    stderr: Option<NativeCapturedOutput>,
}

impl NativeSessionOutput {
    fn for_streams(stdout: bool, stderr: bool) -> Self {
        Self {
            stdout: stdout.then(NativeCapturedOutput::default),
            stderr: stderr.then(NativeCapturedOutput::default),
        }
    }
}

#[derive(Debug, Default)]
struct NativeCapturedOutput {
    bytes: Vec<u8>,
    truncated_bytes: u64,
    read_fault: Option<io::Error>,
}

impl NativeCapturedOutput {
    fn capture(&mut self, bytes: &[u8]) {
        let remaining = MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM.saturating_sub(self.bytes.len());
        let retained = remaining.min(bytes.len());
        self.bytes.extend_from_slice(&bytes[..retained]);
        self.truncated_bytes = self
            .truncated_bytes
            .saturating_add((bytes.len() - retained) as u64);
    }

    fn exceeded_limit(&self) -> bool {
        self.truncated_bytes > 0
    }
}

#[derive(Debug, Clone, Copy)]
struct NativeProcessGroupIdentity {
    leader_pid: u32,
}

impl NativeProcessGroupIdentity {
    fn for_child(child: &Child) -> Self {
        Self {
            leader_pid: child.id(),
        }
    }
}

#[derive(Debug)]
struct NativeProcessCustody {
    generation: u64,
    child: Child,
    process_group: NativeProcessGroupIdentity,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    driver: Option<NativeProcessDriver>,
    settled_driver: Option<NativeDriverSettlement>,
    reaped_exit: Option<ExitStatus>,
    termination_signal: Option<NativeGroupSignalEvidence>,
    control: LaunchControl,
}

impl NativeProcessCustody {
    fn seal(mut child: Child, generation: u64, control: LaunchControl) -> Self {
        let process_group = NativeProcessGroupIdentity::for_child(&child);
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        Self {
            generation,
            child,
            process_group,
            stdout,
            stderr,
            driver: None,
            settled_driver: None,
            reaped_exit: None,
            termination_signal: None,
            control,
        }
    }

    fn admit_output_driver(&mut self) -> io::Result<()> {
        if self.driver.is_some() {
            return Ok(());
        }
        if self.control.output_driver_spawn_failures > 0 {
            self.control.output_driver_spawn_failures -= 1;
            return Err(io::Error::other("injected output-driver spawn refusal"));
        }

        set_nonblocking(self.stdout.as_ref().map(AsRawFd::as_raw_fd))?;
        set_nonblocking(self.stderr.as_ref().map(AsRawFd::as_raw_fd))?;
        let stdout = self.stdout.take();
        let stderr = self.stderr.take();
        let pipes = Arc::new(Mutex::new(Some((stdout, stderr))));
        let thread_pipes = Arc::clone(&pipes);
        let output = Arc::new(Mutex::new(NativeSessionOutput::for_streams(
            self.stdout.is_some()
                || pipes
                    .lock()
                    .expect("pipe custody")
                    .as_ref()
                    .unwrap()
                    .0
                    .is_some(),
            self.stderr.is_some()
                || pipes
                    .lock()
                    .expect("pipe custody")
                    .as_ref()
                    .unwrap()
                    .1
                    .is_some(),
        )));
        let thread_output = Arc::clone(&output);
        let (terminal_tx, terminal_rx) = mpsc::sync_channel(1);
        let delay = self.control.driver_completion_delay;
        let panics = self.control.driver_panics;
        let spawn = thread::Builder::new()
            .name(format!("libpglite-output-{}", self.generation))
            .spawn(move || {
                let (stdout, stderr) = thread_pipes
                    .lock()
                    .unwrap_or_else(|fault| fault.into_inner())
                    .take()
                    .expect("output driver receives pipes once");
                let panicked = panics
                    && panic::catch_unwind(|| panic!("injected native output-driver panic"))
                        .is_err();
                run_output_driver(stdout, stderr, &thread_output, delay, panicked, terminal_tx);
            });
        match spawn {
            Ok(join) => {
                self.driver = Some(NativeProcessDriver {
                    join: Some(join),
                    terminal_rx,
                    reported_terminal: None,
                    output,
                });
                Ok(())
            }
            Err(source) => {
                let (stdout, stderr) = pipes
                    .lock()
                    .unwrap_or_else(|fault| fault.into_inner())
                    .take()
                    .expect("failed driver spawn retains pipes");
                self.stdout = stdout;
                self.stderr = stderr;
                Err(source)
            }
        }
    }
}

#[derive(Debug)]
struct NativeProcessDriver {
    join: Option<JoinHandle<()>>,
    terminal_rx: Receiver<NativeDriverTerminal>,
    reported_terminal: Option<NativeDriverTerminal>,
    output: Arc<Mutex<NativeSessionOutput>>,
}

#[derive(Debug, Clone, Copy)]
struct NativeDriverTerminal {
    stdout_eof: bool,
    stderr_eof: bool,
    panicked: bool,
}

#[derive(Debug)]
struct NativeDriverSettlement {
    terminal: Result<NativeWorkerTerminal, NativeDriverFault>,
    output: NativeSessionOutput,
}

#[derive(Debug, Clone, Copy)]
enum NativeDriverFault {
    Deadline,
    CompletionChannelClosed,
    DriverPanicked,
    OutputDidNotReachEof,
    OutputLimitExceeded {
        stdout_truncated_bytes: u64,
        stderr_truncated_bytes: u64,
        limit: usize,
    },
}

#[derive(Debug)]
struct NativeChildContainment {
    generation: u64,
    child_pid: u32,
    process_group: NativeProcessGroupIdentity,
    group_kill: NativeGroupSignalEvidence,
    reaped_exit: ExitStatus,
    driver: NativeDriverSettlement,
}

#[derive(Debug)]
enum NativeCleanupFault {
    OutputDriverAdmission { source: io::Error },
    ProcessGroupSignal(NativeProcessGroupSignalFault),
    Reap(NativeReapFault),
    Driver(NativeDriverFault),
}

#[derive(Debug)]
enum NativeProcessGroupSignalFault {
    PidOutOfRange { leader_pid: u32 },
    NegationOverflow { process_group: libc::pid_t },
    Os(io::Error),
}

#[derive(Debug)]
enum NativeReapFault {
    Deadline,
    Os(io::Error),
    Injected,
}

#[derive(Debug, Clone, Copy)]
struct NativeGroupSignalEvidence {
    signal: libc::c_int,
    already_absent: bool,
}

#[derive(Debug)]
struct PostSpawnProcessGroupGuard {
    custody: Option<NativeProcessCustody>,
}

impl PostSpawnProcessGroupGuard {
    fn seal(child: Child, generation: u64, control: LaunchControl) -> Self {
        Self {
            custody: Some(NativeProcessCustody::seal(child, generation, control)),
        }
    }

    fn custody(&self) -> &NativeProcessCustody {
        self.custody.as_ref().expect("post-spawn custody")
    }

    fn custody_mut(&mut self) -> &mut NativeProcessCustody {
        self.custody.as_mut().expect("post-spawn custody")
    }

    fn release(mut self) -> NativeProcessCustody {
        self.custody
            .take()
            .expect("post-spawn release exactly once")
    }

    fn quarantine_setup_fault(
        &mut self,
        fault: NativeSessionSetupFault,
    ) -> NativeSessionStartFault {
        NativeSessionStartFault::PostSpawnSetup {
            fault,
            quarantine: supervisor().submit(
                self.custody
                    .take()
                    .expect("post-spawn quarantine owns custody"),
            ),
        }
    }
}

impl Drop for PostSpawnProcessGroupGuard {
    fn drop(&mut self) {
        if let Some(custody) = self.custody.take() {
            let _ = supervisor().submit(custody);
        }
    }
}

#[derive(Debug)]
struct RetirementCustodyGuard {
    custody: Option<NativeProcessCustody>,
}

impl RetirementCustodyGuard {
    fn new(custody: NativeProcessCustody) -> Self {
        Self {
            custody: Some(custody),
        }
    }

    fn custody_mut(&mut self) -> &mut NativeProcessCustody {
        self.custody.as_mut().expect("retirement custody")
    }

    fn take(&mut self) -> NativeProcessCustody {
        self.custody
            .take()
            .expect("retirement transfer exactly once")
    }

    fn retain(&mut self, fault: NativePreDestructiveFault) -> NativeSessionDisposition {
        NativeSessionDisposition::Retaining(NativeRetainingSession {
            same_session: ActiveNativePgliteProcessSession {
                custody: Some(self.take()),
            },
            typed_refusal: fault,
        })
    }

    fn quarantine(&mut self, fault: NativeIndeterminateFault) -> NativeIndeterminateSession {
        NativeIndeterminateSession {
            typed_fault: fault,
            quarantine: supervisor().submit(self.take()),
        }
    }
}

impl Drop for RetirementCustodyGuard {
    fn drop(&mut self) {
        if let Some(custody) = self.custody.take() {
            let _ = supervisor().submit(custody);
        }
    }
}

fn retire_guarded(
    guard: &mut RetirementCustodyGuard,
    deadline: NativeRetirementDeadline,
) -> NativeSessionDisposition {
    let custody = guard.custody_mut();
    if custody.control.retirement_panics > 0 {
        custody.control.retirement_panics -= 1;
        panic!("injected native retirement unwind");
    }
    if custody.control.pre_destructive_refusals > 0 {
        custody.control.pre_destructive_refusals -= 1;
        return guard.retain(NativePreDestructiveFault::WorkerRefusedRetirement);
    }
    if deadline.expired() {
        return guard.retain(NativePreDestructiveFault::DeadlineExpired);
    }

    match custody.child.try_wait() {
        Ok(Some(exit)) => {
            custody.reaped_exit = Some(exit);
            return NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::ChildExitedBeforeRetirement { exit }),
            );
        }
        Ok(None) => {}
        Err(source) => {
            return guard.retain(NativePreDestructiveFault::ChildObservation { source });
        }
    }

    let signal = match signal_process_group(&custody.process_group, libc::SIGTERM) {
        Ok(signal) => signal,
        Err(fault) => {
            return guard.retain(NativePreDestructiveFault::ProcessGroupSignal(fault));
        }
    };
    if signal.already_absent {
        return settle_absent_group_as_crash(guard, deadline);
    }
    custody.termination_signal = Some(signal);
    finish_after_destructive_signal(guard, deadline)
}

fn cancel_guarded(
    guard: &mut RetirementCustodyGuard,
    deadline: NativeRetirementDeadline,
) -> NativeSessionDisposition {
    if deadline.expired() {
        return guard.retain(NativePreDestructiveFault::DeadlineExpired);
    }
    let custody = guard.custody_mut();
    match custody.child.try_wait() {
        Ok(Some(exit)) => {
            custody.reaped_exit = Some(exit);
            return NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::ChildExitedBeforeRetirement { exit }),
            );
        }
        Ok(None) => {}
        Err(source) => {
            return guard.retain(NativePreDestructiveFault::ChildObservation { source });
        }
    }
    match signal_process_group(&custody.process_group, libc::SIGKILL) {
        Ok(signal) if signal.already_absent => {
            return settle_absent_group_as_crash(guard, deadline);
        }
        Ok(signal) => custody.termination_signal = Some(signal),
        Err(fault) => {
            return guard.retain(NativePreDestructiveFault::ProcessGroupSignal(fault));
        }
    }
    finish_after_destructive_signal(guard, deadline)
}

fn settle_absent_group_as_crash(
    guard: &mut RetirementCustodyGuard,
    deadline: NativeRetirementDeadline,
) -> NativeSessionDisposition {
    match reap_child_until(guard.custody_mut(), deadline.expires_at) {
        Ok(exit) => {
            guard.custody_mut().reaped_exit = Some(exit);
            NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::ChildExitedBeforeRetirement { exit }),
            )
        }
        Err(NativeReapFault::Deadline) => NativeSessionDisposition::Indeterminate(
            guard.quarantine(NativeIndeterminateFault::DeadlineAfterTerminationSignal),
        ),
        Err(fault) => NativeSessionDisposition::Indeterminate(guard.quarantine(
            NativeIndeterminateFault::ProcessCleanup(NativeCleanupFault::Reap(fault)),
        )),
    }
}

fn finish_after_destructive_signal(
    guard: &mut RetirementCustodyGuard,
    deadline: NativeRetirementDeadline,
) -> NativeSessionDisposition {
    let custody = guard.custody_mut();
    if custody.termination_signal.map(|signal| signal.signal) == Some(libc::SIGTERM) {
        let grace = deadline.child_deadline(Duration::from_millis(50));
        match wait_for_process_group_absence(custody, grace) {
            Ok(true) => {}
            Ok(false) => match signal_process_group(&custody.process_group, libc::SIGKILL) {
                Ok(signal) => custody.termination_signal = Some(signal),
                Err(fault) => {
                    return NativeSessionDisposition::Indeterminate(guard.quarantine(
                        NativeIndeterminateFault::ProcessCleanup(
                            NativeCleanupFault::ProcessGroupSignal(fault),
                        ),
                    ));
                }
            },
            Err(fault) => {
                return NativeSessionDisposition::Indeterminate(
                    guard.quarantine(NativeIndeterminateFault::ProcessCleanup(fault)),
                );
            }
        }
    }
    match wait_for_process_group_absence(custody, deadline.expires_at) {
        Ok(true) => {}
        Ok(false) => {
            return NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::DeadlineAfterTerminationSignal),
            );
        }
        Err(fault) => {
            return NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::ProcessCleanup(fault)),
            );
        }
    }
    if custody.reaped_exit.is_none() {
        match reap_child_until(custody, deadline.expires_at) {
            Ok(exit) => custody.reaped_exit = Some(exit),
            Err(NativeReapFault::Deadline) => {
                return NativeSessionDisposition::Indeterminate(
                    guard.quarantine(NativeIndeterminateFault::DeadlineAfterTerminationSignal),
                );
            }
            Err(fault) => {
                return NativeSessionDisposition::Indeterminate(guard.quarantine(
                    NativeIndeterminateFault::ProcessCleanup(NativeCleanupFault::Reap(fault)),
                ));
            }
        }
    }

    match settle_driver(custody, deadline.expires_at) {
        Ok(()) => {}
        Err(NativeDriverFault::Deadline) => {
            return NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::DeadlineAfterTerminationSignal),
            );
        }
        Err(fault) => {
            return NativeSessionDisposition::Indeterminate(
                guard.quarantine(NativeIndeterminateFault::DriverTerminal(fault)),
            );
        }
    }
    if let Some(fault) = custody
        .settled_driver
        .as_ref()
        .and_then(|driver| driver.terminal.as_ref().err().copied())
    {
        return NativeSessionDisposition::Indeterminate(
            guard.quarantine(NativeIndeterminateFault::DriverTerminal(fault)),
        );
    }
    let driver = custody
        .settled_driver
        .take()
        .expect("settled driver remains in exact custody");
    let terminal = match driver.terminal {
        Ok(terminal) => terminal,
        Err(_) => {
            return NativeSessionDisposition::Indeterminate(guard.quarantine(
                NativeIndeterminateFault::DriverTerminal(
                    NativeDriverFault::CompletionChannelClosed,
                ),
            ));
        }
    };
    let output = driver.output;
    let custody = guard.take();
    NativeSessionDisposition::Retired(NativeRetiredSession {
        sealed_receipt: NativeRetirementReceipt {
            generation: custody.generation,
            _sealed: (),
        },
        final_output: output,
        worker_terminal: terminal,
        reaped_exit: custody
            .reaped_exit
            .expect("retired custody contains exact reaped exit"),
    })
}

#[derive(Debug, Clone, Copy)]
struct NativeRetirementDeadline {
    expires_at: Instant,
}

impl NativeRetirementDeadline {
    fn after(timeout: Duration) -> Self {
        Self {
            expires_at: Instant::now()
                .checked_add(timeout)
                .unwrap_or_else(Instant::now),
        }
    }

    fn expired(self) -> bool {
        Instant::now() >= self.expires_at
    }

    fn child_deadline(self, maximum: Duration) -> Instant {
        self.expires_at.min(
            Instant::now()
                .checked_add(maximum)
                .unwrap_or(self.expires_at),
        )
    }
}

fn signal_process_group(
    process_group: &NativeProcessGroupIdentity,
    signal: libc::c_int,
) -> Result<NativeGroupSignalEvidence, NativeProcessGroupSignalFault> {
    let pgid = libc::pid_t::try_from(process_group.leader_pid).map_err(|_| {
        NativeProcessGroupSignalFault::PidOutOfRange {
            leader_pid: process_group.leader_pid,
        }
    })?;
    let target = pgid
        .checked_neg()
        .ok_or(NativeProcessGroupSignalFault::NegationOverflow {
            process_group: pgid,
        })?;
    // SAFETY: target is the negative identity of the dedicated process group
    // established for this exact child by `process_group(0)`.
    let result = unsafe { libc::kill(target, signal) };
    if result == 0 {
        return Ok(NativeGroupSignalEvidence {
            signal,
            already_absent: false,
        });
    }
    let source = io::Error::last_os_error();
    if source.raw_os_error() == Some(libc::ESRCH) {
        Ok(NativeGroupSignalEvidence {
            signal,
            already_absent: true,
        })
    } else {
        Err(NativeProcessGroupSignalFault::Os(source))
    }
}

fn reap_child_until(
    custody: &mut NativeProcessCustody,
    deadline: Instant,
) -> Result<ExitStatus, NativeReapFault> {
    if custody.control.injected_reap_failures > 0 {
        custody.control.injected_reap_failures -= 1;
        return Err(NativeReapFault::Injected);
    }
    loop {
        match custody.child.try_wait() {
            Ok(Some(exit)) => return Ok(exit),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            Ok(None) => return Err(NativeReapFault::Deadline),
            Err(source) if source.kind() == io::ErrorKind::Interrupted => {}
            Err(source) => return Err(NativeReapFault::Os(source)),
        }
    }
}

/// Waits for the dedicated process group to have no live member while also
/// reaping the exact leader whenever it exits. Leader reap is deliberately not
/// treated as group absence: an inherited descendant may outlive it.
fn wait_for_process_group_absence(
    custody: &mut NativeProcessCustody,
    deadline: Instant,
) -> Result<bool, NativeCleanupFault> {
    loop {
        if custody.reaped_exit.is_none() {
            if custody.control.injected_reap_failures > 0 {
                custody.control.injected_reap_failures -= 1;
                return Err(NativeCleanupFault::Reap(NativeReapFault::Injected));
            }
            match custody.child.try_wait() {
                Ok(Some(exit)) => custody.reaped_exit = Some(exit),
                Ok(None) => {}
                Err(source) if source.kind() == io::ErrorKind::Interrupted => {}
                Err(source) => {
                    return Err(NativeCleanupFault::Reap(NativeReapFault::Os(source)));
                }
            }
        }
        match signal_process_group(&custody.process_group, 0) {
            Ok(evidence) if evidence.already_absent => return Ok(true),
            Ok(_) => {}
            Err(fault) => return Err(NativeCleanupFault::ProcessGroupSignal(fault)),
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn settle_driver(
    custody: &mut NativeProcessCustody,
    deadline: Instant,
) -> Result<(), NativeDriverFault> {
    if custody.settled_driver.is_some() {
        return Ok(());
    }
    custody
        .admit_output_driver()
        .map_err(|_| NativeDriverFault::CompletionChannelClosed)?;
    let driver = custody.driver.as_mut().expect("admitted output driver");
    if driver.reported_terminal.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match driver.terminal_rx.recv_timeout(remaining) {
            Ok(terminal) => driver.reported_terminal = Some(terminal),
            Err(RecvTimeoutError::Timeout) => return Err(NativeDriverFault::Deadline),
            Err(RecvTimeoutError::Disconnected) => {
                driver.reported_terminal = None;
            }
        }
    }
    while driver.join.as_ref().is_some_and(|join| !join.is_finished()) {
        if Instant::now() >= deadline {
            return Err(NativeDriverFault::Deadline);
        }
        thread::sleep(Duration::from_millis(2));
    }
    let joined = driver
        .join
        .take()
        .expect("driver join consumed once")
        .join()
        .is_ok();
    let channel_closed = matches!(
        driver.terminal_rx.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    );
    let output_limit_fault = {
        let output = driver
            .output
            .lock()
            .unwrap_or_else(|fault| fault.into_inner());
        let stdout_truncated_bytes = output
            .stdout
            .as_ref()
            .map_or(0, |captured| captured.truncated_bytes);
        let stderr_truncated_bytes = output
            .stderr
            .as_ref()
            .map_or(0, |captured| captured.truncated_bytes);
        (stdout_truncated_bytes > 0 || stderr_truncated_bytes > 0).then_some(
            NativeDriverFault::OutputLimitExceeded {
                stdout_truncated_bytes,
                stderr_truncated_bytes,
                limit: MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM,
            },
        )
    };
    let terminal = match driver.reported_terminal {
        None => Err(if joined {
            NativeDriverFault::CompletionChannelClosed
        } else {
            NativeDriverFault::DriverPanicked
        }),
        Some(_) if !joined => Err(NativeDriverFault::DriverPanicked),
        Some(reported) if reported.panicked => Err(NativeDriverFault::DriverPanicked),
        Some(reported) if !reported.stdout_eof || !reported.stderr_eof => {
            Err(NativeDriverFault::OutputDidNotReachEof)
        }
        Some(_) if output_limit_fault.is_some() => Err(output_limit_fault.expect("checked fault")),
        Some(reported) => Ok(NativeWorkerTerminal {
            stdout_eof: reported.stdout_eof,
            stderr_eof: reported.stderr_eof,
            channel_closed,
            driver_joined: joined,
            _sealed: (),
        }),
    };
    let output = {
        let mut output = driver
            .output
            .lock()
            .unwrap_or_else(|fault| fault.into_inner());
        std::mem::take(&mut *output)
    };
    custody.driver.take();
    custody.settled_driver = Some(NativeDriverSettlement { terminal, output });
    Ok(())
}

fn set_nonblocking(fd: Option<libc::c_int>) -> io::Result<()> {
    let Some(fd) = fd else {
        return Ok(());
    };
    // SAFETY: fd belongs to a live ChildStdout/ChildStderr retained by custody.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: F_SETFL changes only this retained pipe's file status flags.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn run_output_driver(
    mut stdout: Option<ChildStdout>,
    mut stderr: Option<ChildStderr>,
    output: &Mutex<NativeSessionOutput>,
    completion_delay: Duration,
    panicked: bool,
    terminal_tx: mpsc::SyncSender<NativeDriverTerminal>,
) {
    let mut stdout_done = stdout.is_none();
    let mut stderr_done = stderr.is_none();
    let mut stdout_eof = stdout.is_none();
    let mut stderr_eof = stderr.is_none();
    while !stdout_done || !stderr_done {
        if !stdout_done {
            match drain_available(
                stdout.as_mut().expect("live stdout"),
                output,
                NativeOutputStream::Stdout,
            ) {
                NativeDrainState::Pending => {}
                NativeDrainState::Eof => {
                    stdout_done = true;
                    stdout_eof = true;
                }
                NativeDrainState::Fault => stdout_done = true,
            }
        }
        if !stderr_done {
            match drain_available(
                stderr.as_mut().expect("live stderr"),
                output,
                NativeOutputStream::Stderr,
            ) {
                NativeDrainState::Pending => {}
                NativeDrainState::Eof => {
                    stderr_done = true;
                    stderr_eof = true;
                }
                NativeDrainState::Fault => stderr_done = true,
            }
        }
        if !stdout_done || !stderr_done {
            thread::sleep(DRIVER_POLL);
        }
    }
    if !completion_delay.is_zero() {
        thread::sleep(completion_delay);
    }
    let _ = terminal_tx.send(NativeDriverTerminal {
        stdout_eof,
        stderr_eof,
        panicked,
    });
}

#[derive(Debug, Clone, Copy)]
enum NativeDrainState {
    Pending,
    Eof,
    Fault,
}

fn drain_available(
    stream: &mut impl Read,
    output: &Mutex<NativeSessionOutput>,
    which: NativeOutputStream,
) -> NativeDrainState {
    let mut buffer = [0_u8; 8192];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return NativeDrainState::Eof,
            Ok(length) => {
                let mut output = output.lock().unwrap_or_else(|fault| fault.into_inner());
                let captured = match which {
                    NativeOutputStream::Stdout => output.stdout.as_mut(),
                    NativeOutputStream::Stderr => output.stderr.as_mut(),
                }
                .expect("driver output stream exists");
                captured.capture(&buffer[..length]);
            }
            Err(source) if source.kind() == io::ErrorKind::WouldBlock => {
                return NativeDrainState::Pending;
            }
            Err(source) if source.kind() == io::ErrorKind::Interrupted => {}
            Err(source) => {
                let mut output = output.lock().unwrap_or_else(|fault| fault.into_inner());
                let captured = match which {
                    NativeOutputStream::Stdout => output.stdout.as_mut(),
                    NativeOutputStream::Stderr => output.stderr.as_mut(),
                }
                .expect("driver output stream exists");
                captured.read_fault = Some(source);
                return NativeDrainState::Fault;
            }
        }
    }
}

#[derive(Debug)]
struct NativeSessionSupervisor {
    next_generation: AtomicU64,
    next_ticket: AtomicU64,
    settlements: Mutex<HashMap<u64, NativeChildContainment>>,
}

#[derive(Debug)]
struct SupervisorWork {
    ticket: u64,
    custody: NativeProcessCustody,
}

impl NativeSessionSupervisor {
    fn new() -> Self {
        Self {
            next_generation: AtomicU64::new(1),
            next_ticket: AtomicU64::new(1),
            settlements: Mutex::new(HashMap::new()),
        }
    }

    fn next_generation(&self) -> u64 {
        self.next_generation.fetch_add(1, Ordering::Relaxed)
    }

    fn submit(&'static self, custody: NativeProcessCustody) -> NativeQuarantineEvidence {
        let ticket = self.next_ticket.fetch_add(1, Ordering::Relaxed);
        let evidence = NativeQuarantineEvidence {
            ticket,
            generation: custody.generation,
        };
        self.launch(SupervisorWork { ticket, custody });
        evidence
    }

    fn launch(&'static self, mut work: SupervisorWork) {
        loop {
            if work.custody.control.supervisor_spawn_failures > 0 {
                work.custody.control.supervisor_spawn_failures -= 1;
                thread::sleep(DRIVER_POLL);
                continue;
            }
            let work_cell = Arc::new(Mutex::new(Some(work)));
            let thread_work = Arc::clone(&work_cell);
            let spawn = thread::Builder::new()
                .name("libpglite-native-supervisor".to_owned())
                .spawn(move || {
                    let work = thread_work
                        .lock()
                        .unwrap_or_else(|fault| fault.into_inner())
                        .take()
                        .expect("supervisor receives custody once");
                    supervisor().settle(work);
                });
            if spawn.is_ok() {
                return;
            }
            work = work_cell
                .lock()
                .unwrap_or_else(|fault| fault.into_inner())
                .take()
                .expect("failed supervisor spawn retains custody");
            thread::sleep(DRIVER_POLL);
        }
    }

    fn settle(&'static self, work: SupervisorWork) {
        let SupervisorWork {
            ticket,
            mut custody,
        } = work;
        loop {
            match force_cleanup_attempt(custody, Instant::now() + SUPERVISOR_ATTEMPT) {
                Ok(containment) => {
                    self.settlements
                        .lock()
                        .unwrap_or_else(|fault| fault.into_inner())
                        .insert(ticket, containment);
                    return;
                }
                Err(returned) => {
                    custody = *returned;
                    thread::sleep(DRIVER_POLL);
                }
            }
        }
    }

    #[cfg(test)]
    fn take_settlement(
        &self,
        evidence: NativeQuarantineEvidence,
        timeout: Duration,
    ) -> NativeChildContainment {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(settlement) = self
                .settlements
                .lock()
                .unwrap_or_else(|fault| fault.into_inner())
                .remove(&evidence.ticket)
            {
                assert_eq!(settlement.generation, evidence.generation);
                return settlement;
            }
            assert!(Instant::now() < deadline, "supervisor settlement timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(test)]
    fn take_generation_settlement(
        &self,
        generation: u64,
        timeout: Duration,
    ) -> NativeChildContainment {
        let deadline = Instant::now() + timeout;
        loop {
            let ticket = self
                .settlements
                .lock()
                .unwrap_or_else(|fault| fault.into_inner())
                .iter()
                .find_map(|(ticket, value)| (value.generation == generation).then_some(*ticket));
            if let Some(ticket) = ticket {
                return self
                    .settlements
                    .lock()
                    .unwrap_or_else(|fault| fault.into_inner())
                    .remove(&ticket)
                    .expect("generation settlement remains present");
            }
            assert!(Instant::now() < deadline, "generation settlement timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn supervisor() -> &'static NativeSessionSupervisor {
    static SUPERVISOR: OnceLock<NativeSessionSupervisor> = OnceLock::new();
    SUPERVISOR.get_or_init(NativeSessionSupervisor::new)
}

fn force_cleanup_attempt(
    mut custody: NativeProcessCustody,
    deadline: Instant,
) -> Result<NativeChildContainment, Box<NativeProcessCustody>> {
    if custody.driver.is_none()
        && custody.settled_driver.is_none()
        && custody.admit_output_driver().is_err()
    {
        return Err(Box::new(custody));
    }
    // Group cleanup is independent of leader state. A reaped leader can leave
    // TERM-resistant descendants in its dedicated group.
    let group_kill = match signal_process_group(&custody.process_group, libc::SIGKILL) {
        Ok(evidence) => evidence,
        Err(_) => return Err(Box::new(custody)),
    };
    custody.termination_signal = Some(group_kill);
    match wait_for_process_group_absence(&mut custody, deadline) {
        Ok(true) => {}
        Ok(false) | Err(_) => return Err(Box::new(custody)),
    }
    if custody.reaped_exit.is_none() {
        match reap_child_until(&mut custody, deadline) {
            Ok(exit) => custody.reaped_exit = Some(exit),
            Err(_) => return Err(Box::new(custody)),
        }
    }
    if settle_driver(&mut custody, deadline).is_err() {
        return Err(Box::new(custody));
    }
    let driver = custody
        .settled_driver
        .take()
        .expect("supervisor owns settled driver");
    Ok(NativeChildContainment {
        generation: custody.generation,
        child_pid: custody.child.id(),
        process_group: custody.process_group,
        group_kill: custody
            .termination_signal
            .unwrap_or(NativeGroupSignalEvidence {
                signal: libc::SIGKILL,
                already_absent: true,
            }),
        reaped_exit: custody.reaped_exit.expect("supervisor reaped child"),
        driver,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use static_assertions::assert_not_impl_any;
    use std::fs;
    use std::path::Path;

    assert_not_impl_any!(
        ActiveNativePgliteProcessSession: Clone,
        Copy,
        Default,
        serde::Serialize,
        serde::de::DeserializeOwned
    );
    assert_not_impl_any!(NativeRetirementReceipt: Clone, Copy, Default);
    assert_not_impl_any!(NativeWorkerTerminal: Clone, Copy, Default);

    fn process_exists(pid: u32) -> bool {
        Path::new(&format!("/proc/{pid}")).exists()
    }

    fn wait_until_absent(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while process_exists(pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!process_exists(pid), "process {pid} remained alive");
    }

    fn command(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    fn fixture(script: &str, edit: impl FnOnce(&mut LaunchControl)) -> WorkerLaunch {
        let mut control = LaunchControl::production();
        edit(&mut control);
        WorkerLaunch::Fixture {
            command: Box::new(command(script)),
            control,
        }
    }

    fn child_pid(session: &ActiveNativePgliteProcessSession) -> u32 {
        session.custody.as_ref().expect("active custody").child.id()
    }

    fn wait_for_stdout(session: &ActiveNativePgliteProcessSession, expected: &[u8]) {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let has_output = session
                .custody
                .as_ref()
                .expect("active custody")
                .driver
                .as_ref()
                .expect("active driver")
                .output
                .lock()
                .unwrap_or_else(|fault| fault.into_inner())
                .stdout
                .as_ref()
                .is_some_and(|stdout| stdout.bytes == expected);
            if has_output {
                return;
            }
            assert!(Instant::now() < deadline, "fixture output did not arrive");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_for_both_streams_to_overflow(session: &ActiveNativePgliteProcessSession) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let both_overflowed = {
                let output = session
                    .custody
                    .as_ref()
                    .expect("active custody")
                    .driver
                    .as_ref()
                    .expect("active driver")
                    .output
                    .lock()
                    .unwrap_or_else(|fault| fault.into_inner());
                output
                    .stdout
                    .as_ref()
                    .is_some_and(NativeCapturedOutput::exceeded_limit)
                    && output
                        .stderr
                        .as_ref()
                        .is_some_and(NativeCapturedOutput::exceeded_limit)
            };
            if both_overflowed {
                return;
            }
            assert!(Instant::now() < deadline, "fixture output did not overflow");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn consuming_retirement_proves_reap_driver_join_channel_close_and_output_eof() {
        let session = NativeSessionOwner
            .spawn(fixture("printf out; printf err >&2; sleep 30", |_| {}))
            .expect("fixture session");
        let pid = child_pid(&session);
        let generation = session.generation();
        wait_for_stdout(&session, b"out");
        let NativeSessionDisposition::Retired(retired) =
            session.retire_once(Duration::from_secs(2))
        else {
            panic!("ordinary retirement did not settle");
        };
        assert_eq!(retired.sealed_receipt.generation, generation);
        assert!(retired.worker_terminal.stdout_eof);
        assert!(retired.worker_terminal.stderr_eof);
        assert!(retired.worker_terminal.channel_closed);
        assert!(retired.worker_terminal.driver_joined);
        assert_eq!(retired.final_output.stdout.unwrap().bytes, b"out");
        assert_eq!(retired.final_output.stderr.unwrap().bytes, b"err");
        assert!(!retired.reaped_exit.success());
        wait_until_absent(pid);
    }

    #[test]
    fn pre_destructive_refusal_returns_same_session_and_production_retry() {
        let session = NativeSessionOwner
            .spawn(fixture("printf retained; sleep 30", |control| {
                control.pre_destructive_refusals = 1;
            }))
            .expect("fixture session");
        let generation = session.generation();
        let pid = child_pid(&session);
        wait_for_stdout(&session, b"retained");
        let NativeSessionDisposition::Retaining(retaining) =
            session.retire_once(Duration::from_secs(1))
        else {
            panic!("injected refusal did not retain");
        };
        assert!(matches!(
            retaining.typed_refusal,
            NativePreDestructiveFault::WorkerRefusedRetirement
        ));
        assert_eq!(retaining.same_session.generation(), generation);
        assert_eq!(child_pid(&retaining.same_session), pid);
        let NativeSessionDisposition::Retired(retired) = retaining.retry(Duration::from_secs(2))
        else {
            panic!("same-session retry did not retire");
        };
        assert_eq!(retired.sealed_receipt.generation, generation);
        assert_eq!(retired.final_output.stdout.unwrap().bytes, b"retained");
        wait_until_absent(pid);
    }

    #[test]
    fn post_signal_driver_deadline_is_bounded_and_supervisor_keeps_custody() {
        let session = NativeSessionOwner
            .spawn(fixture("printf delayed; sleep 30", |control| {
                control.driver_completion_delay = Duration::from_millis(180);
            }))
            .expect("fixture session");
        let pid = child_pid(&session);
        wait_for_stdout(&session, b"delayed");
        let started = Instant::now();
        let NativeSessionDisposition::Indeterminate(indeterminate) =
            session.retire_once(Duration::from_millis(40))
        else {
            panic!("driver deadline did not become indeterminate");
        };
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(matches!(
            indeterminate.typed_fault,
            NativeIndeterminateFault::DeadlineAfterTerminationSignal
        ));
        let containment =
            supervisor().take_settlement(indeterminate.quarantine, Duration::from_secs(3));
        assert_eq!(containment.child_pid, pid);
        assert_eq!(containment.driver.output.stdout.unwrap().bytes, b"delayed");
        wait_until_absent(pid);
    }

    #[test]
    fn child_crash_is_terminal_fault_and_exact_reap_stays_supervised() {
        let session = NativeSessionOwner
            .spawn(fixture("printf crash; exit 7", |_| {}))
            .expect("fixture session");
        let pid = child_pid(&session);
        thread::sleep(Duration::from_millis(50));
        let NativeSessionDisposition::Indeterminate(indeterminate) =
            session.retire_once(Duration::from_secs(1))
        else {
            panic!("pre-retirement child crash minted success");
        };
        assert!(matches!(
            indeterminate.typed_fault,
            NativeIndeterminateFault::ChildExitedBeforeRetirement { .. }
        ));
        let containment =
            supervisor().take_settlement(indeterminate.quarantine, Duration::from_secs(2));
        assert_eq!(containment.reaped_exit.code(), Some(7));
        assert_eq!(containment.driver.output.stdout.unwrap().bytes, b"crash");
        wait_until_absent(pid);
    }

    #[test]
    fn owner_unwind_is_caught_and_transferred_to_supervisor() {
        let session = NativeSessionOwner
            .spawn(fixture("sleep 30", |control| {
                control.retirement_panics = 1;
            }))
            .expect("fixture session");
        let pid = child_pid(&session);
        let NativeSessionDisposition::Indeterminate(indeterminate) =
            session.retire_once(Duration::from_secs(1))
        else {
            panic!("owner unwind escaped typed settlement");
        };
        assert!(matches!(
            indeterminate.typed_fault,
            NativeIndeterminateFault::OwnerUnwound
        ));
        let containment =
            supervisor().take_settlement(indeterminate.quarantine, Duration::from_secs(2));
        assert_eq!(containment.child_pid, pid);
        wait_until_absent(pid);
    }

    #[test]
    fn driver_panic_cannot_mint_retirement_and_preserves_terminal_output_custody() {
        let session = NativeSessionOwner
            .spawn(fixture("printf before-panic; sleep 30", |control| {
                control.driver_panics = true;
            }))
            .expect("fixture session");
        let pid = child_pid(&session);
        wait_for_stdout(&session, b"before-panic");
        let NativeSessionDisposition::Indeterminate(indeterminate) =
            session.retire_once(Duration::from_secs(1))
        else {
            panic!("driver panic minted retirement");
        };
        assert!(matches!(
            indeterminate.typed_fault,
            NativeIndeterminateFault::DriverTerminal(NativeDriverFault::DriverPanicked)
        ));
        let containment =
            supervisor().take_settlement(indeterminate.quarantine, Duration::from_secs(2));
        assert!(matches!(
            containment.driver.terminal,
            Err(NativeDriverFault::DriverPanicked)
        ));
        assert_eq!(
            containment.driver.output.stdout.unwrap().bytes,
            b"before-panic"
        );
        wait_until_absent(pid);
    }

    #[test]
    fn post_signal_reap_fault_is_quarantined_and_retried() {
        let session = NativeSessionOwner
            .spawn(fixture("sleep 30", |control| {
                control.injected_reap_failures = 1;
            }))
            .expect("fixture session");
        let pid = child_pid(&session);
        let NativeSessionDisposition::Indeterminate(indeterminate) =
            session.cancel(Duration::from_secs(1))
        else {
            panic!("post-signal reap fault did not quarantine");
        };
        assert!(matches!(
            indeterminate.typed_fault,
            NativeIndeterminateFault::ProcessCleanup(NativeCleanupFault::Reap(
                NativeReapFault::Injected
            ))
        ));
        let containment =
            supervisor().take_settlement(indeterminate.quarantine, Duration::from_secs(2));
        assert_eq!(containment.child_pid, pid);
        wait_until_absent(pid);
    }

    #[test]
    fn pre_signal_deadline_retains_then_retries() {
        let session = NativeSessionOwner
            .spawn(fixture("sleep 30", |_| {}))
            .expect("fixture session");
        let generation = session.generation();
        let NativeSessionDisposition::Retaining(retaining) = session.retire_once(Duration::ZERO)
        else {
            panic!("pre-signal deadline lost retry authority");
        };
        assert!(matches!(
            retaining.typed_refusal,
            NativePreDestructiveFault::DeadlineExpired
        ));
        let NativeSessionDisposition::Retired(retired) = retaining.retry(Duration::from_secs(2))
        else {
            panic!("deadline-retained session did not retry");
        };
        assert_eq!(retired.sealed_receipt.generation, generation);
    }

    #[test]
    fn cancellation_consumes_session_and_reaps_process_group() {
        let session = NativeSessionOwner
            .spawn(fixture("sleep 30 & wait", |_| {}))
            .expect("fixture session");
        let pid = child_pid(&session);
        let NativeSessionDisposition::Retired(_) = session.cancel(Duration::from_secs(2)) else {
            panic!("explicit cancellation did not settle exact custody");
        };
        wait_until_absent(pid);
    }

    #[test]
    fn drop_reaper_spawn_failure_automatically_retries_same_custody() {
        let session = NativeSessionOwner
            .spawn(fixture("printf drop; sleep 30", |control| {
                control.supervisor_spawn_failures = 1;
            }))
            .expect("fixture session");
        let generation = session.generation();
        let pid = child_pid(&session);
        wait_for_stdout(&session, b"drop");
        drop(session);
        let containment =
            supervisor().take_generation_settlement(generation, Duration::from_secs(2));
        assert_eq!(containment.child_pid, pid);
        assert_eq!(containment.driver.output.stdout.unwrap().bytes, b"drop");
        wait_until_absent(pid);
    }

    #[test]
    fn partial_setup_is_guarded_and_supervised() {
        let owner = NativeSessionOwner;
        let fault = owner
            .spawn(fixture("sleep 30", |control| {
                control.capture_stdout = false;
            }))
            .expect_err("missing output rejects active session");
        let NativeSessionStartFault::PostSpawnSetup {
            fault: NativeSessionSetupFault::MissingPipedOutput(NativeOutputStream::Stdout),
            quarantine,
        } = fault
        else {
            panic!("unexpected setup fault: {fault:?}");
        };
        let containment = supervisor().take_settlement(quarantine, Duration::from_secs(2));
        assert!(containment.driver.output.stdout.is_none());
        assert!(containment.driver.output.stderr.is_some());
        wait_until_absent(containment.child_pid);
    }

    #[test]
    fn dedicated_group_kills_inherited_descendant() {
        let directory = tempfile::tempdir().expect("fixture directory");
        let descendant_file = directory.path().join("descendant.pid");
        let script = "sleep 30 & echo $! > \"$LIBPGLITE_DESCENDANT_PID_FILE\"; wait";
        let mut fixture_command = command(script);
        fixture_command.env("LIBPGLITE_DESCENDANT_PID_FILE", &descendant_file);
        let session = NativeSessionOwner
            .spawn(WorkerLaunch::Fixture {
                command: Box::new(fixture_command),
                control: LaunchControl::production(),
            })
            .expect("fixture session");
        let child = child_pid(&session);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !descendant_file.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let descendant: u32 = fs::read_to_string(&descendant_file)
            .expect("descendant pid")
            .trim()
            .parse()
            .expect("numeric descendant pid");
        let NativeSessionDisposition::Retired(_) = session.retire_once(Duration::from_secs(2))
        else {
            panic!("group retirement did not settle");
        };
        wait_until_absent(child);
        wait_until_absent(descendant);
    }

    #[test]
    fn retirement_kills_term_resistant_descendant_after_leader_reap() {
        let directory = tempfile::tempdir().expect("fixture directory");
        let descendant_file = directory.path().join("term-resistant-descendant.pid");
        let script = concat!(
            "sh -c '",
            "trap \"\" TERM; ",
            "echo $$ > \"$LIBPGLITE_DESCENDANT_PID_FILE\"; ",
            "while :; do sleep 1; done",
            "' & wait",
        );
        let mut fixture_command = command(script);
        fixture_command.env("LIBPGLITE_DESCENDANT_PID_FILE", &descendant_file);
        let session = NativeSessionOwner
            .spawn(WorkerLaunch::Fixture {
                command: Box::new(fixture_command),
                control: LaunchControl::production(),
            })
            .expect("hostile descendant fixture session");
        let leader = child_pid(&session);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !descendant_file.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let descendant: u32 = fs::read_to_string(&descendant_file)
            .expect("term-resistant descendant pid")
            .trim()
            .parse()
            .expect("numeric descendant pid");

        let NativeSessionDisposition::Retired(_) = session.retire_once(Duration::from_secs(3))
        else {
            panic!("TERM-resistant descendant prevented exact retirement");
        };
        wait_until_absent(leader);
        wait_until_absent(descendant);
    }

    #[test]
    fn unbounded_output_is_drained_but_bounded_and_cannot_mint_retirement() {
        let session = NativeSessionOwner
            .spawn(fixture(
                "head -c 131072 /dev/zero; head -c 98304 /dev/zero >&2; sleep 30",
                |_| {},
            ))
            .expect("unbounded-output fixture session");
        let pid = child_pid(&session);
        wait_for_both_streams_to_overflow(&session);

        let NativeSessionDisposition::Indeterminate(indeterminate) =
            session.retire_once(Duration::from_secs(2))
        else {
            panic!("truncated output minted retirement");
        };
        assert!(matches!(
            indeterminate.typed_fault,
            NativeIndeterminateFault::DriverTerminal(NativeDriverFault::OutputLimitExceeded {
                stdout_truncated_bytes: _,
                stderr_truncated_bytes: _,
                limit: MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM,
            })
        ));
        let containment =
            supervisor().take_settlement(indeterminate.quarantine, Duration::from_secs(2));
        let stdout = containment.driver.output.stdout.expect("stdout capture");
        let stderr = containment.driver.output.stderr.expect("stderr capture");
        assert_eq!(stdout.bytes.len(), MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM);
        assert_eq!(stderr.bytes.len(), MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM);
        assert!(stdout.truncated_bytes > 0);
        assert!(stderr.truncated_bytes > 0);
        let Err(NativeDriverFault::OutputLimitExceeded {
            stdout_truncated_bytes,
            stderr_truncated_bytes,
            limit,
        }) = containment.driver.terminal
        else {
            panic!("supervisor lost typed output-limit settlement");
        };
        assert_eq!(stdout_truncated_bytes, stdout.truncated_bytes);
        assert_eq!(stderr_truncated_bytes, stderr.truncated_bytes);
        assert_eq!(limit, MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM);
        wait_until_absent(pid);
    }

    #[test]
    fn both_stream_capture_algebras_record_exact_truncation() {
        let mut output = NativeSessionOutput::for_streams(true, true);
        let stdout_bytes = vec![b'o'; MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM + 7];
        let stderr_bytes = vec![b'e'; MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM + 11];
        output
            .stdout
            .as_mut()
            .expect("stdout capture")
            .capture(&stdout_bytes);
        output
            .stderr
            .as_mut()
            .expect("stderr capture")
            .capture(&stderr_bytes);

        let stdout = output.stdout.expect("stdout result");
        let stderr = output.stderr.expect("stderr result");
        assert_eq!(stdout.bytes.len(), MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM);
        assert_eq!(stderr.bytes.len(), MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM);
        assert_eq!(stdout.truncated_bytes, 7);
        assert_eq!(stderr.truncated_bytes, 11);
        assert!(stdout.bytes.iter().all(|byte| *byte == b'o'));
        assert!(stderr.bytes.iter().all(|byte| *byte == b'e'));
    }

    #[test]
    fn active_session_and_receipt_are_affine() {
        fn consume(_session: ActiveNativePgliteProcessSession) {}
        let _one_shot: fn(ActiveNativePgliteProcessSession) = consume;
        assert!(std::mem::needs_drop::<ActiveNativePgliteProcessSession>());
    }

    #[test]
    fn lifecycle_source_has_no_unbounded_blocking_io() {
        let source = include_str!("native_session.rs");
        assert!(!source.contains(concat!(".", "wait", "()")));
        assert!(!source.contains(concat!("read_to_", "end")));
        assert!(!source.contains(concat!("captured.bytes.", "extend_from_slice")));
        assert!(source.contains("MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM"));
    }
}
