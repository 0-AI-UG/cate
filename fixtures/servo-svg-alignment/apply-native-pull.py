#!/usr/bin/env python3
"""Apply the native PDF pull experiment to the reviewed title candidate."""

import argparse
import json
from pathlib import Path
import runpy
import shutil


HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
LOCK_SHA256 = "75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202"
SOURCE_EVIDENCE_SHA256 = "ed3b4873c210b99677d92d5ef62823316caf5592eaa95cd7761045dfa28c3aaa"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--stage", required=True, type=Path)
    args = parser.parse_args()
    compose = runpy.run_path(str(HERE / "compose.py"))
    routed = runpy.run_path(str(HERE / "derive-routed-source-evidence.py"))
    candidate = args.candidate.resolve(strict=True)
    if (REPO / "target").resolve() not in candidate.parents:
        raise ValueError("--candidate must be a private directory under target/")
    sources = candidate / "servo-src"
    workspace = candidate / "workspace"
    lock = workspace / "Cargo.lock"
    evidence = args.stage / "source-evidence.json"
    digest = compose["digest"]
    if digest(lock) != LOCK_SHA256 or digest(evidence) != SOURCE_EVIDENCE_SHA256:
        raise ValueError("candidate lock or source evidence differs from the pin")
    records = json.loads(evidence.read_bytes())
    for row in (records["selected_source_verified"], *records["verified_patched_sources"]):
        key = f"{row['name']}-{row['version']}"
        if any(value != row[field] for field, value in routed["tree_fields"](sources / key).items()):
            raise ValueError(f"{key} source tree differs from the reviewed candidate")

    for name in ("pull-interceptor.patch", "pull-fetch-delivery.patch", "pull-native-servo.patch"):
        compose["apply_patch"](sources, HERE / name, backup=False)
    net = sources / "servo-net-0.8.0"
    for name, dest in (
        ("pull-body.rs", "pull_body.rs"),
        ("pull-delivery.rs", "pull_delivery.rs"),
        ("pull-interceptor-test.rs", "tests/pull_interceptor.rs"),
        ("pull-fetch-test.rs", "tests/pull_fetch.rs"),
    ):
        shutil.copyfile(HERE / name, net / dest)
    compose["apply_patch"](workspace, HERE / "pull-native-host.patch", backup=False)
    if digest(lock) != LOCK_SHA256:
        raise ValueError("the native pull overlay changed the candidate lock")


if __name__ == "__main__":
    main()
