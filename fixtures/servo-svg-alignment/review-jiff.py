"""Verify the sources and manifest edit for Servo's logger Jiff alignment."""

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
LOGGER = ("env_logger", "0.11.12")
ORIGINAL = ("jiff", "1.0.2")
ALIGNED = ("jiff", "0.2.46")
SERDE_WITH = ("serde_with", "3.25.0")
SOURCES = {
    LOGGER: ("01bf1c0e41e94fd9f64ffab092f42e893600afb1", "", ("LICENSE-APACHE", "LICENSE-MIT")),
    ORIGINAL: ("ff7d56599c93ca559b06fef9b0377dbb3da07f60", "crates/jiff", ("COPYING", "LICENSE-MIT", "UNLICENSE")),
    ALIGNED: ("7b5b93cefd36b70136778b99367a75d12d9ee35f", "crates/jiff", ("COPYING", "LICENSE-MIT", "UNLICENSE")),
}


def verify(archives, lock):
    lock_bytes = pinned_bytes(lock, LOCK_SHA256)
    rows = tomllib.loads(lock_bytes.decode())["package"]
    packages = {(row["name"], row["version"]): row for row in rows}
    parents, _ = lock_edges(packages)
    if (len(packages) != len(rows) or parents[ORIGINAL] != {LOGGER, SERDE_WITH}
            or not parents[ALIGNED]):
        raise SystemExit("Unexpected Jiff dependency ownership")
    evidence = {"candidate_lock_sha256": LOCK_SHA256, "sources": {}}
    patch = Path(__file__).with_name("env-logger-jiff.patch").read_bytes()
    with tempfile.TemporaryDirectory(prefix="servo-jiff-review.", dir=ROOT / "target") as path:
        directory = Path(path)
        for key, (revision, upstream_path, notices) in SOURCES.items():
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
                evidence["sources"][prefix] = {
                    "url": f"https://static.crates.io/crates/{name}/{prefix}.crate",
                    "sha256": checksum,
                    "revision": revision,
                    "license": manifest["package"]["license"],
                    "notices": {
                        notice: sha256(source.extractfile(f"{prefix}/{notice}").read()).hexdigest()
                        for notice in notices
                    },
                }
                if key == LOGGER:
                    source.extractall(directory, filter="data")
        logger = directory / f"{'-'.join(LOGGER)}"
        manifests = [logger / name for name in ("Cargo.toml", "Cargo.toml.orig")]
        before = [tomllib.loads(file.read_text()) for file in manifests]
        for manifest in before:
            edge = manifest["dependencies"]["jiff"]
            if edge != {"version": "1.0.1", "features": ["std"], "optional": True, "default-features": False}:
                raise SystemExit("Unexpected logger features on the Jiff dependency")
            edge["version"] = f"={ALIGNED[1]}"
        subprocess.run(["patch", "--batch", "--fuzz=0", "-p1"], cwd=directory, input=patch,
                       stdout=subprocess.DEVNULL, check=True, timeout=10)
        if before != [tomllib.loads(file.read_text()) for file in manifests]:
            raise SystemExit("Unexpected changes to the logger manifests")
        formatter = (logger / "src/fmt/humantime.rs").read_bytes()
    evidence["formatter_sha256"] = sha256(formatter).hexdigest()
    evidence["patch_sha256"] = sha256(patch).hexdigest()
    return evidence


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archives", type=Path, required=True)
    parser.add_argument("--lock", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(verify(args.archives, args.lock), indent=2, sort_keys=True))
