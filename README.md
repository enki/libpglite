# libpglite

Rust ownership boundary for supervised native PGlite sessions.

This repository owns the native child-process lifecycle, its durable supervisor,
and the ABI v3 contract. It does not expose process ids, drivers, output handles,
Postgres internals, generated wasm2c symbols, or lifecycle authority as public
parts.

## Status

The durable-session redesign hard-cuts the former ABI v2 dynamic-runtime shape.
`ActiveNativePgliteProcessSession` is a private affine owner product. Its only
terminal operation consumes the session into `Retired`, returns the exact same
session as `Retaining`, or transfers exact custody to the supervisor as
`Indeterminate`.

## Intended Use

The lifecycle owner remains private until the ABI v3 session admission boundary
can return the complete opaque product. There is deliberately no ABI v2 loader,
borrowed shutdown, blind destroy, detachable output drain, callback driver, or
current Wasm implementation.

## Design Records

- `docs/done/ADR-0001-RUST-FACADE-AND-DYNAMIC-PLUGIN.md`
- `docs/done/ADR-0002-NATIVE-PGLITE-BUILD-LANE.md`
- `docs/done/ADR-0003-POSTGRES-CLIENT-TRANSPORT.md`
- `docs/done/ADR-0004-RUNTIME-READY-RELEASE-GATE.md`
- `docs/done/ADR-0005-PGLITEC-NATIVE-PORTABILITY.md`
- `docs/done/ADR-0006-NATIVE-BUILD-PLATFORM-FLOOR.md`
- `docs/done/ADR-0007-NATIVE-INITDB-AND-PREFIX-ARTIFACT.md`
- `docs/done/ADR-0008-NATIVE-EXTENSION-PARITY.md`
- `docs/done/ADR-0009-NATIVE-DEPENDENCY-PREFIX.md`
- `docs/done/ADR-0010-NATIVE-BACKEND-SYMBOL-CONTRACT.md`
- `docs/done/ADR-0011-NATIVE-RUNTIME-LIFECYCLE.md`
- `docs/done/ADR-0012-NATIVE-DIAGNOSTIC-MANIFESTS.md`
