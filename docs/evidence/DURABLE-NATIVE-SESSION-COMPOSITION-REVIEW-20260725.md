# Durable Native Session Cumulative Composition Review

Verdict: **COMPOSITION REJECT**

Review date: 2026-07-25

## Reviewed tree

- Base/master: `be97861e7156432c39297aa8388753c8fba12f1c`
- Candidate: `5318df2da5ab7a623f66b87313b7babff2d72937`
- Candidate ref: `origin/preserve/libpglite-supervised-native-session-scc-20260725`
- Merge base: `be97861e7156432c39297aa8388753c8fba12f1c`
- Cumulative delta: 23 paths, 2,666 insertions, 4,249 deletions
- Review Lane: `/home/ubuntu/bridge-ops/dev-worktrees/libpglite-supervised-native-session-checkpoint-review-20260725`
- Review Cargo target: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-10`

The cumulative tree has the intended external broker/transient-worker shape,
affine public client products, private generation and sequence facts, bounded
typed seqpacket frames, a durable ledger, pidfd plus cgroup-v2 absence checks,
a systemd service asset, and the major legacy facade/plugin/process-supervisor
deletions. Those useful pieces are not independently composable because the
accepted-work custody SCC remains open at the seams below.

## Rejecting seams

1. Accepted-work disconnect, cancellation, worker failure, and `Drop` do not
   preserve one durable terminal settlement. In
   `native/src/bin/libpglite-native-broker.rs`, worker `POLLHUP`/`POLLERR` is
   never handled, while client HUP enters a blocking worker `recv` (lines
   225-295). A dead or hung worker can therefore strand the broker and the
   `Dispatched` ledger indefinitely. Worker refusal, malformed correspondence,
   and overflow only write `Quarantined` and return without containment (lines
   318-367); worker receive errors escape without even that transition. The
   cancellation path writes `Quarantined`, then `contain_generation` overwrites
   it with `Closing` and finally `Terminal` (lines 252-263 and 471-507), losing
   the indeterminate settlement/recovery state. On the client side,
   `NativeIndeterminateExecution` contains only a zero-sized local token and no
   consuming broker recovery operation (`native/src/lib.rs` lines 297-310 and
   417-425).

2. The durable dispatch boundary is ordered after actual dispatch. The broker
   sends `WorkerCommand` at lines 195-208, after which the worker may execute,
   and only then persists `DurableState::Dispatched` at lines 209-222. A broker
   crash in that window leaves a durable `Reserved` record for work that may
   already have executed. This violates the frozen all-fallible-staging-before-
   dispatch law and prevents exact restart correspondence.

3. The corrected spool commit is locally durable but is not the required
   continuous broker-owned spool or recoverable completion. The worker buffers
   the whole response in its process-local `Vec` and sends one final frame
   (`native/src/bin/libpglite-native-worker.rs` lines 282-324 and 357-370); the
   broker writes `output.spool` only after receiving that whole completion
   (`native/src/bin/libpglite-native-broker.rs` line 369). Restart recovery
   treats even `Completed` as a generic nonterminal generation, kills it, and
   advances the ledger to `Terminal` without reading or validating the spool or
   re-settling exact output (lines 518-560). Thus crash-after-completion-before-
   reply loses the required recoverable completion.

4. Retaining retry does not preserve the original typed operation. The client
   converts every broker-reserved retry to wire `Kind::Retry`; the broker hashes
   only the payload and forwards `Kind::Retry` as the worker operation. The
   worker accepts only `ExecuteStartup`, `ExecuteProtocol`, and
   `ExecuteShutdown`, so a real reserved retry becomes a runtime refusal. The
   digest also does not bind the original request kind. The current broker
   never emits `Retaining`, so the passing retry test is an API-shape proof, not
   an executable correspondence proof.

5. The transient worker is not proven non-migratable. `systemd-run` supplies
   `Delegate=no`, `ProtectControlGroups=yes`, and `NoNewPrivileges=yes`, but it
   starts the worker with the broker's root identity and no user/capability or
   system-manager access restriction. A root worker/descendant can ask systemd
   to create another unit even without writing cgroupfs directly. In addition,
   the full capability is passed in process argv and a prefix is embedded in
   the observable unit name (`native/src/bin/libpglite-native-broker.rs` lines
   392-426), so the claimed private capability boundary is not established.

6. Restart refusal is safe in several cases but incomplete as the frozen
   durable-recovery algebra. Missing systemd properties and missing generation
   cgroup controls escape recovery before a durable `Quarantined` transition;
   corrupt ledger parsing likewise prevents a quarantine record. The ledger
   does not bind a durable data-directory identity. These are required
   missing/corrupt/foreign-fact quarantine cases, not effects of the current
   authorization wall.

7. Deletion and evidence closure are incomplete. `native/Cargo.toml` retains
   the empty legacy `internal-adapter` feature. `docs/README.md` still claims
   the deleted `scripts/preflight-native-session-release.sh` is current and
   that current source carries an admitted ABI inventory. The real Linux test
   covers only admission followed by idle shutdown; the required crash,
   cancellation, duplicate/replay, overflow, restart, descendant, pid-reuse,
   and hostile-preflight programs are absent. The Lane-built worker also exits
   `1` from `probe-linked-runtime`, so systemd authorization would expose a
   second preflight refusal rather than a GREEN fixture.

## Evidence correction review

The RED correction in
`docs/evidence/DURABLE-NATIVE-SESSION-RED-20260725.md` is accurate and bounded:
it removes the unsupported assigned-target-directory claim while preserving
the common source SHA, commands, exit codes, and missing-symbol diagnostics.

The checkpoint correction in
`docs/evidence/DURABLE-NATIVE-SESSION-CHECKPOINT-20260725.md` is also accurate:
it retracts the invalid hierarchy-root `cgroup.kill` preflight conclusion,
records the later `Interactive authentication required` refusal, and explicitly
states that there is no GREEN record. This review found no false GREEN claim.
The authorization refusal is environmental evidence only and does not mask or
excuse the source-level rejecting seams above.

## Commands and results at the candidate SHA

- `cargo check --workspace --all-targets` through the assigned Lane: exit 0.
- `cargo nextest run -p libpglite-native --lib --test native_session_state_machine`
  through the assigned Lane, default parallelism: exit 0; 10 passed.
- `cargo nextest run -p libpglite-native --bin libpglite-native-broker completion_spool_is_durable_before_completed_ledger_commit`
  through the assigned Lane, default parallelism: exit 0; 1 passed.
- `cargo nextest run -p libpglite-native --test durable_supervisor_linux`
  through the assigned Lane: exit 100; 1 failed; `systemd-run` reported
  `Interactive authentication required` before broker admission.
- Lane-built worker `probe-linked-runtime`: exit 1; linked PGlite runtime
  unavailable.
- `git diff --check be97861e7156432c39297aa8388753c8fba12f1c...5318df2da5ab7a623f66b87313b7babff2d72937`:
  exit 0.
- Frozen tripwire symbols and deleted legacy paths: clean. Public API search
  found no public generation, sequence, pidfd, cgroup, unit, capability,
  data-directory, socket, ledger, worker, or path selector.

Lane-built binary evidence:

- Broker SHA-256: `2c16af4ab49f76e19f54565fd694982f98bfa418396bf7dd4e0bb7e3e556eccf`
- Worker SHA-256: `3238333967085029914e8b49f3cd51622537b85625a82d78bcba748e96e876db`

These structural and focused passes do not authorize composition. Repair must
close the full accepted-work custody, atomic dispatch, continuous/recoverable
spool, exact retry, non-migration, durable quarantine, and hostile-test seams
before a new cumulative composition review.
