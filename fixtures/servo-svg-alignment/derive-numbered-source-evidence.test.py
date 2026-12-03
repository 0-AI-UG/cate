#!/usr/bin/env python3
"""Check the numbered source evidence replay against a private archive fixture."""

from importlib.util import module_from_spec, spec_from_file_location
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch


SPEC = spec_from_file_location(
    "numbered_sources", Path(__file__).with_name("derive-numbered-source-evidence.py"),
)
HELPER = module_from_spec(SPEC)
SPEC.loader.exec_module(HELPER)
VERIFIER = HELPER.VERIFIER


class NumberedSourceEvidenceTest(unittest.TestCase):
    def test_replay_moves_paint_and_refuses_a_changed_candidate_file(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            key = "servo-paint-api-0.8.0"
            files = {
                "Cargo.toml": b'[package]\nname = "servo-paint-api"\nversion = "0.8.0"\n'
                              b'license = "MPL-2.0"\nrepository = "https://github.com/servo/servo"\n',
                ".cargo_vcs_info.json": json.dumps({
                    "git": {"sha1": VERIFIER.REVISION}, "path_in_vcs": "components/shared/paint",
                }).encode(),
                "paint.rs": b"fn paint() {}\n",
            }
            archive = root / f"{key}.crate"
            with tarfile.open(archive, "w:gz") as package:
                for name, data in files.items():
                    member = tarfile.TarInfo(f"{key}/{name}")
                    member.size = len(data)
                    package.addfile(member, io.BytesIO(data))
            archive_sha256 = VERIFIER.digest(archive.read_bytes())
            notice = root / "LICENSE"
            notice.write_bytes(b"MPL fixture\n")
            notice_sha256 = VERIFIER.digest(notice.read_bytes())
            with patch.object(VERIFIER, "NOTICE_SHA256", notice_sha256):
                row = VERIFIER.verify_registry_source(archive, {
                    "name": HELPER.PAINT, "version": HELPER.VERSION,
                    "source": VERIFIER.REGISTRY, "checksum": archive_sha256,
                })
            baseline = root / "baseline.json"
            baseline.write_text(json.dumps({
                "schema": 4, "audit_sha256": "historical audit", "lock_sha256": "historical lock",
                "missing_source_notice_evidence": [], "verified_registry_archives": [row],
                "verified_patched_sources": [],
            }))
            patch_path = root / "test.patch"
            patch_path.write_bytes(
                b"--- a/servo-paint-api-0.8.0/paint.rs\n+++ b/servo-paint-api-0.8.0/paint.rs\n"
                b"@@ -1 +1 @@\n-fn paint() {}\n+fn paint_numbered() {}\n"
            )
            lock = root / "workspace/Cargo.lock"
            lock.parent.mkdir()
            lock.write_bytes(b'[[package]]\nname = "servo-paint-api"\nversion = "0.8.0"\n'
                             b'dependencies = ["mach2"]\n')
            source = root / "servo-src" / key
            source.mkdir(parents=True)
            for name, data in files.items():
                (source / name).write_bytes(data)
            (source / "paint.rs").write_bytes(b"fn paint_numbered() {}\n")
            with patch.multiple(
                HELPER, BASELINE=baseline, BASELINE_SHA256=VERIFIER.digest(baseline.read_bytes()),
                ARCHIVE_SHA256=archive_sha256, PATCH=patch_path,
                PATCH_SHA256=VERIFIER.digest(patch_path.read_bytes()),
                NUMBERED_LOCK_SHA256=VERIFIER.digest(lock.read_bytes()),
            ), patch.object(VERIFIER, "NOTICE_SHA256", notice_sha256):
                evidence = HELPER.derive(root, archive, notice)
                self.assertEqual(evidence["audit_sha256"], "historical audit")
                self.assertEqual(evidence["lock_sha256"], "historical lock")
                self.assertEqual(evidence["verified_registry_archives"], [])
                patched, = evidence["verified_patched_sources"]
                self.assertEqual(patched["upstream_notice"], row["upstream_notice"])
                self.assertEqual(patched["source_files"], 3)
                (source / "paint.rs").write_bytes(b"fn changed() {}\n")
                with self.assertRaisesRegex(ValueError, "patched source tree differs"):
                    HELPER.derive(root, archive, notice)


if __name__ == "__main__":
    unittest.main()
