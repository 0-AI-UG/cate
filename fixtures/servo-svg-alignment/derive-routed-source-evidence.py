#!/usr/bin/env python3
"""Replay and verify the routed candidate's covered Servo and Servo Net sources."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib


FIXTURE = Path(__file__).resolve().parent
BASELINE_PATCHES = FIXTURE.parents[1] / "reports/servo-embedding-probe"
NUMBERED_SHA256 = "3ee521c86b82f27523d1eca51dc162407aa7510151b5f3e60242b7c8c6c3dada"
ROUTED_LOCK_SHA256 = "db204e823997761655d0257a62990405a19d4db0fdbedbfc9a91d3dcef6aa22e"
VERSION = "0.8.0"
SERVO_SHA256 = "58a502704ce2fee976f20ee6192c575a3a77dfe844431f83cd4946da6e524985"
NET_SHA256 = "e274e25650db0dacd2a290d13f51effd12735c17d5448403c2c77fea530e034d"
ROUTING_PATCH_SHA256 = "ab5eae79cdfca4e89ae4bbc47e082640c82957129168907955cf45d161846dd1"
NET_BASELINE_PATCHES = (
    (BASELINE_PATCHES / "compatibility-candidate.patch",
     "f6cd45dceaca008654fdd8bedb299c75411e3afe09732fa2f0c9fb676e9d136f"),
    (BASELINE_PATCHES / "compatibility-svg-alignment.patch",
     "929b074ffeede50128e266a57c96c0b511bb5aa2045c56fa6d7e355acd5d3395"),
    (FIXTURE / "itertools-0.14.patch",
     "91e76e83d9cd4cf50512ce322d010dff6174e1bb4abee3a31890059e5c7f4f25"),
)

SPEC = spec_from_file_location("release_sources", FIXTURE / "verify-release-sources.py")
VERIFIER = module_from_spec(SPEC)
SPEC.loader.exec_module(VERIFIER)


def registry_package(package, checksum):
    return {**package, "source": VERIFIER.REGISTRY, "checksum": checksum}


def extract(root, key, archive, package):
    files, _ = VERIFIER.locked_registry_archive(archive, package)
    for name, data in files.items():
        target = root / key / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)


def apply(root, patch):
    subprocess.run(
        ["patch", "--batch", "--forward", "--fuzz=0", "-p1"],
        cwd=root, input=patch, stdout=sys.stderr, check=True,
    )


def tree_fields(source):
    files = {
        file.relative_to(source).as_posix(): VERIFIER.digest(file.read_bytes())
        for file in source.rglob("*") if file.is_file()
    }
    tree = json.dumps(files, sort_keys=True, separators=(",", ":")).encode()
    return {
        "source_files": len(files),
        "source_tree_sha256": VERIFIER.digest(tree),
    }


def path_package(packages, patches, name):
    package, = (row for row in packages if row["name"] == name)
    key = f"{name}-{VERSION}"
    VERIFIER.require(
        package["version"] == VERSION and "source" not in package and "checksum" not in package
        and patches[name] == {"path": f"../servo-src/{key}"},
        f"routed lock and workspace must select the exact patched {key}",
    )
    return package, key


def derive(candidate, numbered_evidence, servo_archive, net_archive, servo_notice, upstream_notices):
    evidence = json.loads(VERIFIER.pinned(numbered_evidence, NUMBERED_SHA256))
    VERIFIER.require(evidence["schema"] == 4 and not evidence["missing_source_notice_evidence"],
                     "numbered Servo source evidence is incomplete")
    lock = VERIFIER.pinned(candidate / "workspace/Cargo.lock", ROUTED_LOCK_SHA256)
    packages = tomllib.loads(lock.decode())["package"]
    patches = tomllib.loads((candidate / "workspace/Cargo.toml").read_text())["patch"]["crates-io"]
    servo, servo_key = path_package(packages, patches, "servo")
    net, net_key = path_package(packages, patches, "servo-net")
    servo_registry = registry_package(servo, SERVO_SHA256)
    net_registry = registry_package(net, NET_SHA256)
    selected = evidence["selected_source_verified"]
    VERIFIER.require(VERIFIER.verify_direct_source(servo_archive, servo_notice, servo_registry) == selected,
                     "routed Servo archive or upstream license differs from numbered evidence")
    old_net, = [row for row in evidence["verified_patched_sources"]
                if (row["name"], row["version"]) == ("servo-net", VERSION)]

    with tempfile.TemporaryDirectory(prefix="servo-network-replay-") as scratch:
        root = Path(scratch)
        extract(root, servo_key, servo_archive, servo_registry)
        extract(root, net_key, net_archive, net_registry)
        for patch, expected in NET_BASELINE_PATCHES:
            sections = re.split(rb"(?m)(?=^--- a/)", VERIFIER.pinned(patch, expected))
            section, = (item for item in sections if item.startswith(f"--- a/{net_key}/".encode()))
            apply(root, section)
        baseline = tree_fields(root / net_key)
        VERIFIER.require(all(old_net[field] == value for field, value in baseline.items()),
                         "pre-routing Servo Net replay differs from numbered evidence")
        patch = VERIFIER.pinned(FIXTURE / "workspace-network-dialer.patch", ROUTING_PATCH_SHA256)
        apply(root, patch)
        servo_tree = tree_fields(root / servo_key)
        net_tree = tree_fields(root / net_key)

    sources = candidate / "servo-src"
    VERIFIER.verify_patched_source(
        sources / servo_key, servo_archive, servo, {**servo_tree, "archive_sha256": SERVO_SHA256},
    )
    routed_net = VERIFIER.verify_patched_source(
        sources / net_key, net_archive, net, {**net_tree, "archive_sha256": NET_SHA256},
        upstream_notices,
    )
    VERIFIER.require(routed_net == {**old_net, **net_tree},
                     "routed Servo Net archives or notices differ from numbered evidence")
    selected.update(servo_tree)
    old_net.update(net_tree)
    return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("candidate", "numbered-evidence", "servo-archive", "net-archive",
                 "servo-notice", "upstream-notices"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    try:
        evidence = derive(**vars(args))
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"Routed host source evidence failed: {error}", file=sys.stderr)
        return 1
    print(json.dumps(evidence, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
