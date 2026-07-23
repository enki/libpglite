# Durable Native PGlite Session Lifecycle Law

Status: Frozen; independently reviewed and approved
Date: 2026-07-23
Independent review verdict: APPROVED

## Authority And Scope

This document is the authoritative lifecycle contract for durable libpglite
sessions. It freezes the semantic owner, the affine products, the complete
retirement transition, the ABI cut, and the proof required before an
implementation may claim conformance.

ADR-0011 remains the historical record for the shipped in-process
`single-start-per-process` contract. This law replaces that shape for the
durable session redesign; it does not rewrite ADR-0011's closing evidence or
claim that the redesign is already closed.

The admitted implementation for this contract is a native child process. The
child is an implementation detail owned by Rust, not a backend choice exposed
to callers.

## Frozen Semantic Unit

The private host `NativeSessionOwner` owns the complete lifecycle. Its only
live-session product is an opaque, affine
`ActiveNativePgliteProcessSession`. Callers cannot construct, clone,
deserialize, split, or recover that product from a process id, plugin handle,
client, driver, output drain, directory, or field bundle.

The complete semantic transition is:

```text
selected native configuration
  -> NativeSessionOwner
  -> guarded child spawn and exact driver admission
  -> ActiveNativePgliteProcessSession
  -> native retire_once
  -> Retired(receipt)
     | Retaining(the same ActiveNativePgliteProcessSession, typed refusal)
     | Indeterminate(typed terminal fault)
```

`Retired`, `Retaining`, and `Indeterminate` are a closed algebra. They are not
status strings, booleans, optional sidecars, or JSON payload kinds.

- `Retired` proves that the exact driver has joined, both output streams have
  reached EOF, all lifecycle channels are closed, and the exact child has been
  reaped. Only then may a retirement receipt be minted.
- `Retaining` is permitted only before a destructive boundary has been crossed.
  It returns the same affine session, with all of its process, driver, channel,
  directory, and output custody intact, plus a typed refusal. It is the only
  retry input; retry cannot be reconstructed from raw parts.
- `Indeterminate` is terminal for that session generation. It records the
  destructive boundary and all observations still lawfully known. The owner
  quarantines the data directory and must not silently reuse it.

The private native `retire_once` operation is the only producer of that
algebra. It consumes the active session. A `Retaining` result makes one affine
transfer of that same session back to its caller; a later retry may itself
retain again, but no attempt duplicates the session. `Retired` and
`Indeterminate` never return live session authority. No public trait, callback,
destructor, or ABI caller may mint a retirement receipt or choose a retirement
disposition.

## Spawn And Driver Custody

The first instruction after a successful OS spawn arms a kill-and-reap guard
for the exact child and its process group. No later fallible setup may occur
before that guard exists. The guard owns the child handle, process-group kill,
wait/reap, partially opened channels, staged directory state, and captured
output until all of them move together into the active session.

Refusal, cancellation, deadline, panic, or unwind during post-spawn setup must
kill the process group, reap the exact child, close channels, preserve captured
output, and settle a typed result. No path may orphan a child or leave a zombie.

Libpglite creates and owns the one exact connection driver for the admitted
child. The worker that runs that driver owns it through termination and join.
The driver is not supplied by the host, returned as a guard, exposed by a
getter, or accepted later as caller-created proof. The generative
correspondence among child, protocol connection, worker, driver completion,
output EOF, and retirement is private to `NativeSessionOwner`.

## Complete Custody Law

Every exit from start, execution, and retirement must preserve all selected
work and resources in one of the closed outcomes above.

- Refusal before a destructive retirement boundary returns `Retaining` with
  the same session. Refusal after such a boundary is `Indeterminate`.
- Retry consumes only the session returned by `Retaining`. It cannot use a
  cloned client, handle, directory, driver guard, output wrapper, or receipt.
- Cancellation is an owner operation. A cancellation race cannot detach the
  driver or child; it settles through `retire_once`, process-group kill/reap,
  and the closed algebra.
- Start, execution, and retirement each have enforced deadlines. Expiry moves
  custody to process-group kill/reap and a typed outcome; it never returns
  while a child, driver, or output pipe remains unowned.
- Host unwind and worker panic are caught at the Rust owner boundary. They
  cannot cross the ABI, forge a receipt, or bypass kill/reap and join custody.
- Explicit shutdown consumes the active session and invokes `retire_once`.
  Routine borrowed `shutdown(&mut self)` is not part of the durable surface.
- `Drop` is defense in depth for an armed owner product. It executes the same
  internal cancellation, kill/reap, join, channel-close, and output-custody
  machinery. It cannot report `Retired` without the full proof, ignore a
  shutdown failure, blindly destroy a handle, or detach work.
- Output is affine lifecycle cargo. Startup output begins in the post-spawn
  guard, active output moves with the session, and terminal output moves into
  the retirement receipt or typed fault. A `Retaining` refusal keeps it in the
  same session. There is no detachable public output drain, silent discard, or
  write-through to host stdio.

## ABI V3 Cut

The durable lifecycle requires plugin ABI v3. ABI v3 carries opaque handles
and typed lifecycle dispositions under libpglite-owned buffer and allocation
custody. ABI admission rejects every other version before creation or native
work. Panics and malformed/truncated responses settle as typed faults at this
boundary.

ABI v3 has one internally consistent symbol inventory generated from the same
contract for private worker loading, plugin export, packaging, doctor checks,
and tests. There is no v2 fallback, dual inventory, compatibility alias,
JSON/string status, or caller-owned raw buffer protocol.

## Hard Deletion List

Conformance requires hard deletion, not deprecation or a fixed-error stub, of
all of these shapes:

- ABI v2, JSON/string status payloads, public raw ABI buffer ownership, and
  contradictory host/plugin/package symbol inventories;
- routine `libpglite_plugin_runtime_shutdown`, blind
  `libpglite_plugin_runtime_destroy`, and the separate
  `libpglite_plugin_runtime_take_backend_output` operation;
- host-side plugin loading through `DynamicPgliteRuntime::load`,
  `load_resolved`, `initialize_with_bundled_plugin`,
  `initialize_with_plugin_dir`, or `open`, and `DynamicPgliteRuntime`'s
  ignore-shutdown-then-destroy `Drop` path;
- public `PgliteRuntime::shutdown`, its default
  `PgliteRuntime::take_backend_output` drain, and every public raw runtime
  selector that can reconstruct lifecycle authority;
- public `postgres_client::connect`, callback-based
  `connect_with_driver`, the arbitrary
  `PgliteTokioPostgresSession<DriverGuard>` form, `driver_guard`,
  `backend_output_mut`, and `into_parts`;
- runtime-owning public `PgliteProtocolStream` shutdown and `Drop` authority,
  including the public `TokioPostgresConnection<R>` carrier;
- downstream Swarm shared runtime/driver custody, `Rc<RefCell<Client>>`,
  spawner traits, and separate output-drain wrappers; and
- every compatibility alias, fixed-error remnant, parts/DTO bridge, and public
  raw selector for a child, plugin handle, client, driver, process id,
  directory, channel, output ledger, or retirement fact.

Searches must prove these names and equivalent shapes are absent from the
release path, fixtures, examples, packaging inventories, and downstream
construction paths.

## Hostile Acceptance Matrix

The implementation is incomplete until automated tests prove every row below.

| Hostile case | Required evidence |
| --- | --- |
| Partial setup after successful spawn | The immediately armed guard kills the process group, reaps the exact child, closes partial channels, and preserves output. |
| Forged lifecycle shapes | Compile-fail tests reject a fake driver, raw parts, double retirement, and stale-session replay. |
| Retaining refusal | The exact same session retries successfully; no clone, remint, replacement driver, or output loss is possible. |
| Every destructive retirement boundary | Injected faults settle as `Indeterminate`, never `Retaining` or `Retired`; the data directory is quarantined. |
| Create, execute, or retire hang | An enforced deadline triggers process-group kill/reap and bounded worker settlement. |
| Child crash or signal | Driver, channels, exact reap status, output, and typed terminal fault remain in owner custody. |
| Truncated or malformed ABI envelope | ABI v3 rejects it as a typed fault without panic, receipt minting, or resource loss. |
| Driver panic or host unwind | The owner catches it and completes kill/reap, join, channel close, output custody, and typed settlement. |
| Cancellation race | Exactly one terminal disposition wins; no child, driver, receipt, or output can be duplicated or detached. |
| `Drop` at every armed phase | Cleanup follows the same owner machinery and leaves no live process, zombie, joined-late driver, open channel, or uncaptured output. |
| Premature retirement | `Retired` is impossible before exact driver join, stdout/stderr EOF, channel close, and exact child reap. |
| Output under success and every fault | Output is complete and affine across active, retaining, retired, and indeterminate custody. |
| Indeterminate directory reuse | The directory is quarantined and a later start cannot silently admit it. |
| ABI inventory | Searches and package checks prove only the single v3 inventory and no v2 symbol, alias, raw buffer, or JSON/string status remains. |
| Swarm construction boundary | Negative construction tests prove Swarm cannot build, split, clone, select, replay, or replace session, client, driver, output, or retirement authority. |

The positive integration matrix must also cover ordinary create, multiple
protocol operations, refusal and retry, explicit cancellation, deadline,
orderly retirement, ordinary `Drop`, and output observation without host stdio
leakage.

## Future Backend Compatibility

The native child process is the current implementation selected for this law.
The existing PGlite Wasm artifact may later run in a dedicated Worker or
component if that implementation privately realizes the same semantic algebra:
a private session owner corresponding to `NativeSessionOwner`, one opaque
affine active session, one exact worker-owned driver, guarded startup, and the
same closed retirement and custody rules.

That possibility authorizes no current Wasm, Python, Go, or TypeScript
implementation; no public backend trait; no placeholder backend or enum
variant; and no compatibility facade, alias, or fixed-error path. A future
implementation must first provide its own hostile evidence for this exact law.

`libbun` is unrelated to this lifecycle contract and must not be changed,
adapted, or cited as a compatibility layer for it.
