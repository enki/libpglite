#!/usr/bin/env python3
import pathlib
import re
import subprocess
import unittest


ROOT = pathlib.Path(__file__).parents[1]


class NativeRuntimeBundleTest(unittest.TestCase):
    def test_client_hard_cut_and_external_products_are_coherent(self):
        client = (ROOT / "src/native_session.rs").read_text()
        for fragments in [
            ("Command", "::new"),
            ("process_", "group"),
            ("NativeProcess", "Custody"),
            ("wait_for_", "process_", "group_", "absence"),
            ("NativeSession", "Supervisor"),
        ]:
            self.assertNotIn("".join(fragments), client)
        self.assertIn("NativeBrokerClient", client)

        cargo = (ROOT / "Cargo.toml").read_text()
        native_cargo = (ROOT / "native/Cargo.toml").read_text()
        self.assertIn('name = "libpglite-native-broker"', cargo)
        self.assertIn('name = "libpglite-native-generation-supervisor"', cargo)
        self.assertIn('name = "libpglite-native-worker"', native_cargo)

    def test_owner_source_pins_required_kernel_custody(self):
        source = "\n".join(
            (ROOT / path).read_text()
            for path in [
                "src/broker_protocol.rs",
                "src/external_broker.rs",
                "src/generation_domain.rs",
                "src/generation_supervisor.rs",
            ]
        )
        for required in [
            "SO_PASSPIDFD",
            "SCM_PIDFD_VALUE",
            "CLONE_INTO_CGROUP_FLAG",
            "cgroup.kill",
            "cgroup.events",
            "PreparedAdmissionSeal",
            "JournalPhase::Selected",
            "TerminalDisposition::Quarantined",
            "TerminalDisposition::Unrecoverable",
            "PR_SET_CHILD_SUBREAPER",
            "landlock_restrict_self",
        ]:
            self.assertIn(required, source)

    def test_backend_link_arguments_target_worker_only(self):
        build = (ROOT / "native/build.rs").read_text()
        self.assertIn("rustc-link-arg-bin=libpglite-native-worker", build)
        self.assertNotRegex(build, r'cargo:rustc-link-arg=(?!bin)')

    def test_bundle_scripts_ship_all_inseparable_products(self):
        build = (ROOT / "scripts/build-native-runtime-bundle.sh").read_text()
        doctor = (ROOT / "scripts/doctor-native-runtime-bundle.sh").read_text()
        for product in [
            "liblibpglite.so",
            "libpglite-native-broker",
            "libpglite-native-generation-supervisor",
            "libpglite-native-worker",
            "libpglite-plugin-v3.h",
            "plugin-v3.symbols",
            "SHA256SUMS",
            "postgres",
        ]:
            self.assertIn(product, build)
            self.assertIn(product, doctor)

    def test_linked_hostile_custody_product_is_a_cargo_gate(self):
        cargo = (ROOT / "Cargo.toml").read_text()
        hostile = (ROOT / "tests/native_generation_custody_hostile.rs").read_text()
        self.assertIn('name = "native-generation-custody-hostile"', cargo)
        self.assertIn("external_broker::run_from_inherited_control", hostile)
        self.assertIn("generation_supervisor::run_from_inherited_control", hostile)

        broker = (ROOT / "src/external_broker.rs").read_text()
        supervisor = (ROOT / "src/generation_supervisor.rs").read_text()
        for proof in [
            "arm_wait_is_bounded_and_keeps_exact_child_custody",
            "indeterminate_and_failed_persistence_retain_generation_custody",
            "zombie_router_skips_other_generation_and_finds_exact_owner",
        ]:
            self.assertIn(proof, broker)
        for proof in [
            "partial_worker_frame_never_becomes_a_complete_frame",
            "owner_loss_and_cancel_win_over_simultaneous_worker_readiness",
            "cancellation_refusal_before_selection_is_affine_retaining",
        ]:
            self.assertIn(proof, supervisor)


if __name__ == "__main__":
    unittest.main()
