# Durable Native Session Dual-Path RED Evidence

Dual-Path Evidence:
- Phase: RED
- Source SHA: `2616c386fbee43fbf89fb3fab6b1ee21323f4772`
- Missing semantic law: an externally supervised, never-reused native session generation with affine session/work custody and closed `Completed | Retaining | Indeterminate` settlement does not exist.
- Rust fixture/test paths: `native/tests/native_session_state_machine.rs`
- Parallel Nextest command; exit code; result/diagnostic: `cargo nextest run -p libpglite-native --test native_session_state_machine`; exit `101`; unresolved `ActiveNativeSession`, `NativeSelectedWork`, `NativeExecutionFuture`, settlement products, deadline, and completed output.
- Linux fixture paths: `native/tests/durable_supervisor_linux.rs`, `native/tests/fixtures/durable_supervisor_linux.sh`
- Lane-built broker/worker paths; SHA-256: no binaries existed at the RED SHA, so no SHA-256 could be produced.
- Linux supervisor command; exit code; result/diagnostic: `cargo nextest run -p libpglite-native --test durable_supervisor_linux`; exit `100`; `BROKER_WORKER_BINARY_MISSING: Cargo did not build libpglite-native-broker for the integration fixture`.
- Same-SHA proof (RED): both commands ran with clean source at `2616c386fbee43fbf89fb3fab6b1ee21323f4772` in Lane worktree `/home/ubuntu/bridge-ops/dev-worktrees/libpglite-supervised-native-session-scc-20260725`.

Correction recorded 2026-07-25: the RED command shells were launched directly in the verified Lane worktree rather than through `lane run`, so Cargo used that worktree's default target directory. The earlier evidence text incorrectly named the assigned cargo slot. The common source SHA, commands, exit codes, and diagnostics above are unchanged; no RED target-directory claim is retained.
