"""Host-independent tests for the Windows probe's libtest evidence gate."""

from contextlib import redirect_stdout
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("run.py")
SPEC = importlib.util.spec_from_file_location("windows_local_pipe", SCRIPT)
PROBE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PROBE)

SUITE = [
    "running 6 tests",
    *(f"test {case} ... ok" for case in reversed(PROBE.NATIVE_CASES)),
    "test tests::pipe_owner_child ... ignored, spawned as the actual named-pipe endpoint owner",
    "test result: ok. 5 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.03s",
]
PE_OFFSET = 64


def executable_bytes(*, machine=PROBE.MACHINE_AMD64, magic=0x20B, flags=0x0002):
    payload = bytearray(512)
    payload[:2] = b"MZ"
    struct.pack_into("<I", payload, 60, PE_OFFSET)
    payload[PE_OFFSET:PE_OFFSET + 4] = b"PE\0\0"
    struct.pack_into("<HHIIIHH", payload, PE_OFFSET + 4, machine, 1, 0, 0, 0, 240, flags)
    struct.pack_into("<H", payload, PE_OFFSET + 24, magic)
    return bytes(payload)


class NativeSuite(unittest.TestCase):
    def run_test_executable(self, lines, exit_status=0):
        executable = Path("fixture-test.exe")
        with patch.object(PROBE.subprocess, "Popen") as spawn, redirect_stdout(io.StringIO()):
            process = spawn.return_value.__enter__.return_value
            process.stdout = io.StringIO("\r\n".join(["", *lines, ""]))
            process.wait.return_value = exit_status
            result = PROBE.run_native_cases(executable, Path("fixture"), {})
        self.assertEqual(spawn.call_args.args[0], [executable, "--format", "pretty", "--color", "never"])
        self.assertEqual(spawn.call_args.kwargs["executable"], executable)
        return result

    def test_accepts_exact_suite_and_retains_its_output(self):
        captured = self.run_test_executable(SUITE)
        self.assertEqual(captured, SUITE)
        identity = {"sha256": "digest"}
        evidence = PROBE.native_evidence("rust-release", {}, {}, identity, captured)
        self.assertEqual(evidence["native_test_output"], SUITE)
        self.assertEqual(evidence["passed_cases"], list(PROBE.NATIVE_CASES))
        self.assertEqual(evidence["test_executable"], identity)

    def test_rejects_incomplete_or_inconsistent_suite(self):
        for lines, error in (
            (SUITE[1:-1], "complete libtest suite"),
            (["running 5 tests", *SUITE[1:]], "suite header"),
            ([*SUITE[:2], SUITE[1], *SUITE[3:]], "each pass once"),
            ([*SUITE[:-2], "test tests::pipe_owner_child ... ok", SUITE[-1]], "owner fixture ignored"),
            ([*SUITE[:-1], SUITE[-1].replace("0 filtered out", "1 filtered out")], "suite summary"),
            ([*SUITE, *SUITE], "complete libtest suite"),
        ):
            with self.subTest(lines=lines), self.assertRaisesRegex(SystemExit, error):
                self.run_test_executable(lines)

    def test_failed_test_executable_cannot_create_evidence(self):
        with self.assertRaises(subprocess.CalledProcessError) as error:
            self.run_test_executable(SUITE, exit_status=101)
        self.assertEqual(error.exception.returncode, 101)

    def test_offline_evidence_rejects_a_missing_or_false_summary(self):
        for lines in (None, [*SUITE[:-1], SUITE[-1].replace("0 failed", "1 failed")]):
            with self.subTest(lines=lines), self.assertRaises(SystemExit):
                PROBE.native_evidence("rust-release", {}, {}, {}, lines)


class TestExecutable(unittest.TestCase):
    def setUp(self):
        temporary = self.enterContext(tempfile.TemporaryDirectory(prefix="pipe-test-executable-"))
        self.scratch = Path(temporary).resolve()
        self.fixture = self.scratch / "fixture"
        self.build = self.scratch / "build"
        self.executable = self.build / PROBE.TARGET / "debug/build/fixture/1234/out/fixture-123.exe"
        self.executable.parent.mkdir(parents=True)
        self.payload = executable_bytes()
        self.executable.write_bytes(self.payload)
        self.artifact = {
            "reason": "compiler-artifact",
            "manifest_path": str(self.fixture / "Cargo.toml"),
            "target": {"kind": ["lib"], "name": PROBE.FIXTURE_TARGET,
                       "src_path": str(self.fixture / "src/lib.rs")},
            "profile": {"test": True},
            "executable": str(self.executable),
        }

    def resolve(self, *messages):
        return PROBE.resolve_test_artifact("\n".join(map(json.dumps, messages)), self.fixture, self.build)

    def test_compile_selects_only_the_native_fixture_library_test(self):
        other = {**self.artifact, "manifest_path": str(self.scratch / "other/Cargo.toml")}
        library = {**self.artifact, "profile": {"test": False}}
        output = "\n".join(map(json.dumps, (other, library, self.artifact)))
        with patch.object(PROBE.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, output)) as cargo:
            self.assertEqual(PROBE.build_native_executable(self.fixture, self.scratch, {}), self.executable)
        command = cargo.call_args.args[0]
        self.assertEqual(command[:2], ["cargo", "test"])
        self.assertIn("--no-run", command)
        self.assertIn("--lib", command)
        self.assertIn(PROBE.TARGET, command)
        self.assertTrue(cargo.call_args.kwargs["check"])

    def test_artifact_missing_duplicate_or_outside_target_is_refused(self):
        shared = self.scratch / "other.exe"
        shared.write_bytes(self.payload)
        missing = self.executable.with_name("missing.exe")
        for messages, error in (
            ((), "exactly one"),
            ((self.artifact, self.artifact), "exactly one"),
            (({**self.artifact, "executable": None},), "exactly one"),
            (({**self.artifact, "executable": str(shared)},), "outside its isolated Cargo target"),
            (({**self.artifact, "executable": str(missing)},), "outside its isolated Cargo target"),
        ):
            with self.subTest(messages=messages), self.assertRaisesRegex(SystemExit, error):
                self.resolve(*messages)
        with self.assertRaisesRegex(SystemExit, "malformed test artifact metadata"):
            PROBE.resolve_test_artifact("invalid cargo JSON", self.fixture, self.build)

    def test_artifact_rejects_a_target_path_alias(self):
        alias = self.executable.with_name("alias.exe")
        try:
            alias.symlink_to(self.executable)
        except OSError as error:
            self.skipTest(f"symlink creation unavailable: {error}")
        with self.assertRaisesRegex(SystemExit, "outside its isolated Cargo target"):
            self.resolve({**self.artifact, "executable": str(alias)})

    def test_rejects_non_amd64_and_malformed_pe_files(self):
        for payload, error in (
            (b"not a Windows program", "DOS header"),
            (self.payload[:60] + b"\xff" * 4 + self.payload[64:], "PE header offset"),
            (self.payload[:64] + b"bad!" + self.payload[68:], "PE signature"),
            (executable_bytes(machine=0xAA64), "not an AMD64 PE32\\+ executable"),
            (executable_bytes(magic=0x10B), "not an AMD64 PE32\\+ executable"),
            (executable_bytes(flags=0x2002), "not an AMD64 PE32\\+ executable"),
            (self.payload[:100], "not an AMD64 PE32\\+ executable"),
        ):
            with self.subTest(error=error), self.assertRaisesRegex(SystemExit, error):
                self.executable.write_bytes(payload)
                PROBE.executable_identity(self.executable)

    def test_native_run_rechecks_the_same_file_after_launch(self):
        with patch.object(PROBE, "build_native_executable", return_value=self.executable), patch.object(
            PROBE, "run_native_cases", return_value=SUITE,
        ) as run:
            executable, identity, suite = PROBE.run_native_fixture(self.fixture, self.scratch)
            self.assertEqual(run.call_args.args[:2], (self.executable, self.fixture))
        self.assertEqual((executable, suite), (self.executable, SUITE))
        self.assertEqual(identity, {"machine": 0x8664, "format": "PE32+", "bytes": len(self.payload),
                                    "sha256": hashlib.sha256(self.payload).hexdigest()})

        def modify_during_run(*args):
            self.executable.write_bytes(self.payload + b"changed")
            return SUITE

        with patch.object(PROBE, "build_native_executable", return_value=self.executable), patch.object(
            PROBE, "run_native_cases", side_effect=modify_during_run,
        ), self.assertRaisesRegex(SystemExit, "changed during the native run"):
            PROBE.run_native_fixture(self.fixture, self.scratch)

    def test_offline_replay_recomputes_digest_instead_of_executing(self):
        report = self.executable.with_suffix(".json")
        identity = PROBE.executable_identity(self.executable)
        report.write_text(json.dumps(PROBE.native_evidence(
            PROBE.pinned_rust_release(), PROBE.evidence_inputs(), {}, identity, SUITE,
        )), encoding="utf-8")
        with patch.object(PROBE.subprocess, "Popen") as spawn:
            PROBE.verify_retained_report(report, {})
            self.executable.write_bytes(self.payload[:-1] + b"\x01")
            with self.assertRaisesRegex(SystemExit, "report differs from this checkout, executable"):
                PROBE.verify_retained_report(report, {})
        spawn.assert_not_called()


if __name__ == "__main__":
    unittest.main()
