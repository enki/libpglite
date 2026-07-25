# Durable Native Session Positive Checkpoint Evidence

This is bounded checkpoint evidence, not dual-path GREEN or product closure.

- Source SHA: `e97f00ba331e166d071e6023634a73f8e284994d`
- Lane: `/home/ubuntu/bridge-ops/dev-worktrees/libpglite-supervised-native-session-scc-20260725`
- Cargo target: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1`
- Broker binary: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1/debug/libpglite-native-broker`; SHA-256 `7f32d6edcaa22e31b7895c9637f571acb1ac27f14461a9629351f09a088d5d84`
- Worker binary: `/home/ubuntu/bridge-ops/cargo-slots/libpglite-6d8830ee/slot-1/debug/libpglite-native-worker`; SHA-256 `7f2235cf2fa65897f91216ddfce1bd55787c0c131f79e10390efb5d084d1803f`
- Focused Rust command: `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- cargo nextest run -p libpglite-native --lib --test native_session_state_machine`; exit `0`; 10 passed.
- Real Linux command: `lane run --owner libpglite-supervised-native-session-scc-20260725 --repo /home/ubuntu/libpglite -- cargo nextest run -p libpglite-native --test durable_supervisor_linux`; exit `100`; fixture exit `77`, `SUPERVISOR_PREFLIGHT_REFUSED: /sys/fs/cgroup/cgroup.kill is absent`.
- Closure status: no GREEN record. The assigned host cannot execute the required positive systemd/cgroup-v2 absence proof.
