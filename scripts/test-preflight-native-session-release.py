#!/usr/bin/env python3
import ctypes
import os
import pathlib
import re
import select
import shutil
import signal
import subprocess
import sys
import time
import unittest


SCRIPT = pathlib.Path(__file__).with_name("preflight-native-session-release.sh")
REPO_ROOT = SCRIPT.parents[1]
HEADER = REPO_ROOT / "abi" / "libpglite-plugin-v3.h"
INVENTORY = REPO_ROOT / "abi" / "plugin-v3.symbols"
CONTRACT = REPO_ROOT / "docs" / "DURABLE-NATIVE-SESSION-REPAIR-CONTRACT.md"
PR_SET_CHILD_SUBREAPER = 36


class PreflightNativeSessionReleaseTest(unittest.TestCase):
    @staticmethod
    def _read_exact(fd, length, timeout):
        deadline = time.monotonic() + timeout
        chunks = bytearray()
        while len(chunks) < length:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"timed out reading {length} fixture bytes")
            readable, _, _ = select.select([fd], [], [], remaining)
            if not readable:
                raise TimeoutError(f"timed out reading {length} fixture bytes")
            chunk = os.read(fd, length - len(chunks))
            if not chunk:
                raise EOFError("fixture pipe closed before the expected receipt")
            chunks.extend(chunk)
        return bytes(chunks)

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
            "liveness write end remains `FD_CLOEXEC`",
            "### Survivable Native Parent-Death Sentry",
            "minimal sentry",
            "outside the target worker's process group",
            "kill(-pgid, SIGKILL)",
            "kill(-pgid, 0)",
            "PR_SET_PDEATHSIG(SIGKILL)",
            "future isolated WebAssembly worker",
        ):
            self.assertIn(required, text)

    @unittest.skipUnless(
        os.name == "posix" and sys.platform.startswith("linux"),
        "hostile process-group containment fixture requires Linux",
    )
    def test_parent_death_sentry_kills_term_resistant_group_after_leader_death(self):
        liveness_read, liveness_write = os.pipe()
        armed_read, armed_write = os.pipe()
        absent_read, absent_write = os.pipe()
        host_pid = None
        sentry_pid = None
        target_pgid = None
        waited_host = False
        waited_sentry = False

        try:
            host_pid = os.fork()
            if host_pid == 0:
                os.close(liveness_read)
                os.close(armed_read)
                os.close(armed_write)
                os.close(absent_read)
                os.close(absent_write)
                while True:
                    signal.pause()

            os.close(liveness_write)
            liveness_write = None

            sentry_pid = os.fork()
            if sentry_pid == 0:
                os.close(armed_read)
                os.close(absent_read)
                libc = ctypes.CDLL(None, use_errno=True)
                if libc.prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
                    os._exit(90)
                descendant_ready_read, descendant_ready_write = os.pipe()
                leader_pid = os.fork()
                if leader_pid == 0:
                    os.close(liveness_read)
                    os.close(armed_write)
                    os.close(absent_write)
                    os.close(descendant_ready_read)
                    os.setpgid(0, 0)
                    descendant_pid = os.fork()
                    if descendant_pid == 0:
                        signal.signal(signal.SIGTERM, signal.SIG_IGN)
                        os.write(descendant_ready_write, b"R")
                        os.close(descendant_ready_write)
                        while True:
                            signal.pause()
                    os.close(descendant_ready_write)
                    os._exit(0)

                os.close(descendant_ready_write)
                try:
                    if os.read(descendant_ready_read, 1) != b"R":
                        os._exit(91)
                    os.close(descendant_ready_read)
                    _, leader_status = os.waitpid(leader_pid, 0)
                    if leader_status != 0:
                        os._exit(92)

                    os.killpg(leader_pid, 0)
                    os.killpg(leader_pid, signal.SIGTERM)
                    time.sleep(0.05)
                    os.killpg(leader_pid, 0)
                    os.write(armed_write, leader_pid.to_bytes(8, "big"))
                    os.close(armed_write)

                    while os.read(liveness_read, 1):
                        pass
                    os.close(liveness_read)

                    os.killpg(leader_pid, signal.SIGKILL)
                    while True:
                        try:
                            os.waitpid(-leader_pid, 0)
                        except ChildProcessError:
                            break
                    deadline = time.monotonic() + 5.0
                    while True:
                        try:
                            os.killpg(leader_pid, 0)
                        except ProcessLookupError:
                            break
                        if time.monotonic() >= deadline:
                            os._exit(93)
                        time.sleep(0.01)
                    os.write(absent_write, b"A")
                    os.close(absent_write)
                    os._exit(0)
                except BaseException:
                    try:
                        os.killpg(leader_pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    os._exit(94)

            os.close(liveness_read)
            liveness_read = None
            os.close(armed_write)
            armed_write = None
            os.close(absent_write)
            absent_write = None

            target_pgid = int.from_bytes(
                self._read_exact(armed_read, 8, 5.0), "big"
            )
            self.assertGreater(target_pgid, 1)

            os.kill(host_pid, signal.SIGKILL)
            _, host_status = os.waitpid(host_pid, 0)
            waited_host = True
            self.assertTrue(os.WIFSIGNALED(host_status))
            self.assertEqual(os.WTERMSIG(host_status), signal.SIGKILL)

            self.assertEqual(self._read_exact(absent_read, 1, 5.0), b"A")
            _, sentry_status = os.waitpid(sentry_pid, 0)
            waited_sentry = True
            self.assertTrue(os.WIFEXITED(sentry_status))
            self.assertEqual(os.WEXITSTATUS(sentry_status), 0)
            with self.assertRaises(ProcessLookupError):
                os.killpg(target_pgid, 0)
        finally:
            for fd in (
                liveness_read,
                liveness_write,
                armed_read,
                armed_write,
                absent_read,
                absent_write,
            ):
                if fd is not None:
                    try:
                        os.close(fd)
                    except OSError:
                        pass
            if target_pgid is not None:
                try:
                    os.killpg(target_pgid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            if host_pid is not None and not waited_host:
                try:
                    os.kill(host_pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                try:
                    os.waitpid(host_pid, 0)
                except ChildProcessError:
                    pass
            if sentry_pid is not None and not waited_sentry:
                try:
                    os.kill(sentry_pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                try:
                    os.waitpid(sentry_pid, 0)
                except ChildProcessError:
                    pass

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
