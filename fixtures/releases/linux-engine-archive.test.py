"""Host-independent regression tests for the retained Linux smoke evidence."""

from copy import deepcopy
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("linux-engine-archive.py")
SPEC = importlib.util.spec_from_file_location("linux_archive", SCRIPT)
ARCHIVE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ARCHIVE)
BUILD = "cate-linux-fixture-replay-test"
DIGEST = "1" * 64
PAYLOAD = b"fixture portable archive\n"
ELF_HEADER = """ELF Header:
  Class:                             ELF64
  Data:                              2's complement, little endian
  Type:                              DYN (Position-Independent Executable file)
  Machine:                           Advanced Micro Devices X86-64
"""
ELF = ELF_HEADER + """
  [Requesting program interpreter: /lib64/ld-linux-x86-64.so.2]
  (NEEDED) Shared library: [libc.so.6]
Version needs section '.gnu.version_r' contains 1 entry:
  0x0000: Version: 1  File: libc.so.6  Cnt: 1
  0x0010: Name: GLIBC_2.35  Flags: none  Version: 2
"""
RELR_TAGS = """ 0x0000000000000024 (RELR)               0x780
 0x0000000000000023 (RELRSZ)             16 (bytes)
 0x0000000000000025 (RELRENT)            8 (bytes)
"""
RELR_ELF = ELF.replace("Version needs", RELR_TAGS + "Version needs").replace("Cnt: 1", "Cnt: 2") + (
    "  0x0020: Name: GLIBC_ABI_DT_RELR  Flags: none  Version: 3\n"
)
GNU_PROPERTIES = """
Displaying notes found in: .note.gnu.property
  Owner                Data size       Description
  GNU                  0x00000020      NT_GNU_PROPERTY_TYPE_0 (property note)
      Properties: x86 ISA needed: {needed}
        x86 ISA used: x86-64-v3
"""


class Replay(unittest.TestCase):
    def setUp(self):
        target = ARCHIVE.ROOT / "target"
        target.mkdir(exist_ok=True)
        scratch = self.enterContext(tempfile.TemporaryDirectory(prefix="archive-replay-test-", dir=target))
        self.report = Path(scratch)
        for name in ARCHIVE.EVIDENCE_LOGS:
            self.write(name, "")
        self.baseline = ARCHIVE.release_baseline()
        self.os_release = (f'ID={self.baseline["os_id"]}\n'
                           f'VERSION_ID="{self.baseline["os_version_id"]}"\n')
        self.write("os-release.txt", self.os_release)
        for name in ARCHIVE.ARTIFACTS:
            self.write(f"{name}-elf.txt", ELF)
        self.write("altered-skill.stderr.log",
                   f"cate-engine: pinned bundled file digest mismatch: {ARCHIVE.PINNED_SKILL}\n")
        self.write("duplicate-runtime.stderr.log", "cate-engine: runtime activity lease is still held\n")
        self.write("tampered-archive.stderr.log", "xtask: engine archive integrity check failed: mismatch\n")
        pins = {name: ARCHIVE.sha256(ARCHIVE.ROOT / name) for name in ARCHIVE.EVIDENCE_INPUTS}
        self.write("dependency-notices.txt", "\n".join([
            "Cate dependency notices", "Scope: engine", f"Target: {ARCHIVE.TARGET}", "Profile: release",
            f"Build: {BUILD}", f"Cargo.lock SHA-256: {pins['Cargo.lock']}",
            f"Engine SHA-256: {DIGEST}", f"CLI SHA-256: {DIGEST}",
        ]) + "\n\n===== fixture =====\n--- LICENSE ---\n")
        with (ARCHIVE.ROOT / "Cargo.toml").open("rb") as config:
            version = tomllib.load(config)["workspace"]["package"]["version"]
        with (ARCHIVE.ROOT / "rust-toolchain.toml").open("rb") as config:
            rust = tomllib.load(config)["toolchain"]["channel"]
        compatibility = ARCHIVE.protocol_compatibility()
        [skill] = [item for item in ARCHIVE.read_record(ARCHIVE.ROOT / "assets/manifest.json")["assets"]
                   if item["path"] == ARCHIVE.PINNED_SKILL]
        self.record = {
            "schema": ARCHIVE.EVIDENCE_SCHEMA, "inputs": pins,
            "host": {"system": "Linux", "machine": "x86_64", "libc": f"glibc {self.baseline['glibc']}",
                     "kernel": "fixture"},
            "compiler": [f"host: {ARCHIVE.TARGET}", f"release: {rust}"],
            "version": {"build": {"id": BUILD, "target": ARCHIVE.TARGET},
                        "product": version, "protocol": "cate-native", "compatibility": compatibility},
            "archive": {"format": 3, "artifact": "cate-engine-archive", "build": BUILD,
                        "target": ARCHIVE.TARGET, "version": version, "compatibility": compatibility,
                        "archiveSha256": hashlib.sha256(PAYLOAD).hexdigest(), "archiveSize": len(PAYLOAD)},
            "installed_sha256": dict.fromkeys(ARCHIVE.ARTIFACTS, DIGEST),
            "installed_elf": {name: {
                "sha256": DIGEST, "interpreter": ARCHIVE.INTERPRETER, "needed_libraries": ["libc.so.6"],
                "x86_isa_needed": [],
                "glibc_symbol_floor": "2.35", "glibc_loader_floor": "2.35",
                "other_glibc_requirements": [], "packed_relative_relocations": False,
            } for name in ARCHIVE.ARTIFACTS},
            "tampered_payload_rejected": True,
            "bundled_skill": {"path": ARCHIVE.PINNED_SKILL.removeprefix("assets/"),
                              "sha256": skill["sha256"], "altered_copy_rejected": True},
            "runtime": {
                "epoch": "3" * 32, "previous_epoch": "2" * 32, "runtime_id": "1" * 32,
                "local_socket_connected": True, "negotiated_version_verified": True,
                "unadmitted_workspace_rpc_denied": True, "competing_start_rejected": True,
                "stale_socket_recovered": True, "clean_exit": True,
            },
        }
        notice_path = self.report / "dependency-notices.txt"
        original = {
            "members": {name: [1, inode, 0, 0o700] for inode, name in enumerate(
                (".", *ARCHIVE.ARTIFACTS, ARCHIVE.INSTALLED_NOTICES), start=10,
            )},
            "notices_sha256": ARCHIVE.sha256(notice_path),
        }
        changed = deepcopy(original)
        changed["members"][ARCHIVE.INSTALLED_NOTICES][2] = 2
        changed["notices_sha256"] = hashlib.sha256(
            ARCHIVE.changed_notices(notice_path.read_bytes()),
        ).hexdigest()
        self.retry = {
            "reuse": {
                "reply": {"scope": "installedEngineArchive", "outcome": "reused",
                          "archive": self.record["archive"], "directory": f"/tmp/install/{BUILD}"},
                "before": original, "after": deepcopy(original),
            },
            "refusal": {
                "returncode": 1, "stdout": "",
                "stderr": "xtask: existing engine installation differs from the signed release\n",
                "before": changed, "after": deepcopy(changed),
            },
        }
        self.write_retry()
        offset = len(PAYLOAD) // 2
        original = {"size": len(PAYLOAD), "byte": PAYLOAD[offset],
                    "sha256": self.record["archive"]["archiveSha256"]}
        changed = {**original, "byte": PAYLOAD[offset] ^ 1,
                   "sha256": hashlib.sha256(self.tampered_payload()).hexdigest()}
        self.installer_stderr = (self.report / "tampered-archive.stderr.log").read_text(encoding="utf-8")
        self.installation = {
            "offset": offset, "payload": {"before": original, "changed": changed, "restored": dict(original)},
            "refusal": {"returncode": 1, "stdout": ""},
            "root_entries": {"before": [], "refused": [], "installed": [BUILD, "install.lock"]},
            "receipt": {**self.retry["reuse"]["reply"], "outcome": "installed"},
        }
        self.write_installation()
        version_info = self.record["version"]
        runtime = self.record["runtime"]
        self.protocol = {
            phase: {
                "ready": {
                    "epoch": runtime[epoch], "runtime_id": runtime["runtime_id"],
                    "local_only": True, "version": version_info,
                },
                "replies": {
                    "hello": {"type": "hello", "version": version_info},
                    "version": {"type": "response", "id": 1,
                                "reply": {"status": "ok", "value": version_info}},
                    "document_snapshot": {"type": "response", "id": 2,
                                          "reply": {"status": "error", "value": {"code": "unauthorized"}}},
                },
            }
            for phase, epoch in (("initial", "previous_epoch"), ("recovered", "epoch"))
        }
        workspace = "/tmp/cate-lnx-fixture/workspace"
        self.protocol["workspace"] = workspace
        for inode, phase in enumerate(("initial", "recovered"), start=20):
            identity = {"device": 3, "inode": inode, "changed_seconds": 1000, "changed_nanos": 42}
            self.protocol[phase]["socket_identity"] = identity
            self.protocol[phase]["registration"] = {
                "format": 2, "root": list(workspace.encode()), "socket": dict(identity),
            }
            self.protocol[phase]["activity_lock_identity"] = [3, 10]
            self.protocol[phase]["retained_data_sha256"] = hashlib.sha256(ARCHIVE.RETAINED_RUNTIME_DATA).hexdigest()
        initial_socket = self.protocol["initial"]["socket_identity"]
        self.protocol["process_outcomes"] = {
            "competing_start": {"returncode": 1, "stdout": "", "socket_identity": dict(initial_socket)},
            "forced_exit": {"returncode": -ARCHIVE.LINUX_SIGKILL, "socket_identity": dict(initial_socket)},
            "clean_exit": {"returncode": 0, "socket_present": False},
        }
        self.write_protocol()

    def write(self, name, data):
        (self.report / name).write_text(data, encoding="utf-8")

    def bind_logs(self):
        self.record["files"] = {name: ARCHIVE.sha256(self.report / name) for name in ARCHIVE.EVIDENCE_LOGS}

    def write_protocol(self):
        self.write("runtime-protocol.json", json.dumps(self.protocol))
        self.bind_logs()

    def write_retry(self):
        self.write("installation-retry.json", json.dumps(self.retry))
        self.bind_logs()

    def write_installation(self):
        self.write("archive-installation.json", json.dumps(self.installation))
        self.bind_logs()

    @staticmethod
    def tampered_payload():
        changed = bytearray(PAYLOAD)
        changed[len(changed) // 2] ^= 1
        return bytes(changed)

    def verify(self, build=BUILD):
        ARCHIVE.verify_evidence(self.report, self.record, build)

    def test_replay_requires_observed_lifecycle_outcomes_with_success_flags(self):
        del self.protocol["process_outcomes"]
        self.write_protocol()
        with self.assertRaisesRegex(ValueError, "missing runtime process outcome evidence"):
            self.verify()

    def test_replay_rejects_inconsistent_lifecycle_observations(self):
        original = deepcopy(self.protocol)
        next_socket = original["recovered"]["socket_identity"]
        outcomes = "process_outcomes"
        for path, wrong, error in (
            (("initial", "activity_lock_identity"), [3, True], "invalid activity lock identity"),
            (("recovered", "activity_lock_identity"), [3, 11], "replaced the persistent activity lock"),
            (("recovered", "retained_data_sha256"), DIGEST, "did not retain the exact fixture data"),
            ((outcomes, "competing_start", "returncode"), True, "unexpected competing_start return code"),
            ((outcomes, "competing_start", "stdout"), "ready\n", "unexpected stdout"),
            ((outcomes, "competing_start", "socket_identity"), next_socket, "competing_start runtime registration"),
            ((outcomes, "forced_exit", "returncode"), -15, "unexpected forced_exit return code"),
            ((outcomes, "forced_exit", "socket_identity"), next_socket, "forced_exit runtime registration"),
            ((outcomes, "clean_exit", "returncode"), -15, "unexpected clean_exit return code"),
            ((outcomes, "clean_exit", "socket_present"), True, "did not remove the runtime socket"),
        ):
            with self.subTest(path=path):
                self.protocol = deepcopy(original)
                field = self.protocol
                for name in path[:-1]:
                    field = field[name]
                field[path[-1]] = wrong
                self.write_protocol()
                with self.assertRaisesRegex(ValueError, error):
                    self.verify()

    def test_replay_cli_matches_expected_build(self):
        self.write("accepted.json", json.dumps(self.record))
        reply = subprocess.run(
            [sys.executable, "-B", SCRIPT, "--verify-report", self.report, "--expect-build", BUILD],
            capture_output=True, check=True, text=True,
        )
        self.assertIn(BUILD, reply.stdout)

    def test_replay_rejects_another_build_or_checkout(self):
        with self.assertRaisesRegex(ValueError, "wrong fixture build identity"):
            self.verify("cate-linux-fixture-another")
        for path in ("Cargo.lock", ARCHIVE.PROTOCOL_SOURCE, ARCHIVE.BASELINE_CONFIG):
            with self.subTest(path=path):
                original = self.record["inputs"][path]
                self.record["inputs"][path] = DIGEST
                with self.assertRaisesRegex(ValueError, "inputs differ"):
                    self.verify()
                self.record["inputs"][path] = original

    def test_replay_rejects_consistent_metadata_with_wrong_protocol_compatibility(self):
        current = ARCHIVE.protocol_compatibility()
        for compatibility in (current - 1, float(current)):
            with self.subTest(compatibility=compatibility):
                self.record["version"]["compatibility"] = compatibility
                self.record["archive"]["compatibility"] = compatibility
                # Readiness and both RPC replies share the same version object.
                self.write_protocol()
                with self.assertRaisesRegex(ValueError, "compatibility differs"):
                    self.verify()

    def test_replay_rejects_changed_diagnostics_and_recomputes_glibc(self):
        self.write("cate-elf.txt", ELF.replace("2.35", "2.38"))
        with self.assertRaisesRegex(ValueError, "diagnostics differ"):
            self.verify()
        self.bind_logs()
        with self.assertRaisesRegex(ValueError, "ELF requirements"):
            self.verify()

    def test_replay_rejects_missing_or_incompatible_elf_header(self):
        for original, replacement, error in (
            (ELF_HEADER + "\n", "", "missing the ELF header"),
            ("ELF64", "ELF32", "ELF header Class"),
            ("little endian", "big endian", "ELF header Data"),
            ("DYN (Position-Independent Executable file)", "REL (Relocatable file)", "ELF header Type"),
            ("Advanced Micro Devices X86-64", "AArch64", "ELF header Machine"),
            ("Advanced Micro Devices X86-64", "Advanced Micro Devices X86-64\n  Machine: AArch64",
             "ELF header Machine"),
        ):
            with self.subTest(replacement=replacement):
                self.write("cate-elf.txt", ELF.replace(original, replacement))
                self.bind_logs()
                with self.assertRaisesRegex(ValueError, error):
                    self.verify()

    def test_replay_checks_relr_against_the_actual_loader_floor(self):
        self.write("cate-elf.txt", RELR_ELF)
        self.bind_logs()
        self.record["installed_elf"]["cate"].update(
            glibc_loader_floor="2.36",
            other_glibc_requirements=[ARCHIVE.RELR_ABI_VERSION],
            packed_relative_relocations=True,
        )
        self.verify()
        self.record["installed_elf"]["cate"]["glibc_loader_floor"] = "2.35"
        with self.assertRaisesRegex(ValueError, "ELF requirements"):
            self.verify()

    def test_replay_requires_the_declared_os_release(self):
        self.write("os-release.txt", "")
        with self.assertRaisesRegex(ValueError, "diagnostics differ"):
            self.verify()
        for os_release, error in (
            (f'ID=debian\nVERSION_ID="{self.baseline["os_version_id"]}"\n', "os-release ID"),
            (f'ID={self.baseline["os_id"]}\nVERSION_ID=0.01\n', "os-release VERSION_ID"),
            (self.os_release + 'VERSION_ID="0.01"\n', "os-release VERSION_ID"),
        ):
            with self.subTest(os_release=os_release):
                self.write("os-release.txt", os_release)
                self.bind_logs()
                with self.assertRaisesRegex(ValueError, error):
                    self.verify()

    def test_replay_requires_the_declared_runner_and_rejects_a_higher_elf_floor(self):
        major, minor, _ = ARCHIVE.glibc_version(self.baseline["glibc"])
        self.record["host"]["libc"] = f"glibc {major}.{minor + 1}"
        with self.assertRaisesRegex(ValueError, "baseline requires a glibc"):
            self.verify()
        patch = f"{major}.{minor}.1"
        self.record["host"]["libc"] = f"glibc {patch}"
        self.verify()
        self.write("cate-elf.txt", ELF.replace("GLIBC_2.35", f"GLIBC_{patch}"))
        self.bind_logs()
        self.record["installed_elf"]["cate"].update(glibc_symbol_floor=patch, glibc_loader_floor=patch)
        with self.assertRaisesRegex(ValueError, "exceeding the declared archive baseline"):
            self.verify()

    def test_historical_evidence_cannot_satisfy_baseline_acceptance(self):
        self.record["schema"] = ARCHIVE.EVIDENCE_SCHEMA - 1
        with self.assertRaisesRegex(ValueError, "unsupported Linux archive evidence schema"):
            self.verify()

    def test_replay_binds_the_generic_x86_isa_and_ignores_isa_used(self):
        self.write("cate-elf.txt", ELF + GNU_PROPERTIES.format(needed=ARCHIVE.X86_ISA_BASELINE))
        self.bind_logs()
        self.record["installed_elf"]["cate"]["x86_isa_needed"] = [ARCHIVE.X86_ISA_BASELINE]
        self.verify()
        self.record["installed_elf"]["cate"]["x86_isa_needed"] = []
        with self.assertRaisesRegex(ValueError, "ELF requirements"):
            self.verify()
        self.write("cate-elf.txt", ELF + GNU_PROPERTIES.format(needed="<None>"))
        self.bind_logs()
        self.verify()

    def test_replay_rejects_elevated_and_unknown_mandatory_x86_isa(self):
        for needed in ("x86-64-v2", "x86-64-baseline, x86-64-v3", "x86-64-v4",
                       "x86-64-baseline, <unknown flags: 0x10>"):
            with self.subTest(needed=needed):
                self.write("cate-elf.txt", ELF + GNU_PROPERTIES.format(needed=needed))
                self.bind_logs()
                with self.assertRaisesRegex(ValueError, "mandatory x86 ISA requirements"):
                    self.verify()

    def test_linker_marker_requires_glibc_236_even_without_packed_entries(self):
        diagnostic = RELR_ELF.replace(RELR_TAGS, "")
        requirements = ARCHIVE.elf_requirements(diagnostic, "cate", "2.36")
        self.assertFalse(requirements["packed_relative_relocations"])
        self.assertEqual(requirements["glibc_symbol_floor"], "2.35")
        self.assertEqual(requirements["glibc_loader_floor"], "2.36")
        with self.assertRaisesRegex(ValueError, "requires glibc 2.36"):
            ARCHIVE.elf_requirements(diagnostic, "cate", "2.35")

    def test_replay_rejects_incompatible_glibc_loader_diagnostics(self):
        for diagnostic, error in (
            (ELF + "  0x0020: Name: GLIBC_PRIVATE  Flags: none  Version: 3\n",
             "unsupported glibc requirements: GLIBC_PRIVATE"),
            (RELR_ELF.replace("GLIBC_ABI_DT_RELR", "GLIBC_FUTURE"),
             "unsupported glibc requirements: GLIBC_FUTURE"),
            (RELR_ELF.split("  0x0020:")[0], "DT_RELR without a GLIBC_ABI_DT_RELR"),
            (RELR_ELF.replace("File: libc.so.6", "File: libfixture.so.1"),
             "no GLIBC_ABI_DT_RELR dependency on libc.so.6"),
            (RELR_ELF.replace("(RELRENT)", "(RELRSZ)"), "incomplete or duplicate DT_RELR"),
        ):
            with self.subTest(error=error):
                self.write("cate-elf.txt", diagnostic)
                self.bind_logs()
                with self.assertRaisesRegex(ValueError, error):
                    self.verify()

    def test_replay_rejects_stale_notices_even_with_matching_evidence_digest(self):
        path = self.report / "dependency-notices.txt"
        path.write_text(path.read_text(encoding="utf-8").replace(self.record["inputs"]["Cargo.lock"], DIGEST),
                        encoding="utf-8")
        self.bind_logs()
        with self.assertRaisesRegex(ValueError, "notices disagree"):
            self.verify()

    def test_replay_requires_tampered_install_observations_with_matching_evidence_digest(self):
        original = deepcopy(self.installation)
        for path, wrong, error in (
            (("offset",), 0, "missing exact tampered payload"),
            (("payload", "before", "sha256"), DIGEST, "missing exact tampered payload"),
            (("payload", "changed", "size"), len(PAYLOAD) + 1, "missing exact tampered payload"),
            (("payload", "changed", "byte"), PAYLOAD[len(PAYLOAD) // 2], "missing exact tampered payload"),
            (("payload", "changed", "sha256"), self.record["archive"]["archiveSha256"],
             "missing exact tampered payload"),
            (("payload", "restored", "sha256"), DIGEST, "signed payload was not restored"),
            (("refusal", "returncode"), True, "missing failed install result"),
            (("root_entries", "refused"), [".archive-stage-fixture"], "install root changed after refusal"),
            (("root_entries", "installed"), [BUILD, "install.lock", "unexpected"], "unexpected entries after retry"),
            (("receipt", "outcome"), "reused", "restored archive did not install"),
            (("receipt", "directory"), f"/tmp/other/{BUILD}", "restored archive did not install"),
        ):
            with self.subTest(path=path):
                self.installation = deepcopy(original)
                field = self.installation
                for name in path[:-1]:
                    field = field[name]
                field[path[-1]] = wrong
                self.write_installation()
                with self.assertRaisesRegex(ValueError, error):
                    self.verify()

    def test_archive_installation_exercises_real_payload_and_empty_root(self):
        archive = self.report / "cate-engine.tar.gz"
        archive.write_bytes(PAYLOAD)
        root = self.report / "install"
        root.mkdir()
        destination = root / BUILD
        self.retry["reuse"]["reply"]["directory"] = str(destination)
        self.write_retry()
        calls = iter((self.tampered_payload(), PAYLOAD))

        def install(environment, *command):
            expected = next(calls)
            self.assertEqual(archive.read_bytes(), expected)
            self.assertEqual(list(root.iterdir()), [])
            if expected != PAYLOAD:
                raise subprocess.CalledProcessError(1, command, output="", stderr=self.installer_stderr)
            (root / "install.lock").touch()
            destination.mkdir()
            return json.dumps({**self.installation["receipt"], "directory": str(destination)})

        with patch.object(ARCHIVE, "run", side_effect=install) as install:
            result = ARCHIVE.install_after_tamper_refusal(
                {}, ("installer",), archive, root, self.record["archive"], self.report,
            )
        self.assertEqual(install.call_count, 2)
        self.assertEqual(result, destination)
        self.assertEqual(archive.read_bytes(), PAYLOAD)
        self.bind_logs()
        self.verify()

    def test_archive_installation_refuses_failed_install_leftovers_before_retry(self):
        archive = self.report / "cate-engine.tar.gz"
        archive.write_bytes(PAYLOAD)
        root = self.report / "install"
        root.mkdir()

        def install(environment, *command):
            (root / ".archive-stage-fixture").mkdir()
            raise subprocess.CalledProcessError(1, command, output="", stderr=self.installer_stderr)

        with patch.object(ARCHIVE, "run", side_effect=install) as install:
            with self.assertRaisesRegex(ValueError, "tampered archive left files in the installation root"):
                ARCHIVE.install_after_tamper_refusal({}, ("installer",), archive, root, self.record["archive"], self.report)
        self.assertEqual(install.call_count, 1)
        self.assertEqual(archive.read_bytes(), PAYLOAD)

    def test_replay_requires_reuse_of_the_same_installation(self):
        reuse = self.retry["reuse"]
        reuse["reply"]["outcome"] = "installed"
        self.write_retry()
        with self.assertRaisesRegex(ValueError, "did not reuse the verified archive"):
            self.verify()
        reuse["reply"]["outcome"] = "reused"
        reuse["after"]["members"]["cate-engine"][1] += 1
        self.write_retry()
        with self.assertRaisesRegex(ValueError, "repeat install changed the installed files"):
            self.verify()

    def test_replay_requires_conflict_without_overwriting_the_changed_notices(self):
        refusal = self.retry["refusal"]
        stderr = refusal["stderr"]
        refusal["stderr"] = "xtask: unrelated error\n"
        self.write_retry()
        with self.assertRaisesRegex(ValueError, "missing changed-installation refusal"):
            self.verify()
        refusal["stderr"] = stderr
        refusal["after"]["notices_sha256"] = self.retry["reuse"]["before"]["notices_sha256"]
        self.write_retry()
        with self.assertRaisesRegex(ValueError, "installer altered the changed installation"):
            self.verify()

    def test_installation_retry_exercises_real_disposable_files(self):
        install_root = self.report / "install"
        install_root.mkdir()
        destination = install_root / BUILD
        destination.mkdir()
        for name in ARCHIVE.ARTIFACTS:
            (destination / name).write_bytes(b"fixture executable")
        notices = (self.report / "dependency-notices.txt").read_bytes()
        installed_notices = destination / ARCHIVE.INSTALLED_NOTICES
        installed_notices.write_bytes(notices)
        installed_notices.chmod(0o400)
        reply = {**self.retry["reuse"]["reply"], "directory": str(destination)}
        calls = iter((notices, ARCHIVE.changed_notices(notices)))

        def installed(environment, *command):
            expected = next(calls)
            self.assertEqual(installed_notices.read_bytes(), expected)
            if expected == notices:
                return json.dumps(reply)
            raise subprocess.CalledProcessError(
                1, command, output="", stderr=self.retry["refusal"]["stderr"],
            )

        command = ("installer",)
        with patch.object(ARCHIVE, "run", side_effect=installed) as run:
            ARCHIVE.exercise_installation_retry({}, command, destination, self.record["archive"], self.report)
        self.assertEqual(run.call_count, 2)
        self.assertEqual(installed_notices.read_bytes(), ARCHIVE.changed_notices(notices))
        self.installation["receipt"]["directory"] = str(destination)
        self.write_installation()
        self.verify()

    def test_replay_rejects_missing_rejection_and_reused_epoch(self):
        self.write("duplicate-runtime.stderr.log", "")
        self.bind_logs()
        with self.assertRaisesRegex(ValueError, "missing duplicate-runtime rejection"):
            self.verify()
        self.write("duplicate-runtime.stderr.log", "cate-engine: runtime activity lease is still held\n")
        self.bind_logs()
        self.record["runtime"]["epoch"] = self.record["runtime"]["previous_epoch"]
        with self.assertRaisesRegex(ValueError, "missing runtime lifecycle"):
            self.verify()

    def test_replay_rejects_incorrect_protocol_replies_even_with_matching_digest(self):
        with self.subTest(phase="initial"):
            replies = self.protocol["initial"]["replies"]
            expected = replies["hello"]
            replies["hello"] = {"type": "hello", "version": {"protocol": "other"}}
            self.write_protocol()
            with self.assertRaisesRegex(ValueError, "runtime hello differs"):
                self.verify()
            replies["hello"] = expected
        with self.subTest(phase="recovered"):
            replies = self.protocol["recovered"]["replies"]
            expected = replies["version"]
            for wrong_id in (8, True, 1.0):
                replies["version"] = {**expected, "id": wrong_id}
                self.write_protocol()
                with self.assertRaisesRegex(ValueError, "runtime version RPC differs"):
                    self.verify()
            replies["version"] = expected
            replies["document_snapshot"] = {
                "type": "response", "id": 2, "reply": {"status": "ok", "value": {}},
            }
            self.write_protocol()
            with self.assertRaisesRegex(ValueError, "workspace-access denial"):
                self.verify()

    def test_replay_matches_readiness_to_both_runtime_epochs(self):
        self.protocol["recovered"]["ready"]["epoch"] = self.record["runtime"]["previous_epoch"]
        self.write_protocol()
        with self.assertRaisesRegex(ValueError, "recovered runtime readiness"):
            self.verify()

    def test_replay_requires_both_registrations_to_match_their_workspaces_and_sockets(self):
        initial = self.protocol["initial"]
        recovered = self.protocol["recovered"]
        initial["registration"]["root"].append(47)
        self.write_protocol()
        with self.assertRaisesRegex(ValueError, "initial runtime registration does not match"):
            self.verify()
        initial["registration"]["root"].pop()

        recovered["registration"] = initial["registration"]
        self.write_protocol()
        with self.assertRaisesRegex(ValueError, "recovered runtime registration does not match"):
            self.verify()

        recovered["socket_identity"] = initial["socket_identity"]
        self.write_protocol()
        with self.assertRaisesRegex(ValueError, "reused the initial socket identity"):
            self.verify()


if __name__ == "__main__":
    unittest.main()
