# libpglite Design Records

This directory retains the historical architecture records and the current
durable native-session ownership contract.

Done records:

- `done/ADR-0001-RUST-FACADE-AND-DYNAMIC-PLUGIN.md`
- `done/ADR-0002-NATIVE-PGLITE-BUILD-LANE.md`
- `done/ADR-0003-POSTGRES-CLIENT-TRANSPORT.md`
- `done/ADR-0004-RUNTIME-READY-RELEASE-GATE.md`
- `done/ADR-0005-PGLITEC-NATIVE-PORTABILITY.md`
- `done/ADR-0006-NATIVE-BUILD-PLATFORM-FLOOR.md`
- `done/ADR-0007-NATIVE-INITDB-AND-PREFIX-ARTIFACT.md`
- `done/ADR-0008-NATIVE-EXTENSION-PARITY.md`
- `done/ADR-0009-NATIVE-DEPENDENCY-PREFIX.md`
- `done/ADR-0010-NATIVE-BACKEND-SYMBOL-CONTRACT.md`
- `done/ADR-0011-NATIVE-RUNTIME-LIFECYCLE.md`
- `done/ADR-0012-NATIVE-DIAGNOSTIC-MANIFESTS.md`
- `done/ADR-0013-RETAINED-TOKIO-POSTGRES-SESSION.md`
- `done/ADR-0014-NATIVE-BACKEND-STDIO-LEDGER.md`
- `done/ADR-0015-TOKIO-POSTGRES-SESSION-BACKEND-OUTPUT-DRAIN.md`
- `done/ADR-0016-SYMLINKED-HOST-BINARY-BUNDLED-PLUGIN-RESOLUTION.md`
- `done/ADR-0017-NATIVE-BACKEND-STDIN-SEALING.md`
- `done/ADR-0018-PRODUCT-HOST-BUNDLED-PLUGIN-DEFAULT.md`

Open records:

None.

## Closing Rules

An ADR moves to `docs/done/` only when its acceptance criteria are enforced by
repo commands, not just described in text. The minimum evidence is:

- implementation exists in the release path, not only in a local fixture
- a focused regression test covers the behavior or failure mode
- the current session preflight runs that test or an equivalent owner-level
  check
- the current source package carries the admitted ABI inventory
- release verification rejects stale public runtime products

`scripts/audit-adr-closure.py` keeps the bookkeeping honest: root ADR files must
be `Status: Open`, done ADR files must be `Status: Done` with a `Closing
Evidence` section, open ADRs must carry non-empty acceptance and remaining
closure bullets, and this README must list every open and done record. Native
session preflight runs that audit before source-package verification.

Current closure frontier:

- No open ADRs remain in libpglite.

What is now closed:

- ADR-0002, ADR-0005, ADR-0006, ADR-0007, ADR-0008, ADR-0009, ADR-0010, and
  ADR-0012 have been moved to `docs/done/` with `Closing Evidence` sections
  because their contracts are enforced by release-path scripts, focused
  regressions, package doctor checks, and macOS plus Ubuntu final-package
  evidence.
- ADR-0004 has also moved to `docs/done/` after a production-mode macOS package
  command wrote a `runtime-ready` archive and the generated archive passed
  strict package doctor/self-test.
- ADR-0014 and ADR-0015 remain historical closing records for the deleted ABI v2
  runtime. The durable-session contract supersedes their detachable output and
  caller-owned driver surfaces.
- ADR-0016 and ADR-0017 remain historical evidence for the deleted shared
  library product. Their resolver, package doctor, and artifact surfaces are no
  longer present in the current release path.
- ADR-0018 remains the historical bundled-plugin record. ABI v3 no longer admits
  its host-side dynamic-runtime construction surface.
- `scripts/preflight-native-session-release.sh` now verifies the bounded
  process-session owner, stale-surface deletion, retained regressions, and the
  Cargo source package without claiming a worker/ABI binary exists.
- Adding new process documents is not required unless a new substrate weakness
  is found or the runtime contract is intentionally widened.
