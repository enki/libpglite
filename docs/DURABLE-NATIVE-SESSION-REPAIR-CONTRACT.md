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

The only future release path admitted by contract is ABI v3. The source tree
currently packages its single symbol inventory but does not link or publish a
worker or ABI artifact: signatures, typed envelopes, allocation custody, and
worker transport remain unadmitted until the ABI arbitration is frozen. ABI v2
raw buffer/status ownership and its shutdown/destroy/output-drain symbol family
are deleted rather than retained behind errors or aliases. Future Wasm
compatibility means only that a future isolated worker may implement this same
private algebra after providing its own hostile evidence; this repair adds no
Wasm code or backend-selection surface.

## Correction Delta Contract

- Bucket: `POSITIVE`, complete native process-group/session containment and the
  stale shared-library release-surface hard cut. Worker executable linking and
  the six-symbol ABI-v3 implementation remain unadmitted under the `NO-EDIT`
  below.
- First source edit: make process-group absence, independently of leader reap,
  a required fact before `NativeRetiredSession` or
  `NativeChildContainment` can be constructed.
- Owner boundary: implemented custody ends at `NativeSessionOwner` and
  `NativeSessionSupervisor`; `libpglite-native-worker` and ABI linking remain
  unadmitted until the frozen signature/transport contract exists.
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

NO-EDIT:
- Target: frozen ABI-v3 lifecycle algebra + concrete C ABI signatures -> six
  production worker exports.
- Attempted/rejected first source edit: add guessed pointer/status/envelope
  signatures for `libpglite_plugin_abi_version`,
  `libpglite_plugin_session_start`, `libpglite_plugin_session_execute`,
  `libpglite_plugin_session_retire`, `libpglite_plugin_session_cancel`, and
  `libpglite_plugin_session_disposition_release` in `native/src/lib.rs`.
- Required first source edit: add the independently frozen ABI-v3 signature,
  typed envelope, allocation-custody, and worker-transport contract to the ABI
  owner document, then implement those exact definitions at the worker owner.
- Resolver row, if Required first source edit is not same-row: ABI-v3
  arbitration owned by the coordinating parent.
- Blocking symbol/fact: `abi/plugin-v3.symbols` names exports but defines no
  parameter types, return types, opaque-handle transitions, envelope layout,
  or protocol transport.
- Why alternate actions are RAW, cyclic, or do not produce B: inventing a
  pointer/buffer/status signature would recreate the forbidden raw ABI;
  exporting no-op symbols or a global singleton would not produce the frozen
  affine session transition.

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
