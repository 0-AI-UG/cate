#!/usr/bin/env python3
"""Replay the scoped favicon patch against the reviewed native-pull sources."""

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
TARGET = (FIXTURE.parents[1] / "target").resolve()
NATIVE_PULL_EVIDENCE_SHA256 = "35a4fd4c84de8b8ba6bd445c8c96af01f99e15c14987a250e0b08160ca6711ec"
PATCH_SHA256 = "8d306e88925806ab7e51de2a0c899b10455a93a7412cc1f5de6e2a848b8ecbf8"
REPLAYED = {
    "servo-0.8.0",
    "servo-constellation-0.8.0",
    "servo-constellation-traits-0.8.0",
    "servo-net-0.8.0",
    "servo-net-traits-0.8.0",
    "servo-script-0.8.0",
}

SPEC = spec_from_file_location("native_pull_sources", FIXTURE / "derive-native-pull-source-evidence.py")
NATIVE_PULL = module_from_spec(SPEC)
SPEC.loader.exec_module(NATIVE_PULL)
VERIFIER = NATIVE_PULL.VERIFIER


def private_directory(path):
    NATIVE_PULL.require_directory(path)
    path = path.resolve(strict=True)
    VERIFIER.require(TARGET in path.parents, f"expected a private directory under target/: {path}")
    return path


def apply_patch(sources, patch):
    subprocess.run(
        ["patch", "--batch", "--forward", "--no-backup-if-mismatch", "--fuzz=0", "-p1"],
        cwd=sources, input=patch, stdout=sys.stderr, check=True,
    )


def replay_overlay(base_stage, evidence_pin, patch_file, patch_pin, replayed, *, candidate=None, apply=False):
    stage = private_directory(base_stage)
    evidence = json.loads(VERIFIER.pinned(stage / "source-evidence.json", evidence_pin))
    VERIFIER.require(evidence["schema"] == 4 and not evidence["missing_source_notice_evidence"],
                     "the reviewed baseline source evidence is incomplete")
    VERIFIER.pinned(stage / "Cargo.lock", NATIVE_PULL.LOCK_SHA256)
    baseline = stage / "patched-sources"
    NATIVE_PULL.require_directory(baseline)
    records = {}
    verified = {}
    for row in (evidence["selected_source_verified"], *evidence["verified_patched_sources"]):
        key = f"{row['name']}-{row['version']}"
        VERIFIER.require(key not in records, f"duplicate patched source evidence: {key}")
        records[key] = row
        verified[key] = {field: row[field] for field in NATIVE_PULL.TREE_FIELDS}
        VERIFIER.require(NATIVE_PULL.source_tree(baseline / key) == verified[key],
                         f"reviewed baseline source tree differs: {key}")
    VERIFIER.require(replayed <= records.keys(), "the reviewed baseline is missing an overlay source package")

    patch = VERIFIER.pinned(patch_file, patch_pin)
    expected = verified.copy()
    with tempfile.TemporaryDirectory(prefix=f"servo-{patch_file.stem}-replay-", dir=TARGET) as scratch:
        replay = Path(scratch)
        for key in sorted(replayed):
            shutil.copytree(baseline / key, replay / key, symlinks=True)
        apply_patch(replay, patch)
        for key in sorted(replayed):
            expected[key] = NATIVE_PULL.source_tree(replay / key)
            VERIFIER.require(expected[key] != verified[key], f"favicon replay did not change {key}")

    if candidate is not None:
        candidate = private_directory(candidate)
        workspace = candidate / "workspace"
        sources = candidate / "servo-src"
        for directory in (workspace, sources):
            NATIVE_PULL.require_directory(directory)
        lock = VERIFIER.pinned(workspace / "Cargo.lock", NATIVE_PULL.LOCK_SHA256)
        packages = {(row["name"], row["version"]): row for row in tomllib.loads(lock.decode())["package"]}
        manifest = workspace / "Cargo.toml"
        VERIFIER.require(manifest.is_file() and not manifest.is_symlink(),
                         f"expected a regular candidate manifest: {manifest}")
        paths = tomllib.loads(manifest.read_text())["patch"]["crates-io"]
        for key, row in records.items():
            name, version = row["name"], row["version"]
            package = packages[name, version]
            VERIFIER.require("source" not in package and "checksum" not in package
                             and paths[name] == {"path": f"../servo-src/{key}"},
                             f"candidate does not select the exact patched {key}")
            target = verified if apply else expected
            VERIFIER.require(NATIVE_PULL.source_tree(sources / key) == target[key],
                             f"candidate source tree differs from the expected stage: {key}")
        if apply:
            apply_patch(sources, patch)
            for key in records:
                VERIFIER.require(NATIVE_PULL.source_tree(sources / key) == expected[key],
                                 f"patched candidate differs from the favicon replay: {key}")

    for key, row in records.items():
        row.update(expected[key])
    return evidence


def derive(native_pull_stage, candidate=None, apply=False):
    return replay_overlay(
        native_pull_stage, NATIVE_PULL_EVIDENCE_SHA256, FIXTURE / "scoped-favicon.patch",
        PATCH_SHA256, REPLAYED, candidate=candidate, apply=apply,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native-pull-stage", type=Path, required=True)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    if args.apply and args.candidate is None:
        parser.error("--apply requires --candidate")
    try:
        evidence = derive(**vars(args))
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"Scoped favicon source evidence failed: {error}", file=sys.stderr)
        return 1
    print(json.dumps(evidence, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
