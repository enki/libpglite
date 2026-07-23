#!/usr/bin/env python3
import pathlib
import shutil
import subprocess
import tempfile
import unittest


SCRIPT = pathlib.Path(__file__).with_name("preflight-native-session-release.sh")
ROOT = pathlib.Path(__file__).parents[1]
CONTRACT = ROOT / "docs" / "DURABLE-NATIVE-SESSION-REPAIR-CONTRACT.md"
HEADER = ROOT / "abi" / "libpglite-plugin-v3.h"
SYMBOLS = ROOT / "abi" / "plugin-v3.symbols"

EXPECTED_SYMBOLS = [
    "libpglite_plugin_abi_version",
    "libpglite_plugin_session_start",
    "libpglite_plugin_session_execute",
    "libpglite_plugin_session_retire",
    "libpglite_plugin_session_cancel",
    "libpglite_plugin_session_disposition_release",
]


class PreflightNativeSessionReleaseTest(unittest.TestCase):
    def test_preflight_proves_current_session_and_package_boundary(self):
        text = SCRIPT.read_text()
        self.assertIn("cargo test --all-features --workspace", text)
        self.assertIn("stale shared-library surface", text)
        self.assertIn("NativeBrokerClient", (
            pathlib.Path(__file__).parents[1] / "src" / "native_session.rs"
        ).read_text())
        self.assertIn("cargo package -p libpglite", text)
        self.assertIn("abi/plugin-v3.symbols", text)
        self.assertIn("build-native-runtime-bundle.sh", text)
        self.assertIn("doctor-native-runtime-bundle.sh", text)
        self.assertIn("abi/libpglite-plugin-v3.h", text)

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

    def test_generation_authority_contract_is_pinned(self):
        text = CONTRACT.read_text()
        required = [
            "resp_06c2f148ae226303006a62693cbe00819b91bf8f24504e8340",
            "Fable final correction review, session `37842`",
            "external `NativeGenerationAuthority`",
            "`NativeSessionBroker`",
            "`NativeGenerationSupervisor` per generation",
            "private `PreparedAdmissionSeal`",
            "`SCM_RIGHTS`-duplicated storage lease",
            "plugin-minted nonzero generation allocated by the broker",
            "`src/native_session.rs:21-108`",
            "`NativeBrokerClient::start`",
            "Quarantined(GenerationAuthority, RecoverableFault)",
            "Unrecoverable(OwnerLossFault, PoisonedStorageSeal)",
            "quarantined flags are exactly `0x0c`",
            "unrecoverable flags are exactly `0x04`",
            "ordinary retirement | all nine conjunction facts produce exact `0x7f`",
        ]
        for phrase in required:
            self.assertIn(phrase, text)
        self.assertNotIn("### Survivable Native Parent-Death Sentry", text)
        self.assertNotIn("move ownership into `native/src/session.rs`", text)

    def test_canonical_header_pins_six_symbols_layout_and_neutral_algebra(self):
        header = HEADER.read_text()
        self.assertEqual(SYMBOLS.read_text().splitlines(), EXPECTED_SYMBOLS)
        for symbol in EXPECTED_SYMBOLS:
            self.assertEqual(header.count(f"{symbol}("), 1)

        required = [
            "LIBPGLITE_PLUGIN_START_REQUEST_SIZE UINT32_C(48)",
            "int32_t data_dir_fd;",
            "offsetof(LibpglitePluginSessionStartRequest, data_dir_fd) == 32",
            "LIBPGLITE_PLUGIN_PROOF_PRIMARY_EXECUTOR_SETTLED UINT64_C(0x01)",
            "LIBPGLITE_PLUGIN_PROOF_EXECUTION_DOMAIN_EMPTY UINT64_C(0x02)",
            "LIBPGLITE_PLUGIN_PROOF_REQUEST_SIDE_TERMINAL UINT64_C(0x04)",
            "LIBPGLITE_PLUGIN_PROOF_RESPONSE_SIDE_TERMINAL UINT64_C(0x08)",
            "LIBPGLITE_PLUGIN_PROOF_DIAGNOSTIC_SIDE_TERMINAL UINT64_C(0x10)",
            "LIBPGLITE_PLUGIN_PROOF_AUXILIARY_CUSTODY_SETTLED UINT64_C(0x20)",
            "LIBPGLITE_PLUGIN_PROOF_NO_TRAILING_OR_PARTIAL_DATA UINT64_C(0x40)",
            "LIBPGLITE_PLUGIN_RETIRED_PROOF_REQUIRED UINT64_C(0x7f)",
            "LIBPGLITE_PLUGIN_QUARANTINED_INDETERMINATE_FLAGS == UINT32_C(0x0c)",
            "LIBPGLITE_PLUGIN_UNRECOVERABLE_INDETERMINATE_FLAGS == UINT32_C(0x04)",
            "LIBPGLITE_PLUGIN_SUPERVISOR_OWNER_LOST UINT32_C(10)",
        ]
        for phrase in required:
            self.assertIn(phrase, header)

        forbidden = [
            "admission_seal",
            "LIBPGLITE_PLUGIN_INDETERMINATE_FLAGS ",
            "PROOF_LEADER_REAPED",
            "PROOF_PROCESS_GROUP_ABSENT",
            "SUPERVISOR_GROUP_SIGNAL",
            "SUPERVISOR_GROUP_PRESENT",
            "RETIREMENT_SIGNAL_REFUSED",
            "RETIREMENT_CHILD_OBSERVATION",
            "TRANSPORT_STDOUT_READ",
        ]
        for phrase in forbidden:
            self.assertNotIn(phrase, header)

    def test_canonical_header_compiles_in_pinned_c_and_cpp_modes(self):
        cases = [
            ("gcc", "c", "c11"),
            ("clang", "c", "c11"),
            ("g++", "cc", "c++17"),
            ("clang++", "cc", "c++17"),
        ]
        with tempfile.TemporaryDirectory() as temporary:
            directory = pathlib.Path(temporary)
            for compiler, extension, standard in cases:
                executable = shutil.which(compiler)
                self.assertIsNotNone(executable, f"required compiler missing: {compiler}")
                source = directory / f"header-{compiler.replace('+', 'p')}.{extension}"
                output = directory / f"header-{compiler.replace('+', 'p')}.o"
                source.write_text('#include "abi/libpglite-plugin-v3.h"\n')
                subprocess.run(
                    [
                        executable,
                        f"-std={standard}",
                        "-Wall",
                        "-Wextra",
                        "-Werror",
                        "-I",
                        str(ROOT),
                        "-c",
                        str(source),
                        "-o",
                        str(output),
                    ],
                    check=True,
                    cwd=ROOT,
                )


if __name__ == "__main__":
    unittest.main()
