#!/usr/bin/env python3
"""Verify the covered source and notices for the Servo main resource candidate."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
ROUTED_EVIDENCE_SHA256 = "35459e2b386018c639bc77f9df66df13f959fd5b29321ca6a4caef539d6e67e8"
LOCK_SHA256 = "75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202"
PATCH_SHA256 = "2485036b249a1df18582d77c65f89378c4562f96f894cf395d38f999cbec2d95"
NEW_PATHS = ("servo-constellation", "servo-constellation-traits")
UPDATED_PATHS = ("servo-net", "servo-script")
TREE_FIELDS = ("source_files", "source_tree_sha256")

SPEC = spec_from_file_location("routed_sources", FIXTURE / "derive-routed-source-evidence.py")
ROUTED = module_from_spec(SPEC)
SPEC.loader.exec_module(ROUTED)
VERIFIER = ROUTED.VERIFIER


def replay_patch(root, contents, direction):
    subprocess.run(
        ["patch", "--batch", direction, "--no-backup-if-mismatch", "--fuzz=0", "-p1"],
        cwd=root, input=contents, stdout=sys.stderr, check=True,
    )


def derive(candidate, archives, servo_notice, upstream_notices):
    baseline = ROOT / "reports/rewrite-browser-routing-source-evidence.json"
    evidence = json.loads(VERIFIER.pinned(baseline, ROUTED_EVIDENCE_SHA256))
    workspace = candidate / "workspace"
    packages = tomllib.loads(VERIFIER.pinned(workspace / "Cargo.lock", LOCK_SHA256).decode())["package"]
    patches = tomllib.loads((workspace / "Cargo.toml").read_text())["patch"]["crates-io"]
    patch = VERIFIER.pinned(FIXTURE / "main-resource-outcome.patch", PATCH_SHA256)
    selected = evidence["selected_source_verified"]
    verified = {}
    original_trees = {}
    originals = {
        "servo": selected,
        **{row["name"]: row for row in evidence["verified_patched_sources"] if row["name"] in UPDATED_PATHS},
        **{row["name"]: row for row in evidence["verified_registry_archives"] if row["name"] in NEW_PATHS},
    }
    with tempfile.TemporaryDirectory(prefix="servo-main-resource-replay-", dir=candidate) as scratch:
        replay = Path(scratch)
        for name, record in originals.items():
            package, key = ROUTED.path_package(packages, patches, name)
            archive = archives / f"{key}.crate"
            source = candidate / "servo-src" / key
            VERIFIER.require(source.is_dir() and not source.is_symlink()
                             and all(not item.is_symlink() for item in source.rglob("*")),
                             f"expected an unaliased patched checkout: {source}")
            snapshot = {**ROUTED.tree_fields(source), "archive_sha256": record["archive_sha256"]}
            verified[name] = VERIFIER.verify_patched_source(
                source, archive, package, snapshot, upstream_notices,
            )
            if name == "servo":
                original = ROUTED.registry_package(package, record["archive_sha256"])
                direct = VERIFIER.verify_direct_source(archive, servo_notice, original)
                original_notice = {key: value for key, value in selected.items() if key not in TREE_FIELDS}
                VERIFIER.require(direct == original_notice,
                                 "the direct Servo archive or notice differs from the reviewed candidate")
            else:
                VERIFIER.require(VERIFIER.has_source_notice(verified[name])
                                 and all(value == verified[name][field] for field, value in record.items()
                                         if field not in TREE_FIELDS),
                                 f"{key} archive and notice differ from the reviewed candidate")
            if name in NEW_PATHS:
                package = ROUTED.registry_package(package, record["archive_sha256"])
                ROUTED.extract(replay / "pristine", key, archive, package)
                original_trees[key] = ROUTED.tree_fields(replay / "pristine" / key)
            else:
                original_trees[key] = {field: record[field] for field in TREE_FIELDS}
            shutil.copytree(source, replay / key, symlinks=True)

        replay_patch(replay, patch, "--reverse")
        for key, old in original_trees.items():
            VERIFIER.require(ROUTED.tree_fields(replay / key) == old,
                             f"reversing the History patch did not restore {key}")
        replay_patch(replay, patch, "--forward")
        for name, record in verified.items():
            key = f"{name}-{record['version']}"
            VERIFIER.require(ROUTED.tree_fields(replay / key) == {
                field: record[field] for field in TREE_FIELDS
            }, f"replaying the History patch did not reproduce {key}")

    selected.update({field: verified["servo"][field] for field in TREE_FIELDS})
    locked = {(row["name"], row["version"]): row for row in packages}
    for row in evidence["verified_patched_sources"]:
        name, version = row["name"], row["version"]
        if name in originals:
            continue
        key = f"{name}-{version}"
        VERIFIER.verify_patched_source(
            candidate / "servo-src" / key, archives / f"{key}.crate", locked[name, version],
            {field: row[field] for field in (*TREE_FIELDS, "archive_sha256")}, upstream_notices,
        )
    evidence["verified_patched_sources"] = sorted([
        *(verified.get(row["name"], row) for row in evidence["verified_patched_sources"]),
        *(verified[name] for name in NEW_PATHS),
    ], key=lambda row: (row["name"], row["version"]))
    evidence["verified_registry_archives"] = [
        row for row in evidence["verified_registry_archives"] if row["name"] not in NEW_PATHS
    ]
    return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("candidate", "archives", "servo-notice", "upstream-notices"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    try:
        evidence = derive(**vars(args))
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"Main resource source evidence failed: {error}", file=sys.stderr)
        return 1
    print(json.dumps(evidence, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
