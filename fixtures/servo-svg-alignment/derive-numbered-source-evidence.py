#!/usr/bin/env python3
"""Derive numbered-host source evidence from the reviewed archive and Paint patch."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
BASELINE = ROOT / "reports/servo-embedding-probe/compatibility-syn-final-release-source-complete.json"
BASELINE_SHA256 = "de5ef4f132ddd84a3ebe44ba79a12f4ef7416b05db55f8f083e41f446e2025b8"
NUMBERED_LOCK_SHA256 = "6c2b5f0fa9ab6c0a8159b3e8dbb6d8a4efe37e87ee2ff50d1f6a572942fb7fac"
PAINT = "servo-paint-api"
VERSION = "0.8.0"
ARCHIVE_SHA256 = "facd09d6c26721642286d9323f52aa06f2c70494a4b237e68866f131b06e33c1"
PATCH = FIXTURE / "macos-iosurface-publish.patch"
PATCH_SHA256 = "3cd3f79cec197d2b185a12ed0c6728096ad814157dff11689d1dd59b4cf048c4"

SPEC = spec_from_file_location("release_sources", FIXTURE / "verify-release-sources.py")
VERIFIER = module_from_spec(SPEC)
SPEC.loader.exec_module(VERIFIER)


def replay_snapshot(pristine, patch, root, key):
    source = root / key
    for name, data in pristine.items():
        path = source / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    subprocess.run(
        ["patch", "--batch", "--forward", "--fuzz=0", "-p1"],
        cwd=root, input=patch, stdout=sys.stderr, check=True,
    )
    files = {
        path.relative_to(source).as_posix(): VERIFIER.digest(path.read_bytes())
        for path in source.rglob("*") if path.is_file()
    }
    tree = json.dumps(files, sort_keys=True, separators=(",", ":")).encode()
    return {
        "archive_sha256": ARCHIVE_SHA256,
        "source_files": len(files),
        "source_tree_sha256": VERIFIER.digest(tree),
    }


def derive(candidate, archive, notice):
    evidence = json.loads(VERIFIER.pinned(BASELINE, BASELINE_SHA256))
    VERIFIER.require(evidence["schema"] == 4 and not evidence["missing_source_notice_evidence"],
                     "baseline Servo source evidence is incomplete")
    lock = VERIFIER.pinned(candidate / "workspace/Cargo.lock", NUMBERED_LOCK_SHA256)
    package, = [row for row in tomllib.loads(lock.decode())["package"] if row["name"] == PAINT]
    VERIFIER.require(package["version"] == VERSION and "source" not in package
                     and "checksum" not in package and "mach2" in package["dependencies"],
                     "numbered host must use the patched Paint provider with Mach support")

    key = f"{PAINT}-{VERSION}"
    source = candidate / "servo-src" / key
    registry_package = {**package, "source": VERIFIER.REGISTRY, "checksum": ARCHIVE_SHA256}
    pristine, _ = VERIFIER.locked_registry_archive(archive, registry_package)
    registry = evidence["verified_registry_archives"]
    patched = evidence["verified_patched_sources"]
    old, = [row for row in registry if (row["name"], row["version"]) == (PAINT, VERSION)]
    VERIFIER.require(not any((row["name"], row["version"]) == (PAINT, VERSION) for row in patched),
                     "baseline already contains a patched Paint row")
    VERIFIER.pinned(notice, VERIFIER.NOTICE_SHA256)
    patch = VERIFIER.pinned(PATCH, PATCH_SHA256)
    with tempfile.TemporaryDirectory(prefix="servo-paint-replay-") as scratch:
        snapshot = replay_snapshot(pristine, patch, Path(scratch), key)
    row = VERIFIER.verify_patched_source(source, archive, package, snapshot)
    VERIFIER.require(all(row.get(field) == value for field, value in old.items()),
                     "replayed Paint source changed its reviewed archive or license evidence")

    registry.remove(old)
    patched.append(row)
    patched.sort(key=lambda item: (item["name"], item["version"]))
    return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("candidate", "paint-archive", "servo-notice"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    try:
        evidence = derive(args.candidate, args.paint_archive, args.servo_notice)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"Numbered host source evidence failed: {error}", file=sys.stderr)
        return 1
    print(json.dumps(evidence, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
