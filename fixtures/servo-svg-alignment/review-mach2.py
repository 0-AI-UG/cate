"""Review and optionally exercise the isolated Servo Mach bindings alignment."""

import argparse
import difflib
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import platform
import subprocess
import tarfile
import tempfile
import tomllib

from review import MPL_SHA256, SERVO_REVISION, lock_edges, pinned_bytes


ROOT = Path(__file__).resolve().parents[2]
LOCK_SHA256 = "30ba6f0f7f47ae6df40a8f788856a029b05e8d073690527414ac7248879b1a77"
BASE = ("servo-base", "0.8.0")
PROFILE = ("servo-profile", "0.8.0")
OLD = ("mach2", "0.7.0")
NEW = ("mach2", "0.6.0")
MACH_LICENSE = "BSD-2-Clause OR MIT OR Apache-2.0"
SOURCES = {
    BASE: (SERVO_REVISION, "components/shared/base", "MPL-2.0"),
    PROFILE: (SERVO_REVISION, "components/profile", "MPL-2.0"),
    OLD: ("e0ad4201a4be71e481d27b7798242cd767097304", "", MACH_LICENSE),
    NEW: ("74fabb1965ef580abfcbf5aa75368c5930caebb8", "", MACH_LICENSE),
}
MACH_NOTICES = {
    "LICENSE-APACHE": "62c7a1e35f56406896d7aa7ca52d0cc0d272ac022b5d2796e7d6905db8a3636a",
    "LICENSE-BSD": "044983df14c97f2f9570766aaf977b3cdfc4a06cf1f36b776331c5ff89b4fb89",
    "LICENSE-MIT": "3f9f0f7e5a5911a8042e32c83ff5d061ce1ffd02e8a207ec2135a44ad73b4191",
}
DARWIN = 'cfg(any(target_os = "macos", target_os = "ios"))'
MACOS = 'cfg(target_os = "macos")'


def archive(archives, key, package):
    name, version = key
    prefix = f"{name}-{version}"
    checksum = package["checksum"]
    data = pinned_bytes(archives / f"{prefix}.crate", checksum)
    revision, upstream_path, license_expression = SOURCES[key]
    with tarfile.open(fileobj=BytesIO(data), mode="r:gz") as source:
        def member(path):
            return source.extractfile(f"{prefix}/{path}").read()

        vcs = json.loads(member(".cargo_vcs_info.json"))
        manifest = member("Cargo.toml").decode()
        metadata = tomllib.loads(manifest)["package"]
        if (vcs, metadata["name"], metadata["version"], metadata["license"]) != (
            {"git": {"sha1": revision}, "path_in_vcs": upstream_path}, name, version, license_expression
        ):
            raise SystemExit(f"Unexpected published archive identity for {prefix}")
        for notice, digest in MACH_NOTICES.items() if name == "mach2" else ():
            if sha256(member(notice)).hexdigest() != digest:
                raise SystemExit(f"License digest changed for {prefix}/{notice}")
    return data, manifest, {
        "url": f"https://static.crates.io/crates/{name}/{prefix}.crate",
        "sha256": checksum,
        "revision": revision,
        "upstream_path": upstream_path,
        "license": license_expression,
    }


def read_source(data, key, file):
    with tarfile.open(fileobj=BytesIO(data), mode="r:gz") as source:
        return source.extractfile(f"{'-'.join(key)}/{file}").read().decode()


def native_smoke(archives):
    if platform.system() != "Darwin":
        raise SystemExit("The Mach smoke requires a native macOS host")
    version = subprocess.check_output(["rustc", "--version"], text=True).strip()
    toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    if version.split()[:2] != ["rustc", toolchain]:
        raise SystemExit("The Mach smoke requires the workspace's pinned Rust toolchain")
    clock = read_source(archives[BASE][0], BASE, "cross_process_instant.rs")
    memory = read_source(archives[PROFILE][0], PROFILE, "system_reporter.rs")
    clock = clock.split(f"#[{DARWIN}]\nmod platform {{", 1)[1].split("\n}\n", 1)[0]
    memory = "fn task_basic_info()" + memory.split("\nfn task_basic_info()", 1)[1].split("\n}\n", 1)[0]
    source = f"mod platform {{{clock}\n}}\n{memory}\n}}\n" + """
fn main() {
    let before = platform::now();
    if std::env::args().nth(1).as_deref() == Some("--sample") {
        println!("{before}");
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--sample").output().unwrap();
    let after = platform::now();
    assert!(child.status.success());
    let sample: u64 = std::str::from_utf8(&child.stdout).unwrap().trim().parse().unwrap();
    assert!(before <= sample && sample <= after, "Mach clock differs across processes");
    let info = task_basic_info().expect("read the current Mach task");
    assert!(info.resident_size > 0 && info.virtual_size >= info.resident_size);
}
"""
    builds = []
    with tempfile.TemporaryDirectory(prefix="servo-mach2-smoke.", dir=ROOT / "target") as directory:
        scratch = Path(directory)
        (scratch / "smoke.rs").write_text(source)
        for key in (OLD, NEW):
            name = "-".join(key)
            with tarfile.open(fileobj=BytesIO(archives[key][0]), mode="r:gz") as crate:
                crate.extractall(scratch, filter="data")
            subprocess.run([
                "rustc", "--crate-name", "mach2", "--crate-type", "rlib", "--edition", "2024",
                f"{name}/src/lib.rs", "-o", "libmach2.rlib",
            ], cwd=scratch, check=True, timeout=20)
            subprocess.run([
                "rustc", "--edition", "2024", "smoke.rs", "--extern", "mach2=libmach2.rlib",
                "-o", "smoke",
            ], cwd=scratch, check=True, timeout=20)
            subprocess.run([scratch / "smoke"], cwd=scratch, check=True, timeout=10)
            builds.append({"mach2": key[1], "cross_process_clock": True, "task_memory": True})
    return {"host": f"{platform.machine()}-{platform.system()}", "rust": version, "builds": builds}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", type=Path, required=True)
    parser.add_argument("--archives", type=Path, required=True)
    parser.add_argument("--servo-license", type=Path, required=True)
    parser.add_argument("--patch", type=Path, required=True)
    parser.add_argument("--native", action="store_true", help="Compile and run the two pinned call sites on macOS")
    args = parser.parse_args()
    pinned_bytes(args.servo_license, MPL_SHA256)
    rows = tomllib.loads(pinned_bytes(args.lock, LOCK_SHA256).decode())["package"]
    packages = {(row["name"], row["version"]): row for row in rows}
    parents, _ = lock_edges(packages)
    if len(packages) != len(rows) or parents[OLD] != {BASE, PROFILE} or not parents[NEW]:
        raise SystemExit("The candidate Mach dependency ownership has changed")
    archives = {key: archive(args.archives, key, packages[key]) for key in SOURCES}
    patch = []
    for key, target in ((BASE, DARWIN), (PROFILE, MACOS)):
        before = archives[key][1]
        stanza = f"[target.'{target}'.dependencies.mach2]\nversion = \"0.7\"\n"
        if before.count(stanza) != 1:
            raise SystemExit(f"Published Mach dependency changed for {key}")
        after = before.replace(stanza, stanza.replace('"0.7"', '"=0.6.0"'))
        expected = tomllib.loads(before)
        expected["target"][target]["dependencies"]["mach2"]["version"] = "=0.6.0"
        if expected != tomllib.loads(after):
            raise SystemExit(f"Unexpected manifest edits for {key}")
        path = f"{'-'.join(key)}/Cargo.toml"
        patch.extend(difflib.unified_diff(
            before.splitlines(True), after.splitlines(True), f"a/{path}", f"b/{path}", n=1
        ))
    evidence = {
        "candidate_lock_sha256": LOCK_SHA256,
        "removed_lock_package_if_aligned": list(OLD),
        "sources": [item[2] for item in archives.values()],
        "mach2_license_sha256": MACH_NOTICES,
        "servo_mpl_sha256": MPL_SHA256,
    }
    if args.native:
        evidence["native_smoke"] = native_smoke(archives)
    args.patch.write_text("".join(patch))
    print(json.dumps(evidence, indent=2))


if __name__ == "__main__":
    main()
