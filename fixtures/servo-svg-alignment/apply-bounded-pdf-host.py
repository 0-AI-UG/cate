#!/usr/bin/env python3
"""Apply the bounded PDF host overlay after apply-native-pull.py."""

import argparse
from hashlib import sha256
from pathlib import Path
import shutil
import subprocess


HERE = Path(__file__).resolve().parent
TARGET = (HERE.parents[1] / "target").resolve()
DEFAULT_DESCRIPTOR = "a5b3ad17c76a31e72faf9fc14b1d131be37bdd092c3643e85cb208fb22e79476"
BOUNDED_DESCRIPTOR = "d427532701fc3ded95ccb1d4ca321eaa1a5dd3da7937d495c79b9be70a1d0b98"
BOUNDED_MANIFEST = "416f0f1bc7bd6985423008979313f33ba5dd0950967d5c43a3c49b5302a9021a"
OUTLINE_DESCRIPTOR = "5b32cddb918002730d7637dda7ba5d5f84a7e94ea6676693aa8d7a4f2c80f8b2"
OUTLINE_MANIFEST = "485bba7186efe8849880d0d7c005fabe36dee44e5356eea155a3075051b6f430"
ATTACHMENT_DESCRIPTOR = "f1d3c52067eff2a44f805fecb55f6476c6e7369a1e134428c4671cc0b61c86a5"
ATTACHMENT_MANIFEST = "5080209b743c84a5f2e84f85db5681bf5c933a8e57a54317fa9bb6fca5048137"
REVIEWED_LOCK = "75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202"


def digest(data):
    return sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--bounded-assets", required=True, type=Path)
    parser.add_argument("--outline-fonts", action="store_true",
                        help="select the pinned outline-font asset candidate")
    parser.add_argument("--block-attachment-content", action="store_true",
                        help="select and test the pinned attachment-restricted outline candidate")
    args = parser.parse_args()
    if args.block_attachment_content and not args.outline_fonts:
        parser.error("--block-attachment-content requires --outline-fonts")
    candidate = args.candidate.resolve(strict=True)
    assets = args.bounded_assets.resolve(strict=True)
    if TARGET not in candidate.parents or TARGET not in assets.parents:
        raise ValueError("candidate and bounded assets must be private directories under target/")
    workspace = candidate / "workspace"
    descriptor = workspace / "assets/browser/pdf/bundle.json"
    lock = workspace / "Cargo.lock"
    if digest(lock.read_bytes()) != REVIEWED_LOCK or digest(descriptor.read_bytes()) != DEFAULT_DESCRIPTOR:
        raise ValueError("unexpected candidate lock or starting PDF bundle descriptor")
    bounded = (assets / "bundle.json").read_bytes()
    manifest = (assets / "pdf/assets/manifest.json").read_bytes()
    expected = (BOUNDED_DESCRIPTOR, BOUNDED_MANIFEST)
    if args.outline_fonts:
        expected = (OUTLINE_DESCRIPTOR, OUTLINE_MANIFEST)
    if args.block_attachment_content:
        expected = (ATTACHMENT_DESCRIPTOR, ATTACHMENT_MANIFEST)
    if (digest(bounded), digest(manifest)) != expected:
        raise ValueError("unexpected bounded PDF bundle descriptor or asset manifest")
    with (HERE / "bounded-pdf-host.patch").open("rb") as source:
        subprocess.run(
            ["patch", "--batch", "--forward", "--fuzz=0", "--no-backup-if-mismatch", "-p1"],
            cwd=workspace, stdin=source, check=True,
        )
    descriptor.write_bytes(bounded)
    if args.block_attachment_content:
        fixtures = workspace / "fixtures/servo-svg-alignment"
        shutil.copyfile(HERE / "pdf-attachment-probe.rs", fixtures / "pdf-attachment-probe.rs")
        with (fixtures / "pdf-viewer-probe.rs").open("a") as probe:
            probe.write('\n#[path = "pdf-attachment-probe.rs"]\nmod pdf_attachment_probe;\n')


if __name__ == "__main__":
    main()
