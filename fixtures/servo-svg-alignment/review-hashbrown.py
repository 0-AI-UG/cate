"""Verify Petgraph's candidate HashBrown alignment against the Servo lock."""

import argparse
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile
import tomllib

from review import MPL_SHA256, SERVO_REVISION, lock_edges, pinned_bytes


ROOT = Path(__file__).resolve().parents[2]
LOCK_SHA256 = "30ba6f0f7f47ae6df40a8f788856a029b05e8d073690527414ac7248879b1a77"
PETGRAPH = ("petgraph", "0.8.3")
AUDIO = ("servo-media-audio", "0.8.0")
OLD = ("hashbrown", "0.15.5")
NEW = ("hashbrown", "0.17.2")
SOURCES = {
    PETGRAPH: ("162903562ce5b00cdba390a0d9c1bb80f1c75bf5", ""),
    AUDIO: (SERVO_REVISION, "components/media/audio"),
    OLD: ("b751eef8e99ccf3652046ef4a9e1ec47c1bfb78d", ""),
    NEW: ("838464314d0fac9e797c9dc1da99e5a4c07c54ae", ""),
}


def read_manifest(path):
    return tomllib.loads(path.read_text())


def verify(archives, lock, servo_license):
    pinned_bytes(servo_license, MPL_SHA256)
    rows = tomllib.loads(pinned_bytes(lock, LOCK_SHA256).decode())["package"]
    packages = {(row["name"], row["version"]): row for row in rows}
    parents, _ = lock_edges(packages)
    if (len(packages) != len(rows) or parents[PETGRAPH] != {AUDIO}
        or parents[OLD] != {PETGRAPH} or parents[("foldhash", "0.1.5")] != {OLD}
        or NEW not in parents[("foldhash", "0.2.0")]):
        raise SystemExit("Unexpected Petgraph or HashBrown dependency ownership")
    evidence = {"candidate_lock_sha256": LOCK_SHA256, "sources": {}}
    patch = Path(__file__).with_name("petgraph-hashbrown.patch").read_bytes()
    with tempfile.TemporaryDirectory(prefix="servo-hashbrown-review.", dir=ROOT / "target") as path:
        directory = Path(path)
        for key, (revision, upstream_path) in SOURCES.items():
            name, version = key
            prefix = f"{name}-{version}"
            checksum = packages[key]["checksum"]
            data = pinned_bytes(archives / f"{prefix}.crate", checksum)
            with tarfile.open(fileobj=BytesIO(data), mode="r:gz") as source:
                manifest = tomllib.loads(source.extractfile(f"{prefix}/Cargo.toml").read().decode())
                vcs = json.load(source.extractfile(f"{prefix}/.cargo_vcs_info.json"))
                if (vcs, manifest["package"]["name"], manifest["package"]["version"]) != (
                    {"git": {"sha1": revision}, "path_in_vcs": upstream_path}, name, version
                ):
                    raise SystemExit(f"Unexpected registry identity for {prefix}")
                notices = ({"LICENSE": MPL_SHA256} if key == AUDIO else {
                    notice: sha256(source.extractfile(f"{prefix}/{notice}").read()).hexdigest()
                    for notice in ("LICENSE-APACHE", "LICENSE-MIT")
                })
                evidence["sources"][prefix] = {
                    "url": f"https://static.crates.io/crates/{name}/{prefix}.crate",
                    "sha256": checksum, "revision": revision,
                    "license": manifest["package"]["license"], "notices": notices,
                }
                if key == NEW and manifest["package"]["rust-version"] != "1.85.0":
                    raise SystemExit("Unexpected minimum Rust for aligned HashBrown")
                if key == AUDIO:
                    if manifest["dependencies"]["petgraph"] != {"version": PETGRAPH[1], "features": ["stable_graph"]}:
                        raise SystemExit("Unexpected Servo audio Petgraph dependency")
                    graph = source.extractfile(f"{prefix}/graph.rs").read()
                    evidence["audio_graph_sha256"] = sha256(graph).hexdigest()
                if key == PETGRAPH:
                    source.extractall(directory, filter="data")
        petgraph = directory / f"{'-'.join(PETGRAPH)}"
        manifests = [petgraph / name for name in ("Cargo.toml", "Cargo.toml.orig")]
        normalized, original = map(read_manifest, manifests)
        for manifest in (normalized, original):
            edge = manifest["dependencies"]["hashbrown"]
            if edge != {"version": "^0.15.0", "features": ["default-hasher", "inline-more"], "default-features": False}:
                raise SystemExit("Unexpected Petgraph HashBrown features")
            edge["version"] = f"={NEW[1]}"
        normalized["package"]["rust-version"] = "1.85"
        original["workspace"]["package"]["rust-version"] = "1.85"
        subprocess.run(["patch", "--batch", "--fuzz=0", "-p1"], cwd=directory, input=patch,
                       stdout=subprocess.DEVNULL, check=True, timeout=10)
        if [normalized, original] != list(map(read_manifest, manifests)):
            raise SystemExit("Unexpected changes to the Petgraph manifests")
    evidence["patch_sha256"] = sha256(patch).hexdigest()
    return evidence


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archives", type=Path, required=True)
    parser.add_argument("--lock", type=Path, required=True)
    parser.add_argument("--servo-license", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(verify(args.archives, args.lock, args.servo_license), indent=2, sort_keys=True))
