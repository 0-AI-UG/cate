"""Verify the SeaQuery Derive alignment against the retained Servo lock."""

import argparse
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile
import tomllib

from review import lock_edges, pinned_bytes


ROOT = Path(__file__).resolve().parents[2]
LOCK_SHA256 = "30ba6f0f7f47ae6df40a8f788856a029b05e8d073690527414ac7248879b1a77"
DERIVE = ("sea-query-derive", "1.0.0")
QUERY = ("sea-query", "1.0.2")
OLD = ("heck", "0.4.1")
NEW = ("heck", "0.5.0")
SOURCES = {
    DERIVE: ("f4f75ea470ce25572f3d3c856d6ebf1b10d6f62f", "sea-query-derive"),
    QUERY: ("53cb792a51157ce098f6cb7ee9ac1396022a608d", ""),
    OLD: ("76a8274f948fbe3551413dc09026b733aca71995", ""),
    NEW: ("070693322aee7c5c7fbee7c9964bf8d7d3a29c96", ""),
}
NOTICES = {
    "LICENSE-APACHE": "769f80b5bcb42ed0af4e4d2fd74e1ac9bf843cb80c5a29219d1ef3544428a6bb",
    "LICENSE-MIT": "382b1ae2eb3b0eb5391c3c049e62c7170bd080906724f87c1c632d8a2967563d",
}


def verify(archives, lock):
    rows = tomllib.loads(pinned_bytes(lock, LOCK_SHA256).decode())["package"]
    packages = {(row["name"], row["version"]): row for row in rows}
    parents, _ = lock_edges(packages)
    if (len(packages) != len(rows) or parents[DERIVE] != {QUERY}
        or parents[OLD] != {DERIVE} or not parents[NEW]):
        raise SystemExit("Unexpected SeaQuery and Heck dependency ownership")
    patch = Path(__file__).with_name("sea-query-heck.patch").read_bytes()
    evidence = {"candidate_lock_sha256": LOCK_SHA256, "sources": {}}
    with tempfile.TemporaryDirectory(prefix="servo-heck-review.", dir=ROOT / "target") as path:
        directory = Path(path)
        for key, (revision, upstream_path) in SOURCES.items():
            name, version = key
            prefix = f"{name}-{version}"
            checksum = packages[key]["checksum"]
            data = pinned_bytes(archives / f"{prefix}.crate", checksum)
            with tarfile.open(fileobj=BytesIO(data), mode="r:gz") as source:
                def member(file):
                    return source.extractfile(f"{prefix}/{file}").read()

                manifest = tomllib.loads(member("Cargo.toml").decode())
                if (json.loads(member(".cargo_vcs_info.json")), manifest["package"]["name"],
                    manifest["package"]["version"], manifest["package"]["license"]) != (
                        {"git": {"sha1": revision}, "path_in_vcs": upstream_path},
                        name, version, "MIT OR Apache-2.0",
                    ):
                    raise SystemExit(f"Unexpected registry identity for {prefix}")
                notices = {}
                for notice, digest in NOTICES.items():
                    if key == DERIVE:
                        pinned_bytes(archives / f"sea-query-derive-{notice}", digest)
                        notices[notice] = {
                            "url": f"https://raw.githubusercontent.com/SeaQL/sea-query/{revision}/{notice}",
                            "sha256": digest,
                        }
                    else:
                        archive_digest = sha256(member(notice)).hexdigest()
                        if key == QUERY and archive_digest != digest:
                            raise SystemExit(f"Unexpected SeaQuery notice digest for {notice}")
                        notices[notice] = {"sha256": archive_digest}
                evidence["sources"][prefix] = {
                    "url": f"https://static.crates.io/crates/{name}/{prefix}.crate",
                    "sha256": checksum, "revision": revision, "notices": notices,
                }
                if key == DERIVE:
                    source.extractall(directory, filter="data")
                if key == OLD and (manifest["features"]["default"] or
                                    b"!letter.is_ascii_alphanumeric()" not in member("src/lib.rs")):
                    raise SystemExit("Unexpected ASCII boundary rule in Heck 0.4.1")
                if key == NEW and b"!c.is_alphanumeric()" not in member("src/lib.rs"):
                    raise SystemExit("Unexpected Unicode boundary rule in Heck 0.5.0")
        derive = directory / f"{'-'.join(DERIVE)}"
        manifests = [derive / name for name in ("Cargo.toml", "Cargo.toml.orig")]
        before = [tomllib.loads(file.read_text()) for file in manifests]
        for manifest in before:
            edge = manifest["dependencies"]["heck"]
            if edge != {"version": "0.4", "optional": True, "default-features": False}:
                raise SystemExit("Unexpected Heck dependency features")
            edge["version"] = f"={NEW[1]}"
        subprocess.run(["patch", "--batch", "--fuzz=0", "-p1"], cwd=directory, input=patch,
                       stdout=subprocess.DEVNULL, check=True, timeout=10)
        if before != [tomllib.loads(file.read_text()) for file in manifests]:
            raise SystemExit("Unexpected changes to the SeaQuery Derive manifests")
    evidence["patch_sha256"] = sha256(patch).hexdigest()
    return evidence


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archives", type=Path, required=True)
    parser.add_argument("--lock", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(verify(args.archives, args.lock), indent=2, sort_keys=True))
