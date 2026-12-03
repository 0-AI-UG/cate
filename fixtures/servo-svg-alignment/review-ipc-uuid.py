"""Prepare a UUID alignment for the isolated Servo candidate."""

import argparse
import difflib
import hashlib
from io import BytesIO
import json
from pathlib import Path
import tarfile
import tomllib

from review import lock_edges, pinned_bytes

LOCK_SHA256 = "30ba6f0f7f47ae6df40a8f788856a029b05e8d073690527414ac7248879b1a77"
IPC = ("ipc-channel", "0.23.1")
OLD = ("uuid", "0.8.2")
NEW = ("uuid", "1.29.3")
REVISIONS = {
    IPC: "7448f0ef5cf2754043518f40eacdc9c3eb00c728",
    NEW: "266c044a9cd9845de011251525f45a6bee341774",
}
LICENSES = {
    IPC: "62065228e42caebca7e7d7db1204cbb867033de5982ca4009928915e4095f3a3",
    NEW: "436bc5a105d8e57dcd8778730f3754f7bf39c14d2f530e4cde4bd2d17a83ec3d",
}
APACHE_SHA256 = "a60eea817514531668d7e00765731449fe14d059d3249e0bc93b36de45f759f2"


def read_manifest(path, key, record):
    name, version = key
    prefix = f"{name}-{version}"
    checksum = record["checksum"]
    with tarfile.open(fileobj=BytesIO(pinned_bytes(path, checksum)), mode="r:gz") as archive:
        def member(filename):
            return archive.extractfile(f"{prefix}/{filename}").read()

        vcs = json.loads(member(".cargo_vcs_info.json"))
        if vcs["git"]["sha1"] != REVISIONS[key] or vcs["path_in_vcs"] != "":
            raise SystemExit(f"Unexpected upstream identity for {prefix}")
        licenses = {
            name: hashlib.sha256(member(name)).hexdigest()
            for name in ("LICENSE-APACHE", "LICENSE-MIT")
        }
        if licenses != {"LICENSE-APACHE": APACHE_SHA256, "LICENSE-MIT": LICENSES[key]}:
            raise SystemExit(f"Unexpected license files for {prefix}")
        manifest = member("Cargo.toml").decode()
    package = tomllib.loads(manifest)["package"]
    license_expression = "MIT OR Apache-2.0" if key == IPC else "Apache-2.0 OR MIT"
    if (package["name"], package["version"]) != key or package["license"] != license_expression:
        raise SystemExit(f"Unexpected package metadata for {prefix}")
    return manifest, {
        "name": prefix,
        "url": f"https://static.crates.io/crates/{name}/{prefix}.crate",
        "sha256": checksum,
        "upstream_revision": REVISIONS[key],
        "license_expression": package["license"],
        "license_sha256": licenses,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", type=Path, required=True)
    parser.add_argument("--ipc", type=Path, required=True)
    parser.add_argument("--uuid", type=Path, required=True)
    parser.add_argument("--patch", type=Path, required=True)
    args = parser.parse_args()
    rows = tomllib.loads(pinned_bytes(args.lock, LOCK_SHA256).decode())["package"]
    packages = {(row["name"], row["version"]): row for row in rows}
    if len(packages) != len(rows):
        raise SystemExit("Multiple sources for the same package and version")
    parents, children = lock_edges(packages)
    if parents[OLD] != {IPC} or not parents[NEW]:
        raise SystemExit("The candidate UUID ownership has changed")
    old, ipc_source = read_manifest(args.ipc, IPC, packages[IPC])
    uuid, uuid_source = read_manifest(args.uuid, NEW, packages[NEW])
    if tomllib.loads(uuid)["package"]["rust-version"] != "1.89.0":
        raise SystemExit("The destination UUID Rust minimum has changed")
    new = old
    for source, destination in (
        ('[dependencies.uuid]\nversion = "<1.27.0"\n', '[dependencies.uuid]\nversion = "=1.29.3"\n'),
        ('rust-version = "1.86.0"\n', 'rust-version = "1.89.0"\n'),
    ):
        if new.count(source) != 1:
            raise SystemExit("The published IPC manifest no longer matches")
        new = new.replace(source, destination)
    expected = tomllib.loads(old)
    expected["dependencies"]["uuid"]["version"] = "=1.29.3"
    expected["package"]["rust-version"] = "1.89.0"
    if expected != tomllib.loads(new):
        raise SystemExit("Unexpected package or dependency changes")

    path = "ipc-channel-0.23.1/Cargo.toml"
    patch = "".join(difflib.unified_diff(old.splitlines(True), new.splitlines(True),
                                         f"a/{path}", f"b/{path}", n=1))
    removed = set()
    pending = [OLD]
    while pending:
        package = pending.pop()
        if package not in removed:
            removed.add(package)
            pending.extend(child for child in children[package] if parents[child] <= removed)
    if NEW in removed:
        raise SystemExit("The destination UUID is not independently reachable")
    args.patch.write_text(patch)
    print(json.dumps({
        "scope": "Published manifest preparation and projection over the recorded Servo lock",
        "candidate_lock_sha256": LOCK_SHA256,
        "patch_sha256": hashlib.sha256(patch.encode()).hexdigest(),
        "projected_removed_packages": sorted("@".join(key) for key in removed),
        "sources": [ipc_source, uuid_source],
    }, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
