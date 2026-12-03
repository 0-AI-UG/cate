"""Verify WebDriver's Cookie and Thiserror edits against the Servo lock."""

import argparse
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import tomllib

from review import MPL_SHA256, SERVO_REVISION, lock_edges, pinned_bytes


ROOT = Path(__file__).resolve().parents[2]
LOCK_SHA256 = "30ba6f0f7f47ae6df40a8f788856a029b05e8d073690527414ac7248879b1a77"
DRIVER = ("webdriver", "0.54.0")
COOKIE = ("cookie", "0.16.2")
ERROR = ("thiserror", "1.0.69")
ERROR_IMPL = ("thiserror-impl", "1.0.69")
SOURCES = {
    DRIVER: ("4e8bec39e43b270342d640476bfef0a6b1b02ef9", "testing/webdriver"),
    COOKIE: ("d5ce0569d41d69f300d6c06955613983236391bb", ""),
    ("cookie", "0.18.2"): ("1ec8fded5654679482a91c784e7ff2874b0fdeff", ""),
    ERROR: ("41938bd3a03a70d34ed8e53d99c89c770c7c9c41", ""),
    ("thiserror", "2.0.21"): ("b1827ee06f81a7d7f954e676771e19a97f9f8e3b", ""),
    ERROR_IMPL: ("41938bd3a03a70d34ed8e53d99c89c770c7c9c41", "impl"),
    ("thiserror-impl", "2.0.21"): ("b1827ee06f81a7d7f954e676771e19a97f9f8e3b", "impl"),
}
COOKIE_REF = re.compile(rb"\bcookie\s*::|(?:\buse|\bextern\s+crate)\s+cookie\b")


def verify(archives, lock, mpl_license):
    pinned_bytes(mpl_license, MPL_SHA256)
    rows = tomllib.loads(pinned_bytes(lock, LOCK_SHA256).decode())["package"]
    packages = {(row["name"], row["version"]): row for row in rows}
    parents, _ = lock_edges(packages)
    if (len(packages) != len(rows) or parents[COOKIE] != {DRIVER}
        or parents[ERROR] != {DRIVER} or parents[ERROR_IMPL] != {ERROR}):
        raise SystemExit("Unexpected Cookie or Thiserror dependency ownership")
    patch = Path(__file__).with_name("webdriver-dependencies.patch").read_bytes()
    evidence = {"candidate_lock_sha256": LOCK_SHA256, "sources": {}}
    with tempfile.TemporaryDirectory(prefix="servo-webdriver-review.", dir=ROOT / "target") as path:
        directory = Path(path)
        for key, (revision, upstream_path) in SOURCES.items():
            name, version = key
            prefix = f"{name}-{version}"
            checksum = packages[key]["checksum"]
            data = pinned_bytes(archives / f"{prefix}.crate", checksum)
            with tarfile.open(fileobj=BytesIO(data), mode="r:gz") as source:
                def member(file):
                    return source.extractfile(f"{prefix}/{file}").read()

                manifest = tomllib.loads(member("Cargo.toml").decode())["package"]
                license_name = "MPL-2.0" if key == DRIVER else "MIT OR Apache-2.0"
                if (json.loads(member(".cargo_vcs_info.json")), manifest["name"],
                    manifest["version"], manifest["license"]) != (
                        {"git": {"sha1": revision}, "path_in_vcs": upstream_path},
                        name, version, license_name,
                    ):
                    raise SystemExit(f"Unexpected registry identity for {prefix}")
                if key == DRIVER:
                    source.extractall(directory, filter="data")
                    notices = {
                        "MPL-2.0": {
                            "legal_text_url": "https://www.mozilla.org/en-US/MPL/2.0/",
                            "pinned_copy_url": f"https://raw.githubusercontent.com/servo/servo/{SERVO_REVISION}/LICENSE",
                            "pinned_copy_sha256": MPL_SHA256,
                            "archive_notice": "src/lib.rs",
                        }
                    }
                    if b"terms of the Mozilla Public" not in member("src/lib.rs"):
                        raise SystemExit("Missing WebDriver source notice")
                else:
                    notices = {file: sha256(member(file)).hexdigest()
                               for file in ("LICENSE-APACHE", "LICENSE-MIT")}
                evidence["sources"][prefix] = {
                    "url": f"https://static.crates.io/crates/{name}/{prefix}.crate",
                    "sha256": checksum, "revision": revision, "notices": notices,
                }
        driver = directory / f"{'-'.join(DRIVER)}"
        refs = [str(file.relative_to(driver)) for file in sorted((driver / "src").rglob("*.rs"))
                for _ in COOKIE_REF.finditer(file.read_bytes())]
        if refs != ["src/lib.rs"]:
            raise SystemExit("Unexpected Cookie crate references in WebDriver")
        manifests = [driver / name for name in ("Cargo.toml", "Cargo.toml.orig")]
        expected = [tomllib.loads(file.read_text()) for file in manifests]
        for manifest in expected:
            dependencies = manifest["dependencies"]
            if dependencies.pop("cookie") != {"version": "0.16", "default-features": False}:
                raise SystemExit("Unexpected WebDriver Cookie dependency")
            if dependencies["thiserror"] not in ("1", {"version": "1"}):
                raise SystemExit("Unexpected WebDriver Thiserror dependency")
            dependencies["thiserror"] = "=2.0.21" if dependencies["thiserror"] == "1" else {"version": "=2.0.21"}
        lib = driver / "src/lib.rs"
        before_lib = lib.read_bytes()
        if before_lib.count(b"extern crate cookie;\n") != 1:
            raise SystemExit("Unexpected WebDriver Cookie declaration")
        subprocess.run(["patch", "--batch", "--fuzz=0", "-p1"], cwd=directory, input=patch,
                       stdout=subprocess.DEVNULL, check=True, timeout=10)
        if (expected != [tomllib.loads(file.read_text()) for file in manifests]
            or lib.read_bytes() != before_lib.replace(b"extern crate cookie;\n", b"")):
            raise SystemExit("Unexpected changes to WebDriver")
    evidence["patch_sha256"] = sha256(patch).hexdigest()
    return evidence


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archives", type=Path, required=True)
    parser.add_argument("--lock", type=Path, required=True)
    parser.add_argument("--mpl-license", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(verify(args.archives, args.lock, args.mpl_license), indent=2, sort_keys=True))
