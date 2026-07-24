# Durable Native Session Repair Contract

Status: frozen implementation contract; native implementation is not present
Date: 2026-07-24
Source topology frozen at: `d71b6c055c8664205999e46b3122b45c882f7620`

This contract supersedes the native-session contract previously recorded in
this file. It is the only current integration law for native PGlite. Historical
ADRs describe deleted designs and are not compatibility requirements.

## Product And Owner

The product is one externally supervised native PGlite session generation. The
session is not an in-process Swarm adapter and is not authority to enter the
linked PGlite runtime in the host process.

The Linux owner is an external, systemd-owned `libpglite-native-broker` plus one
never-reused transient service for each session generation. The broker owns
generation admission, typed transport, the durable data-directory ledger,
worker identity, cgroup containment, execution correspondence, cancellation,
shutdown, settlement, and quarantine. The client owns only affine handles to
that external state.

There is no supported native session on any other topology. Unsupported
platforms and Linux environments that refuse one of the required proofs fail
admission before `NativeSelectedWork` is accepted. There is no in-process,
process-group-only, unsupervised daemon, dynamic-library, Wasm, or best-effort
fallback.

## Frozen Semantic Boundary

The first execution boundary is exactly:

```rust
impl ActiveNativeSession {
    pub fn execute_once(
        self,
        work: NativeSelectedWork,
        deadline: NativeDeadline,
    ) -> NativeExecutionFuture;
}

impl Future for NativeExecutionFuture {
    type Output = NativeExecutionSettlement;
}

pub enum NativeExecutionSettlement {
    Completed(NativeCompletedExecution),
    Retaining(NativeRetainingExecution),
    Indeterminate(NativeIndeterminateExecution),
}
```

`ActiveNativeSession`, `NativeSelectedWork`, the future, and every settlement
product are non-`Clone`, non-`Copy`, non-serde, private-field affine products.
They expose no generation, sequence, pid, pidfd, unit, cgroup, data-directory,
socket, worker, ledger, or transport selector.

- `Completed` is minted only for the exact admitted generation and sequence
  after the broker durably commits the matching worker completion. It contains
  the successor `ActiveNativeSession` and is the only variant from which the
  bounded `NativeExecutionOutput` can be observed.
- `Retaining` contains the same session and same selected work. It is minted
  only when the broker durably proves that the exact sequence did not reach the
  worker dispatch commit. `NativeRetainingExecution::retry(self, deadline)`
  consumes that custody and returns another `NativeExecutionFuture`; there is
  no parts/getter route to remint either input.
- `Indeterminate` means execution may have occurred or absence/completion could
  not be proven. It contains a typed fault and opaque durable-supervisor
  recovery custody. It contains no output, active session, or retryable work.
  Only a consuming broker recovery operation may later settle that custody.

PostgreSQL protocol-level success and error responses are completed execution
output. Transport, admission, worker crash, containment, correspondence,
durability, cancellation, and shutdown failures are typed native faults; they
never become string status, JSON, authored result cargo, empty output, or a
default session.

`NativeSelectedWork` is produced by the finite typed work-selection operation,
not by deserializing or constructing a generation/sequence DTO. The selected
work is bounded before admission. The broker binds it once to the session's
next sequence and persists that binding before worker dispatch.

## Exact Correspondence And Commit Law

Generation identifiers and work sequence numbers are broker-private facts.
Every data directory has one durable monotonically advancing generation ledger;
every active generation has one monotonically advancing execution sequence.
Neither value is supplied or compared by the public client.

The broker's durable state machine is:

```text
generation admitted
  -> sequence reserved with selected-work digest
  -> transport accepted
  -> worker dispatch committed
  -> exact worker completion committed
  -> Completed and next sequence

generation admitted
  -> sequence reserved
  -> durable proof of no dispatch
  -> Retaining with the same session and work

transport accepted or dispatch uncertain
  -> completion/absence not proven
  -> Indeterminate and durable quarantine custody
```

The worker accepts a command only when its private service generation, expected
next sequence, broker-issued capability, and ledger binding all match. A stale,
foreign, skipped, or duplicate generation/sequence is a typed protocol fault
and cannot execute. A duplicate completion cannot advance the ledger or release
output twice. A response with mismatched correspondence poisons the generation,
triggers containment, and settles `Indeterminate`.

All fallible validation and durable staging precede the single dispatch commit.
After that commit, the selected work cannot return as `Retaining`. It becomes
`Completed` only through exact completion correspondence; every other terminal
path remains under external supervisor custody as `Indeterminate`.

## Typed Transport

Client-to-broker and broker-to-worker transport use private, bounded, framed
Unix `SOCK_SEQPACKET` channels with peer-credential validation. The wire schema
is a closed typed algebra with explicit schema version, frame kind, maximum
length, and typed decode/refusal faults. It has distinct admission, execute,
cancel, shutdown, acceptance, refusal, completion, and quarantine messages.

The broker-worker channel is created and passed by the broker to the exact
transient service. The worker cannot accept a replacement client connection.
The client never sends a pid, cgroup path, systemd unit name, generation,
sequence, output path, or caller-minted completion receipt as authority.

Raw C pointers, integer status codes, ownership-neutral byte buffers, exported
drain functions, and the current `abi/plugin-v3.symbols` inventory do not define
this transport. No C ABI is frozen by this contract. A future external ABI must
preserve this closed algebra and custody exactly; it cannot preserve current
symbols for compatibility.

## Linux Supervisor Topology

Admission succeeds only after the broker proves all of the following:

- systemd is the service manager and the broker is running as its configured
  durable service, with an authenticated manager connection;
- the host uses the unified cgroup-v2 hierarchy and provides `cgroup.kill` and
  readable `cgroup.events` for the generation service;
- pidfds are supported and the broker can open one for the direct worker;
- the data-directory ledger and its parent directory can be atomically written,
  `fsync`ed, locked, and recovered;
- the broker socket peer and service credentials match policy; and
- the worker service cannot migrate itself or descendants out of its cgroup.

For each admitted generation, the broker creates one uniquely named transient
service. Neither its unit name nor generation is ever reused, including after a
failed start. systemd places the direct worker and every descendant in one
generation cgroup. The worker receives no cgroup delegation, writable cgroupfs,
or privilege that could migrate a process; all descendants remain in that
subtree.

The broker opens and retains a pidfd for the direct worker and binds it to the
systemd invocation and generation ledger before admission completes. A numeric
pid is diagnostic only. `kill(pid, 0)`, pid-file matching, process-name matching,
and process-group identity never prove worker identity or absence.

Retirement, cancellation containment, crash recovery, final drop, and system
shutdown use the same destructive transition:

1. durably mark the generation closing or indeterminate;
2. request `cgroup.kill` for the exact generation subtree;
3. await the direct-worker pidfd terminal state;
4. read `cgroup.events` until `populated 0` for that exact subtree;
5. persist and `fsync` the terminal ledger state; and
6. only then release the data-directory lock or mint an absence receipt.

Direct-worker exit is not subtree absence. systemd unit inactivity, a reaped
leader, EOF, socket closure, a process-group probe, or a deadline is also not
absence. If `populated 0` cannot be observed, the data directory remains
quarantined and the settlement is `Indeterminate`.

## Durable Data-Directory Ledger

The broker is the sole writer of a private ledger beneath each data directory.
The ledger durably binds directory identity, broker boot/invocation identity,
never-reused generation, transient service invocation, worker pidfd evidence,
next sequence, selected-work digest, dispatch state, bounded output spool,
settlement, and quarantine state. File replacement and state transitions use
write, file `fsync`, atomic rename, and parent-directory `fsync` before an
acknowledgement is emitted.

On broker restart or host boot, recovery scans every nonterminal generation
before admitting that data directory. It reconnects only to the exact systemd
invocation when correspondence can be proven; otherwise it kills the recorded
generation cgroup and requires `populated 0`. Missing, corrupt, stale, foreign,
or contradictory ledger/service facts quarantine the directory. Quarantine is
durable and has no automatic delete, pid rematch, generation reuse, or fresh
init fallback.

Output is drained continuously into a broker-owned bounded spool so a blocked
or disconnected client cannot deadlock the worker. Overflow is recorded as a
typed `OutputLimitExceeded` execution fault, the generation is contained, and
the settlement is `Indeterminate`; no truncated output is released. The spool
is released only through `Completed` with exact generation/sequence proof.

## Producer To Settlement SCC

| Phase | Owning product/operation | Required transition |
| --- | --- | --- |
| Admission | systemd broker plus durable data-directory ledger | Prove the Linux environment, reserve a never-reused generation and service, establish the pidfd/cgroup/ledger binding, then mint `ActiveNativeSession`; refusal occurs before selected work. |
| Producer | typed work-selection owner | Consume one bounded typed request into affine `NativeSelectedWork`; no public generation or sequence constructor exists. |
| Client handoff | `ActiveNativeSession::execute_once` | Consume session and work, reserve the exact next sequence, and return a future only after the broker durably owns the handoff or a ready typed retaining settlement. |
| Client transport | private client/broker frame algebra | Authenticate the broker peer, transfer the sealed work once, and receive only typed acceptance/refusal/settlement frames. |
| Durable supervisor | `libpglite-native-broker` | Persist generation/sequence correspondence, own cancellation and disconnects, dispatch once, capture bounded output, and settle or quarantine. |
| Service containment | never-reused systemd transient generation service | Keep the direct worker and descendants in the non-migratable unified cgroup-v2 subtree. |
| Worker | private broker/worker command owner | Validate exact generation/sequence/capability, execute once, and return one matching typed completion or typed worker fault. |
| Settlement | broker ledger commit | Mint `Completed` with output and successor session, `Retaining` with the same inputs and proof of no dispatch, or `Indeterminate` with external recovery custody. |
| Shutdown | broker containment operation | Stop admission, kill the exact cgroup, prove pidfd exit plus `populated 0`, persist terminal state, and only then release the directory. |

This table is one semantic SCC. The implementation cannot land a client facade,
transport DTO, worker binary, systemd unit, or output reader as independently
authoritative infrastructure.

## Refusal, Cancellation, Unwind, Drop, And Shutdown

- Admission refusal is a typed `NativeAdmissionFault` such as unsupported
  platform, refused systemd/cgroup/pidfd policy, broker authentication failure,
  ledger durability failure, data-directory busy, or quarantine present. It
  happens before selected work and cannot fall back.
- Execution refusal becomes `Retaining` only with durable proof of no dispatch.
  Retry consumes the retaining product and cannot change generation, work, or
  reserved sequence.
- `NativeExecutionFuture::cancel(self, deadline)` consumes the future and uses
  the same broker settlement. A proven pre-dispatch cancellation may retain the
  exact inputs; an exact already-committed completion may return `Completed`;
  every unresolved race is `Indeterminate`. Cancellation never returns empty
  successful output.
- Client unwind and future drop close only the local handle. Once handoff is
  acknowledged, the external broker continues to own and settle the work. Drop
  cannot mint `Completed`, return `Retaining`, or synchronously kill by pid.
- Drop of an active session requests broker shutdown and abandons only the
  client handle. The broker ledger and systemd service retain custody if the
  client disappears. Final drop cannot release the data directory.
- Worker unwind, abort, signal death, broker disconnect, and malformed reply
  cause durable indeterminate settlement and cgroup containment unless an exact
  completion was already durably committed.
- Broker shutdown stops new admissions, persists all executing generations,
  contains every generation service, and waits for the absence proof. If its
  deadline expires or the broker itself is killed, systemd still owns the
  generation services and boot recovery keeps their data directories
  quarantined until the same proof completes.

## Forbidden Integration Shapes

The implementation must delete, not wrap, alias, deprecate, or preserve:

- public `PgliteConfig`, `PgliteResult`, string-carrying `PgliteError`, and the
  public backend-output record/ledger/drain DTO family in `src/lib.rs`;
- `src/native_session.rs`, `ActiveNativePgliteProcessSession`, its process-group
  supervision, its in-process `OnceLock` supervisor, and its public-law role;
- `NativeWorkerEngine`, `NativeRuntimeLifecycle`, `NativeLifecycleOwner`,
  `NativeActivePermit`, the global lifecycle permit, `ACTIVE_TRANSPORT`, the
  global stdio-capture permit, and host-process PGlite entry in
  `native/src/lib.rs`;
- `plugin_abi`, `LIBPGLITE_PLUGIN_ABI_VERSION`,
  `LIBPGLITE_PLUGIN_ABI_V3_SYMBOLS`, `abi/plugin-v3.symbols`, current or former
  plugin start/execute/retire/cancel/release symbols, and compatibility symbol
  inventories;
- raw `execute_protocol(&mut self, &[u8]) -> Result<Vec<u8>, _>`, borrowed
  shutdown, blind destroy, public output drains, output getters on retaining or
  indeterminate products, `into_parts`, DTOs, callback drivers, and caller-minted
  receipts;
- pid, pid-file, process-group, service-name, cgroup-path, generation, sequence,
  hash, or data-directory getters used to reconstruct session authority;
- `cfg` branches that return a string “not linked/not implemented” fault after
  accepting selected work; and
- Linux fallbacks that bypass systemd, unified cgroup-v2, `cgroup.kill`,
  `cgroup.events populated=0`, pidfd identity, or durable quarantine.

Historical ADR text may remain as history, but no current README, contract,
manifest, preflight, test, or exported API may cite it as integration authority.

## Edit Gate And Exact First Positive Edit

- Bucket: `POSITIVE`, external native session owner move.
- Owner boundary: from host-process globals and `src/native_session.rs` to the
  systemd broker, transient generation service, and durable broker ledger.
- Selected input: affine `NativeSelectedWork` accepted with the exact active
  session and next broker-owned sequence.
- Output/state: `Completed | Retaining | Indeterminate` exactly as frozen above.
- First stale caller: every import of `PgliteConfig`, `PgliteError`,
  `PgliteBackendOutputLedger`, or current plugin ABI inventory.
- Tripwire terms: `NativeWorkerEngine`, `NativeLifecycleOwner`,
  `NativeActivePermit`, `ACTIVE_TRANSPORT`, `native_process_lifecycle`,
  `PgliteBackendOutputLedger`, `LIBPGLITE_PLUGIN_ABI_V3_SYMBOLS`,
  `ActiveNativePgliteProcessSession`, and `take_backend_output`.

After the required dual-path red tests exist, the exact first positive source
edit is in `native/src/lib.rs`: replace the declaration beginning
`struct NativeWorkerEngine` and the adjacent `NativeRuntimeLifecycle`,
`NativeTransport`, `ACTIVE_TRANSPORT`, and process-global sequence definitions
with the real affine client products headed by `pub struct ActiveNativeSession`
and the consuming `execute_once(self, NativeSelectedWork, NativeDeadline) ->
NativeExecutionFuture` implementation. That hunk must speak the private typed
broker transport and must contain no stub, guessed C ABI, string error, fallback,
or host-process PGlite call. Do not begin by patching `src/native_session.rs` or
by adding another carrier around the current engine.

## Migration And Deletion Order

1. Add focused Rust state-machine tests and Linux broker/worker integration
   fixtures that fail for the missing external-supervisor law at one
   pre-implementation SHA.
2. Remove `libpglite-native`'s dependency on the legacy root facade types and
   perform the exact first positive edit in `native/src/lib.rs`.
3. Implement the private typed client/broker and broker/worker algebras, durable
   ledger, broker executable, transient-service launcher, pidfd binding, cgroup
   absence proof, bounded output spool, and closed settlement products as one
   SCC.
4. Add systemd service/package assets and the real Linux hostile-test harness;
   refuse unsupported or incomplete environments before work admission.
5. Move the linked PGlite FFI/runtime code behind the per-generation worker
   executable. Delete all host-process callback globals and lifecycle permits.
6. Delete `src/native_session.rs` and its process-group supervisor/tests. Delete
   `PgliteConfig`, `PgliteError`, `PgliteResult`, public output ledgers/drains,
   and legacy conformance tests from the root facade.
7. Delete `plugin_abi`, `abi/plugin-v3.symbols`, current ABI preflight claims,
   stale feature flags, and every current/former compatibility symbol or loader.
8. Migrate the sole integration caller directly to the affine Rust session
   boundary. No old/new shim or compatibility release is permitted.
9. Run tripwire searches, focused parallel Rust tests, real systemd/cgroup-v2
   integration tests, workspace checks, and release/package searches at the
   same post-implementation SHA.

## Required Hostile Tests

The implementation must add these repo-owned tests. Unit/state-machine tests
run in parallel with the normal Rust test runner; Linux integration tests use
the Lane-built broker and worker under real systemd and unified cgroup-v2.

### Focused Rust Tests

- `execute_once_is_affine_and_output_exists_only_on_completed`
- `retaining_retry_preserves_exact_session_work_and_sequence`
- `foreign_stale_skipped_and_duplicate_correspondence_are_typed_faults`
- `duplicate_completion_cannot_advance_or_release_output_twice`
- `cancel_before_dispatch_retains_and_cancel_after_dispatch_never_remints_work`
- `future_unwind_and_drop_leave_accepted_work_in_broker_custody`
- `output_overflow_is_indeterminate_and_never_returns_truncated_output`
- `shutdown_receipt_requires_pidfd_exit_and_populated_zero`
- `unsupported_platform_and_refused_linux_preflight_accept_no_selected_work`

### Linux Integration Tests

- Crash the worker before dispatch acknowledgement, during execution, and after
  writing completion but before the client reply. Restart the broker and prove
  no redispatch, exact recovery when committed, and quarantine otherwise.
- Crash the broker at each ledger transition. Prove systemd retains the
  generation service and restart recovery neither reuses the generation nor
  releases the data directory without absence proof.
- Force numeric PID reuse with a hostile replacement process. Prove the retained
  pidfd identifies only the direct worker and the replacement is neither
  signalled nor accepted as completion/absence evidence.
- Fork a descendant that ignores ordinary termination. Prove `cgroup.kill`
  reaches it and no shutdown/retirement receipt is minted before the exact
  generation's `cgroup.events` reports `populated 0`.
- Cancel before acceptance, after acceptance but before dispatch, during worker
  execution, after completion commit, and while the client disconnects. Prove
  the closed settlement and one-shot custody in each race.
- Flood stdout and stderr independently and together beyond the bound while the
  client stops reading. Prove continuous draining, typed overflow,
  containment, no truncated output, and no deadlock.
- Inject stale and foreign generation capabilities and duplicate, skipped,
  reordered, and replayed sequence commands/completions. Prove the worker does
  not execute them and the broker never advances or releases output.
- Exercise explicit shutdown, final active-session drop, future drop, worker
  crash, broker crash, and system service stop. Prove durable quarantine on
  incomplete settlement and data-directory release only after pidfd exit,
  `cgroup.kill`, and `populated 0`.
- Run admission with no systemd manager, hybrid/legacy cgroups, missing
  `cgroup.kill`, unreadable `cgroup.events`, unavailable pidfd, writable worker
  cgroup migration, unauthenticated broker peer, and an unwritable/corrupt
  ledger. Each case must fail before selected work and must show no fallback
  process.

This documentation commit supplies no implementation evidence. The future
implementation must record the common red SHA, common green SHA, exact Lane
binaries, commands, and results required by the repository's dual-path TDD law.
