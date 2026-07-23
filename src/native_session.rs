//! Private host custody for one supervised native PGlite worker process.
//!
//! The process session is opaque and affine. It can only leave the active
//! state by being consumed into the closed disposition below. The worker
//! protocol will supply the retirement receipt and terminal record in the
//! next checkpoint; process cleanup and `Drop` cannot manufacture either.

use std::io;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

const NATIVE_WORKER_PROGRAM: &str = "libpglite-native-worker";

#[derive(Debug)]
struct NativeSessionOwner;

impl NativeSessionOwner {
    fn spawn_native(&self) -> Result<ActiveNativePgliteProcessSession, NativeSessionStartFault> {
        self.spawn(WorkerLaunch::Native)
    }

    fn spawn(
        &self,
        launch: WorkerLaunch,
    ) -> Result<ActiveNativePgliteProcessSession, NativeSessionStartFault> {
        let (mut command, capture) = launch.into_command();
        command.stdin(Stdio::null());
        if capture.stdout {
            command.stdout(Stdio::piped());
        }
        if capture.stderr {
            command.stderr(Stdio::piped());
        }

        let child = command
            .spawn()
            .map_err(|source| NativeSessionStartFault::Spawn { source })?;
        // Installed immediately after `spawn`: no fallible host setup can
        // strand a child between process creation and the affine session mint.
        let mut post_spawn = PostSpawnKillReapGuard::new(child);

        if post_spawn.child_mut().stdout.is_none() {
            return Err(post_spawn.contain_setup_fault(
                NativeSessionSetupFault::MissingPipedOutput(NativeOutputStream::Stdout),
            ));
        }
        if post_spawn.child_mut().stderr.is_none() {
            return Err(post_spawn.contain_setup_fault(
                NativeSessionSetupFault::MissingPipedOutput(NativeOutputStream::Stderr),
            ));
        }

        Ok(ActiveNativePgliteProcessSession {
            child: Some(post_spawn.release()),
        })
    }
}

#[derive(Debug)]
enum WorkerLaunch {
    Native,
    #[cfg(test)]
    FixtureWithoutStdout(Command),
    #[cfg(test)]
    Fixture(Command),
}

impl WorkerLaunch {
    fn into_command(self) -> (Command, OutputCapturePlan) {
        match self {
            Self::Native => (
                Command::new(NATIVE_WORKER_PROGRAM),
                OutputCapturePlan::both(),
            ),
            #[cfg(test)]
            Self::FixtureWithoutStdout(command) => (
                command,
                OutputCapturePlan {
                    stdout: false,
                    stderr: true,
                },
            ),
            #[cfg(test)]
            Self::Fixture(command) => (command, OutputCapturePlan::both()),
        }
    }
}

#[derive(Debug)]
struct OutputCapturePlan {
    stdout: bool,
    stderr: bool,
}

impl OutputCapturePlan {
    const fn both() -> Self {
        Self {
            stdout: true,
            stderr: true,
        }
    }
}

#[derive(Debug)]
struct ActiveNativePgliteProcessSession {
    child: Option<Child>,
}

impl Drop for ActiveNativePgliteProcessSession {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            // The private Option exists only to move custody out of `Drop`; no
            // parts/getter surface can expose an empty active session.
            transfer_to_independent_reaper(Arc::new(Mutex::new(Some(child))));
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
        output: NativeSessionOutput,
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
    ReapFailed { source: io::Error },
}

#[derive(Debug)]
struct NativeQuarantineEvidence {
    child_pid: u32,
    kill_fault: Option<io::Error>,
    reap_fault: Option<io::Error>,
}

#[derive(Debug)]
enum NativeSessionStartFault {
    Spawn {
        source: io::Error,
    },
    PostSpawnSetup {
        fault: NativeSessionSetupFault,
        containment: NativeChildContainment,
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
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

#[derive(Debug)]
struct NativeChildContainment {
    child_pid: u32,
    kill_fault: Option<io::Error>,
    reaped: Result<NativeReapedChild, io::Error>,
}

#[derive(Debug)]
struct NativeReapedChild {
    exit: ExitStatus,
    output: NativeSessionOutput,
}

#[derive(Debug)]
struct PostSpawnKillReapGuard {
    child: Option<Child>,
}

impl PostSpawnKillReapGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn child_mut(&mut self) -> &mut Child {
        self.child
            .as_mut()
            .expect("post-spawn guard owns its child before release")
    }

    fn release(mut self) -> Child {
        self.child
            .take()
            .expect("post-spawn guard releases its child exactly once")
    }

    fn contain_setup_fault(&mut self, fault: NativeSessionSetupFault) -> NativeSessionStartFault {
        NativeSessionStartFault::PostSpawnSetup {
            fault,
            containment: terminate_and_reap(
                self.child
                    .take()
                    .expect("post-spawn containment owns its child exactly once"),
            ),
        }
    }
}

impl Drop for PostSpawnKillReapGuard {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            let _ = terminate_and_reap(child);
        }
    }
}

fn transfer_to_independent_reaper(custody: Arc<Mutex<Option<Child>>>) {
    let reaper_custody = Arc::clone(&custody);
    if thread::Builder::new()
        .name("libpglite-native-reaper".to_owned())
        .spawn(move || reap_child_custody(&reaper_custody))
        .is_err()
    {
        reap_child_custody(&custody);
    }
}

fn reap_child_custody(custody: &Mutex<Option<Child>>) {
    let child = custody
        .lock()
        .unwrap_or_else(|fault| fault.into_inner())
        .take();
    if let Some(child) = child {
        let _ = terminate_and_reap(child);
    }
}

fn terminate_and_reap(mut child: Child) -> NativeChildContainment {
    let child_pid = child.id();
    let kill_fault = child.kill().err();
    let reaped = child.wait_with_output().map(|output| NativeReapedChild {
        exit: output.status,
        output: NativeSessionOutput {
            stdout: output.stdout,
            stderr: output.stderr,
        },
    });
    NativeChildContainment {
        child_pid,
        kill_fault,
        reaped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use static_assertions::assert_not_impl_any;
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

    #[cfg(target_os = "linux")]
    fn process_exists(pid: u32) -> bool {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }

    #[cfg(target_os = "linux")]
    fn sleeping_fixture() -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec sleep 30"]);
        command
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn hostile_partial_setup_after_spawn_is_killed_and_reaped() {
        let owner = NativeSessionOwner;
        let fault = owner
            .spawn(WorkerLaunch::FixtureWithoutStdout(sleeping_fixture()))
            .expect_err("missing stdout custody must reject the session mint");

        let NativeSessionStartFault::PostSpawnSetup {
            fault: NativeSessionSetupFault::MissingPipedOutput(NativeOutputStream::Stdout),
            containment,
        } = fault
        else {
            panic!("unexpected post-spawn fault: {fault:?}");
        };
        assert!(containment.kill_fault.is_none());
        let reaped = containment.reaped.expect("child must be reaped");
        assert!(!reaped.exit.success());
        assert!(!process_exists(containment.child_pid));
        assert!(reaped.output.stdout.is_empty());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn dropping_active_session_transfers_child_to_reaper_without_a_receipt() {
        let owner = NativeSessionOwner;
        let session = owner
            .spawn(WorkerLaunch::Fixture(sleeping_fixture()))
            .expect("fixture process becomes an active opaque session");
        let pid = session
            .child
            .as_ref()
            .expect("active session owns its child")
            .id();
        drop(session);

        let deadline = Instant::now() + Duration::from_secs(5);
        while process_exists(pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!process_exists(pid), "independent reaper left child {pid}");
    }

    #[test]
    fn active_session_has_affine_cleanup_custody() {
        fn consume(_session: ActiveNativePgliteProcessSession) {}
        let _one_shot_consumer: fn(ActiveNativePgliteProcessSession) = consume;
        assert!(std::mem::needs_drop::<ActiveNativePgliteProcessSession>());
    }
}
