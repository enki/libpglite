# Durable Native Session Current-Main Independent Review

Verdict: **PRESERVE THE LINK CHECKPOINT; REJECT CUMULATIVE COMPOSITION**

Review date: 2026-07-25

## Reviewed tree

- Current `origin/master` and merge base: `be97861e7156432c39297aa8388753c8fba12f1c`.
- Producer preservation ref: `origin/preserve/libpglite-supervised-native-session-scc-20260725` at `b4cc3cc5d4f43fcb5f7898af39dcc217d41d7842`.
- Native link correction in that chain: `85322286b6370bddc05f5aee378c85228e9e11b0`.
- Current-main review transplant before this evidence commit: `56835c07c1a4815dbabf48f2a487b727fbba7acf`.
- Cumulative delta: 13 commits, 30 files, 3,829 insertions, and 4,230 deletions.
- Review Lane: `/home/ubuntu/bridge-ops/dev-worktrees/libpglite-native-session-current-main-review-20260725`.
- Review Cargo target: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-5`.

The preservation ref is remotely advertised at the stated tip, contains the
stated correction, and transplants without conflict onto the exact current
master tip. The link correction is preservation-worthy: the prepared backend
archive excludes PostgreSQL's standalone `main.o`, the native trap object
supplies the one `progname` definition needed by the retained backend objects,
and the patched-source cache now reverse-checks the complete patch set beneath
the native build ceiling before reuse.

## Composition-rejecting findings

1. The release-path linked-runtime preflight is not a runtime proof. The linked
   worker's `probe-linked-runtime` command delegates to `runtime::available`,
   which returns true solely when `LIBPGLITE_POSTGRES_PREFIX` is present
   (`native/src/bin/libpglite-native-worker.rs` lines 24-31 and 307-309). It
   does not verify the prefix, `initdb`, `postgres`, or engine initialization.
   The independently built linked worker returned exit 0 with
   `LIBPGLITE_POSTGRES_PREFIX=/definitely/not/a/postgres/prefix`. Conversely,
   the checked-in broker service supplies only `LIBPGLITE_NATIVE_WORKER` and no
   Postgres prefix (`native/systemd/libpglite-native-broker.service` lines
   8-10), so an installed service using the checked-in environment reaches
   `systemd_preflight` without the one value that the probe requires. The
   production preflight can therefore falsely accept an unusable prefix and
   the checked-in service can never establish the claimed linked-runtime
   readiness without undeclared external environment configuration.

2. A successfully created transient generation is not under complete broker
   custody during launch. `launch_generation` starts `systemd-run` at
   `native/src/bin/libpglite-native-broker.rs` lines 598-620, then performs an
   unbounded listener accept and hello receive at lines 621-623. It does not
   durably record the service unit, invocation, PID, or cgroup until lines
   634-650. Every accept stall, malformed hello, capability-file removal
   failure, property failure, missing cgroup control, or pidfd failure in that
   interval occurs after systemd may own a live generation but before the
   caller has a `GenerationWorker` that `contain_generation` can consume. The
   admission and recovery callers only quarantine the ledger on this error
   (`native/src/bin/libpglite-native-broker.rs` lines 136-142 and 211-217).
   They cannot validate, kill, or prove terminal absence for the launched unit.
   No focused test exercises a post-`systemd-run`, pre-handle fault or timeout.

3. The real Linux fixture does not reach the linked lifecycle SCC in this
   environment and is not ready to do so merely by granting authorization. It
   fails first at its outer `systemd-run` invocation with `Interactive
   authentication required`, before broker execution or admission. That first
   failure is environmental. However, the fixture passes only
   `LIBPGLITE_NATIVE_WORKER` into the broker unit and omits
   `LIBPGLITE_POSTGRES_PREFIX` (`native/tests/fixtures/durable_supervisor_linux.sh`
   lines 22-29), while its data directory is created as the invoking user at
   line 20 and the broker requires ownership by the distinct confined worker
   account before generation launch. The test also covers only admit plus idle
   shutdown. It does not execute linked startup/protocol/shutdown work or the
   launch-failure, crash, restart, cancellation, and recovery programs needed
   to close the lifecycle SCC.

The required correction is a finite launch owner that stages and durably binds
the unit identity before any blocking handshake, bounds the handshake, and on
every post-launch failure validates the invocation/cgroup, contains the whole
generation, and records pidfd-plus-cgroup terminal absence. The runtime probe
must validate the actual installed prefix and linked engine prerequisites, and
the service/fixture must explicitly carry that validated prefix. Hostile tests
must inject each post-launch failure and run real linked work through recovery.

## Independent command evidence

- `python3 scripts/test-prepare-native-pglite-link.py`: exit 0; 15 passed.
- Unlinked focused command, default parallelism:
  `cargo nextest run -p libpglite-native --lib --bins --test native_session_state_machine`:
  exit 0; 26 passed.
- Linked build command using the producer's immutable manifest SHA-256
  `722ae1db17714391bb188c6f1b11d202cae4ee05d41e39e62f55f1814b11f669`:
  exit 0.
- Review-Lane linked worker:
  `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-5/debug/libpglite-native-worker`;
  SHA-256 `038be525bae66b039270359ca919143ac63efad37097536518b45c9096d3c929`.
- Linked worker probe with the prepared Postgres prefix: exit 0.
- Linked focused command with `LIBPGLITE_NATIVE_LINK_PGLITE=1`, the exact
  manifest, and prepared Postgres prefix, default parallelism: exit 0; 26
  passed.
- Linked workspace `cargo check --workspace --all-targets` with the same
  inputs: exit 0; warnings only.
- Linked Linux fixture with the same build inputs: exit 100; one failed;
  `Failed to start transient service unit: Interactive authentication required.`
  The failure occurs at fixture line 22, before broker admission.
- Invalid-prefix probe:
  `LIBPGLITE_POSTGRES_PREFIX=/definitely/not/a/postgres/prefix <review-worker> probe-linked-runtime`:
  exit 0, confirming the false-positive preflight.
- `git diff --check be97861e7156432c39297aa8388753c8fba12f1c...56835c07c1a4815dbabf48f2a487b727fbba7acf`:
  exit 0.

## Evidence ruling

The checkpoint evidence contains no false GREEN or composition claim. It
correctly calls itself bounded checkpoint evidence and records the Linux test
as failed. Its narrower claims that the native archive links, the review-built
worker probes under the prepared environment, and the focused tests pass are
reproduced. The final sentence attributing the remaining fixture block only to
noninteractive transient-unit authority is incomplete because the invalid
runtime probe, undeclared service/fixture prefix, data-directory ownership, and
post-launch custody seams remain. Preserve the ref and this review evidence;
do not compose the cumulative runtime delta.
