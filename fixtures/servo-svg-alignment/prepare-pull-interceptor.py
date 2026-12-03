#!/usr/bin/env python3
"""Replay the isolated pull interceptor test from the reviewed Servo source stage."""

import argparse
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tomllib


HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
BASELINE = REPO / "reports/servo-embedding-probe"
LOCK_SHA256 = "527faafac1e09cee79d0ea16ac8a7214ea2e663d3fcd490b76f5973078aa5338"
SOURCE_EVIDENCE_SHA256 = "ed3b4873c210b99677d92d5ef62823316caf5592eaa95cd7761045dfa28c3aaa"
EXTRA_PACKAGES = {
    "sea-query-rusqlite": "0.8.0",
    "sea-query-derive": "1.0.0",
    "servo-malloc-size-of": "0.8.0",
}


def apply_patch(sources, path, selected=None):
    patch = path.read_bytes()
    if selected is not None:
        sections = re.split(rb"(?m)(?=^--- a/)", patch)
        patch = b"".join(
            section for section in sections
            if any(section.startswith(b"--- a/" + name.encode() + b"/") for name in selected)
        )
        if not patch:
            raise ValueError(f"no selected package in {path}")
    subprocess.run(
        ["patch", "--batch", "--forward", "--fuzz=0", "-p1"],
        cwd=sources, input=patch, check=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("stage", "archives", "lock", "out"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    args = parser.parse_args()
    compose = runpy.run_path(str(HERE / "compose.py"))
    routed = runpy.run_path(str(HERE / "derive-routed-source-evidence.py"))
    out = args.out.resolve(strict=True)
    if (REPO / "target").resolve() not in out.parents or any(out.iterdir()):
        raise ValueError("--out must be an empty directory under target/")
    digest = compose["digest"]
    evidence = args.stage / "source-evidence.json"
    if digest(evidence) != SOURCE_EVIDENCE_SHA256 or digest(args.lock) != LOCK_SHA256:
        raise ValueError("Servo source evidence or fixture lock differs from its pin")

    records = json.loads(evidence.read_bytes())
    sources = out / "sources"
    sources.mkdir()
    actual = args.stage / "patched-sources"
    for row in (records["selected_source_verified"], *records["verified_patched_sources"]):
        key = f"{row['name']}-{row['version']}"
        source = actual / key
        tree = routed["tree_fields"](source)
        if any(value != row[field] for field, value in tree.items()):
            raise ValueError(f"{key} source tree differs from the reviewed stage")
        shutil.copytree(source, sources / key, symlinks=True)

    pins = compose["archive_pins"]() | compose["coretext_archive_pins"]()
    compose["extract_packages"](args.archives, sources, EXTRA_PACKAGES, pins)
    malloc = ("servo-malloc-size-of-0.8.0",)
    apply_patch(sources, BASELINE / "compatibility-candidate.patch",
                ("sea-query-rusqlite-0.8.0", *malloc))
    apply_patch(sources, BASELINE / "compatibility-svg-alignment.patch", malloc)
    apply_patch(sources, HERE / "vello-cpu-0.4.patch", malloc)
    apply_patch(sources, HERE / "sea-query-heck.patch")
    apply_patch(sources, HERE / "pull-interceptor.patch")
    apply_patch(sources, HERE / "pull-fetch-delivery.patch")

    net = sources / "servo-net-0.8.0"
    shutil.copyfile(HERE / "pull-body.rs", net / "pull_body.rs")
    shutil.copyfile(HERE / "pull-delivery.rs", net / "pull_delivery.rs")
    shutil.copyfile(HERE / "pull-interceptor-test.rs", net / "tests/pull_interceptor.rs")
    shutil.copyfile(HERE / "pull-fetch-test.rs", net / "tests/pull_fetch.rs")
    shutil.copyfile(args.lock, net / "Cargo.lock")
    with (net / "Cargo.toml").open("a") as manifest:
        print("\n[patch.crates-io]", file=manifest)
        for source in sorted(sources.iterdir()):
            package = tomllib.loads((source / "Cargo.toml").read_text())["package"]["name"]
            if package != "servo-net":
                print(f'{package} = {{ path = "../{source.name}" }}', file=manifest)
        print("\n[workspace]", file=manifest)
    print(net / "Cargo.toml")


if __name__ == "__main__":
    main()
