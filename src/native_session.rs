//! Private host custody for one supervised native PGlite worker process.
//!
//! The process session is opaque and affine. The exact child, its dedicated
//! process group, and both output pipes stay in one custody value until exact
//! child reap and output settlement. Process cleanup and `Drop` cannot mint a
//! successful retirement receipt.

#![cfg(unix)]

use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

const NATIVE_WORKER_PROGRAM: &str = "libpglite-native-worker";

#[derive(Debug, Default)]
struct NativeSessionOwner {
    drop_settlements: Arc<Mutex<Vec<NativeCleanupDisposition>>>,
}

impl NativeSessionOwner {
    fn spawn_native(&self) -> Result<ActiveNativePgliteProcessSession, NativeSessionStartFault> {
        self.spawn(WorkerLaunch::Native)
    }

    fn spawn(
        &self,
        launch: WorkerLaunch,
    ) -> Result<ActiveNativePgliteProcessSession, NativeSessionStartFault> {
        let (mut command, launch_control) = launch.into_command();
        command.stdin(Stdio::null()).process_group(0);
        if launch_control.capture_stdout {
            command.stdout(Stdio::piped());
        }
        if launch_control.capture_stderr {
            command.stderr(Stdio::piped());
        }

        let child = command
            .spawn()
            .map_err(|source| NativeSessionStartFault::Spawn { source })?;
        // This single guard is installed immediately after spawn. Its custody
        // includes the child, the exact dedicated group identity, and both
        // output handles before any later setup can fail.
        let mut post_spawn = PostSpawnProcessGroupGuard::seal(
            child,
            Arc::clone(&self.drop_settlements),
            launch_control,
        );

        if post_spawn.custody().stdout.is_none() {
            return Err(post_spawn.contain_setup_fault(
                NativeSessionSetupFault::MissingPipedOutput(NativeOutputStream::Stdout),
            ));
        }
        if post_spawn.custody().stderr.is_none() {
            return Err(post_spawn.contain_setup_fault(
                NativeSessionSetupFault::MissingPipedOutput(NativeOutputStream::Stderr),
            ));
        }

        Ok(ActiveNativePgliteProcessSession {
            custody: Some(post_spawn.release()),
            drop_settlements: Arc::clone(&self.drop_settlements),
        })
    }
}

#[derive(Debug)]
enum WorkerLaunch {
    Native,
    #[cfg(test)]
    Fixture {
        command: Command,
        capture_stdout: bool,
        reaper_launch: ReaperThreadLaunch,
        injected_reap_failures: u8,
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
            Self::Fixture {
                command,
                capture_stdout,
                reaper_launch,
                injected_reap_failures,
            } => (
                command,
                LaunchControl {
                    capture_stdout,
                    capture_stderr: true,
                    reaper_launch,
                    injected_reap_failures,
                },
            ),
        }
    }
}

#[derive(Debug)]
struct LaunchControl {
    capture_stdout: bool,
    capture_stderr: bool,
    reaper_launch: ReaperThreadLaunch,
    #[cfg(test)]
    injected_reap_failures: u8,
}

impl LaunchControl {
    fn production() -> Self {
        Self {
            capture_stdout: true,
            capture_stderr: true,
            reaper_launch: ReaperThreadLaunch::System,
            #[cfg(test)]
            injected_reap_failures: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ReaperThreadLaunch {
    System,
    #[cfg(test)]
    RejectForTest,
}

#[derive(Debug)]
struct ActiveNativePgliteProcessSession {
    custody: Option<NativeProcessCustody>,
    drop_settlements: Arc<Mutex<Vec<NativeCleanupDisposition>>>,
}

impl Drop for ActiveNativePgliteProcessSession {
    fn drop(&mut self) {
        if let Some(custody) = self.custody.take() {
            transfer_to_independent_reaper(custody, Arc::clone(&self.drop_settlements));
        }
    }
}

#[derive(Debug)]
enum NativeSessionDisposition {
    Retired {
        sealed_receipt: NativeRetirementReceipt,
        final_output: NativeSessionOutput,
        worker_terminal: NativeWorkerTerminal,
        reaped_exit: ExitStatus,
    },
    Retaining {
        same_session: ActiveNativePgliteProcessSession,
        typed_pre_destructive_fault: NativePreDestructiveFault,
    },
    Indeterminate {
        typed_fault: NativeIndeterminateFault,
        partial_output: NativeSessionOutput,
        quarantine_evidence: NativeQuarantineEvidence,
    },
}

#[derive(Debug)]
struct NativeRetirementReceipt {
    _sealed: (),
}

#[derive(Debug)]
struct NativeWorkerTerminal {
    _sealed: (),
}

#[derive(Debug)]
enum NativePreDestructiveFault {
    WorkerRefusedRetirement { source: io::Error },
}

#[derive(Debug)]
enum NativeIndeterminateFault {
    WorkerTerminalUnavailable { source: io::Error },
    ProcessCleanup(NativeCleanupFault),
}

#[derive(Debug)]
struct NativeQuarantineEvidence {
    cleanup: NativeCleanupDisposition,
}

#[derive(Debug)]
enum NativeSessionStartFault {
    Spawn {
        source: io::Error,
    },
    PostSpawnSetup {
        fault: NativeSessionSetupFault,
        cleanup: NativeCleanupDisposition,
    },
}

#[derive(Debug)]
enum NativeSessionSetupFault {
    MissingPipedOutput(NativeOutputStream),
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

#[derive(Debug, Default)]
struct NativeCapturedOutput {
    bytes: Vec<u8>,
    read_fault: Option<io::Error>,
}

#[derive(Debug)]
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
    child: Child,
    process_group: NativeProcessGroupIdentity,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    reaper_launch: ReaperThreadLaunch,
    #[cfg(test)]
    injected_reap_failures: u8,
}

impl NativeProcessCustody {
    fn seal(mut child: Child, launch_control: LaunchControl) -> Self {
        let process_group = NativeProcessGroupIdentity::for_child(&child);
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        Self {
            child,
            process_group,
            stdout,
            stderr,
            reaper_launch: launch_control.reaper_launch,
            #[cfg(test)]
            injected_reap_failures: launch_control.injected_reap_failures,
        }
    }
}

#[derive(Debug)]
enum NativeCleanupDisposition {
    Reaped(NativeChildContainment),
    Retaining {
        custody: NativeProcessCustody,
        fault: NativeCleanupFault,
    },
}

#[derive(Debug)]
struct NativeChildContainment {
    child_pid: u32,
    process_group: NativeProcessGroupIdentity,
    group_kill: NativeGroupKillEvidence,
    reaped_exit: ExitStatus,
    final_output: NativeSessionOutput,
}

#[derive(Debug)]
enum NativeCleanupFault {
    ProcessGroupKill(NativeProcessGroupKillFault),
    Reap(NativeReapFault),
}

#[derive(Debug)]
enum NativeProcessGroupKillFault {
    PidOutOfRange { leader_pid: u32 },
    NegationOverflow { process_group: libc::pid_t },
    Os(io::Error),
}

#[derive(Debug)]
enum NativeReapFault {
    Os(io::Error),
    #[cfg(test)]
    Injected,
}

#[derive(Debug)]
struct NativeGroupKillEvidence {
    already_absent: bool,
}

#[derive(Debug)]
struct PostSpawnProcessGroupGuard {
    custody: Option<NativeProcessCustody>,
    drop_settlements: Arc<Mutex<Vec<NativeCleanupDisposition>>>,
}

impl PostSpawnProcessGroupGuard {
    fn seal(
        child: Child,
        drop_settlements: Arc<Mutex<Vec<NativeCleanupDisposition>>>,
        launch_control: LaunchControl,
    ) -> Self {
        Self {
            custody: Some(NativeProcessCustody::seal(child, launch_control)),
            drop_settlements,
        }
    }

    fn custody(&self) -> &NativeProcessCustody {
        self.custody
            .as_ref()
            .expect("post-spawn guard owns custody before release")
    }

    fn release(mut self) -> NativeProcessCustody {
        self.custody
            .take()
            .expect("post-spawn guard releases custody exactly once")
    }

    fn contain_setup_fault(&mut self, fault: NativeSessionSetupFault) -> NativeSessionStartFault {
        NativeSessionStartFault::PostSpawnSetup {
            fault,
            cleanup: cleanup_once(
                self.custody
                    .take()
                    .expect("post-spawn containment owns custody exactly once"),
            ),
        }
    }
}

impl Drop for PostSpawnProcessGroupGuard {
    fn drop(&mut self) {
        if let Some(custody) = self.custody.take() {
            transfer_to_independent_reaper(custody, Arc::clone(&self.drop_settlements));
        }
    }
}

fn transfer_to_independent_reaper(
    custody: NativeProcessCustody,
    drop_settlements: Arc<Mutex<Vec<NativeCleanupDisposition>>>,
) {
    let launch = custody.reaper_launch;
    let custody = Arc::new(Mutex::new(Some(custody)));

    if matches!(launch, ReaperThreadLaunch::System) {
        let reaper_custody = Arc::clone(&custody);
        let reaper_settlements = Arc::clone(&drop_settlements);
        if thread::Builder::new()
            .name("libpglite-native-reaper".to_owned())
            .spawn(move || settle_drop_custody(&reaper_custody, &reaper_settlements))
            .is_ok()
        {
            return;
        }
    }

    // Thread creation failure (including the hostile injected path) keeps the
    // same custody cell and settles synchronously; no child or output handle is
    // consumed by the failed closure launch.
    settle_drop_custody(&custody, &drop_settlements);
}

fn settle_drop_custody(
    custody: &Mutex<Option<NativeProcessCustody>>,
    drop_settlements: &Mutex<Vec<NativeCleanupDisposition>>,
) {
    let custody = custody
        .lock()
        .unwrap_or_else(|fault| fault.into_inner())
        .take()
        .expect("drop reaper receives custody exactly once");
    let settlement = cleanup_once(custody);
    drop_settlements
        .lock()
        .unwrap_or_else(|fault| fault.into_inner())
        .push(settlement);
}

fn cleanup_once(mut custody: NativeProcessCustody) -> NativeCleanupDisposition {
    let group_kill = match kill_process_group(&custody.process_group) {
        Ok(evidence) => evidence,
        Err(fault) => {
            return NativeCleanupDisposition::Retaining {
                custody,
                fault: NativeCleanupFault::ProcessGroupKill(fault),
            };
        }
    };

    let reaped_exit = match reap_child(&mut custody) {
        Ok(exit) => exit,
        Err(fault) => {
            return NativeCleanupDisposition::Retaining {
                custody,
                fault: NativeCleanupFault::Reap(fault),
            };
        }
    };

    let final_output = NativeSessionOutput {
        stdout: custody.stdout.take().map(capture_output),
        stderr: custody.stderr.take().map(capture_output),
    };
    NativeCleanupDisposition::Reaped(NativeChildContainment {
        child_pid: custody.child.id(),
        process_group: custody.process_group,
        group_kill,
        reaped_exit,
        final_output,
    })
}

fn kill_process_group(
    process_group: &NativeProcessGroupIdentity,
) -> Result<NativeGroupKillEvidence, NativeProcessGroupKillFault> {
    let pgid = libc::pid_t::try_from(process_group.leader_pid).map_err(|_| {
        NativeProcessGroupKillFault::PidOutOfRange {
            leader_pid: process_group.leader_pid,
        }
    })?;
    let target = pgid
        .checked_neg()
        .ok_or(NativeProcessGroupKillFault::NegationOverflow {
            process_group: pgid,
        })?;
    // SAFETY: `target` is the negative identity of the dedicated process group
    // established by `CommandExt::process_group(0)` for this exact child.
    let result = unsafe { libc::kill(target, libc::SIGKILL) };
    if result == 0 {
        return Ok(NativeGroupKillEvidence {
            already_absent: false,
        });
    }

    let source = io::Error::last_os_error();
    if source.raw_os_error() == Some(libc::ESRCH) {
        Ok(NativeGroupKillEvidence {
            already_absent: true,
        })
    } else {
        Err(NativeProcessGroupKillFault::Os(source))
    }
}

fn reap_child(custody: &mut NativeProcessCustody) -> Result<ExitStatus, NativeReapFault> {
    #[cfg(test)]
    if custody.injected_reap_failures > 0 {
        custody.injected_reap_failures -= 1;
        return Err(NativeReapFault::Injected);
    }

    loop {
        match custody.child.wait() {
            Ok(exit) => return Ok(exit),
            Err(source) if source.kind() == io::ErrorKind::Interrupted => continue,
            Err(source) => return Err(NativeReapFault::Os(source)),
        }
    }
}

fn capture_output(mut output: impl Read) -> NativeCapturedOutput {
    let mut captured = NativeCapturedOutput::default();
    if let Err(source) = output.read_to_end(&mut captured.bytes) {
        captured.read_fault = Some(source);
    }
    captured
}

#[cfg(test)]
mod tests {
    use super::*;
    use static_assertions::assert_not_impl_any;
    use std::fs;
    use std::path::Path;
    use std::time::{Duration, Instant};

    assert_not_impl_any!(
        ActiveNativePgliteProcessSession: Clone,
        Copy,
        Default,
        serde::Serialize,
        serde::de::DeserializeOwned
    );
    assert_not_impl_any!(
        NativeRetirementReceipt: Clone,
        Copy,
        Default,
        serde::Serialize,
        serde::de::DeserializeOwned
    );
    assert_not_impl_any!(
        NativeWorkerTerminal: Clone,
        Copy,
        Default,
        serde::Serialize,
        serde::de::DeserializeOwned
    );

    fn process_exists(pid: u32) -> bool {
        Path::new(&format!("/proc/{pid}")).exists()
    }

    fn sleeping_fixture() -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec sleep 30"]);
        command
    }

    fn fixture(
        command: Command,
        capture_stdout: bool,
        reaper_launch: ReaperThreadLaunch,
        injected_reap_failures: u8,
    ) -> WorkerLaunch {
        WorkerLaunch::Fixture {
            command,
            capture_stdout,
            reaper_launch,
            injected_reap_failures,
        }
    }

    fn take_drop_settlement(owner: &NativeSessionOwner) -> NativeCleanupDisposition {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(settlement) = owner
                .drop_settlements
                .lock()
                .unwrap_or_else(|fault| fault.into_inner())
                .pop()
            {
                return settlement;
            }
            assert!(
                Instant::now() < deadline,
                "native session drop settlement did not arrive"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_until_absent(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_exists(pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!process_exists(pid), "process {pid} remained alive");
    }

    #[test]
    fn hostile_partial_setup_kills_group_and_settles_output() {
        let owner = NativeSessionOwner::default();
        let fault = owner
            .spawn(fixture(
                sleeping_fixture(),
                false,
                ReaperThreadLaunch::System,
                0,
            ))
            .expect_err("missing stdout custody must reject the session mint");

        let NativeSessionStartFault::PostSpawnSetup {
            fault: NativeSessionSetupFault::MissingPipedOutput(NativeOutputStream::Stdout),
            cleanup: NativeCleanupDisposition::Reaped(containment),
        } = fault
        else {
            panic!("unexpected post-spawn fault: {fault:?}");
        };
        assert!(!containment.reaped_exit.success());
        assert!(containment.final_output.stdout.is_none());
        assert!(containment.final_output.stderr.is_some());
        assert_eq!(containment.child_pid, containment.process_group.leader_pid);
        wait_until_absent(containment.child_pid);
    }

    #[test]
    fn inherited_descendant_is_killed_with_dedicated_group_before_reap() {
        let owner = NativeSessionOwner::default();
        let directory = tempfile::tempdir().expect("fixture directory");
        let descendant_file = directory.path().join("descendant.pid");
        let mut command = Command::new("/bin/sh");
        command
            .env("LIBPGLITE_DESCENDANT_PID_FILE", &descendant_file)
            .args([
                "-c",
                "sleep 30 & echo $! > \"$LIBPGLITE_DESCENDANT_PID_FILE\"; wait",
            ]);
        let session = owner
            .spawn(fixture(command, true, ReaperThreadLaunch::System, 0))
            .expect("fixture session");
        let child_pid = session.custody.as_ref().expect("active custody").child.id();

        let deadline = Instant::now() + Duration::from_secs(5);
        while !descendant_file.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let descendant_pid: u32 = fs::read_to_string(&descendant_file)
            .expect("descendant pid record")
            .trim()
            .parse()
            .expect("numeric descendant pid");
        assert!(process_exists(descendant_pid));
        let child_pid_t = libc::pid_t::try_from(child_pid).expect("child pid_t");
        let descendant_pid_t = libc::pid_t::try_from(descendant_pid).expect("descendant pid_t");
        // SAFETY: both values were just observed as live kernel process IDs.
        let child_pgid = unsafe { libc::getpgid(child_pid_t) };
        // SAFETY: the descendant PID was emitted by the live fixture process.
        let descendant_pgid = unsafe { libc::getpgid(descendant_pid_t) };
        assert_eq!(child_pgid, child_pid_t);
        assert_eq!(descendant_pgid, child_pgid);

        drop(session);
        let NativeCleanupDisposition::Reaped(containment) = take_drop_settlement(&owner) else {
            panic!("group cleanup did not reap the exact child")
        };
        assert_eq!(containment.child_pid, child_pid);
        wait_until_absent(child_pid);
        wait_until_absent(descendant_pid);
    }

    #[test]
    fn reap_failure_retains_exact_child_group_and_both_output_handles() {
        let owner = NativeSessionOwner::default();
        let session = owner
            .spawn(fixture(
                sleeping_fixture(),
                true,
                ReaperThreadLaunch::RejectForTest,
                1,
            ))
            .expect("fixture session");
        let child_pid = session.custody.as_ref().expect("active custody").child.id();
        drop(session);

        let NativeCleanupDisposition::Retaining {
            custody,
            fault: NativeCleanupFault::Reap(NativeReapFault::Injected),
        } = take_drop_settlement(&owner)
        else {
            panic!("injected reap failure did not retain exact custody")
        };
        assert_eq!(custody.child.id(), child_pid);
        assert_eq!(custody.process_group.leader_pid, child_pid);
        assert!(custody.stdout.is_some());
        assert!(custody.stderr.is_some());

        let NativeCleanupDisposition::Reaped(containment) = cleanup_once(custody) else {
            panic!("retained custody did not settle on exact reap retry")
        };
        assert_eq!(containment.child_pid, child_pid);
        assert!(containment.final_output.stdout.is_some());
        assert!(containment.final_output.stderr.is_some());
        wait_until_absent(child_pid);
    }

    #[test]
    fn rejected_reaper_thread_spawn_falls_back_without_losing_custody() {
        let owner = NativeSessionOwner::default();
        let session = owner
            .spawn(fixture(
                sleeping_fixture(),
                true,
                ReaperThreadLaunch::RejectForTest,
                0,
            ))
            .expect("fixture session");
        let child_pid = session.custody.as_ref().expect("active custody").child.id();
        drop(session);

        let NativeCleanupDisposition::Reaped(containment) = take_drop_settlement(&owner) else {
            panic!("synchronous reaper fallback did not retain settlement")
        };
        assert_eq!(containment.child_pid, child_pid);
        assert!(containment.final_output.stdout.is_some());
        assert!(containment.final_output.stderr.is_some());
        wait_until_absent(child_pid);
    }

    #[test]
    fn active_session_has_affine_group_and_output_custody() {
        fn consume(_session: ActiveNativePgliteProcessSession) {}
        let _one_shot_consumer: fn(ActiveNativePgliteProcessSession) = consume;
        assert!(std::mem::needs_drop::<ActiveNativePgliteProcessSession>());
    }
}
