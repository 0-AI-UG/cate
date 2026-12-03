import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
ARCHIVE_ROOT = "wr_glyph_rasterizer-0.70.1"
ARCHIVE_PIN = "ab2dca02e2202d7472f6aa3ea67ef55bacd1aabdb71e2b0cd642b053a99545a9"
ARCHIVE_URL = f"https://static.crates.io/crates/wr_glyph_rasterizer/{ARCHIVE_ROOT}.crate"
LOCK_PIN = "30b97008272fb444b1a266a0b97808fa9e2908e0179721862f7837c9a3be2c0d"
VCS_REVISION = "d399b904fdce7bab553fb6514204790155a7fb07"
TARGET = "aarch64-apple-darwin"

ALIGN = {
    "core-foundation": ("0.9.2", "0.10.1"),
    "core-graphics": ("0.23", "0.24.0"),
    "core-text": ("20.1", "21.0.0"),
}
VERSIONS = {
    "core-foundation": ["0.9.4", "0.10.1"],
    "core-graphics": ["0.23.2", "0.24.0"],
    "core-graphics-types": ["0.1.3", "0.2.0"],
    "core-text": ["20.1.0", "21.0.0"],
    "bitflags": ["1.3.2", "2.13.2"],
}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def pin(path, expected):
    if digest(path) != expected:
        raise SystemExit(f"SHA-256 mismatch for {path}")


def packages(lock):
    return tomllib.loads(lock.read_text())["package"]


def registry_pins(lock):
    return {
        (row["name"], row["version"], row["source"], row["checksum"])
        for row in packages(lock)
        if row.get("source", "").startswith("registry+")
    }


def align(manifest):
    contents = manifest.read_text()
    for name, (old, new) in ALIGN.items():
        original = f'.dependencies.{name}]\nversion = "{old}"'
        replacement = f'.dependencies.{name}]\nversion = "={new}"'
        if name == "core-text":
            replacement += '\nfeatures = ["link"]'
        if contents.count(original) != 1:
            raise SystemExit(f"Unexpected source manifest for {name}")
        contents = contents.replace(original, replacement)
    manifest.write_text(contents)


def run_cargo(cwd, env, *args):
    result = subprocess.run(
        ["cargo", "+1.100.0", *args],
        cwd=cwd,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )
    if result.returncode:
        raise SystemExit(result.stderr)
    return result.stdout.strip()


def probe(scratch, args, env, aligned):
    root = scratch / ("aligned" if aligned else "published")
    root.mkdir()
    with tarfile.open(args.archive, "r:gz") as crate:
        crate.extractall(root, filter="data")
    source = root / "source"
    (root / ARCHIVE_ROOT).rename(source)
    vcs = json.loads((source / ".cargo_vcs_info.json").read_text())
    if vcs["git"]["sha1"] != VCS_REVISION or vcs["path_in_vcs"] != "wr_glyph_rasterizer":
        raise SystemExit("Unexpected WebRender archive provenance")
    if aligned:
        align(source / "Cargo.toml")
    shutil.copyfile(HERE / "Cargo.toml", root / "Cargo.toml")
    shutil.copyfile(args.lock, root / "Cargo.lock")
    (root / "src").mkdir()
    shutil.copyfile(HERE / "main.rs", root / "src/main.rs")
    project_lock = root / "Cargo.lock"
    metadata = json.loads(run_cargo(
        root, env, "metadata", "--format-version", "1", "--filter-platform", TARGET,
    ))
    outside_pins = registry_pins(project_lock) - registry_pins(args.lock)
    if outside_pins:
        raise SystemExit(f"Unpinned source in focused graph: {sorted(outside_pins)}")
    nodes = {node["id"]: node["features"] for node in metadata["resolve"]["nodes"]}
    versions = {}
    features = {}
    for name, (old, new) in VERSIONS.items():
        versions[name] = expected = [new] if aligned else sorted([old, new])
        rows = [item for item in metadata["packages"] if item["name"] == name]
        actual = sorted(item["version"] for item in rows)
        if actual != expected:
            raise SystemExit(f"Unexpected versions for {name}: {actual}")
        if name == "core-text":
            features = {item["version"]: nodes[item["id"]] for item in rows}
    if ("link" in features["21.0.0"]) != aligned:
        raise SystemExit(f"Unexpected CoreText link features: {features}")
    rendered = run_cargo(root, env, "run", "--locked", "--jobs", "1")
    return {
        "lock_sha256": digest(project_lock),
        "manifest_sha256": digest(source / "Cargo.toml"),
        "versions": versions,
        "core_text_features": features,
        "glyph": rendered,
    }


def main():
    parser = argparse.ArgumentParser(description="Run the pinned Apple WebRender glyph alignment probe.")
    parser.add_argument("--lock", type=Path, required=True, help="Recorded Servo ICU 2.1 candidate lock")
    parser.add_argument("--archive", type=Path, required=True, help="Published wr_glyph_rasterizer archive")
    args = parser.parse_args()
    pin(args.lock, LOCK_PIN)
    pin(args.archive, ARCHIVE_PIN)
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise SystemExit("This probe executes native CoreText on Apple Silicon")

    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="servo-coretext-", dir=ROOT / "target") as directory:
        scratch = Path(directory)
        env = dict(os.environ)
        env.update({
            "CARGO_HOME": str(scratch / "cargo"),
            "CARGO_TARGET_DIR": str(scratch / "build"),
            "CARGO_PROFILE_DEV_DEBUG": "0",
            "CARGO_INCREMENTAL": "0",
        })
        published = probe(scratch, args, env, False)
        aligned = probe(scratch, args, env, True)
        if published["glyph"] != aligned["glyph"]:
            raise SystemExit("Native output differed between the published and aligned fixtures")
        manifest = {
            "target": TARGET,
            "cargo": run_cargo(ROOT, env, "--version"),
            "candidate_lock_sha256": LOCK_PIN,
            "archive": {"url": ARCHIVE_URL, "sha256": ARCHIVE_PIN, "revision": VCS_REVISION},
            "published": published,
            "aligned": aligned,
            "original_unfiltered_lock_owners": {
                f"{name} {old}": sorted(
                    f"{row['name']}@{row['version']}"
                    for row in packages(args.lock)
                    if f"{name} {old}" in row.get("dependencies", [])
                )
                for name, (old, _) in VERSIONS.items()
            },
        }
        print(json.dumps(manifest, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
