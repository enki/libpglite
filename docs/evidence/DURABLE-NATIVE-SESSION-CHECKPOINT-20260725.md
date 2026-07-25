# Durable Native Session Positive Checkpoint Evidence

This is bounded checkpoint evidence, not dual-path GREEN or product closure.

- Source SHA: `e97f00ba331e166d071e6023634a73f8e284994d`
- Lane: `/home/ubuntu/bridge-ops/dev-worktrees/libpglite-supervised-native-session-scc-20260725`
- Cargo target: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1`
- Broker binary: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1/debug/libpglite-native-broker`; SHA-256 `7f32d6edcaa22e31b7895c9637f571acb1ac27f14461a9629351f09a088d5d84`
- Worker binary: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1/debug/libpglite-native-worker`; SHA-256 `7f2235cf2fa65897f91216ddfce1bd55787c0c131f79e10390efb5d084d1803f`
- Focused Rust command: `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- cargo nextest run -p libpglite-native --lib --test native_session_state_machine`; exit `0`; 10 passed.
- Initial real Linux command: `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- cargo nextest run -p libpglite-native --test durable_supervisor_linux`; exit `100`; fixture exit `77`, `SUPERVISOR_PREFLIGHT_REFUSED: /sys/fs/cgroup/cgroup.kill is absent`. This check was later found invalid because the hierarchy root does not expose `cgroup.kill`; only the transient generation cgroup must expose it.
- Corrected Linux fixture SHA: `ee1b43bdb25e2aa57821513fe52ad5e7450c0a09`; same Lane-wrapped command; exit `100`; the real system manager refused `systemd-run` with `Interactive authentication required` before broker admission. The current execution identity has no noninteractive authority to create the required system transient service.
- Closure status: no GREEN record. The assigned execution identity cannot launch the required systemd-owned broker fixture.

## Composition-Rejection Correction Checkpoint

This remains bounded checkpoint evidence, not dual-path GREEN or product
closure.

- Corrected source SHA: `4be7e442bdedb3a4f04e30acb0465f2f36fd6784`.
- Preservation ref: `origin/preserve/libpglite-supervised-native-session-scc-20260725` contains the corrected source SHA.
- Lane-built broker: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1/debug/libpglite-native-broker`; SHA-256 `7f21dcd8a669209c96dd5e082f00ea59f2e0b0a9e9b28e1f8729be4110c57fec`.
- Lane-built worker: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1/debug/libpglite-native-worker`; SHA-256 `9731b2889cb6349ce1cff0a0e794f23059eb53be4cccecf29c19a8eaef91e8a2`.
- `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- cargo check --workspace --all-targets`: exit `0`; warnings only.
- `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- cargo nextest run -p libpglite-native --lib --bins --test native_session_state_machine`: exit `0`; 26 passed with default parallelism.
- The focused proofs cover durable continuous spools, corrupt-ledger and corrupt-output quarantine, completed recovery and one-time successor generation, disconnected completion reply ordering, quarantine preservation through terminal absence, replacement-PID refusal, capability-file removal, transient-unit confinement properties, authenticated recovery reconnection, retry operation-kind binding, duplicate completion, overflow, cancellation, and pidfd-plus-cgroup absence correspondence.
- `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- env RUSTFLAGS='--cfg libpglite_native_link_pglite' cargo check -p libpglite-native --bin libpglite-native-worker`: exit `0`; the linked Rust implementation compiles.
- Real link preparation command: `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- scripts/prepare-native-pglite-link.sh --source-dir /home/ubuntu/postgres-pglite --out /home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1/native-link/libpglite_native_link_manifest.txt --build-postgres`: exit `2`; exact missing input: `missing native dependency pkg-config package required for extension parity: libxslt`. No link manifest or linked worker was produced.
- The default Lane-built worker `probe-linked-runtime`: exit `1`; `linked PGlite runtime is unavailable`.
- Real Linux command: `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- cargo nextest run -p libpglite-native --test durable_supervisor_linux`: exit `100`; the system manager reported `Interactive authentication required` before broker admission.
- `python3 scripts/audit-adr-closure.py`: exit `0`; `ADR closure audit ok: 0 open, 18 done`.
- `git diff --check` and the frozen authority tripwire/public-selector searches: exit `0`, clean.
- Closure status: no GREEN record. The real linked runtime is blocked on the named `libxslt` development/pkg-config input, and the real systemd fixture is blocked on noninteractive transient-unit authority.
