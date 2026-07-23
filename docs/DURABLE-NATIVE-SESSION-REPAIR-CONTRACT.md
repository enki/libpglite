# Durable Native Generation Authority Contract

Status: frozen implementation contract; runtime admission remains closed
Date: 2026-07-23
Review basis:

- Oracle session `libpglite-generation-domain-final`, response
  `resp_06c2f148ae226303006a62693cbe00819b91bf8f24504e8340`
- Fable final correction review, session `37842`
- reviewed source point `2659a45d6f7a00e6562111c490b841f60cd2f833`
- documentation base `d71b6c055c8664205999e46b3122b45c882f7620`

This document and `abi/libpglite-plugin-v3.h` freeze the contract. They admit
no runtime implementation, export, executable, package, or release claim.

## Superseding Arbitration Decision

**Invalid decomposition:** an in-process session owner plus a helper process,
numeric process-group containment, and group-absence polling cannot own a
native generation. A descendant can change session or group membership, and a
number can be reused after its leader is reaped. Neither result is an exact
generation domain.

The highest owner is one external `NativeGenerationAuthority`, rooted in a
long-lived `NativeSessionBroker` and replicated into one exec'd
`NativeGenerationSupervisor` per generation. The shared library and root crate
are affine clients. They own no target process, execution-domain capability,
transport reader, storage lease, or terminal-proof source.

Before any target exists, broker and generation supervisor must each hold the
exact host-process witness, the private generation capability, storage
generation custody, and independent terminalization authority. On Linux, the
target is created directly in a private, nondelegated cgroup v2 domain. A
domain-wide kill, recursive live-task-empty observation, and product-owned
descendant reaping replace numeric process selection and absence polling.

Native admission is Linux-only at this release floor. macOS and any Linux
environment missing the complete probed substrate return the typed
pre-selection refusal
`REFUSED/ADMISSION_CONTAINMENT_UNAVAILABLE`. They create no target, partial
storage generation, or weaker fallback.

## Authority Edit Gate

- Bucket: `POSITIVE`, move complete native-generation ownership outside the
  embedding host.
- First source edit: hard-cut `src/native_session.rs:21-108` to
  `NativeBrokerClient::start`.
- Owner boundary: external `NativeSessionBroker` plus one private
  `NativeGenerationSupervisor` per admitted generation.
- Selected input: one Start request, the exact kernel-supplied sender identity,
  a duplicated storage lease derived from the borrowed `data_dir_fd`, and a
  plugin-minted nonzero generation allocated by the broker.
- Output product/state: one closed lifecycle ending in `Retired`,
  `Quarantined`, or `Unrecoverable`.
- Final observation owner: the broker normally settles the disposition; a
  generation supervisor settles a sealed terminal record after broker loss.
- One-shot proof: the hidden generation capability is non-cloneable at the
  logical layer; duplicated kernel custody admits idempotent containment but
  exactly one journaled settlement.
- Existing typed faults: the fixed domains and codes in the canonical header.
- Forbidden old shape removed: direct PATH spawn, numeric group custody,
  process-local supervision, group absence as generation proof, and an
  evidence-only helper process.
- First stale caller: `NativeSessionOwner::{spawn_native, spawn}`.
- Tripwire terms: `Command::new(NATIVE_WORKER_PROGRAM)`, `.process_group(0)`,
  `NativeProcessGroupIdentity`, `wait_for_process_group_absence`, numeric
  `kill(-pgid`, and a process-local `NativeSessionSupervisor`.

## Same-Owner Decision Gate

- Target: exact host binding + exact storage generation + exact execution
  domain + terminal transport facts -> one typed disposition.
- Facts: the C request enters at the shared-library boundary; the external
  broker receives the kernel sender identity and storage lease; the broker and
  supervisor own the generation domain, executor, channels, journal, and
  terminal ledger.
- Proposed owner: `NativeGenerationAuthority`, because it alone can consume
  every fact without a public selector, descriptor bundle, callback, or
  reconstructed process identity.
- Access proof: broker and supervisor receive static kernel custody before
  `STARTED`; all later effects and handoffs are journaled under the hidden
  generation capability.
- Rejected owners: the shared library cannot survive host loss; the worker
  cannot prove domain emptiness or its own settlement; a single helper cannot
  survive host plus helper loss; a process group does not bind descendants.
- Decision: move ownership to the external broker/supervisor unit.

## Semantic Abstraction Gate

- Unit: one durable native PGlite generation.
- Selected input: private `PreparedAdmissionSeal`.
- Receipt/Fault: `GenerationTerminalReceipt`, `QuarantinedGeneration`, or
  typed `OwnerLossFault`.
- Private phases: host binding, storage duplication, generation mint,
  containment provisioning, target creation, command framing, terminal
  selection, kill, drain, reap, journal settlement, and broker restart
  rendezvous.
- Too low: pid, pidfd, cgroup, fd, path, group, parser, pipe, or journal
  getters.
- Too high: a generic runtime/session/workflow framework.
- First source edit: replace local process creation with the consuming broker
  Start boundary.

## Prepared Admission

`LibpglitePluginSessionStartRequest` remains exactly 48 bytes. It borrows
`data_dir_fd` at offset 32 for the duration of Start. The shared library
validates the request and sends a duplicate of that storage capability to the
private broker over `SCM_RIGHTS`. This is the sole public capability descriptor
in ABI v3. The old statement that the ABI contains no descriptor is
superseded; no path, storage DTO, or public admission-seal field is added.

Inside the Start transaction, the broker mints one private
`PreparedAdmissionSeal` from exactly:

1. the kernel-supplied sender pidfd attached to the Start packet;
2. the `SCM_RIGHTS`-duplicated storage lease; and
3. the plugin-minted nonzero generation allocated by the broker.

The seal never crosses the six-symbol ABI. There is no public
`admission_seal`, environment/file side channel, hidden seventh operation, or
caller-minted generation. Selection consumes the private seal once into
`Admitting`.

The broker is one external process per embedding host, created on first Start
over a private socketpair and kept alive until its generations settle. It is
not a machine-wide named daemon. Bundle version mismatch or inability to create
or reconnect to this exact broker refuses before selection.

## Exact Host Identity

The broker control plane uses private `SOCK_SEQPACKET` messages with
`SO_PASSPIDFD`/`SCM_PIDFD`; SCM pidfds require Linux 6.5 or newer. Every command
carries its kernel-generated sender identity. A forked child inheriting every
client fd, handle, token, and disposition therefore presents its own process
object and cannot select work for the bound host.

The Ubuntu 24.04 Linux 6.8 floor does not assume stable pidfs inode identity,
which arrives in Linux 6.9. On 6.8 the owner keeps the original pidfd open,
gives its readiness priority over queued commands, and compares the live
candidate and bound pidfd using the fdinfo identity protocol while the bound
process is still live. The `Pid`/`NSpid` tuple is used only during this
simultaneous live comparison and is never cached or used as authority. Once the
bound pidfd is readable, host loss wins and all later packets are rejected.
On 6.9 or newer the runtime may additionally compare stable pidfs identity.

All primitives are feature- and authority-probed at runtime. `uname` or a
compiled kernel version is never admission proof.

## Private Generation Domain

Linux admission requires one broker-owned private, nondelegated cgroup v2
object per generation.

- The directory and pre-opened `cgroup.kill` and `cgroup.events` files remain
  in external custody; they are never rediscovered by path.
- The primary executor is created directly in the domain with
  `clone3(CLONE_INTO_CGROUP | CLONE_PIDFD)`.
- Descendant fork, clone, exec, double-fork, `setsid`, `setpgid`, and leader
  exit preserve cgroup membership.
- `cgroup.kill` is the only native generation-wide containment action.
- recursive `cgroup.events: populated 0` proves no live task in the subtree.
- live-empty does not prove zombie settlement. The retained generation object
  and a separate reap ledger remain until every waitable generation child is
  settled.

A same-UID target must not be able to reopen a writable ancestor or sibling
`cgroup.procs`, acquire a migration-capable cgroup fd, or induce a helper to
move it. Before selection, the broker proves one leave-side seal:

- the target runs under a different UID that lacks migration authority; or
- `no_new_privs` plus Landlock denies the target the cgroup2 mount; or
- a private user and mount namespace hides every migration-capable cgroup
  path and descriptor.

The selected seal is inherited across target fork and exec. Admission also
closes unintended descriptors and rejects `pidfd_getfd`, helper, namespace, or
common-ancestor paths that would restore migration authority. If the complete
seal cannot be demonstrated by hostile probe, Start refuses before selection.

Provisioning accepts a writable delegated cgroup-v2 root supplied by the
embedding service, a systemd delegated user/service unit, or a container-owned
private cgroup namespace. No controller is required. cgroup v1/hybrid-only,
read-only cgroupfs, unavailable delegation, missing `CLONE_INTO_CGROUP`,
missing `cgroup.kill`, or incomplete leave-side sealing produces
`ADMISSION_CONTAINMENT_UNAVAILABLE`; no namespace or group fallback exists.

## Dual Static Custody and Journaled Single Reader

Before `STARTED`, both broker and supervisor are independently armed with
static custody of:

- the exact host pidfd and the other external actor's pidfd;
- the exact primary-executor pidfd;
- generation cgroup directory, kill, and events capabilities;
- the duplicated storage lease and hidden generation capability;
- request, response, and diagnostic channel endpoints;
- the shared write-ahead journal memfd and storage terminal ledger.

Static custody does not mean two parsers consume one byte stream. Exactly one
actor owns the active transport reader. Before any visible effect, it records
the selected correlation, frame boundary, parser state classification, and
custody transition in the write-ahead journal. Reader transfer occurs only
after the former reader's pidfd proves it dead or after an acknowledged,
journaled handoff. An actor never resumes an unjournaled partial frame; death
mid-frame terminalizes as quarantined `INDETERMINATE`.

The generation supervisor is a child of the broker and the target is a child
of the supervisor. Both external actors are subreapers. During healthy
operation the supervisor reaps its generation to `ECHILD`. After supervisor
loss, descendants reparent to the broker. Broker takeover performs
`waitid(P_ALL, WEXITED | WNOHANG | WNOWAIT)`, classifies each still-unreaped
zombie by its retained generation-domain association while the domain object
is held, then reaps and routes it to the exact ledger. A PID returned by
`waitid` is used only while pinned by the unreaped zombie; it is never scanned
or reconstructed.

Both actors may race an idempotent domain kill, but only the journaled
single-reader/settler holding the hidden generation capability can mint the
logical terminal record. Broker loss causes the supervisor to contain
immediately and persist the record. Broker restart accepts only a live
supervisor capability or a sealed storage-ledger terminal record; it never
scans process tables, names, locks, numeric identities, or cgroup paths.

The frozen survivability set is host loss, broker loss, supervisor loss, host
plus broker loss, and host plus supervisor loss. Simultaneous broker and
supervisor loss is the accepted stronger third-fault residual and is represented
honestly as Unrecoverable, never as supervised or retired.

## Closed Lifecycle Algebra

```text
Prepared(PreparedAdmissionSeal)
  -> Admitting(PartialExternalCustody)
  -> Active(AdmittedGenerationAuthority)
  -> TerminalSelected(reason)
  -> Containing(GenerationAuthority)
  -> Draining(GenerationAuthority)
  -> Retired(GenerationTerminalReceipt)
   | Quarantined(GenerationAuthority, RecoverableFault)
   | Unrecoverable(OwnerLossFault, PoisonedStorageSeal)
```

`reason` is exactly `Retire | Cancel | HostLost | BrokerLost |
SupervisorLost | Shutdown`.

`RETAINING` is possible only before terminal selection and before any
destructive commit. Retry consumes the bitwise-identical authority with a new
strictly increasing correlation. After worker commit, input closure, first
containment action, or any other destructive selection, the only outcomes are
`RETIRED`, quarantined `INDETERMINATE`, or unrecoverable `INDETERMINATE`.
Selected work never becomes `None`, default state, skipped work, or caller
choice.

A terminal success exists only from this conjunction:

```text
ExplicitTerminalSelectionOrHostLoss
and ExactPrimaryExecutorSettled
and GenerationDomainLiveEmpty
and EveryWaitableGenerationChildReaped
and RequestSideTerminal
and ResponseSideTerminal
and DiagnosticSideTerminal
and AuxiliaryDriversAndStorageCustodySettled
and NoTrailingOrPartialData
```

The public proof bits remain numerically frozen:

| Value | Neutral proof | Exact native fact |
|---:|---|---|
| `0x01` | `PRIMARY_EXECUTOR_SETTLED` | exact executor pidfd settled |
| `0x02` | `EXECUTION_DOMAIN_EMPTY` | populated zero and reap ledger empty |
| `0x04` | `REQUEST_SIDE_TERMINAL` | request side closed and journaled |
| `0x08` | `RESPONSE_SIDE_TERMINAL` | response side terminal |
| `0x10` | `DIAGNOSTIC_SIDE_TERMINAL` | diagnostic side terminal |
| `0x20` | `AUXILIARY_CUSTODY_SETTLED` | drivers, journal, and storage lease settled |
| `0x40` | `NO_TRAILING_OR_PARTIAL_DATA` | no trailing or partial frame/cargo |

`RETIRED` requires exactly `0x7f`. Quarantined and Unrecoverable require zero
proof. A worker retirement response is only one private input and cannot mint a
public retirement proof.

## Frozen Six-Symbol C ABI

`abi/libpglite-plugin-v3.h` is canonical. ABI v3 is 64-bit, little-endian, and
non-Windows. The exported interface remains exactly:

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

The LP64 layouts remain:

| Type | Size | Alignment |
|---|---:|---:|
| `LibpglitePluginSessionStartRequest` | 48 | 8 |
| `LibpglitePluginSessionExecuteRequest` | 64 | 8 |
| `LibpglitePluginSessionTerminalRequest` | 48 | 8 |
| `LibpglitePluginSessionDisposition` | 96 | 8 |

Start retains `data_dir_fd` at offset 32 and the `ABI_DATA_DIR_FD`,
`ADMISSION_DATA_DIR_NOT_DIR`, and `ADMISSION_DATA_DIR_DUP` faults. The header
uses substrate-neutral public names for every proof and every other
containment fault. No compatibility alias for an old process-, group-,
signal-, child-, pipe-, stderr-, or sentry-specific proof/fault name is
admitted.

Every request deadline is a nonzero absolute `CLOCK_MONOTONIC` nanosecond
value. The plugin assigns every nonzero generation; zero is reserved and
wraparound cannot reuse it. Correlations are nonzero and strictly increasing
per generation. The live registry validates opaque handle identity before
dereference.

Only `EXECUTED` may carry up to 16 MiB of authored PostgreSQL bytes. PostgreSQL
ErrorResponse bytes are authored cargo, not runtime faults. The opaque release
token is validated in a plugin registry: null, zero, unknown, foreign, copied,
or previously released tokens never cause caller-controlled dereference or
double free. Release zeroes the 96-byte disposition and never releases a live
session.

### Closed Disposition Matrix

| Kind | Exact flags | Fault | Proof | Handle transition |
|---|---:|---|---:|---|
| `STARTED` | `HAS_SESSION` (`0x01`) | none | `0` | returns sole new handle |
| `EXECUTED`, empty | `0` | none | `0` | input slot bitwise unchanged |
| `EXECUTED`, cargo | `HAS_POSTGRES_BYTES|RELEASE_REQUIRED` (`0x12`) | none | `0` | input slot unchanged |
| `REFUSED` | `0` | defined pair | `0` | no selected authority changes |
| `RETAINING` | `0` | defined pair | `0` | exact input slot unchanged |
| `RETIRED` | `TERMINAL` (`0x04`) | none | exactly `0x7f` | input slot becomes null |
| `INDETERMINATE`, Quarantined | `TERMINAL|SUPERVISED` (`0x0c`) | defined pair | `0` | slot null; external custody proven |
| `INDETERMINATE`, Unrecoverable | `TERMINAL` (`0x04`) | `SUPERVISOR_OWNER_LOST` | `0` | slot null; storage seal poisoned |

`INVALID` is all-zero released storage and is never an API result.
`SUPERVISED` is legal only on quarantined Indeterminate. Unrecoverable never
claims supervision. Any other flag, proof, fault, token, pointer/length, or
lineage combination is malformed and cannot be interpreted as success.

## Frozen Private Worker Protocol

The private worker frame remains a 64-byte little-endian header:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 8 | magic `LPG3WRK\0` |
| 8 | 2 | version `3` |
| 10 | 2 | header size `64` |
| 12 | 2 | operation |
| 14 | 2 | flags |
| 16 | 4 | body length, maximum `16777216` |
| 20 | 2 | disposition kind; zero in requests |
| 22 | 2 | fault domain; zero in requests |
| 24 | 4 | fault code; zero in requests |
| 28 | 4 | reserved zero |
| 32 | 8 | generation |
| 40 | 8 | correlation |
| 48 | 8 | absolute monotonic deadline |
| 56 | 8 | reserved zero |

Operations are `OPEN=1`, `EXECUTE=2`, and `RETIRE=3`. Flags are
`RESPONSE=0x0001` and `TERMINAL=0x0002`. There is no Cancel frame; cancellation
is external containment and remains effective when the worker is deadlocked or
not reading requests.

The engine worker alone owns `NativeWorkerEngine` and PostgreSQL/backend
linkage. `OPEN` admits the plugin-minted generation. `EXECUTE` carries one
opaque PostgreSQL byte sequence. The worker parses the first authentic
StartupMessage. No host id, path, user, database, environment, prefix,
descriptor DTO, JSON, or public generation selector enters framing.

## Complete Lifecycle Custody

| Edge | Commit point | Public outcome | Custody |
|---|---|---|---|
| local validation or storage duplication fails | none | typed refusal | caller retains original input; no generation |
| platform/primitive/delegation/leave seal unavailable | none | `REFUSED/ADMISSION_CONTAINMENT_UNAVAILABLE` | private seal remains unselected; no target |
| forked host child presents inherited state | none | `REFUSED/SESSION_FOREIGN_HOST` | original host and external authority unchanged |
| failure before target creation | admission selected | rollback refusal only if rollback is fully proved; otherwise quarantined | broker/supervisor retain partial custody |
| failure after target creation but before dual arming | destructive admission possible | never ordinary refusal until complete containment | `STARTED` unreachable; external actors contain |
| successful Start | dual-armed receipt plus OPEN commit | `STARTED` | external authority owns generation; client holds opaque reference |
| Execute validation/replay/deadline refusal | none | `REFUSED` | handle and authored input unchanged |
| selected Execute becomes uncertain | request selected | quarantined `INDETERMINATE` | client revoked; journal and partial frame retained |
| Retire refusal before terminal selection | none | `REFUSED` | handle unchanged |
| Retire selection with proven nondestructive rollback | nondestructive | `RETAINING` | bitwise-identical authority returned |
| Retire after destructive commit | destructive | `RETIRED` or quarantined | external cleanup completes |
| Cancel rejected before selection | none | `RETAINING` | exact handle unchanged |
| Cancel selected | destructive | `RETIRED` or quarantined | generation-wide kill is authoritative |
| retry | new correlation | closed terminal transition | original retaining authority consumed |
| unwind before broker selection | none | typed refusal/local fault | exact handle remains |
| unwind after selection | journal query | Retaining only with proof of no commit; otherwise quarantined | external authority unchanged |
| root `Drop` | no proof or transfer | no synchronous success | best-effort authenticated cancel; external custody pre-exists |
| explicit shutdown | cancel-all selection | per-generation closed settlement | bounded host wait cannot discard work |
| host death | exact host witness ready | no ABI consumer required | surviving external actor contains and settles |
| supervisor death | supervisor witness ready | quarantined, never crash-derived retirement | broker takes reader/custody and settles |
| broker death | broker witness ready | active calls fail closed | supervisor contains and persists terminal record |
| host plus supervisor death | both witnesses ready | no host result | broker settles |
| host plus broker death | both witnesses ready | no host result | supervisor settles |
| leader exits while domain populated | executor settled only | quarantined | domain and transport custody remain |
| quarantine retry | already destructive | private bounded retry | exact capability, lease, journal, and channels retained |
| simultaneous broker and supervisor loss | custody no longer provable | unrecoverable terminal Indeterminate | storage generation poisoned |
| ordinary completion | full conjunction | `RETIRED/0x7f` | no task, zombie, channel, driver, lease, or capability remains |

Cancellation, unwind, Drop, and shutdown never transfer selected work into a
local best-effort thread. A stolen notification can cause local denial of
service, but sender mismatch prevents forged selection and external custody
remains intact.

## Exact Implementation Bucket Order

This documentation/header commit is the frozen cut. Runtime source is not
edited here. The implementation must execute one owner-move bucket in this
order:

1. Record the external owner decision in this document.
2. Delete the obsolete helper-process and process-group authority prose as one
   section replacement.
3. Correct the no-descriptor claim while retaining the 48-byte Start request
   and borrowed `data_dir_fd`.
4. Pin the prose, six symbols, layouts, neutral names, two Indeterminate forms,
   lifecycle edges, and hostile matrix in retained tests.
5. Freeze the header's neutral proof/fault names and exact assertions.
6. Hard-cut `src/native_session.rs:21-108`: delete
   `NATIVE_WORKER_PROGRAM`, `NativeSessionOwner::{spawn_native, spawn}`,
   production `WorkerLaunch`, direct `.process_group(0)`, and `.spawn()`;
   replace them with affine `NativeBrokerClient::start`, which forwards the
   borrowed storage capability and returns only an opaque client session.
   `PreparedAdmissionSeal` is minted by the broker inside that Start
   transaction and is not an input to the client or C request.
7. In the same owner-move bucket delete `NativeProcessGroupIdentity`,
   `NativeProcessCustody`, numeric group signaling,
   `wait_for_process_group_absence`, process-local `NativeSessionSupervisor`,
   and tests that treat group absence as generation proof.
8. Add the external broker, per-generation supervisor, worker executable,
   client-only shared library, linked hostile tests, and complete bundle
   packaging together. Backend objects link only into the worker.
9. Add negative source/package gates for every deleted authority shape and run
   the actual bundle hostile self-test.

Compiler fallout is the implementation map. Stale callers, fixtures, and
package observations are not patched ahead of the owner move. No
`native/src/session.rs` process owner, compatibility facade, public seal,
descriptor bundle, callback receipt, or seventh interface is permitted.

## Pinned Documentation and Header Assertions

Retained gates must assert all of the following as exact, not substring
approximations:

- Oracle response id and Fable session id above identify the arbitration input.
- highest owner is external broker plus one supervisor per generation.
- lifecycle is exactly
  `Prepared -> Admitting -> Active -> TerminalSelected -> Containing ->
  Draining -> Retired | Quarantined | Unrecoverable`.
- Start is 48 bytes, aligned to 8, and `data_dir_fd` is at offset 32.
- the inventory contains exactly six symbols and the header declares each once.
- no public admission-seal field or seventh operation exists.
- proof values remain `0x01..0x40`, aggregate `0x7f`, under neutral names.
- quarantined flags are exactly `0x0c`; unrecoverable flags are exactly `0x04`.
- unrecoverable has `SUPERVISOR_OWNER_LOST`, zero proof, and no supervision.
- all four request/disposition sizes, alignments, and offsets match the header.
- C11 GCC/Clang and C++17 G++/Clang++ compile every static assertion.
- the header rejects non-64-bit, non-little-endian, and Windows targets.
- old proof/fault macros and generic `INDETERMINATE_FLAGS` are absent.
- runtime and release admission remain explicitly closed.

## Hostile Test Matrix

| Case | Required result |
|---|---|
| host forks a non-exec child retaining every fd, handle, and token | child packet carries a different sender pidfd and selects no work |
| retaining child attempts retire/cancel after host death | host death wins; child rejected; containment continues |
| descendant ignores TERM, calls `setsid`/`setpgid`, double-forks, execs, and retains target fds | all remain in generation domain; kill reaches all; live-empty follows |
| target attempts migration to ancestor or sibling domain | kernel denies; admission would have refused if denial were not proved |
| target seeks cgroup capability through `pidfd_getfd`, helper, namespace, or inherited fd | no migration authority becomes reachable |
| leader exits before containment | no retirement while domain remains populated |
| old PID and group numbers are reused by decoys | decoys survive; cleanup uses no reused number |
| host dies while both external actors live | exact host witness starts containment despite inherited client descriptors |
| host and supervisor die | broker kills, observes empty, adopts/reaps, and records quarantine |
| host and broker die | supervisor independently kills, reaps to `ECHILD`, and seals terminal record |
| supervisor crashes with host/broker live | broker takeover finishes without PID namespace and never forges retirement |
| broker crashes with host/supervisor live | supervisor terminalizes; active target continuation is forbidden |
| supervisor crashes after leader reap | broker uses generation capability, never missing leader identity |
| multiple generations have zombies during takeover | WNOWAIT plus retained association routes each exact zombie before reap |
| domain reports live-empty while zombies remain | retirement waits for reap ledger empty |
| reader dies on a partial frame | new owner does not resume parsing; result is quarantined |
| broker upgrade/restart | only supervisor capability or sealed storage ledger is accepted |
| Drop notification is stolen by forked child | no forged selection; external custody unchanged |
| macOS Start | typed pre-selection refusal; no target or partial generation |
| PID namespace unavailable but selected primitives available | full hostile suite passes |
| cgroup unavailable but PID namespace available | Start refuses; no substitute |
| ordinary retirement | all nine conjunction facts produce exact `0x7f` |
| both external actors are genuinely lost | terminal-only unrecoverable, owner-loss fault, zero proof, poisoned storage |
| real package test | actual six-symbol library, broker, supervisor, worker, and backend are exercised |

A Python topology demonstration, a leader-only test, or a descendant that never
attempts escape is not release evidence.

## Negative Gates and Completion

Outside historical records, retained gates must reject:

- direct worker creation from `src/native_session.rs`;
- local `Child`, numeric PID/PGID, group signal, or group-absence authority;
- process-local generation supervision;
- helper/sentry ownership claims;
- public pidfd, cgroup, namespace, broker, signal, or process selectors;
- public `admission_seal`, a seventh ABI symbol, or compatibility alias;
- backend linkage in the broker, supervisor, shared library, or root client;
- `RETIRED` from worker settlement, live-empty alone, leader exit, or pipe EOF;
- generic Indeterminate flags that falsely claim supervision after owner loss.

Release admission remains closed until the six-symbol shared library, broker,
supervisor, worker, PostgreSQL prefix, canonical header, inventory, checksums,
linked hostile tests, and strict package doctor ship together. Package
resolution must cover canonical, symlink, and Cargo-deps layouts without
reconstructing authority from path observations.

Future Wasm work may satisfy the same sealed lifecycle using an isolate owner,
isolate-empty proof, task joins, channel terminality, and virtual storage
settlement. This contract adds no Wasm code, selector, Unix emulation, or
weaker proof. Any prototype, layout, discriminant, proof value, owner, or
terminal-rule change is an ABI-v4 proposal.
