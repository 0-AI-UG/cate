#!/usr/bin/env python3
"""Verify the native pull candidate's covered Servo sources against the reviewed title stage."""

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
LOCK_SHA256 = "75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202"
# rebuild-host.py repins the yanked pin-project-lite 0.2.17 to 0.2.19 after the
# composition matches v4. That registry crate is outside the covered sources.
REPINNED_LOCK_SHA256 = "7a3fdc893e6ffe0282560bf04dd06162a044ce18d9abddba9d80ab5e3ef6eee4"
TITLE_EVIDENCE_SHA256 = "ed3b4873c210b99677d92d5ef62823316caf5592eaa95cd7761045dfa28c3aaa"
PATCHES = (
    ("pull-interceptor.patch", "276f1654e9e50e29f729bc60bc4df568331f039d626656b21d28eebe8097f8d9"),
    ("pull-fetch-delivery.patch", "a7d16f4b23adc16fa3173794d9a00519073aecc5d8d28e32fcc0b6810e001937"),
    ("pull-native-servo.patch", "c75d9b03a7af79d222163cdd7ec818743ea62c9f4d6f6629e0fe6f6da289bed3"),
)
COPIED_FILES = (
    ("pull-body.rs", "servo-net-0.8.0/pull_body.rs",
     "b4f45aae00066017e2240674539a55c2d23e6a69d2070c9b6fa65438379d76aa"),
    ("pull-delivery.rs", "servo-net-0.8.0/pull_delivery.rs",
     "3c977e95c678d99695ed247aef7a2d520a7c4a9a868f8f8c9317cc9962a667f7"),
    ("pull-interceptor-test.rs", "servo-net-0.8.0/tests/pull_interceptor.rs",
     "063291d24102f3ecbee81f2e40e093bdd66db686a68abba46312af55a6c321d0"),
    ("pull-fetch-test.rs", "servo-net-0.8.0/tests/pull_fetch.rs",
     "a2474e61ba31b04d022c2532a77c314d8d976cd0f802bb434b3579045c261276"),
)
REPLAYED = frozenset(("servo-0.8.0", "servo-net-0.8.0", "servo-net-traits-0.8.0", "servo-script-0.8.0"))
TREE_FIELDS = ("source_files", "source_tree_sha256")

SPEC = spec_from_file_location("routed_sources", FIXTURE / "derive-routed-source-evidence.py")
ROUTED = module_from_spec(SPEC)
SPEC.loader.exec_module(ROUTED)
VERIFIER = ROUTED.VERIFIER


def require_directory(path):
    VERIFIER.require(not path.is_symlink() and path.is_dir(), f"expected unaliased directory: {path}")


def source_tree(path):
    require_directory(path)
    for member in path.rglob("*"):
        VERIFIER.require(not member.is_symlink() and (member.is_file() or member.is_dir()),
                         f"non-regular member in a patched source tree: {member}")
    return ROUTED.tree_fields(path)


def candidate_lock(path):
    """Read a candidate lock that is the v4 lock or its declared repin."""
    VERIFIER.require(path.is_file() and not path.is_symlink(), f"missing regular input: {path}")
    data = path.read_bytes()
    VERIFIER.require(VERIFIER.digest(data) in (LOCK_SHA256, REPINNED_LOCK_SHA256), f"SHA-256 mismatch: {path}")
    return data


def derive(candidate, title_stage):
    evidence = json.loads(VERIFIER.pinned(title_stage / "source-evidence.json", TITLE_EVIDENCE_SHA256))
    VERIFIER.require(evidence["schema"] == 4 and not evidence["missing_source_notice_evidence"],
                     "the reviewed title source evidence is incomplete")
    workspace = candidate / "workspace"
    baseline_sources = title_stage / "patched-sources"
    candidate_sources = candidate / "servo-src"
    for directory in (candidate, title_stage, workspace, baseline_sources, candidate_sources):
        require_directory(directory)
    lock = candidate_lock(workspace / "Cargo.lock")
    packages = {(row["name"], row["version"]): row for row in tomllib.loads(lock.decode())["package"]}
    manifest = workspace / "Cargo.toml"
    VERIFIER.require(manifest.is_file() and not manifest.is_symlink(), f"missing regular input: {manifest}")
    paths = tomllib.loads(manifest.read_text())["patch"]["crates-io"]

    records = {}
    baseline = {}
    for row in (evidence["selected_source_verified"], *evidence["verified_patched_sources"]):
        name, version = row["name"], row["version"]
        key = f"{name}-{version}"
        package = packages[name, version]
        VERIFIER.require(key not in records and "source" not in package and "checksum" not in package
                         and paths[name] == {"path": f"../servo-src/{key}"},
                         f"candidate does not select the exact patched {key}")
        records[key] = row
        baseline[key] = {field: row[field] for field in TREE_FIELDS}
        VERIFIER.require(source_tree(baseline_sources / key) == baseline[key],
                         f"reviewed title source tree differs: {key}")
    VERIFIER.require(REPLAYED <= records.keys(), "reviewed title stage is missing a native pull package")

    expected = baseline.copy()
    with tempfile.TemporaryDirectory(prefix="servo-native-pull-replay-", dir=candidate) as scratch:
        replay = Path(scratch)
        for key in sorted(REPLAYED):
            shutil.copytree(baseline_sources / key, replay / key, symlinks=True)
            VERIFIER.require(source_tree(replay / key) == baseline[key],
                             f"copied title source tree differs: {key}")
        for name, digest in PATCHES:
            contents = VERIFIER.pinned(FIXTURE / name, digest)
            subprocess.run(
                ["patch", "--batch", "--forward", "--no-backup-if-mismatch", "--fuzz=0", "-p1"],
                cwd=replay, input=contents, stdout=sys.stderr, check=True,
            )
        for name, relative, digest in COPIED_FILES:
            with (replay / relative).open("xb") as output:
                output.write(VERIFIER.pinned(FIXTURE / name, digest))
        for key in sorted(REPLAYED):
            expected[key] = source_tree(replay / key)
            VERIFIER.require(expected[key] != baseline[key], f"native pull replay did not change {key}")

    for key, row in records.items():
        VERIFIER.require(source_tree(candidate_sources / key) == expected[key],
                         f"candidate source tree differs from native pull replay: {key}")
        row.update(expected[key])
    return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--title-stage", type=Path, required=True)
    args = parser.parse_args()
    try:
        evidence = derive(args.candidate, args.title_stage)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"Native pull source evidence failed: {error}", file=sys.stderr)
        return 1
    print(json.dumps(evidence, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
