#!/usr/bin/env python3

from importlib.util import module_from_spec, spec_from_file_location
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch


SPEC = spec_from_file_location("release_sources", Path(__file__).with_name("verify-release-sources.py"))
VERIFIER = module_from_spec(SPEC)
SPEC.loader.exec_module(VERIFIER)


class ReleaseSourcesTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.archive = Path(scratch.name) / "servo-0.8.0.crate"
        self.notice = Path(scratch.name) / "LICENSE.servo"
        self.notice.write_bytes(b"private fixture notice\n")
        self.pin = {
            "name": "servo",
            "version": "0.8.0",
            "source": VERIFIER.REGISTRY,
        }
        self.files = {
            "Cargo.toml": b'[package]\nname = "servo"\nversion = "0.8.0"\nlicense = "MPL-2.0"\n',
            "Cargo.toml.orig": b'[package]\nname = "servo"\n',
            ".cargo_vcs_info.json": json.dumps({
                "git": {"sha1": VERIFIER.REVISION}, "path_in_vcs": "components/servo",
            }).encode(),
            "lib.rs": b"// exact release source\n",
        }
        self.write_archive()
        pin_notice = patch.object(VERIFIER, "NOTICE_SHA256", VERIFIER.digest(self.notice.read_bytes()))
        pin_notice.start()
        self.addCleanup(pin_notice.stop)

    def write_archive(self, extra=None, repin=True):
        with tarfile.open(self.archive, "w:gz") as archive:
            for path, data in self.files.items():
                entry = tarfile.TarInfo(f"servo-0.8.0/{path}")
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
            if extra is not None:
                archive.addfile(extra)
        if repin:
            self.pin["checksum"] = VERIFIER.digest(self.archive.read_bytes())

    def verify_source(self):
        return VERIFIER.verify_direct_source(self.archive, self.notice, self.pin)

    def test_accepts_exact_archive_and_sidecar_notice(self):
        result = self.verify_source()
        self.assertEqual(result["archive_regular_files"], 4)
        self.assertEqual(result["archive_sha256"], self.pin["checksum"])
        self.assertEqual(result["notice_sha256"], VERIFIER.NOTICE_SHA256)

    def test_rejects_tampered_or_missing_notice(self):
        self.notice.write_bytes(b"substitute notice")
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            self.verify_source()
        self.notice.unlink()
        with self.assertRaisesRegex(ValueError, "missing regular input"):
            self.verify_source()

    def test_rejects_tampered_source_against_locked_archive_checksum(self):
        self.files["lib.rs"] = b"// changed release source\n"
        self.write_archive(repin=False)
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            self.verify_source()

    def test_rejects_missing_source_even_with_matching_checksum(self):
        del self.files["lib.rs"]
        self.write_archive()
        with self.assertRaisesRegex(ValueError, "required source entries"):
            self.verify_source()

    def test_rejects_unexpected_archive_paths(self):
        self.write_archive(tarfile.TarInfo("unexpected-source"))
        with self.assertRaisesRegex(ValueError, "unexpected archive path"):
            self.verify_source()

    def test_rejects_symlink_entries(self):
        entry = tarfile.TarInfo("servo-0.8.0/alias")
        entry.type = tarfile.SYMTYPE
        entry.linkname = "lib.rs"
        self.write_archive(entry)
        with self.assertRaisesRegex(ValueError, "invalid archive entry"):
            self.verify_source()

    def test_rejects_duplicate_source_entry(self):
        self.write_archive(tarfile.TarInfo("servo-0.8.0/lib.rs"))
        with self.assertRaisesRegex(ValueError, "repeated archive path"):
            self.verify_source()

    def test_rejects_source_with_an_unrelated_lock_identity(self):
        self.pin["version"] = "1.0.0"
        with self.assertRaisesRegex(ValueError, "locked registry package"):
            self.verify_source()

    def test_patched_source_matches_both_audited_tree_and_archived_notice(self):
        self.files["LICENSE"] = b"published terms\n"
        self.write_archive()
        package = {"name": self.pin["name"], "version": self.pin["version"]}
        source = self.archive.parent / "checkout"
        source.mkdir()
        published = {**self.files, "lib.rs": b"// patched source\n"}
        for path, data in published.items():
            (source / path).write_bytes(data)

        def snapshot(contents):
            hashes = {path: VERIFIER.digest(data) for path, data in contents.items()}
            return {"archive_sha256": self.pin["checksum"], "source_files": len(hashes),
                    "source_tree_sha256": VERIFIER.digest(json.dumps(
                        hashes, sort_keys=True, separators=(",", ":"),
                    ).encode())}

        evidence = VERIFIER.verify_patched_source(source, self.archive, package, snapshot(published))
        self.assertTrue(VERIFIER.has_source_notice(evidence))
        self.assertEqual(evidence["source_tree_sha256"], snapshot(published)["source_tree_sha256"])
        modified = {**published, "LICENSE": b"different terms\n"}
        (source / "LICENSE").write_bytes(modified["LICENSE"])
        with self.assertRaisesRegex(ValueError, "tree differs from audit"):
            VERIFIER.verify_patched_source(source, self.archive, package, snapshot(published))
        with self.assertRaisesRegex(ValueError, "archive notice"):
            VERIFIER.verify_patched_source(source, self.archive, package, snapshot(modified))

    def test_reports_only_packaged_regular_notices(self):
        self.files["Cargo.toml"] += b'license-file = "legal/terms"\n'
        self.files["legal/terms"] = b"declared license file\n"
        self.files["LICENSE-MIT"] = b"top-level upstream notice\n"
        self.files["LICENSE.BSD-3-Clause"] = b"packaged BSD notice\n"
        self.files["LICENSE.MIT"] = b"packaged MIT notice\n"
        self.files["NOTICE.md"] = b"upstream notice\n"
        self.files["COPYING"] = b"\n"
        self.files["license.rs"] = b"fn main() {}\n"
        self.files["examples/LICENSE"] = b"unrelated example notice\n"
        self.write_archive()
        evidence = VERIFIER.verify_registry_source(self.archive, self.pin)
        self.assertEqual(
            [notice["path"] for notice in evidence["packaged_notices"]],
            ["LICENSE-MIT", "LICENSE.BSD-3-Clause", "LICENSE.MIT", "NOTICE.md", "legal/terms"],
        )
        self.assertEqual(evidence["packaged_notices"][-1]["sha256"], VERIFIER.digest(self.files["legal/terms"]))
        self.assertEqual(evidence["packaged_manifest"]["license_file"], "legal/terms")
        self.assertEqual(evidence["packaged_manifest"]["sha256"], VERIFIER.digest(self.files["Cargo.toml"]))
        self.assertFalse(evidence["declared_notice_missing"])

    def test_exposes_missing_notice_after_verifying_archive(self):
        self.files["Cargo.toml"] += b'license-file = "legal/absent"\n'
        self.write_archive()
        evidence = VERIFIER.verify_registry_source(self.archive, self.pin)
        self.assertEqual(evidence["archive_sha256"], self.pin["checksum"])
        self.assertEqual(evidence["packaged_notices"], [])
        self.assertTrue(evidence["declared_notice_missing"])

    def test_matches_shared_servo_notice_only_to_exact_package_provenance(self):
        self.files["Cargo.toml"] += b'repository = "https://github.com/servo/servo"\n'
        self.write_archive()
        evidence = VERIFIER.verify_registry_source(self.archive, self.pin)
        self.assertEqual(evidence["upstream_notice"]["sha256"], VERIFIER.NOTICE_SHA256)
        manifest, vcs = self.files["Cargo.toml"], self.files[".cargo_vcs_info.json"]
        for edited_manifest, edited_vcs in [
            (manifest.replace(b'"MPL-2.0"', b'"MPL-2.0 AND BSD-3-Clause"'), vcs),
            (manifest + b'license-file = "COPYING"\n', vcs),
            (manifest, vcs.replace(VERIFIER.REVISION.encode(), b"0" * 40)),
            (manifest, vcs.replace(b"components/servo", b"components/../servo")),
        ]:
            self.files["Cargo.toml"], self.files[".cargo_vcs_info.json"] = edited_manifest, edited_vcs
            self.write_archive()
            self.assertNotIn("upstream_notice", VERIFIER.verify_registry_source(self.archive, self.pin))

    def test_checks_exact_external_notice_bytes_for_the_pinned_component(self):
        self.files["Cargo.toml"] += b'repository = "https://github.com/servo/webrender"\n'
        self.files[".cargo_vcs_info.json"] = json.dumps({
            "git": {"sha1": VERIFIER.WEBRENDER_REVISION}, "path_in_vcs": "webrender_api",
        }).encode()
        expected = self.notice.parent / VERIFIER.NOTICE_SHA256
        pin = (
            "https://github.com/servo/webrender", VERIFIER.WEBRENDER_REVISION,
            "MPL-2.0", "webrender_api",
        )
        self.write_archive()
        with patch.dict(VERIFIER.UPSTREAM_NOTICES, {pin: VERIFIER.NOTICE_SHA256}):
            self.assertNotIn(
                "upstream_notice",
                VERIFIER.verify_registry_source(self.archive, self.pin, self.notice.parent),
            )
            expected.write_bytes(self.notice.read_bytes())
            evidence = VERIFIER.verify_registry_source(self.archive, self.pin, self.notice.parent)
            self.assertEqual(evidence["upstream_notice"]["sha256"], expected.name)
            expected.write_bytes(b"modified external notice")
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                VERIFIER.verify_registry_source(self.archive, self.pin, self.notice.parent)

    def test_embedded_notice_needs_exact_header_canonical_text_and_all_declared_terms(self):
        self.files["Cargo.toml"] += b'repository = "https://github.com/example/published"\n'
        self.files[".cargo_vcs_info.json"] = json.dumps({
            "git": {"sha1": VERIFIER.REVISION}, "path_in_vcs": "",
        }).encode()
        header = b"/* This Source Code Form is subject to MPL\n * https://mozilla.org/MPL/2.0/ */"
        self.files["lib.rs"] = header + b"\nfn main() {}\n"
        self.write_archive()
        canonical = self.notice.parent / VERIFIER.NOTICE_SHA256
        canonical.write_bytes(self.notice.read_bytes())
        source_digest = VERIFIER.digest(self.files["lib.rs"])
        evidence = {
            "archive_sha256": self.pin["checksum"],
            "archived_file": "lib.rs",
            "archived_file_sha256": source_digest,
            "embedded_mpl_notice_sha256": VERIFIER.digest(header),
            "license_expression": "MPL-2.0",
            "path_in_vcs": "",
            "repository": "https://github.com/example/published",
            "revision": VERIFIER.REVISION,
            "upstream_file": {"sha256": source_digest, "url": "https://example.com/pinned.rs"},
        }
        with patch.object(VERIFIER, "MPL_TEXT_SHA256", canonical.name):
            def verify():
                return VERIFIER.verify_registry_source(self.archive, self.pin, canonical.parent, evidence)

            self.assertTrue(VERIFIER.has_source_notice(verify()))
            evidence["embedded_mpl_notice_sha256"] = "0" * 64
            with self.assertRaisesRegex(ValueError, "embedded MPL header"):
                verify()
            evidence["embedded_mpl_notice_sha256"] = VERIFIER.digest(header)
            canonical.write_bytes(b"unrelated license text")
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                verify()
            canonical.write_bytes(self.notice.read_bytes())

            evidence["license_expression"] = "MPL-2.0 AND BSD-3-Clause"
            self.files["Cargo.toml"] = self.files["Cargo.toml"].replace(
                b"MPL-2.0", evidence["license_expression"].encode(),
            )
            self.files["third_party/README.md"] = b"vendor terms"
            self.write_archive()
            evidence["archive_sha256"] = self.pin["checksum"]
            with self.assertRaisesRegex(ValueError, "does not cover all license terms"):
                verify()
            evidence["vendored_bsd_notice"] = {
                "path": "third_party/README.md",
                "sha256": VERIFIER.digest(self.files["third_party/README.md"]),
                "upstream_url": "https://example.com/pinned/third_party/README.md",
            }
            self.assertTrue(VERIFIER.has_source_notice(verify()))
            evidence["vendored_bsd_notice"]["sha256"] = "0" * 64
            with self.assertRaisesRegex(ValueError, "vendored BSD notice"):
                verify()

    def test_nested_spidermonkey_pointer_requires_exact_mozilla_inventory(self):
        files = {
            ".cargo_vcs_info.json": json.dumps({
                "git": {"sha1": VERIFIER.MOZJS_REVISION}, "path_in_vcs": "mozjs-sys",
            }).encode(),
            "mozjs/LICENSE": b"Licenses are listed in toolkit/content/license.html.\n",
        }
        manifest = {"name": "mozjs_sys", "version": "153.6.0-1",
                    "repository": "https://github.com/servo/mozjs/", "license": "MPL-2.0"}
        expected = self.notice.parent / VERIFIER.NOTICE_SHA256
        with (
            patch.object(VERIFIER, "MOZJS_NOTICE_SHA256", expected.name),
            patch.object(VERIFIER, "MOZJS_POINTER_SHA256", VERIFIER.digest(files["mozjs/LICENSE"])),
        ):
            self.assertIsNone(VERIFIER.upstream_notice(files, manifest, expected.parent))
            expected.write_bytes(self.notice.read_bytes())
            result = VERIFIER.upstream_notice(files, manifest, expected.parent)
            self.assertEqual(result["mozilla_changeset"], VERIFIER.MOZILLA_CHANGESET)
            self.assertTrue(result["url"].endswith("toolkit/content/license.html"))
            files["mozjs/LICENSE"] = b"unrelated license pointer"
            with self.assertRaisesRegex(ValueError, "license pointer"):
                VERIFIER.upstream_notice(files, manifest, expected.parent)

    def test_webdriver_release_requires_every_authored_archive_file(self):
        vcs = {"git": {"sha1": "1" * 40}, "path_in_vcs": "testing/webdriver"}
        files = {".cargo_vcs_info.json": json.dumps(vcs).encode(),
                 "Cargo.toml.orig": b"author manifest", "src/common.rs": b"author source"}
        directory = self.notice.parent
        published = {"sha256": VERIFIER.NOTICE_SHA256, "url": "https://example.com/notice"}
        (directory / published["sha256"]).write_bytes(self.notice.read_bytes())
        release = {"LICENSE": published, "toolkit/content/license.html": published}
        package = {"name": "webdriver", "version": "0.54.0", "checksum": "2" * 64}
        manifest = {"repository": "https://example.com/source", "license": "MPL-2.0"}
        proof = json.dumps({
            "name": package["name"], "version": package["version"],
            "archive_sha256": package["checksum"], "archive_vcs": vcs,
            "repository": manifest["repository"], "license_expression": manifest["license"],
            "cargo_generated_files": [".cargo_vcs_info.json"],
            "archive_author_files": {
                path: VERIFIER.digest(content) for path, content in files.items()
                if path != ".cargo_vcs_info.json"
            },
            "published_release": {
                "release_snapshots": {"release-commit": release, "mozilla-commit": release},
                "all_author_files_match_both_revisions": True,
            },
        }).encode()
        proof_sha256 = VERIFIER.digest(proof)
        with patch.object(VERIFIER, "WEBDRIVER_PROVENANCE_SHA256", proof_sha256):
            self.assertIsNone(VERIFIER.webdriver_release_notice(files, manifest, package, directory))
            (directory / proof_sha256).write_bytes(proof)
            self.assertEqual(
                VERIFIER.webdriver_release_notice(files, manifest, package, directory)["archive_vcs"], vcs,
            )
            files["src/additional.rs"] = b"unmatched source"
            with self.assertRaisesRegex(ValueError, "author files differ"):
                VERIFIER.webdriver_release_notice(files, manifest, package, directory)

    def test_rejects_manifest_version_mismatch_even_with_matching_checksum(self):
        self.files["Cargo.toml"] = self.files["Cargo.toml"].replace(b"0.8.0", b"1.0.0")
        self.write_archive()
        with self.assertRaisesRegex(ValueError, "packaged manifest identity"):
            VERIFIER.verify_registry_source(self.archive, self.pin)

    def test_rejects_declared_notice_outside_archive(self):
        self.files["Cargo.toml"] += b'license-file = "../outside/LICENSE"\n'
        self.write_archive()
        with self.assertRaisesRegex(ValueError, "invalid packaged license-file"):
            VERIFIER.verify_registry_source(self.archive, self.pin)


if __name__ == "__main__":
    unittest.main()
