import hashlib
import json
import stat
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from stage import INDEX_PATH, MANIFEST_PATH, apply_review, encode, stage


REVISION = "a" * 40
REPOSITORY = "example/cate"
ENTRY = {
    "id": "test/example",
    "name": "Example",
    "source": {"repo": "example/skills", "ref": "b" * 40, "path": "skills/example"},
    "stars": 20_000,
    "updatedAt": "2026-09-26T00:00:00Z",
}


class SkillsReviewTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.checkout = Path(temporary.name)
        self.index = self.checkout / INDEX_PATH
        self.index.parent.mkdir(parents=True)
        self.manifest = self.checkout / MANIFEST_PATH
        self.previous = {"generatedAt": "2026-09-28T00:00:00.000Z", "skills": [ENTRY]}
        self.index.write_bytes(encode(self.previous))
        self.asset = {
            "path": str(INDEX_PATH),
            "sha256": hashlib.sha256(self.index.read_bytes()).hexdigest(),
            "source": "https://example.invalid/previous/source.json",
            "license": "MIT",
            "license_file": "assets/licenses/catalog.txt",
            "license_sha256": "c" * 64,
        }
        self.other_asset = {"path": "assets/other.json", "sha256": "d" * 64}
        self.manifest.write_text(
            json.dumps({"schema": 2, "assets": [self.other_asset, self.asset], "pending": []}),
            encoding="utf-8",
        )
        self.discovered = self.checkout / "discovered.json"
        self.review = self.checkout / "review"

    def prepare(self, rows, timestamp="2026-09-29T00:00:00.000Z"):
        self.discovered.write_text(
            json.dumps({"generatedAt": timestamp, "skills": rows}), encoding="utf-8"
        )
        return stage(self.checkout, self.discovered, self.review, REPOSITORY, REVISION)

    def test_stages_only_runtime_metadata_and_updates_provenance(self):
        previous_manifest = self.manifest.read_bytes()
        changed = ENTRY | {"name": "Renamed", "description": "Upstream text", "tags": ["tag"]}
        self.assertTrue(self.prepare([changed]))
        staged = (self.review / INDEX_PATH.name).read_bytes()
        self.assertEqual(json.loads(staged)["skills"], [ENTRY | {"name": "Renamed"}])
        entries = json.loads((self.review / MANIFEST_PATH.name).read_bytes())["assets"]
        self.assertEqual(entries[0], self.other_asset)
        self.assertEqual(
            entries[1],
            self.asset
            | {
                "sha256": hashlib.sha256(staged).hexdigest(),
                "source": f"https://raw.githubusercontent.com/{REPOSITORY}/{REVISION}/assets/registry/sources.json",
            },
        )
        self.assertEqual(self.manifest.read_bytes(), previous_manifest)
        self.assertEqual(self.index.read_bytes(), encode(self.previous))

    def test_timestamp_or_upstream_text_alone_leaves_no_review(self):
        self.assertFalse(self.prepare([ENTRY | {"description": "New upstream text"}]))
        self.assertFalse(self.review.exists())

    def test_failed_review_write_leaves_the_checkout_and_retry_path_intact(self):
        previous_index = self.index.read_bytes()
        previous_manifest = self.manifest.read_bytes()
        review_manifest = self.review / MANIFEST_PATH.name
        write_bytes = Path.write_bytes

        def fail_during_manifest_write(path, contents):
            if path == review_manifest:
                self.assertTrue((self.review / INDEX_PATH.name).is_file())
                write_bytes(path, contents[:10])
                raise OSError("review manifest write failed")
            return write_bytes(path, contents)

        with patch.object(Path, "write_bytes", fail_during_manifest_write):
            with self.assertRaisesRegex(OSError, "review manifest write failed"):
                self.prepare([ENTRY | {"name": "Changed"}])

        self.assertFalse(self.review.exists())
        self.assertEqual(self.index.read_bytes(), previous_index)
        self.assertEqual(self.manifest.read_bytes(), previous_manifest)

        self.assertTrue(self.prepare([ENTRY | {"name": "Changed"}]))
        candidate = (self.review / INDEX_PATH.name).read_bytes()
        candidate_manifest = review_manifest.read_bytes()
        apply_review(
            self.checkout,
            self.review,
            REPOSITORY,
            REVISION,
            hashlib.sha256(candidate).hexdigest(),
        )
        self.assertEqual(self.index.read_bytes(), candidate)
        self.assertEqual(self.manifest.read_bytes(), candidate_manifest)

    def test_applies_the_verified_two_file_change(self):
        self.assertTrue(self.prepare([ENTRY | {"name": "Changed"}]))
        candidate = (self.review / INDEX_PATH.name).read_bytes()
        manifest = (self.review / MANIFEST_PATH.name).read_bytes()
        apply_review(
            self.checkout,
            self.review,
            REPOSITORY,
            REVISION,
            hashlib.sha256(candidate).hexdigest(),
        )
        self.assertEqual(self.index.read_bytes(), candidate)
        self.assertEqual(self.manifest.read_bytes(), manifest)

    def test_failed_manifest_replacement_restores_previous_pair_and_allows_retry(self):
        self.index.chmod(0o640)
        self.manifest.chmod(0o644)
        previous_index = self.index.read_bytes()
        previous_manifest = self.manifest.read_bytes()
        self.assertTrue(self.prepare([ENTRY | {"name": "Changed"}]))
        candidate = (self.review / INDEX_PATH.name).read_bytes()
        manifest = (self.review / MANIFEST_PATH.name).read_bytes()
        digest = hashlib.sha256(candidate).hexdigest()
        replace = Path.replace

        def fail_at_manifest(staged, destination):
            if destination == self.manifest:
                self.assertEqual(self.index.read_bytes(), candidate)
                self.assertEqual(self.manifest.read_bytes(), previous_manifest)
                raise OSError("manifest replacement failed")
            return replace(staged, destination)

        with patch.object(Path, "replace", fail_at_manifest):
            with self.assertRaisesRegex(OSError, "manifest replacement failed"):
                apply_review(self.checkout, self.review, REPOSITORY, REVISION, digest)
        self.assertEqual(self.index.read_bytes(), previous_index)
        self.assertEqual(self.manifest.read_bytes(), previous_manifest)
        self.assertEqual(stat.S_IMODE(self.index.stat().st_mode), 0o640)
        self.assertEqual(stat.S_IMODE(self.manifest.stat().st_mode), 0o644)
        self.assertEqual(set(self.index.parent.iterdir()), {self.index})
        self.assertEqual(set(self.manifest.parent.iterdir()), {self.manifest, self.index.parent})

        apply_review(self.checkout, self.review, REPOSITORY, REVISION, digest)
        self.assertEqual(self.index.read_bytes(), candidate)
        self.assertEqual(self.manifest.read_bytes(), manifest)
        self.assertEqual(stat.S_IMODE(self.index.stat().st_mode), 0o640)
        self.assertEqual(stat.S_IMODE(self.manifest.stat().st_mode), 0o644)

    def test_rejects_mutated_artifact_without_modifying_the_checkout(self):
        self.assertTrue(self.prepare([ENTRY | {"name": "Changed"}]))
        original_index = self.index.read_bytes()
        original_manifest = self.manifest.read_bytes()
        review_index = self.review / INDEX_PATH.name
        review_manifest = self.review / MANIFEST_PATH.name
        candidate = review_index.read_bytes()
        manifest = review_manifest.read_bytes()
        candidate_digest = hashlib.sha256(candidate).hexdigest()

        altered_candidate = candidate.replace(b"Changed", b"Altered")
        altered_digest = hashlib.sha256(altered_candidate).hexdigest()
        review_index.write_bytes(altered_candidate)
        review_manifest.write_bytes(manifest.replace(candidate_digest.encode(), altered_digest.encode()))
        with self.assertRaisesRegex(ValueError, "verified generation digest"):
            apply_review(self.checkout, self.review, REPOSITORY, REVISION, candidate_digest)

        review_index.write_bytes(candidate)
        unrelated_edit = json.loads(manifest)
        unrelated_edit["assets"][0]["sha256"] = "e" * 64
        review_manifest.write_text(json.dumps(unrelated_edit, indent=2) + "\n", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "catalog-only change"):
            apply_review(self.checkout, self.review, REPOSITORY, REVISION, candidate_digest)

        review_manifest.write_bytes(manifest)
        with self.assertRaisesRegex(ValueError, "catalog-only change"):
            apply_review(self.checkout, self.review, REPOSITORY, "b" * 40, candidate_digest)
        self.assertEqual(self.index.read_bytes(), original_index)
        self.assertEqual(self.manifest.read_bytes(), original_manifest)

    def test_stale_candidate_or_wrong_baseline_digest_cannot_stage(self):
        with self.assertRaisesRegex(ValueError, "advance its timestamp"):
            self.prepare([ENTRY | {"name": "Changed"}], self.previous["generatedAt"])
        self.index.write_bytes(self.index.read_bytes() + b" ")
        with self.assertRaisesRegex(ValueError, "does not match its manifest"):
            self.prepare([ENTRY | {"name": "Changed"}])
        self.assertFalse(self.review.exists())


if __name__ == "__main__":
    unittest.main()
