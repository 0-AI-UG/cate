"""Stage or verify the two catalog assets for a Skills index review."""

import argparse
import hashlib
import json
import re
import shutil
import stat
import tempfile
from pathlib import Path

INDEX_PATH = Path("assets/registry/skills-index.json")
MANIFEST_PATH = Path("assets/manifest.json")
DECLARATIONS_PATH = Path("assets/registry/sources.json")


def project(index):
    rows = []
    for skill in index["skills"]:
        row = {key: skill[key] for key in ("id", "name", "source")}
        row.update({key: skill[key] for key in ("stars", "updatedAt") if key in skill})
        rows.append(row)
    return {"generatedAt": index["generatedAt"], "skills": rows}


def encode(index):
    def compact(value):
        return json.dumps(value, ensure_ascii=False, separators=(",", ":"))

    rows = ",\n".join(compact(row) for row in index["skills"])
    return f'{{"generatedAt":{compact(index["generatedAt"])},"skills":[\n{rows}\n]}}\n'.encode()


def review_bytes(checkout, candidate, repository, revision):
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository):
        raise ValueError("invalid catalog source repository")
    if not re.fullmatch(r"[a-f0-9]{40}", revision):
        raise ValueError("catalog provenance requires the exact checkout revision")

    old_bytes = (checkout / INDEX_PATH).read_bytes()
    previous = json.loads(old_bytes)
    manifest = json.loads((checkout / MANIFEST_PATH).read_bytes())
    entries = [entry for entry in manifest["assets"] if entry["path"] == str(INDEX_PATH)]
    if len(entries) != 1 or entries[0]["sha256"] != hashlib.sha256(old_bytes).hexdigest():
        raise ValueError("tracked Skills index does not match its manifest entry")

    # A new crawl time on its own should not open or refresh a review.
    if previous["skills"] == candidate["skills"]:
        return None
    if not candidate["skills"] or candidate["generatedAt"] <= previous["generatedAt"]:
        raise ValueError("reviewed Skills index must contain entries and advance its timestamp")

    asset = encode(candidate)
    entries[0]["sha256"] = hashlib.sha256(asset).hexdigest()
    entries[0]["source"] = f"https://raw.githubusercontent.com/{repository}/{revision}/{DECLARATIONS_PATH}"
    manifest_bytes = (json.dumps(manifest, ensure_ascii=False, indent=2) + "\n").encode()
    return asset, manifest_bytes


def stage(checkout, discovered, review, repository, revision):
    candidate = project(json.loads(discovered.read_bytes()))
    proposed = review_bytes(checkout, candidate, repository, revision)
    if proposed is None:
        return False
    asset, manifest = proposed
    review.mkdir()
    try:
        (review / INDEX_PATH.name).write_bytes(asset)
        (review / MANIFEST_PATH.name).write_bytes(manifest)
    except OSError:
        shutil.rmtree(review)
        raise
    return True


def apply_review(checkout, review, repository, revision, expected_sha256):
    index = (review / INDEX_PATH.name).read_bytes()
    if hashlib.sha256(index).hexdigest() != expected_sha256:
        raise ValueError("proposed Skills index does not match the verified generation digest")
    manifest = (review / MANIFEST_PATH.name).read_bytes()
    candidate = project(json.loads(index))
    expected = review_bytes(checkout, candidate, repository, revision)
    if (index, manifest) != expected:
        raise ValueError("review artifact does not match the catalog-only change for this checkout")

    index_path = checkout / INDEX_PATH
    manifest_path = checkout / MANIFEST_PATH
    with (
        tempfile.TemporaryDirectory(prefix=".skills-review-", dir=index_path.parent) as index_dir,
        tempfile.TemporaryDirectory(prefix=".skills-review-", dir=manifest_path.parent) as manifest_dir,
    ):
        old_index = Path(index_dir) / "previous"
        shutil.copy2(index_path, old_index)
        next_index = Path(index_dir) / INDEX_PATH.name
        next_manifest = Path(manifest_dir) / MANIFEST_PATH.name
        for staged, destination, contents in (
            (next_index, index_path, index),
            (next_manifest, manifest_path, manifest),
        ):
            staged.write_bytes(contents)
            staged.chmod(stat.S_IMODE(destination.stat().st_mode))

        # The workflow owns this private checkout. Prepare both files before
        # changing either, and restore the index if the second rename fails.
        next_index.replace(index_path)
        try:
            next_manifest.replace(manifest_path)
        except OSError:
            old_index.replace(index_path)
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--checkout", type=Path, required=True)
    input_mode = parser.add_mutually_exclusive_group(required=True)
    input_mode.add_argument("--discovered", type=Path)
    input_mode.add_argument("--apply", metavar="VERIFIED_INDEX_SHA256")
    parser.add_argument("--review", type=Path, required=True)
    parser.add_argument("--repository", required=True)
    parser.add_argument("--revision", required=True)
    arguments = parser.parse_args()
    if arguments.apply is not None:
        apply_review(
            arguments.checkout,
            arguments.review,
            arguments.repository,
            arguments.revision,
            arguments.apply,
        )
        return
    changed = stage(
        arguments.checkout,
        arguments.discovered,
        arguments.review,
        arguments.repository,
        arguments.revision,
    )
    print("true" if changed else "false")


if __name__ == "__main__":
    main()
