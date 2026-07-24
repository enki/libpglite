# libpglite

Rust ownership boundary for an externally supervised native PGlite session.

## Current Law

Native PGlite is Linux-only and is not an in-process adapter. Its eventual
session owner is a systemd-owned durable broker plus one never-reused transient
service for each generation. The worker and all descendants remain in one
non-migratable unified cgroup-v2 subtree. Direct-worker identity uses a pidfd;
terminal absence requires `cgroup.kill` followed by the exact subtree's
`cgroup.events` reporting `populated 0`. A durable per-data-directory generation
ledger prevents reuse and preserves quarantine across broker or host restart.

The frozen execution boundary is:

```text
ActiveNativeSession::execute_once(self, NativeSelectedWork, deadline)
    -> NativeExecutionFuture
    -> Completed | Retaining | Indeterminate
```

Only `Completed` exposes bounded execution output. `Retaining` preserves the
same session and selected work with proof that dispatch did not occur.
`Indeterminate` transfers exact custody to the external supervisor and exposes
no output or retry authority. Generation and sequence correspondence, typed
transport, refusal, retry, cancellation, unwind, future/final drop, crash
recovery, and shutdown are all part of that one closed transition.

Unsupported platforms or Linux environments without the required systemd,
unified cgroup-v2, `cgroup.kill`, `cgroup.events`, pidfd, authenticated broker,
and durable-ledger proofs fail before selected work. There is no fallback and
no compatibility path.

The current `PgliteConfig`, string-carrying `PgliteError`, public output
ledger/drain DTOs, private `src/native_session.rs` process supervisor,
host-process `NativeWorkerEngine` and global permits, and current plugin ABI
symbols are legacy source awaiting deletion. They are not integration
authority. Historical ADRs record superseded designs only.

The complete frozen implementation and hostile-test law is in
[`docs/DURABLE-NATIVE-SESSION-REPAIR-CONTRACT.md`](docs/DURABLE-NATIVE-SESSION-REPAIR-CONTRACT.md).

No conforming native session implementation exists yet.
