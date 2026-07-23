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
- Decision: edit here; delete the stale callers and ABI inventory.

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
- Dependency/privacy: implementation stays inside the root crate's private
  owner module and exposes no parts, callback, borrowed mint, or friend-crate
  API.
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

The release path admits ABI v3 only. It uses one generated inventory and opaque
owner handles. ABI v2 raw buffer/status ownership and its shutdown/destroy/
output-drain symbol family are deleted rather than retained behind errors or
aliases. Future Wasm compatibility means only that a future isolated worker may
implement this same private algebra after providing its own hostile evidence;
this repair adds no Wasm code or backend-selection surface.
