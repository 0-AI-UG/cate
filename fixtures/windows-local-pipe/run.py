"""Run the private named-pipe probe in an isolated Cargo workspace."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tarfile
import tempfile
import tomllib
from urllib.request import urlopen


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
TARGET = "x86_64-pc-windows-msvc"
FIXTURE_TARGET = "owner_private_pipe_fixture"
TOKIO_VERSION = "1.54.1"
TOKIO = f"tokio-{TOKIO_VERSION}"
ARCHIVE_URL = f"https://static.crates.io/crates/tokio/{TOKIO}.crate"
ARCHIVE_SHA256 = "b52fd3255258d26fac7264ab5a76b53c13367136dc011d3d6ad4f8ed070396a3"
ARCHIVE_LIMIT = 2 * 1024 * 1024
REVIEWED_FILES = {
    "Cargo.toml",
    "Cargo.toml.orig",
    "src/net/windows/named_pipe.rs",
    "src/net/windows/named_pipe/owner_private.rs",
}
NATIVE_CASES = (
    "tests::endpoints_require_a_valid_local_pipe_address",
    "tests::pipe_accepts_again_after_client_closes_before_accept",
    "tests::pipe_excludes_other_processes_and_releases_after_owner_exit",
    "tests::pipe_retains_name_and_accepts_successive_connections",
    "tests::pipe_with_the_default_broader_acl_is_rejected",
)
OWNER_CASE = "test tests::pipe_owner_child ... ignored, spawned as the actual named-pipe endpoint owner"
NATIVE_SUITE_LINES = len(NATIVE_CASES) + 3
MACHINE_AMD64 = 0x8664
MACHINE_UNKNOWN = 0
MAX_TEST_EXECUTABLE_BYTES = 64 * 1024 * 1024


def unpack(scratch, archive):
    if hashlib.sha256(archive).hexdigest() != ARCHIVE_SHA256:
        raise SystemExit("Tokio archive checksum does not match the reviewed source")
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as package:
        package.extractall(scratch, filter="data")
    return scratch / TOKIO


def apply_patch(source):
    patch = (FIXTURE / "tokio.patch").read_text(encoding="utf-8").encode("utf-8")
    subprocess.run(
        ["git", "-c", "core.autocrlf=false", "apply", "--no-index", "-"],
        cwd=source,
        input=patch,
        check=True,
    )
    return hashlib.sha256(patch).hexdigest()


def prepare(scratch, archive):
    review = source_review(scratch, archive)
    print(json.dumps(review, indent=2, sort_keys=True), flush=True)
    fixture = scratch / "fixture"
    shutil.copytree(FIXTURE / "src", fixture / "src")
    for name in ["Cargo.toml", "Cargo.lock"]:
        shutil.copyfile(FIXTURE / f"{name}.in", fixture / name)
    return fixture, review


def file_digests(root):
    return {
        path.relative_to(root).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in root.rglob("*")
        if path.is_file()
    }


def locked_registry_packages(lockfile):
    lock = tomllib.loads(lockfile.read_text(encoding="utf-8"))
    return {
        (package["name"], package["version"], package["source"], package["checksum"])
        for package in lock["package"]
        if package.get("source", "").startswith("registry+")
    }


def source_review(scratch, archive):
    source = unpack(scratch, archive)
    before = file_digests(source)
    patch_sha256 = apply_patch(source)
    after = file_digests(source)
    changed = {
        path: {"before": before.get(path), "after": after.get(path)}
        for path in sorted(before.keys() | after.keys())
        if before.get(path) != after.get(path)
    }
    if changed.keys() != REVIEWED_FILES:
        raise SystemExit(
            "Tokio patch changes files outside the reviewed set or omits a reviewed file"
        )
    license_text = (source / "LICENSE").read_text(encoding="utf-8")
    if license_text != (FIXTURE / "TOKIO-LICENSE").read_text(encoding="utf-8"):
        raise SystemExit("Retained Tokio license does not match the reviewed archive")
    workspace = locked_registry_packages(ROOT / "Cargo.lock")
    if not any(
        name == "tokio" and version == TOKIO_VERSION and checksum == ARCHIVE_SHA256
        for name, version, _, checksum in workspace
    ):
        raise SystemExit("Tokio archive is outside the workspace lock")
    packages = locked_registry_packages(FIXTURE / "Cargo.lock.in")
    if missing := packages - workspace:
        names = ", ".join(f"{name}@{version}" for name, version, _, _ in sorted(missing))
        raise SystemExit(f"Fixture registry packages differ from the workspace lock: {names}")
    vcs_info = json.loads((source / ".cargo_vcs_info.json").read_text(encoding="utf-8"))
    return {
        "archive_url": ARCHIVE_URL,
        "archive_sha256": ARCHIVE_SHA256,
        "upstream_revision": vcs_info["git"]["sha1"],
        "patch_sha256": patch_sha256,
        "license_sha256": before["LICENSE"],
        "changed_files": changed,
        "registry_packages_matching_workspace": len(packages),
    }


def pinned_rust_release():
    toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))
    return toolchain["toolchain"]["channel"]


def windows_machine():
    from ctypes import POINTER, WinDLL, WinError, byref
    from ctypes.wintypes import BOOL, HANDLE, USHORT

    kernel32 = WinDLL("kernel32", use_last_error=True)
    current_process = kernel32.GetCurrentProcess
    current_process.argtypes = []
    current_process.restype = HANDLE
    query = kernel32.IsWow64Process2
    query.argtypes = [HANDLE, POINTER(USHORT), POINTER(USHORT)]
    query.restype = BOOL
    process, native = USHORT(), USHORT()
    if not query(current_process(), byref(process), byref(native)):
        raise WinError()
    return process.value, native.value


def verify_native_host():
    if os.name != "nt" or windows_machine() != (MACHINE_UNKNOWN, MACHINE_AMD64):
        raise SystemExit("This probe requires a native x86_64 Windows runner")
    version = subprocess.check_output(["rustc", "-vV"], cwd=ROOT, text=True).splitlines()
    release = pinned_rust_release()
    if f"host: {TARGET}" not in version or f"release: {release}" not in version:
        raise SystemExit("This probe requires the repository's pinned x86_64 Windows toolchain")
    return release


def evidence_inputs():
    support = ROOT / "crates/cate-test-support"
    root_files = (".cargo/config.toml", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml")
    fixture_files = ("run.py", "tokio.patch", "TOKIO-LICENSE", "Cargo.toml.in", "Cargo.lock.in")
    paths = [ROOT / name for name in root_files]
    paths.extend(support.rglob("*.rs"))
    paths.append(support / "Cargo.toml")
    paths.extend(FIXTURE / name for name in fixture_files)
    paths.extend((FIXTURE / "src").rglob("*.rs"))
    # Match source content across Git checkouts that use different line endings.
    return {
        path.relative_to(ROOT).as_posix(): hashlib.sha256(
            path.read_text(encoding="utf-8").encode("utf-8")
        ).hexdigest()
        for path in paths
    }


def verify_native_suite(lines):
    if not isinstance(lines, list) or len(lines) != NATIVE_SUITE_LINES or not all(
        isinstance(line, str) for line in lines
    ):
        raise SystemExit("Native pipe output must contain one complete libtest suite")
    if lines[0] != f"running {len(NATIVE_CASES) + 1} tests":
        raise SystemExit("Native pipe output has an unexpected libtest suite header")
    expected = {f"test {name} ... ok" for name in NATIVE_CASES} | {OWNER_CASE}
    if set(lines[1:-1]) != expected:
        raise SystemExit("Native pipe cases did not each pass once with the owner fixture ignored")
    summary = f"test result: ok. {len(NATIVE_CASES)} passed; 0 failed; 1 ignored; 0 measured; 0 filtered out"
    if not re.fullmatch(re.escape(summary) + r"; finished in [0-9]+(?:\.[0-9]+)?s", lines[-1]):
        raise SystemExit("Native pipe output has an unexpected libtest suite summary")


def native_evidence(release, inputs, review, executable, test_output):
    verify_native_suite(test_output)
    return {
        "schema": 3,
        "target": TARGET,
        "native_machine": MACHINE_AMD64,
        "rustc_release": release,
        "inputs": inputs,
        "tokio_source_review": review,
        "test_executable": executable,
        "passed_cases": list(NATIVE_CASES),
        "native_test_output": test_output,
    }


def resolve_test_artifact(output, fixture, build):
    candidates = []
    for line in output.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError as error:
            raise SystemExit("Cargo returned malformed test artifact metadata") from error
        if not isinstance(message, dict) or message.get("reason") != "compiler-artifact":
            continue
        target = message.get("target", {})
        profile = message.get("profile", {})
        if (isinstance(target, dict) and isinstance(profile, dict)
                and target.get("name") == FIXTURE_TARGET and target.get("kind") == ["lib"]
                and target.get("src_path") and Path(target["src_path"]) == fixture / "src/lib.rs"
                and message.get("manifest_path") and Path(message["manifest_path"]) == fixture / "Cargo.toml"
                and profile.get("test") is True):
            candidates.append(message.get("executable"))
    if len(candidates) != 1 or not isinstance(candidates[0], str):
        raise SystemExit("Cargo did not resolve exactly one fixture test executable")
    path = Path(candidates[0])
    # Where inside the profile folder Cargo puts test executables depends on its version.
    expected = build / TARGET / "debug"
    if (expected not in path.parents or ".." in path.parts or path.suffix.lower() != ".exe" or not path.is_file()
            or path.resolve() != path):
        raise SystemExit("Fixture test executable is outside its isolated Cargo target directory")
    return path


def executable_identity(path):
    if path.is_symlink() or not path.is_file():
        raise SystemExit("Fixture test executable must be a regular file")
    with path.open("rb") as source:
        size = os.fstat(source.fileno()).st_size
        dos = source.read(64)
        if len(dos) != 64 or dos[:2] != b"MZ" or size > MAX_TEST_EXECUTABLE_BYTES:
            raise SystemExit("Fixture test executable has an invalid DOS header or file size")
        offset = struct.unpack_from("<I", dos, 60)[0]
        if not 64 <= offset <= size - 26:
            raise SystemExit("Fixture test executable has an invalid PE header offset")
        source.seek(offset)
        header = source.read(26)
        if len(header) != 26 or header[:4] != b"PE\0\0":
            raise SystemExit("Fixture test executable has an invalid PE signature")
        machine, sections = struct.unpack_from("<HH", header, 4)
        optional_size, flags, magic = struct.unpack_from("<HHH", header, 20)
        if (machine != MACHINE_AMD64 or magic != 0x20B or not flags & 0x0002 or flags & 0x2000
                or sections == 0 or optional_size < 112 or offset + 24 + optional_size + sections * 40 > size):
            raise SystemExit("Fixture test executable is not an AMD64 PE32+ executable")
        source.seek(0)
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    return {"machine": machine, "format": "PE32+", "bytes": size, "sha256": digest}


def build_native_executable(fixture, scratch, environment):
    command = [
        "cargo", "test", "--lib", "--no-run", "--locked", "--target", TARGET,
        "--color", "never", "--message-format=json-render-diagnostics",
    ]
    completed = subprocess.run(
        command, cwd=fixture, env=environment, stdout=subprocess.PIPE,
        encoding="utf-8", errors="replace", check=True,
    )
    return resolve_test_artifact(completed.stdout, fixture, scratch / "build")


def run_native_cases(executable, fixture, environment):
    command = [
        executable, "--format", "pretty", "--color", "never",
    ]
    test_output = []
    with subprocess.Popen(
        command,
        executable=executable,
        cwd=fixture,
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        encoding="utf-8",
        errors="replace",
    ) as process:
        for line in process.stdout:
            print(line, end="", flush=True)
            if line.startswith(("running ", "test ")) and len(test_output) <= NATIVE_SUITE_LINES:
                # One excess line is enough to reject an unexpected second suite.
                test_output.append(line.rstrip("\r\n"))
        if status := process.wait():
            raise subprocess.CalledProcessError(status, command)

    verify_native_suite(test_output)
    print(f"Verified {len(NATIVE_CASES)} required native pipe cases.")
    return test_output


def run_native_fixture(fixture, scratch):
    environment = {
        **os.environ,
        "CARGO_HOME": str(scratch / "cargo"),
        "CARGO_TARGET_DIR": str(scratch / "build"),
        "CARGO_BUILD_JOBS": "1",
        "TEMP": str(scratch),
        "TMP": str(scratch),
    }
    executable = build_native_executable(fixture, scratch, environment)
    identity = executable_identity(executable)
    test_output = run_native_cases(executable, fixture, environment)
    if executable_identity(executable) != identity:
        raise SystemExit("Fixture test executable changed during the native run")
    return executable, identity, test_output


def verify_retained_report(report, review):
    observed = json.loads(report.read_text(encoding="utf-8"))
    test_output = observed.get("native_test_output") if isinstance(observed, dict) else None
    identity = executable_identity(report.with_suffix(".exe"))
    expected = native_evidence(pinned_rust_release(), evidence_inputs(), review, identity, test_output)
    if observed != expected:
        raise SystemExit("Native pipe report differs from this checkout, executable or required native cases")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--source-review",
        action="store_true",
        help="verify the archive, patch scope, license, and dependency pins",
    )
    mode.add_argument("--verify-report", type=Path, help="compare a retained report to this checkout")
    parser.add_argument("--archive", type=Path, help="use an existing pinned Tokio archive")
    parser.add_argument("--report", type=Path, help="write evidence and retain the test executable next to it")
    args = parser.parse_args()
    if args.report and (args.source_review or args.verify_report):
        parser.error("--report requires a native run")
    if args.verify_report and not args.archive:
        parser.error("--verify-report requires --archive for offline source comparison")
    if not (args.source_review or args.verify_report):
        release = verify_native_host()
        if args.report:
            retained = args.report.with_suffix(".exe")
            if args.report.suffix.lower() == ".exe" or any(
                path.exists() or path.is_symlink() for path in (args.report, retained)
            ):
                parser.error("--report requires a new report and sibling .exe")
            inputs = evidence_inputs()
    if args.archive:
        with args.archive.open("rb") as source:
            archive = source.read(ARCHIVE_LIMIT + 1)
    else:
        with urlopen(ARCHIVE_URL, timeout=30) as response:
            archive = response.read(ARCHIVE_LIMIT + 1)
    if len(archive) > ARCHIVE_LIMIT:
        raise SystemExit("Tokio archive exceeds the fixture size limit")

    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="windows-local-pipe-", dir=target) as directory:
        scratch = Path(directory)
        if args.source_review:
            print(json.dumps(source_review(scratch, archive), indent=2, sort_keys=True))
            return
        if args.verify_report:
            review = source_review(scratch, archive)
            verify_retained_report(args.verify_report, review)
            print("Native pipe report matches this checkout, executable and the required native cases.")
            return
        fixture, review = prepare(scratch, archive)
        executable, identity, test_output = run_native_fixture(fixture, scratch)
        if args.report:
            if inputs != evidence_inputs():
                raise SystemExit("Native probe inputs changed during the run")
            with executable.open("rb") as source, retained.open("xb") as destination:
                shutil.copyfileobj(source, destination)
            if executable_identity(retained) != identity:
                raise SystemExit("Retained executable differs from the native test executable")
            evidence = native_evidence(release, inputs, review, identity, test_output)
            with args.report.open("x", encoding="utf-8", newline="\n") as report:
                json.dump(evidence, report, indent=2, sort_keys=True)
                report.write("\n")


if __name__ == "__main__":
    main()
