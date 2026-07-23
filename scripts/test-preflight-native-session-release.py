#!/usr/bin/env python3
import pathlib
import unittest


SCRIPT = pathlib.Path(__file__).with_name("preflight-native-session-release.sh")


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
        self.assertIn("worker transport contract are frozen", text)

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
