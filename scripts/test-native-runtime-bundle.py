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


if __name__ == "__main__":
    unittest.main()
