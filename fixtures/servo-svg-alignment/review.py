"""Prepare the dependency-only Servo SVG alignment against reviewed sources."""

import argparse
from collections import defaultdict
import difflib
import hashlib
from io import BytesIO
import json
from pathlib import Path
import tarfile
import tomllib

LOCK_SHA256 = "30b97008272fb444b1a266a0b97808fa9e2908e0179721862f7837c9a3be2c0d"
SERVO_REVISION = "4e136d8ef31b7c4748fbfac606ca463f3efd7537"
MPL_SHA256 = "1af2d2b02d9c86030d29ed77117ca7a1b0e4b6ff35bcf8eeb124867d0f5cb59e"
CONSUMERS = {
    "servo-malloc-size-of": (
        "components/malloc_size_of",
        "72336dcf14d867ef2e8917572378ccb68c1d4187f8c95f17710d1071422efc6c",
    ),
    "servo-net": (
        "components/net",
        "e274e25650db0dacd2a290d13f51effd12735c17d5448403c2c77fea530e034d",
    ),
    "servo-net-traits": (
        "components/shared/net",
        "80e6ac24573425319af0ac9dbc3ec7eec925b9da656902a15815506fd5e3e417",
    ),
    "servo-script": (
        "components/script",
        "b6c3e52be4165b3f98b992f384156b049d30b769004a96cf52903ea27cd32f9b",
    ),
}
OLD = ("resvg", "0.48.1")
NEW = ("resvg", "0.50.0")


def pinned_bytes(path, expected):
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != expected:
        raise SystemExit(f"SHA-256 mismatch for {path}")
    return data


def lock_edges(packages):
    versions = defaultdict(set)
    parents = defaultdict(set)
    children = {}
    for name, version in packages:
        versions[name].add(version)
    for package, record in packages.items():
        dependencies = set()
        for dependency in record.get("dependencies", []):
            name, *details = dependency.split()
            # The pinned lock has one source per (name, version) pair.
            available = versions[name]
            version = details[0] if details else None
            if not details and len(available) == 1:
                version = next(iter(available))
            if version not in available:
                raise SystemExit(f"Unresolved lock dependency {dependency} of {package}")
            key = (name, version)
            dependencies.add(key)
            parents[key].add(package)
        children[package] = dependencies
    return parents, children


def consumer_patch(archives, packages):
    patch = []
    sources = []
    for name, (upstream_path, checksum) in CONSUMERS.items():
        prefix = f"{name}-0.8.0"
        path = archives / f"{prefix}.crate"
        locked = packages[(name, "0.8.0")].get("checksum")
        if locked is not None and locked != checksum:
            raise SystemExit(f"Conflicting source pin for {prefix}")
        data = pinned_bytes(path, checksum)
        with tarfile.open(fileobj=BytesIO(data), mode="r:gz") as archive:
            vcs = json.load(archive.extractfile(f"{prefix}/.cargo_vcs_info.json"))
            old = archive.extractfile(f"{prefix}/Cargo.toml").read().decode()
            licenses = {}
            for license_file in ("LICENSE-APACHE", "LICENSE-MIT"):
                name_in_archive = f"{prefix}/{license_file}"
                if name_in_archive in archive.getnames():
                    contents = archive.extractfile(name_in_archive).read()
                    licenses[license_file] = hashlib.sha256(contents).hexdigest()
        if vcs["git"]["sha1"] != SERVO_REVISION or vcs["path_in_vcs"] != upstream_path:
            raise SystemExit(f"Unexpected upstream source identity for {prefix}")
        stanza = f'[dependencies.resvg]\nversion = "{OLD[1]}"\n'
        if old.count(stanza) != 1:
            raise SystemExit(f"Unexpected resvg dependency in {prefix}")
        new = old.replace(stanza, f'[dependencies.resvg]\nversion = "={NEW[1]}"\n')
        before = tomllib.loads(old)
        after = tomllib.loads(new)
        license_expression = before["package"]["license"]
        if name == "servo-malloc-size-of":
            if license_expression != "MIT OR Apache-2.0" or len(licenses) != 2:
                raise SystemExit(f"Unexpected license records in {prefix}")
        elif license_expression != "MPL-2.0":
            raise SystemExit(f"Unexpected license record in {prefix}")
        before["dependencies"]["resvg"]["version"] = f"={NEW[1]}"
        if before != after:
            raise SystemExit(f"Additional manifest edits in {prefix}")
        filename = f"{prefix}/Cargo.toml"
        patch.extend(difflib.unified_diff(
            old.splitlines(True), new.splitlines(True), f"a/{filename}", f"b/{filename}",
            n=1,
        ))
        sources.append({
            "name": prefix,
            "sha256": checksum,
            "license_expression": license_expression,
            "archive_license_sha256": licenses,
            "url": f"https://static.crates.io/crates/{name}/{prefix}.crate",
            "upstream_path": upstream_path,
        })
    return "".join(patch), sources


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", type=Path, required=True, help="Recorded Servo ICU 2.1 candidate lock")
    parser.add_argument("--archives", type=Path, required=True, help="Directory with four published Servo .crate archives")
    parser.add_argument("--servo-license", type=Path, required=True, help="LICENSE from the pinned Servo 0.8.0 source revision")
    parser.add_argument("--patch", type=Path, required=True, help="Output path for the isolated candidate patch")
    args = parser.parse_args()
    pinned_bytes(args.servo_license, MPL_SHA256)
    rows = tomllib.loads(pinned_bytes(args.lock, LOCK_SHA256).decode())["package"]
    packages = {(row["name"], row["version"]): row for row in rows}
    if len(packages) != len(rows):
        raise SystemExit("Multiple sources for the same package and version")
    parents, children = lock_edges(packages)
    if parents[OLD] != {(name, "0.8.0") for name in CONSUMERS}:
        raise SystemExit("The old Resvg has a different set of direct consumers")
    patch, sources = consumer_patch(args.archives, packages)
    removed = set()
    pending = [OLD]
    while pending:
        package = pending.pop()
        if package not in removed:
            removed.add(package)
            pending.extend(child for child in children[package] if parents[child] <= removed)
    if NEW in removed:
        raise SystemExit("The destination Resvg was not independently present in the candidate")
    args.patch.write_text(patch)
    result = {
        "scope": "Published manifest preparation and projection over the recorded, unfiltered lock.",
        "candidate_lock_sha256": LOCK_SHA256,
        "servo_revision": SERVO_REVISION,
        "servo_mpl_sha256": MPL_SHA256,
        "sources": sources,
        "patch_sha256": hashlib.sha256(patch.encode()).hexdigest(),
        "projected_removed_packages": sorted("@".join(package) for package in removed),
        "remaining_skrifa_0_44_owners": sorted("@".join(package) for package in
                                              parents[("skrifa", "0.44.0")] - removed),
        "new_resvg_checksum": packages[NEW]["checksum"],
        "verified_resolver_run": False,
        "verified_rendering": False,
    }
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
