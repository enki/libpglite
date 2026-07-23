#!/usr/bin/env python3
import pathlib
import re
import shutil
import subprocess
import unittest


SCRIPT = pathlib.Path(__file__).with_name("preflight-native-session-release.sh")
REPO_ROOT = SCRIPT.parents[1]
HEADER = REPO_ROOT / "abi" / "libpglite-plugin-v3.h"
INVENTORY = REPO_ROOT / "abi" / "plugin-v3.symbols"
CONTRACT = REPO_ROOT / "docs" / "DURABLE-NATIVE-SESSION-REPAIR-CONTRACT.md"


class PreflightNativeSessionReleaseTest(unittest.TestCase):
    def test_preflight_proves_current_session_and_package_boundary(self):
        text = SCRIPT.read_text()
        self.assertIn("cargo test --all-features --workspace", text)
        self.assertIn("stale shared-library surface", text)
        self.assertIn("MAX_CAPTURED_OUTPUT_BYTES_PER_STREAM", (
            pathlib.Path(__file__).parents[1] / "src" / "native_session.rs"
        ).read_text())
        self.assertIn("cargo package -p libpglite", text)
        self.assertIn("abi/plugin-v3.symbols", text)
        self.assertIn("abi/libpglite-plugin-v3.h", text)
        self.assertIn("The ABI-v3 contract is frozen.", text)
        self.assertIn("remain unimplemented", text)
        self.assertIn("Release admission remains unadmitted", text)

    def test_header_compiles_as_c11_and_cpp17_with_gcc_and_clang(self):
        compilers = (
            ("gcc", "c11", "c"),
            ("clang", "c11", "c"),
            ("g++", "c++17", "c++"),
            ("clang++", "c++17", "c++"),
        )
        for compiler, standard, language in compilers:
            with self.subTest(compiler=compiler):
                self.assertIsNotNone(
                    shutil.which(compiler),
                    f"required ABI-v3 header compiler is unavailable: {compiler}",
                )
                subprocess.run(
                    [
                        compiler,
                        f"-std={standard}",
                        "-Wall",
                        "-Wextra",
                        "-Werror",
                        "-pedantic",
                        "-fsyntax-only",
                        "-include",
                        str(HEADER),
                        "-x",
                        language,
                        "/dev/null",
                    ],
                    cwd=REPO_ROOT,
                    check=True,
                    capture_output=True,
                    text=True,
                )

    def test_header_declarations_equal_six_symbol_inventory(self):
        declared = re.findall(
            r"^libpglite_plugin_[a-z_]+", HEADER.read_text(), re.MULTILINE
        )
        inventory = INVENTORY.read_text().splitlines()
        self.assertEqual(len(inventory), 6)
        self.assertEqual(sorted(set(declared)), sorted(inventory))

    def test_header_freezes_layout_sizes_and_alignments(self):
        text = HEADER.read_text()
        for type_name, size in (
            ("LibpglitePluginSessionStartRequest", 48),
            ("LibpglitePluginSessionExecuteRequest", 64),
            ("LibpglitePluginSessionTerminalRequest", 48),
            ("LibpglitePluginSessionDisposition", 96),
        ):
            self.assertIn(f"sizeof({type_name}) == {size}", text)
            self.assertIn(
                f"LIBPGLITE_PLUGIN_ALIGNOF({type_name}) == 8", text
            )

    def test_verified_package_requires_header_and_inventory(self):
        text = SCRIPT.read_text()
        self.assertIn(
            'libpglite-${crate_version}/abi/plugin-v3.symbols', text
        )
        self.assertIn(
            'libpglite-${crate_version}/abi/libpglite-plugin-v3.h', text
        )

    def test_help_states_frozen_contract_without_runtime_admission(self):
        completed = subprocess.run(
            ["bash", str(SCRIPT), "--help"],
            cwd=REPO_ROOT,
            check=True,
            capture_output=True,
            text=True,
        )
        help_text = completed.stdout + completed.stderr
        self.assertIn("The ABI-v3 contract is frozen.", help_text)
        self.assertIn("remain unimplemented", help_text)
        self.assertIn("Release admission remains unadmitted", help_text)
        self.assertNotIn(
            "remain unadmitted until the\nABI-v3 signatures", help_text
        )

    def test_contract_freezes_affine_drop_and_liveness_transitions(self):
        text = CONTRACT.read_text()
        for required in (
            "### Root Affine Client Shutdown and Drop",
            "SessionHandle **",
            "preadmitted_cancel_reaper_ticket",
            "libpglite_plugin_session_disposition_release",
            "libpglite_plugin_session_cancel(&mut raw, &request)",
            "`RETAINING` preserves and automatically reschedules",
            "parent-liveness write end",
            "dedicated monitor on fd `4`",
        ):
            self.assertIn(required, text)

    def test_contract_freezes_closed_disposition_and_frame_matrices(self):
        text = CONTRACT.read_text()
        self.assertIn("### Exhaustive C Disposition Matrix", text)
        for kind in (
            "`INVALID`",
            "`STARTED`",
            "`EXECUTED`, empty",
            "`EXECUTED`, cargo",
            "`REFUSED`",
            "`RETAINING`",
            "`RETIRED`",
            "`INDETERMINATE`",
        ):
            self.assertIn(f"| {kind} |", text)
        self.assertIn("### Exhaustive Worker Frame Matrix", text)
        for operation in ("`OPEN`", "`EXECUTE`", "`RETIRE`"):
            self.assertIn(f"| {operation} | request |", text)
        self.assertIn("There is no Cancel operation or unsolicited frame.", text)
        self.assertIn("exactly `0x7f`", text)

    def test_preflight_hard_cuts_old_product_names(self):
        text = SCRIPT.read_text()
        self.assertIn("stale_surface=", text)
        self.assertIn('if rg -n "$stale_surface"', text)
        self.assertNotIn("cargo build -p libpglite-" + "plugin-native", text)
        self.assertNotIn("--crate-type staticlib", text)

    def test_every_retained_script_test_is_wired(self):
        text = SCRIPT.read_text()
        scripts = pathlib.Path(__file__).parent.glob("test-*.py")
        for script in scripts:
            self.assertIn(f"python3 scripts/{script.name}", text)


if __name__ == "__main__":
    unittest.main()
