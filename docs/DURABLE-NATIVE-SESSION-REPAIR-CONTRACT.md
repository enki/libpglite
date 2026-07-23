# Durable Native Session Repair Contract

Status: implementation contract
Date: 2026-07-23
Independent topology review: approved by the frozen lifecycle-law review in
`origin/libpglite-lifecycle-law-doc-20260723` (`81515d58`)

## Edit Gate

- Bucket: `POSITIVE`, native supervised process lifecycle owner move.
- First source edit: replace `src/native_session.rs` cleanup helpers with the
  consuming `ActiveNativePgliteProcessSession::retire_once` transition.
- Owner boundary: private `NativeSessionOwner` and its process-wide durable
  `NativeSessionSupervisor`.

## Repair Contract

- Selected input: one opaque `ActiveNativePgliteProcessSession` containing the
  exact generation's child, dedicated process group, output driver, channels,
  stdout, stderr, deadlines, and data-directory generation custody.
- Consuming owner: private `NativeSessionOwner::retire_once` implementation.
- Output product/state: exactly one closed `NativeSessionDisposition`:
  `Retired`, `Retaining`, or `Indeterminate`.
- Final observation owner: `Retired` owns the terminal receipt and complete
  output; `Indeterminate` owns its typed fault and supervisor quarantine ticket.
- One-shot proof: the active session and receipt are non-`Clone`, non-`Copy`,
  non-serde private products; `retire_once(self, deadline)` takes the sole
  custody and `Retaining::retry(self, deadline)` consumes that same custody.
- Existing typed fault: private `NativePreDestructiveFault`,
  `NativeIndeterminateFault`, `NativeCleanupFault`, and `NativeDriverFault`.
- Forbidden old shape removed: ABI v2 raw buffers/string status, borrowed
  runtime shutdown, blind destroy, detachable output drain, callback driver,
  `DriverGuard`, public protocol/runtime parts, and compatibility aliases.
- First stale caller: the ABI-v2 `DynamicPgliteRuntime` loader and plugin export
  inventory.
- Tripwire terms: `LIBPGLITE_PLUGIN_ABI_VERSION: u32 = 2`,
  `LibpglitePluginBuffer`, `LibpglitePluginStatus`,
  `libpglite_plugin_runtime_shutdown`,
  `libpglite_plugin_runtime_destroy`,
  `libpglite_plugin_runtime_take_backend_output`, `connect_with_driver`,
  `DriverGuard`, `into_parts`, `read_to_end`, and `Child::wait`.

## Same-Owner Decision Gate

- Facts: the child/group/output handles are owned by
  `ActiveNativePgliteProcessSession`; terminal driver/channel/EOF facts are
  owned by its exact private output driver.
- Proposed owner: `NativeSessionOwner`, because it admits both products and can
  consume them without getters, callbacks, raw handles, or DTO parts.
- Access proof: the complete custody is one private move-only struct; retirement
  and supervision operate inside `src/native_session.rs`.
- Rejected owners: the dynamic loader, plugin C caller, tokio-postgres client,
  output drain, and host application each lack one or more private facts and
  would require a raw bridge or caller-chosen driver proof.
- Decision: `edit here` applied to the landed private lifecycle repair only.
  The ABI-v3 ownership decision is superseded by the arbitration resolution
  below: move the complete session owner into `native/src/session.rs`.

## Semantic Abstraction Gate

- Unit: one supervised native PGlite process session generation.
- Selected input: `ActiveNativePgliteProcessSession`.
- Receipt/Fault: sealed `NativeRetiredSession`, exact-session
  `NativeRetainingSession`, or terminal `NativeIndeterminateSession`.
- Private phases: process-group signaling, bounded `try_wait` reap, output
  polling, driver completion channel, join, EOF proof, and quarantine retry.
- Too low: pid/group getters, output parts, driver guards, callback receipts,
  and raw ABI status are rejected.
- Too high: a generic backend/session/workflow trait and a placeholder Wasm
  variant are rejected.
- First source edit: make `retire_once` consume the active owner product and
  move every post-destructive failure to the durable supervisor.

## Abstraction Check

- Job: settle one admitted native generation without losing selected work.
- Temptation: expose child, driver, output, or terminal fields so separate
  callers can coordinate shutdown.
- Abstraction: the closed `NativeSessionDisposition` algebra and private
  durable supervisor ticket.
- Why: only this unit owns every fact needed to prove retirement or preserve a
  retry/quarantine.
- Forgery: all constructors and fields remain private and move-only.
- Selector Leak: pid, process group, driver handle, output handle, channel,
  directory generation, and terminal receipt are never public selectors.
- Fault Settlement: lifecycle failures are typed native faults, never authored
  result cargo or JSON/string status.

## Complete Transition Approval

- Producer/correspondence: guarded spawn creates the child group and admits the
  exact output driver before returning the active session.
- Sole consumer: `retire_once`; explicit cancellation delegates to the same
  consuming transition.
- Lossless paths: pre-signal refusal returns the exact session; every later
  deadline, fault, panic, cancellation, or drop submits the complete custody to
  `NativeSessionSupervisor`.
- Fallibility/commit: all process observation and first signaling happen before
  the retirement receipt; the receipt is minted only after exact reap, both
  EOFs, completion-channel close, and successful driver join.
- Dependency/privacy: the landed lifecycle repair stays inside the root crate's
  private owner module and exposes no parts, callback, borrowed mint, or
  friend-crate API. The frozen ABI-v3 implementation moves that complete owner,
  rather than projecting its private facts, as specified below.
- Destruction: `Drop` can only submit custody to the supervisor; it has no
  retirement-success constructor.
- Linearity: `Option::take` at each guard boundary transfers custody exactly
  once; returned retaining authority is the original value.
- Callback: no caller closure, trait object, or host-supplied driver participates.
- Driver trait: none.
- Correspondence: the implementation never rematches a pid, group, output
  handle, or driver receipt supplied by a caller.
- Public shape: the lifecycle algebra is private; sibling crates cannot match,
  copy, replay, or mint its authority.

## ABI Cut

The only future release path admitted by contract is ABI v3. The signature,
typed envelope, allocation custody, and worker transport are now frozen by
`abi/libpglite-plugin-v3.h` and the arbitration resolution below. The current
source tree still does not implement, link, or publish the shared library or
worker: implementation remains unadmitted until the recorded owner move and
acceptance gates are complete. ABI v2 raw buffer/status ownership and its
shutdown/destroy/output-drain symbol family are deleted rather than retained
behind errors or aliases. Future Wasm compatibility means only that a future
isolated worker may implement this same private algebra after providing its own
hostile evidence; this repair adds no Wasm code or backend-selection surface.

## Correction Delta Contract

- Bucket: `POSITIVE`, complete native process-group/session containment and the
  stale shared-library release-surface hard cut. Worker executable linking and
  the six-symbol ABI-v3 implementation remain unadmitted pending execution of
  the frozen arbitration resolution below.
- First source edit: make process-group absence, independently of leader reap,
  a required fact before `NativeRetiredSession` or
  `NativeChildContainment` can be constructed.
- Owner boundary: landed custody ends at `NativeSessionOwner` and
  `NativeSessionSupervisor`. The next implementation bucket moves that complete
  custody into `native/src/session.rs`; `libpglite-native-worker` and ABI
  linking remain unadmitted until the move and its executable gates pass.
- Selected input: the exact `NativeProcessCustody`, including its child handle,
  dedicated process-group identity, output driver, pipes, and retry control.
- Output product/state: `Retired` only after leader reap plus process-group
  absence plus driver/channel/EOF proof; otherwise exact custody remains with
  `Indeterminate` supervision and automatic retry.
- Final observation owner: the private retired or supervisor containment
  record; neither exposes a pid, group, driver, output part, or reconstructible
  lifecycle selector.
- One-shot proof: group probing and escalation mutate only the same custody;
  no handle, disposition, or retry input is cloned or reconstructed.
- Existing typed fault: group-probe and deadline failures settle through the
  existing process-cleanup/indeterminate fault families.
- Forbidden old shape removed: leader-reap-as-group-proof, manual-only pending
  retry, nonexistent plugin package/features/scripts in release preflight,
  unbounded backend capture reads, and an inventory without packaged ABI data.
- First stale caller: release preflight's deleted dynamic-plugin build and test
  commands.
- Tripwire terms: `dynamic-loading`, `client-tokio-postgres`,
  `libpglite-plugin-native`, `test-plugin-build-rs.py`, bare `read_to_end`, and
  package archives missing `abi/plugin-v3.symbols`.

## ABI-v3 Arbitration Resolution

Status: frozen contract; runtime implementation and release admission remain
pending.

Provenance:

- Oracle completed as response
  `resp_0bf2c2369a8b0b7c006a624e904128819982013f330bdad8ea` in session
  `libpglite-abi-v3-arbitratio`.
- Fable completed its substantive review as agent `125f0eb6`, session
  `125f0eb6-d990-4201-8595-8919a7a89484`; its final plan-file write alone was
  denied by the read-only review lane.
- Arbitration decision: adopt the Oracle supervised-session topology and reject
  the Fable in-worker engine ABI.

### Resolved Edit Gate

- Target: frozen ABI-v3 lifecycle algebra + exact C ABI + exact worker protocol
  -> one supervised native session release product.
- Previous attempted/rejected first source edit: guessed pointer/status/envelope
  exports in `native/src/lib.rs`.
- Resolution product: `abi/libpglite-plugin-v3.h` is the canonical ABI-v3 C
  header; this section freezes its ownership, transport, and acceptance laws.
- Decision: `move ownership`.
- First runtime source edit after this contract freeze: move the complete
  process-session custody and durable supervisor from `src/native_session.rs`
  into new `native/src/session.rs`, while replacing the root module with the
  affine link-time ABI client in the same owner-move bucket.
- Current admission: no ABI export, shared-library crate type, worker binary,
  link path, package surface, or release claim is admitted by this document-only
  freeze.

### Same-Owner Decision

- Target: ABI request + exact process/transport custody -> typed disposition.
- Facts: requests and opaque handle identity enter at the C boundary; child,
  process-group, request/response pipes, stderr driver, liveness pipe, deadline,
  quarantine, and retirement evidence belong to one supervised session.
- Proposed owner: the shared library's private `native/src/session.rs`, because
  it can consume every fact and return one finite disposition without exposing
  pid, group, fd, driver, or quarantine parts.
- Access proof: ownership moves with the complete private session/supervisor
  implementation. The root crate calls only the six link-time symbols, and the
  worker receives only fixed inherited fds and bounded frames.
- Rejected owners: a root facade plus a sibling engine library would require two
  lifecycle owners; an engine-exporting library would let any linker bypass the
  process supervisor; the worker alone cannot prove host-side reap, group
  absence, pipe EOF, or driver join.
- Decision: `move ownership` into `native/src/session.rs`.

### Frozen Product Topology

- The shared library exports exactly the six names in
  `abi/plugin-v3.symbols`. It owns worker resolution and spawn, the dedicated
  process group, binary transport, cancellation, quarantine, and the only
  operation that may mint the complete `RETIRED` proof.
- Root `src/native_session.rs` becomes an affine link-time ABI client. It does
  not dynamically load symbols or reconstruct session authority from raw
  process facts.
- `libpglite-native-worker` owns `NativeWorkerEngine` and the linked PostgreSQL
  backend. It exports none of the six `libpglite_plugin_*` symbols.
- PostgreSQL backend objects and backend symbols belong to the worker, not the
  shared library. The package co-locates the library, worker, Postgres prefix,
  ABI header, and symbol inventory.

This topology is the highest concrete semantic unit: one supervised native
PGlite process-session generation. A worker-engine ABI is too low because its
`RETIRED` result cannot prove process-group absence, leader reap, pipe EOF, or
driver join.

### Frozen C ABI

ABI v3 supports the selected 64-bit little-endian Unix release targets. Every
field has fixed width; there is no `size_t`, C enum field, bool, callback,
string, JSON value, descriptor, function table, or dynamically looked-up
symbol in the ABI. `abi/libpglite-plugin-v3.h` is canonical. The prototypes are:

```c
uint32_t libpglite_plugin_abi_version(void);

LibpglitePluginSessionDisposition libpglite_plugin_session_start(
    const LibpglitePluginSessionStartRequest *request);

LibpglitePluginSessionDisposition libpglite_plugin_session_execute(
    LibpglitePluginSessionHandle **session_io,
    const LibpglitePluginSessionExecuteRequest *request);

LibpglitePluginSessionDisposition libpglite_plugin_session_retire(
    LibpglitePluginSessionHandle **session_io,
    const LibpglitePluginSessionTerminalRequest *request);

LibpglitePluginSessionDisposition libpglite_plugin_session_cancel(
    LibpglitePluginSessionHandle **session_io,
    const LibpglitePluginSessionTerminalRequest *request);

void libpglite_plugin_session_disposition_release(
    LibpglitePluginSessionDisposition *disposition);
```

The frozen LP64 layouts are:

| Type | Size | Alignment |
|---|---:|---:|
| `LibpglitePluginSessionStartRequest` | 48 | 8 |
| `LibpglitePluginSessionExecuteRequest` | 64 | 8 |
| `LibpglitePluginSessionTerminalRequest` | 48 | 8 |
| `LibpglitePluginSessionDisposition` | 96 | 8 |

The plugin assigns each nonzero generation; callers never mint generations.
Generation zero is reserved and wraparound cannot reuse it. Every admitted call
has a nonzero correlation strictly greater than the last correlation admitted
for that generation. The plugin validates pointer identity in its live registry
before dereferencing the opaque handle.

`session_start` borrows `data_dir_fd` for the call, validates and duplicates it,
spawns the exact packaged worker, and returns the sole handle and plugin-minted
generation. The fd is selected input, not a path or configuration projection.
Every request deadline is a nonzero absolute `CLOCK_MONOTONIC` nanosecond value.

`session_execute` exclusively mutably borrows `*session_io`. `EXECUTED` and
pre-selection `REFUSED` leave the slot unchanged; `INDETERMINATE` revokes it and
writes `NULL`. Retire and cancel are consuming: `RETAINING` preserves the exact
pointer and generation, while `RETIRED` and `INDETERMINATE` write `NULL`.

The disposition is returned by value. Only `EXECUTED` may carry up to 16 MiB of
authored PostgreSQL bytes. PostgreSQL ErrorResponse bytes remain authored cargo,
not runtime faults. The opaque release token is checked in a plugin-owned
registry: a `NULL` disposition and unknown, previously released, or zero tokens
are no-ops; releasing a copied disposition frees known custody at most once. A
token is never dereferenced or freed based on caller contents. Release zeroes
the caller's 96-byte disposition and never releases a live session.

### Exhaustive C Disposition Matrix

Every returned disposition has `struct_size == 96`, `abi_version == 3`, and
zero `reserved` fields. No flag bit outside the five named header flags is
valid. Fault domain and fault code are either both zero or both nonzero; every
nonzero pair must name a defined code in its domain. The following matrix is
closed:

| Kind | Exact flags | `session` | PostgreSQL bytes | `release_token` | Fault | `retirement_proof` | Generation/correlation |
|---|---|---|---|---|---|---|---|
| `INVALID` | `0` | `NULL` | `NULL`, `0` | `NULL` | none | `0` | both `0`; released storage only, never returned |
| `STARTED` | `HAS_SESSION` | non-`NULL`, sole new handle | `NULL`, `0` | `NULL` | none | `0` | both nonzero; plugin generation and admitted Start correlation |
| `EXECUTED`, empty | `0` | `NULL` | `NULL`, `0` | `NULL` | none | `0` | selected nonzero generation and correlation |
| `EXECUTED`, cargo | `HAS_POSTGRES_BYTES | RELEASE_REQUIRED` | `NULL` | non-`NULL`, `1..=16777216` | non-`NULL`, registered | none | `0` | selected nonzero generation and correlation |
| `REFUSED` | `0` | `NULL` | `NULL`, `0` | `NULL` | defined nonzero domain and code | `0` | selected generation or `0` before selection; readable request correlation or `0` |
| `RETAINING` | `0` | `NULL` | `NULL`, `0` | `NULL` | defined nonzero domain and code | `0` | selected nonzero generation and correlation; `*session_io` remains bitwise exact |
| `RETIRED` | `TERMINAL` | `NULL` | `NULL`, `0` | `NULL` | none | exactly `0x7f` | selected nonzero generation and correlation; `*session_io == NULL` |
| `INDETERMINATE` | `TERMINAL | SUPERVISED` | `NULL` | `NULL`, `0` | `NULL` | defined nonzero domain and code | `0` | selected nonzero generation and correlation; `*session_io == NULL` |

Only `STARTED` carries `session`; Retaining authority remains in the caller's
unchanged `SessionHandle **` slot. Only nonempty `EXECUTED` carries authored
bytes or a release token. Only `RETIRED` carries proof. `SUPERVISED` appears
only on `INDETERMINATE`, and `TERMINAL` appears only on `RETIRED` or
`INDETERMINATE`. Any other kind, flag, pointer/length, token, fault, proof, or
lineage combination is a malformed plugin result and cannot be interpreted as
success.

### Root Affine Client Shutdown and Drop

The root client owns exactly one non-`Clone`, non-`Copy` state:

```text
ActiveClient {
    handle: Option<NonNull<LibpglitePluginSessionHandle>>,
    generation: NonZeroU64,
    next_correlation: NonZeroU64,
    preadmitted_cancel_reaper_ticket,
}
```

The reaper ticket is allocated and admitted before Start may return success, so
Drop never needs a new allocation, thread, callback, or queue admission to
preserve selected custody. Every operation reserves one strictly greater
correlation before entering FFI and passes a local raw pointer slot by
`SessionHandle **`.

For execute, the client validates the complete disposition matrix and the raw
slot before accepting an outcome. `EXECUTED` or `REFUSED` requires the raw slot
to remain bitwise equal to the input handle. `INDETERMINATE` requires `NULL`.
Authored bytes are copied into Rust-owned observation storage before the client
calls `libpglite_plugin_session_disposition_release`. Every returned
disposition, including malformed and cargo-free results, is passed to release
exactly once by the receiving call frame.

Explicit `retire_once(self, deadline)` consumes the client and calls
`libpglite_plugin_session_retire(&mut raw, &request)`:

- `RETAINING` requires the exact unchanged raw pointer and generation. After
  disposition release, the client reconstructs the same affine owner with the
  already-reserved reaper ticket; retry consumes it with a new correlation and
  deadline.
- `RETIRED` requires `raw == NULL`, exact flags, no fault/cargo/session/token,
  and all seven retirement proof bits. After disposition release, no authority
  remains.
- `INDETERMINATE` requires `raw == NULL`, the exact terminal/supervised flags,
  a typed fault, and zero proof. After disposition release, custody exists only
  in the shared-library supervisor.
- Any invalid kind/field combination or forbidden raw-slot transition is never
  retirement success. If the raw slot remains non-`NULL`, the client transfers
  the exact handle to its cancellation reaper; if it is `NULL`, the client
  reports a typed malformed-ABI Indeterminate outcome.

`Drop` never calls cooperative retire and never discards a live handle. It
atomically moves the exact handle, generation, next correlation, and preadmitted
ticket into the process-wide cancellation reaper. Each reaper attempt uses a
new correlation, a finite absolute `CLOCK_MONOTONIC` deadline, and
`libpglite_plugin_session_cancel(&mut raw, &request)`, then releases the returned
disposition exactly once. `RETAINING` preserves and automatically reschedules
the bitwise-identical handle with bounded backoff; `RETIRED` and
`INDETERMINATE` require `NULL` and end root custody. Thus every individual
cancellation attempt is bounded while Retaining work remains durably owned and
retried rather than dropped.

### Survivable Native Parent-Death Sentry

Process death is an independent containment path owned by a minimal sentry
process outside the target worker's process group. The shared library creates
the worker pipes, an `O_CLOEXEC` parent-liveness pipe, and a `SOCK_CLOEXEC`
sentry control/receipt channel, then launches the exact packaged worker
executable in private sentry mode. The sentry receives the liveness read end as
fd `4` and the control channel as fd `5`; `dup2` admission clears close-on-exec
only for that sentry exec. On entry, the sentry immediately sets `FD_CLOEXEC`
on fd `4` and fd `5` before any fork or target exec.

The sentry, not the dying host and not an in-group worker thread, spawns the
engine worker as leader of a new dedicated process group. It closes fd `4` and
fd `5` in the target child before target exec, so neither the engine worker nor
any backend descendant can inherit the liveness or sentry-control endpoints.
The liveness write end remains `FD_CLOEXEC` and is owned only by exact
shared-library session custody. No forked child, unrelated host exec, target
worker, or backend descendant retains a duplicate that could suppress EOF.
On Linux the sentry installs `PR_SET_CHILD_SUBREAPER` before spawning the target
so an orphaned backend descendant is reparented to the still-live sentry and can
be reaped as part of group closeout.

The sentry returns an armed receipt only after the target process group exists,
the target endpoints are closed in the sentry, and its own liveness/control fds
are sealed. `OPEN` cannot be sent and `STARTED` cannot be returned before that
receipt. If setup fails earlier, the sentry contains the not-yet-admitted target
group before reporting failure.

On parent-liveness EOF, the sentry remains outside the target group and performs
`kill(-pgid, SIGKILL)`. It reaps the target group leader and, on Linux, reaps
reparented group descendants before repeatedly probing `kill(-pgid, 0)` until
`ESRCH` proves process-group absence. It remains live and retains the exact pgid
and child custody until that proof completes; it never exits merely because the
leader exited or was reaped. A leader-only `kill(pid, SIGKILL)`, any
`PR_SET_PDEATHSIG(SIGKILL)` lifecycle shortcut, or leader `waitpid` success is
forbidden as parent-death containment because each can leave a descendant alive
in the group.

On orderly retirement, the same sentry reaps the leader, proves group absence,
and returns one sealed receipt over fd `5`; the shared-library owner consumes
that receipt with its request/response/stderr terminal facts before setting the
seven C retirement proof bits. On host death there is no receipt consumer, so
the sentry exits only after the same group-absence proof. Parent-death
containment does not depend on Rust Drop, the request stream, worker
responsiveness, engine locks, or disposition release.

This sentry is private native containment, not part of the C ABI or portable
worker-frame semantics. It adds no ABI field, flag, callback, selector, or
descriptor. A future isolated WebAssembly worker must provide equivalent
whole-isolate terminal containment through its own owner mechanism; it does not
inherit Unix fd, pid, pgid, signal, fork, or sentry requirements.

The first parent-death source action in the recorded owner-move bucket is in
`native/src/session.rs`: create private `NativeParentDeathSentryCustody` and the
finite `spawn_sentry_and_admit_target_group` operation, then move Start onto
that operation. The custody owns the sentry child, liveness write end, fd `5`
control channel, target-group identity, and sealed armed/terminal receipts as
one non-`Clone` product. No direct engine-worker spawn may remain beside it. The
next edit adds the sentry entry to `libpglite-native-worker`; engine admission
stays unreachable until the armed receipt is consumed.

### Frozen Worker Protocol

Every stdin/stdout frame has one 64-byte little-endian header:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 8 | magic bytes `LPG3WRK\0` |
| 8 | 2 | protocol version, exactly `3` |
| 10 | 2 | header size, exactly `64` |
| 12 | 2 | operation |
| 14 | 2 | flags |
| 16 | 4 | body length, at most `16777216` |
| 20 | 2 | disposition kind; zero in requests |
| 22 | 2 | fault domain; zero in requests |
| 24 | 4 | fault code; zero in requests |
| 28 | 4 | reserved, zero |
| 32 | 8 | generation |
| 40 | 8 | correlation |
| 48 | 8 | absolute `CLOCK_MONOTONIC` deadline in nanoseconds |
| 56 | 8 | reserved, zero |

Operations are `1 = OPEN`, `2 = EXECUTE`, and `3 = RETIRE`. Flags are
`0x0001 = RESPONSE` and `0x0002 = TERMINAL`; every other bit is zero. There is
no Cancel frame. Cancellation belongs to the supervisor and uses process-group
termination so it remains effective when the worker is deadlocked, malformed,
or no longer reading stdin.

Engine-worker fd `0` is the request stream, fd `1` the response stream, fd `2`
bounded diagnostics, and fd `3` the duplicated data-directory fd. Fds `4` and
`5` are closed before engine-worker exec. They belong only to the out-of-group
native sentry described above; they never enter worker framing or backend
execution.

`OPEN` admits the plugin-minted generation. `EXECUTE` carries exactly one opaque
PostgreSQL protocol byte sequence. The first successful execute must contain an
authentic PostgreSQL StartupMessage; only the worker-engine layer parses it for
the user and database needed by `NativeWorkerEngine`. No host id, path, user,
database, environment map, Postgres-prefix injection, JSON, or configuration DTO
appears in the ABI or worker framing. `RETIRE` requests and responses have no
body.

### Exhaustive Worker Frame Matrix

Every response echoes the request operation, generation, correlation, and
deadline. Request `kind`, `fault_domain`, and `fault_code` are zero. Success
responses have zero fault domain/code; fault responses have a defined nonzero
pair. Every reserved field and every unlisted flag bit is zero. The following
operation, direction, and flag combinations are exhaustive:

| Operation | Direction/outcome | Exact flags | Kind | Body length | Fault |
|---|---|---|---|---:|---|
| `OPEN` | request | `0` | `0` | `0` | none |
| `OPEN` | response/start | `RESPONSE` | `STARTED` | `0` | none |
| `OPEN` | response/refusal | `RESPONSE` | `REFUSED` | `0` | defined nonzero pair |
| `OPEN` | response/uncertain | `RESPONSE | TERMINAL` | `INDETERMINATE` | `0` | defined nonzero pair |
| `EXECUTE` | request | `0` | `0` | `1..=16777216` | none |
| `EXECUTE` | response/success | `RESPONSE` | `EXECUTED` | `0..=16777216` | none |
| `EXECUTE` | response/refusal | `RESPONSE` | `REFUSED` | `0` | defined nonzero pair |
| `EXECUTE` | response/uncertain | `RESPONSE | TERMINAL` | `INDETERMINATE` | `0` | defined nonzero pair |
| `RETIRE` | request | `TERMINAL` | `0` | `0` | none |
| `RETIRE` | response/pre-selection refusal | `RESPONSE` | `REFUSED` | `0` | defined nonzero pair |
| `RETIRE` | response/retaining | `RESPONSE` | `RETAINING` | `0` | defined nonzero pair |
| `RETIRE` | response/retired engine | `RESPONSE | TERMINAL` | `RETIRED` | `0` | none |
| `RETIRE` | response/uncertain | `RESPONSE | TERMINAL` | `INDETERMINATE` | `0` | defined nonzero pair |

All requests require nonzero generation, correlation, and deadline. `OPEN` uses
the newly plugin-minted generation; later requests use the selected generation
and a strictly greater correlation. A stale-generation or replay refusal does
not select engine work. A worker-level Retire refusal is mapped by the
shared-library session owner to C `RETAINING/RETIREMENT_WORKER_REFUSED`, because
the C terminal call has already selected session custody but committed no
destructive action.

`RESPONSE` is forbidden on requests. It is mandatory on responses. `TERMINAL`
is mandatory only on a Retire request and on `RETIRED` or `INDETERMINATE`
responses; it is forbidden on every other frame. No operation accepts a kind or
body shape from another row. There is no Cancel operation or unsolicited frame.
A mismatch is a transport violation, never an alternate interpretation.

A worker `RETIRED` response proves only engine retirement. The shared-library
owner may return the C `RETIRED` disposition only after proving all bits in
`LIBPGLITE_PLUGIN_RETIRED_PROOF_REQUIRED`: leader reap, process-group absence,
request-pipe closure, response EOF, stderr EOF, stderr-driver join, and no
trailing or partial frame data. Any post-commit uncertainty returns
`INDETERMINATE` after complete custody enters durable quarantine.

### Rejected Fable Contract

The following shapes are explicitly rejected and cannot be revived as ABI-v3
implementation details:

- exporting the six symbols as an in-worker `NativeWorkerEngine` ABI;
- a caller-minted generation;
- `deadline_ms` without a frozen clock epoch;
- string/path/environment/config DTOs or Postgres-prefix injection on Start;
- a worker Cancel frame;
- a 64 MiB payload cap;
- aborting the process for an unknown or foreign release token; and
- treating worker engine retirement as complete supervised retirement.

These shapes either expose a lower owner, carry forgeable RAW configuration or
lineage, prevent cancellation during a deadlock, widen bounded allocation, or
lose the final process/transport proof.

### First Implementation Sequence

1. This contract-freeze commit adds the canonical header and resolves the old
   NO-EDIT. It adds no runtime admission.
2. Move the complete custody/supervisor owner from `src/native_session.rs` into
   `native/src/session.rs`; replace the root module with the affine link-time
   ABI client in the same owner-move bucket.
3. Add the private 64-byte worker protocol and real worker binary, move the
   engine behind it, and link PostgreSQL backend objects only into that worker.
4. Implement the six shared-library exports over `native/src/session.rs`; no
   seventh export and no backend symbol belongs to the library.
5. Add exact bundle resolution and package co-location, then update build,
   release, doctor, and runtime-admission preflight surfaces only after the
   owner transition is executable. The retained source preflight may enforce
   this frozen header/contract without claiming runtime admission.

Compiler fallout is the implementation map. Stale callers, fixtures, package
scripts, and observations are not patched before the owner move.

### Acceptance Gates

- Retained preflight compiles the header as C11 with both GCC and Clang and as
  C++17 with both G++ and Clang++, exercising its size, alignment, and offset
  assertions; Rust `repr(C)`, discriminant, and negative-construction tests are
  added with implementation.
- Shared-library defined exports exactly equal `abi/plugin-v3.symbols`; the
  worker defines none of those symbols and exposes the required backend symbols.
- Start/execute/retire/cancel tests cover exact pointer preservation,
  plugin-generated lineage, correlation replay, concurrency, deadline commit
  points, panic containment, Indeterminate nulling, and durable quarantine.
- Worker tests cover malformed, oversize, truncated, stale-generation, and
  replayed-correlation frames, stdout purity, response echo, parent-liveness
  EOF, and host-crash process-group containment.
- Retained Linux hostile coverage kills a simulated host after its target-group
  leader has exited while a TERM-resistant descendant remains. The out-of-group
  subreaper sentry must issue `kill(-pgid, SIGKILL)`, reap reparented children,
  and prove `kill(-pgid, 0) == ESRCH`; leader death alone must not satisfy it.
- Release tests cover null, copied, double, zero, unknown, and foreign tokens
  without abort or double free.
- Retirement tests prove group absence independently of leader reap and require
  request closure, response/stderr EOF, channel/driver terminality, and no
  trailing frame before `RETIRED`.
- Package gates require a co-located library, executable worker, Postgres
  prefix, `abi/plugin-v3.symbols`, this header, ABI version `3`, checksums,
  relocatable paths, canonical/symlink/Cargo-deps resolution, and package doctor
  self-tests.
- Production preflight must pass workspace tests, exact layout/symbol/search
  gates, real linked lifecycle and host-crash tests, packaging, and strict
  doctor validation before the release path becomes admitted.

Changing a prototype, field, layout, discriminant, frame offset, operation,
payload cap, owner, or terminal rule is an ABI-v4 proposal, not an ABI-v3
implementation choice.

## Bounded Output Delta

- Bucket: `POSITIVE`, bounded process-output custody inside the existing
  `NativeSessionOwner` lifecycle SCC.
- First source edit: replace direct `Vec<u8>` extension in
  `NativeCapturedOutput` with a per-stream finite capture operation that drains
  all bytes, retains at most the owner limit, and records exact overflow.
- Owner boundary: the private output driver observes stdout/stderr bytes and
  settles overflow as `NativeDriverFault::OutputLimitExceeded`.
- Selected input: each byte chunk read from the exact child stdout or stderr
  pipe while the same driver owns that pipe.
- Output product/state: bounded captured prefix plus exact truncated-byte count
  and EOF/read-fault state; any overflow makes retirement `Indeterminate` and
  remains in supervisor containment.
- Final observation owner: private driver settlement; no public output drain or
  truncation selector is introduced.
- One-shot proof: the driver alone mutates both per-stream captures and moves
  the final bounded values into the sole terminal disposition.
- Existing typed fault: `NativeDriverFault`; output overflow adds a closed
  driver-fault variant rather than a status string, fallback, or successful
  partial receipt.
- Forbidden old shape removed: unbounded `Vec::extend_from_slice` accumulation
  from child pipes and stale `.so`/`.dylib` release/resolver products.
- First stale caller: public `release` module and `tests/release.rs`.
- Tripwire terms: `NativePluginAsset`, `NativePluginResolver`,
  `BundledNativePluginResolver`, `liblibpglite_plugin_native`, `.dylib`, `.so`,
  and `package-native-plugin-release` outside historical ADRs.
