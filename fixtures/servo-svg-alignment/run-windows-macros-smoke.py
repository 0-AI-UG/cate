#!/usr/bin/env python3
"""Compare isolated Windows procedural macro expansion on the locked Syn versions."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tomllib


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
EVIDENCE = ROOT / "reports/servo-embedding-probe"
LOCK = EVIDENCE / "compatibility-synstructure-candidate.Cargo.lock"
MACROS = (
    ("windows-implement", "0.57.0"),
    ("windows-implement", "0.58.0"),
    ("windows-implement", "0.60.2"),
    ("windows-interface", "0.57.0"),
    ("windows-interface", "0.58.0"),
    ("windows-interface", "0.59.3"),
)


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def verify_inputs(archives):
    summary = json.loads((EVIDENCE / "compatibility-synstructure-summary.json").read_text())
    if digest(LOCK) != summary["lock_sha256"]:
        raise ValueError("Synstructure candidate lock differs from its audit")
    packages = tomllib.loads(LOCK.read_text())["package"]
    by_identity = {(p["name"], p["version"]): p for p in packages}
    paths = {}
    for name, version in MACROS:
        key = f"{name}-{version}"
        archive = archives / f"{key}.crate"
        record = by_identity[name, version]
        if (not archive.is_file() or archive.is_symlink() or "syn 2.0.119" not in record["dependencies"]
                or digest(archive) != record["checksum"]):
            raise ValueError(f"{key}: archive or baseline Syn edge differs from the audit")
        paths[key] = archive
    return paths


def prepare(out, archives, aligned):
    out.mkdir()
    dependencies = []
    for number, (name, version) in enumerate(MACROS, 1):
        key = f"{name}-{version}"
        with tarfile.open(archives[key]) as archive:
            if not all(member.name.startswith(f"{key}/") and (member.isfile() or member.isdir())
                       for member in archive.getmembers()):
                raise ValueError(f"{key}: unexpected archive member")
            archive.extractall(out, filter="data")
        dependencies.append(f'x{number} = {{ package = "{name}", path = "{key}" }}')
    if aligned:
        with (FIXTURE / "windows-macros-syn3.patch").open("rb") as patch:
            subprocess.run(["patch", "--batch", "--forward", "--fuzz=0", "-p1"], cwd=out, stdin=patch, check=True)
    shutil.copyfile(LOCK, out / "Cargo.lock")
    (out / "lib.rs").write_text("\n")
    (out / "Cargo.toml").write_text(
        f'[workspace]\nresolver = "3"\nexclude = {json.dumps(list(archives))}\n\n'
        '[package]\nname = "windows-macros-host-smoke"\nversion = "0.0.0"\nedition = "2021"\n\n'
        '[lib]\npath = "lib.rs"\n\n[dependencies]\n' + "\n".join(dependencies) + "\n"
    )


def expand(out, env, syn_version):
    subprocess.run(["cargo", "update", "--workspace", "--offline"], cwd=out, env=env, check=True)
    locked = tomllib.loads((out / "Cargo.lock").read_text())["package"]
    if {p["version"] for p in locked if p["name"] == "syn"} != {syn_version}:
        raise ValueError(f"expected only Syn {syn_version}")
    report = subprocess.check_output(
        ["cargo", "build", "--locked", "--offline", "--message-format=json"],
        cwd=out, env=env, text=True,
    )
    externs = {}
    for line in report.splitlines():
        row = json.loads(line)
        if row["reason"] == "compiler-artifact" and row["target"]["kind"] == ["proc-macro"]:
            key = Path(row["manifest_path"]).parent.name
            binary, = [path for path in row["filenames"] if Path(path).suffix in (".dylib", ".so", ".dll")]
            externs[key] = binary
    expected = [f"{name}-{version}" for name, version in MACROS]
    if set(externs) != set(expected):
        raise ValueError("Cargo must emit exactly the six Windows procedural macros")
    command = ["rustc", "--edition", "2021", "--crate-type", "lib", "--crate-name", "windows_macros_smoke",
               "-Zunpretty=expanded", "--error-format=json"]
    for number, key in enumerate(expected, 1):
        command.extend(("--extern", f"x{number}={externs[key]}"))
    result = subprocess.run(
        [*command, str(FIXTURE / "windows-macros-smoke.rs")], cwd=out, capture_output=True,
        env={**env, "RUSTC_BOOTSTRAP": "windows_macros_smoke"},
    )
    (out / "expanded.rs").write_bytes(result.stdout)
    (out / "expansion-diagnostics.jsonl").write_bytes(result.stderr)
    expected_messages = {
        "cannot find `windows_core` in the list of imported crates",
        "cannot find module or crate `windows_core` in this scope",
    }
    diagnostics = [json.loads(line) for line in result.stderr.splitlines()]
    errors = [item for item in diagnostics if item["level"] == "error"
              and not (not item["spans"] and item["message"].startswith("aborting due to "))]
    if result.returncode != 1 or not errors or any(
        (item["code"] or {}).get("code") != "E0433" or item["message"] not in expected_messages
        for item in errors
    ):
        raise ValueError(f"{out.name}: expected only missing native Windows runtime diagnostics")
    for symbol in (b"pub struct IValue_Vtbl", b"pub struct IExtra_Vtbl", b"pub struct Holder_Impl"):
        if result.stdout.count(symbol) != 3:
            raise ValueError(f"{out.name}: incomplete expansions for {symbol.decode()}")
    return result.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="empty private directory under target/")
    parser.add_argument("--archives", type=Path, required=True)
    parser.add_argument("--cargo-home", type=Path, required=True, help="private populated Cargo cache")
    args = parser.parse_args()
    out = args.out.resolve(strict=True)
    home = args.cargo_home.resolve(strict=True)
    target = (ROOT / "target").resolve()
    if target not in out.parents or target not in home.parents:
        parser.error("--out and --cargo-home must be private directories under target/")
    if not out.is_dir() or any(out.iterdir()):
        parser.error("--out must be an empty directory")
    toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    rustc_version = subprocess.check_output(["rustc", "--version"], text=True).split()[1]
    if rustc_version != toolchain:
        parser.error(f"use the pinned rustc {toolchain}")
    archives = verify_inputs(args.archives)
    env = {**os.environ, "CARGO_HOME": str(home), "CARGO_TARGET_DIR": str(out / "build"),
           "CARGO_NET_OFFLINE": "true", "CARGO_BUILD_JOBS": "1", "CARGO_PROFILE_DEV_DEBUG": "0"}
    control, aligned = out / "control", out / "aligned"
    prepare(control, archives, False)
    prepare(aligned, archives, True)
    if expand(control, env, "2.0.119") != expand(aligned, env, "3.0.10"):
        raise ValueError("generated Windows interface, vtable or implementation tokens changed")
    print("All six Windows procedural macros compiled and generated identical tokens.")


if __name__ == "__main__":
    main()
