#!/usr/bin/env python3
"""Exercise exact ordered source replay and rejection on altered inputs."""

from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


SPEC = spec_from_file_location(
    "native_pull_sources", Path(__file__).with_name("derive-native-pull-source-evidence.py"),
)
HELPER = module_from_spec(SPEC)
SPEC.loader.exec_module(HELPER)
DIGEST = HELPER.VERIFIER.digest


class SourceEvidenceTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        root = Path(scratch.name)
        self.stage = root / "title-stage"
        self.candidate = root / "candidate"
        source_name = "servo-0.8.0"
        unchanged_name = "servo-base-0.8.0"
        self.patched = self.candidate / "servo-src" / source_name
        self.unchanged = self.candidate / "servo-src" / unchanged_name
        baseline = self.stage / "patched-sources" / source_name
        baseline_unchanged = self.stage / "patched-sources" / unchanged_name
        self.workspace = self.candidate / "workspace"
        self.fixtures = root / "fixtures"
        for directory in (self.patched, self.unchanged, baseline, baseline_unchanged,
                          self.workspace, self.fixtures):
            directory.mkdir(parents=True)
        (baseline / "source.rs").write_text("title\n")
        (baseline_unchanged / "source.rs").write_text("unchanged\n")
        (self.patched / "source.rs").write_text("native\n")
        (self.unchanged / "source.rs").write_text("unchanged\n")
        self.module = self.patched / "pull.rs"
        self.module.write_text("reviewed module\n")
        fixture_module = self.fixtures / "pull.rs"
        fixture_module.write_bytes(self.module.read_bytes())
        self.evidence = {
            "schema": 4,
            "missing_source_notice_evidence": [],
            "selected_source_verified": {
                "name": "servo", "version": "0.8.0", "notice_sha256": "reviewed notice",
                **HELPER.source_tree(baseline),
            },
            "verified_patched_sources": [{
                "name": "servo-base", "version": "0.8.0", "archive_sha256": "reviewed archive",
                **HELPER.source_tree(baseline_unchanged),
            }],
            "verified_registry_archives": [],
        }
        evidence = self.stage / "source-evidence.json"
        evidence.write_text(json.dumps(self.evidence))
        lock = self.workspace / "Cargo.lock"
        lock.write_text('[[package]]\nname = "servo"\nversion = "0.8.0"\n'
                        '[[package]]\nname = "servo-base"\nversion = "0.8.0"\n')
        self.manifest = self.workspace / "Cargo.toml"
        self.manifest.write_text('[patch.crates-io]\n'
                                 f'servo = {{ path = "../servo-src/{source_name}" }}\n'
                                 f'servo-base = {{ path = "../servo-src/{unchanged_name}" }}\n')
        patches = []
        for before, after in (("title", "net"), ("net", "fetch"), ("fetch", "native")):
            path = self.fixtures / f"{after}.patch"
            path.write_text(f"--- a/{source_name}/source.rs\n+++ b/{source_name}/source.rs\n"
                            f"@@ -1 +1 @@\n-{before}\n+{after}\n")
            patches.append((path.name, DIGEST(path.read_bytes())))
        self.enterContext(patch.multiple(
            HELPER, FIXTURE=self.fixtures, REPLAYED=frozenset((source_name,)), PATCHES=patches,
            COPIED_FILES=((fixture_module.name, f"{source_name}/{fixture_module.name}",
                           DIGEST(fixture_module.read_bytes())),),
            LOCK_SHA256=DIGEST(lock.read_bytes()), TITLE_EVIDENCE_SHA256=DIGEST(evidence.read_bytes()),
        ))

    def test_exact_ordered_replay_preserves_reviewed_metadata(self):
        evidence = HELPER.derive(self.candidate, self.stage)
        expected = self.evidence
        expected["selected_source_verified"].update(HELPER.source_tree(self.patched))
        self.assertEqual(evidence, expected)

    def test_rejects_changed_module_and_an_unreviewed_file(self):
        self.module.write_text("different module\n")
        with self.assertRaisesRegex(ValueError, "candidate source tree differs.*servo-0.8.0"):
            HELPER.derive(self.candidate, self.stage)
        self.module.write_text("reviewed module\n")
        (self.unchanged / "extra.rs").write_text("unexpected file\n")
        with self.assertRaisesRegex(ValueError, "candidate source tree differs.*servo-base-0.8.0"):
            HELPER.derive(self.candidate, self.stage)

    def test_rejects_changed_patch(self):
        with (self.fixtures / "fetch.patch").open("a") as patch_file:
            patch_file.write("changed after review\n")
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch.*fetch.patch"):
            HELPER.derive(self.candidate, self.stage)

    def test_rejects_changed_reviewed_title_tree(self):
        source = self.stage / "patched-sources/servo-0.8.0/source.rs"
        source.write_text("changed title\n")
        with self.assertRaisesRegex(ValueError, "reviewed title source tree differs"):
            HELPER.derive(self.candidate, self.stage)

    def test_rejects_aliased_source_and_alternate_path_selection(self):
        self.module.unlink()
        self.module.symlink_to(self.fixtures / "pull.rs")
        with self.assertRaisesRegex(ValueError, "non-regular member"):
            HELPER.derive(self.candidate, self.stage)
        self.manifest.write_text(self.manifest.read_text().replace("servo-src", "alternate"))
        with self.assertRaisesRegex(ValueError, "candidate does not select the exact patched"):
            HELPER.derive(self.candidate, self.stage)


if __name__ == "__main__":
    unittest.main()
