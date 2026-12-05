#!/usr/bin/env python3
"""Verify the signed macOS development watcher defers a restart for an editor draft."""

import fcntl
import hashlib
import json
import mmap
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parent.parent
ORIGINAL = "CATEWATCHORIGINAL\n"
EDITED = "CATEWATCHDRAFT\n"
WAITING = "Development desktop restart is waiting for pending changes or an unsaved draft"


def execute(args, cwd, output=None, deadline=40, env=None):
    return subprocess.run(args, cwd=cwd, stdout=output, stderr=output, check=True,
                          timeout=deadline, env=env)


def wait_for(process, description, read, deadline):
    end = time.monotonic() + deadline
    while time.monotonic() < end:
        if process.poll() is not None:
            raise RuntimeError(f"development run exited while waiting for {description}")
        value = read()
        if value:
            return value
        time.sleep(0.1)
    raise RuntimeError(f"timed out waiting for {description}")


def ready_records(stdout):
    # publish_ready flushes one complete record at a time.
    return [json.loads(line) for line in stdout.read_bytes().splitlines(keepends=True)
            if line.endswith(b"\n")]


def console_lock():
    directory = Path(subprocess.check_output(
        ["/usr/bin/getconf", "DARWIN_USER_TEMP_DIR"], text=True, timeout=3).strip()
    ).resolve(strict=True) / "cate-native-tests"
    directory.mkdir(mode=0o700, exist_ok=True)
    metadata = directory.lstat()
    if (not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.geteuid()
            or stat.S_IMODE(metadata.st_mode) != 0o700):
        raise RuntimeError("native console lock directory is not owner-private")
    path = directory / "console.lock"
    flags = os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK
    try:
        fd = os.open(path, flags | os.O_CREAT | os.O_EXCL, 0o600)
    except FileExistsError:
        fd = os.open(path, flags)
    with os.fdopen(fd, "rb") as lock:
        metadata = os.fstat(fd)
        if (not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.geteuid()
                or stat.S_IMODE(metadata.st_mode) != 0o600 or metadata.st_nlink != 1):
            raise RuntimeError("native console lock is not owner-private")
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return os.dup(fd)


def compile_probe(scratch, report):
    native = ROOT / "crates/cate-desktop/tests/e2e/native"
    helper = scratch / "watch-draft"
    with (report / "swift-build.log").open("wb") as build:
        execute(["/usr/bin/xcrun", "--sdk", "macosx", "swiftc", "-j", "1", "-parse-as-library",
                 "-warnings-as-errors", "-D", "CATE_WATCH_DRAFT", "-module-cache-path",
                 scratch / "modules", native / "macos_window_probe.swift",
                 *sorted(native.glob("macos_probe_*.swift")), native / "macos_watch_draft.swift",
                 "-o", helper], ROOT, build, 90)
    return helper


def build_xtask(checkout, report, env):
    for name in [".cargo", "assets", "config", "crates", "docs", "fixtures", "native", "third_party",
                 "xtask", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "CHANGELOG.md"]:
        execute(["/bin/cp", "-cR", ROOT / name, checkout / name], ROOT)
    # Cargo can reuse a fresh executable from a shared target directory after
    # relocation. Force the cloned xtask to embed its own manifest directory.
    with (checkout / "xtask/src/main.rs").open("a", encoding="utf-8") as source:
        source.write(f"\n// Watch draft fixture {checkout.name}.\n")
    with (report / "cargo-build.log").open("wb") as build:
        result = subprocess.run([env.get("CARGO", "cargo"), "build", "--locked", "-p", "xtask", "--bin", "xtask",
                                 "--message-format=json-render-diagnostics"], cwd=checkout, env=env,
                                stdout=subprocess.PIPE, stderr=build, check=True, timeout=240)
    artifacts = [record["executable"] for line in result.stdout.splitlines()
                 if (record := json.loads(line)).get("reason") == "compiler-artifact"
                 and record.get("executable") and record["target"]["name"] == "xtask"]
    if len(artifacts) != 1 or not Path(artifacts[0]).is_absolute():
        raise RuntimeError("expected one native xtask executable from Cargo")
    executable = Path(shutil.copy2(artifacts[0], checkout / "watch-draft-xtask"))
    with executable.open("rb") as binary, mmap.mmap(binary.fileno(), 0, access=mmap.ACCESS_READ) as contents:
        if contents.find(os.fsencode(checkout / "xtask")) < 0:
            raise RuntimeError("the compiled xtask did not embed the private checkout")
    return executable


def verify_signed(executable, checkout, details):
    bundle = Path(executable).parents[2]
    execute(["/usr/bin/codesign", "--verify", "--strict", bundle], checkout, details)


def run_probe(driver, checkout, xtask, report, env):
    stdout = report / "dev.jsonl"
    stderr = report / "dev.stderr.log"
    first = None
    with stdout.open("wb") as ready, stderr.open("wb") as log, \
            (report / "probe.log").open("wb") as evidence:
        execute([driver, "preflight"], checkout, evidence)
        supervisor = subprocess.Popen([xtask, "dev", "--native", "--fresh", "--watch"],
                                      cwd=checkout, env=env, stdout=ready, stderr=log,
                                      start_new_session=True)
        try:
            first = wait_for(supervisor, "the initial signed desktop", lambda: ready_records(stdout), 240)[0]
            pid = str(first["desktop"]["pid"])
            run = checkout / "target/dev" / first["id"]
            if first["paths"] != {"workspace": str(run / "project"), "data_root": str(run)}:
                raise RuntimeError("the development run did not start in its private checkout")
            if not first["desktop"]["ready"]:
                raise RuntimeError("the initial desktop did not report readiness")
            verify_signed(first["desktop"]["executable"], checkout, evidence)
            file = Path(first["paths"]["workspace"]) / "watch-draft.txt"
            file.write_text(ORIGINAL, encoding="utf-8")
            execute([driver, "edit", pid, report], checkout, evidence)

            # The real watcher compiles this private source change. No fixture
            # overrides the build result or the desktop control pipe.
            source = checkout / "crates/cate-desktop/src/native_ui/dev_process.rs"
            original = source.read_bytes()
            needle = b'"cate-dev-control"'
            if original.count(needle) != 1:
                raise RuntimeError("the native dev control thread marker changed")
            source.write_bytes(original.replace(needle, b'"cate-dev-control-draft-probe"'))
            wait_for(supervisor, "the signed replacement to receive a draft refusal",
                     lambda: WAITING in stderr.read_text(encoding="utf-8"), 180)
            candidate = Path(first["paths"]["data_root"]) / "desktop-alternate/Cate Dev.app/Contents/MacOS/cate-desktop"
            verify_signed(candidate, checkout, evidence)
            initial_digest = file_digest(Path(first["desktop"]["executable"]))
            candidate_digest = file_digest(candidate)
            if initial_digest == candidate_digest:
                raise RuntimeError("the signed candidate unexpectedly matched the first executable")
            execute([driver, "blocked", pid, report], checkout, evidence)
            if ready_records(stdout) != [first] or file.read_text(encoding="utf-8") != ORIGINAL:
                raise RuntimeError("the watcher replaced the desktop or published unsaved bytes")

            execute([driver, "save", pid, report], checkout, evidence)
            records = wait_for(supervisor, "replacement after an explicit Save",
                               lambda: ready_records(stdout)[1:], 40)
            second = records[0]
            if (len(records) != 1 or second["desktop"]["pid"] == first["desktop"]["pid"]
                    or not second["desktop"]["ready"] or second["desktop"]["executable"] != str(candidate)
                    or any(second[key] != first[key] for key in ["id", "engine_pid", "paths", "ready"])
                    or file.read_text(encoding="utf-8") != EDITED):
                raise RuntimeError("the restarted desktop did not retain the saved file or live engine")
            verify_signed(second["desktop"]["executable"], checkout, evidence)
        finally:
            if supervisor.poll() is None:
                try:
                    if first is None:
                        os.killpg(supervisor.pid, signal.SIGTERM)
                    else:
                        execute([xtask, "stop-dev", "--run", first["id"]], checkout, evidence)
                    stopped = supervisor.wait(timeout=15) == 0
                    if stopped and first is not None:
                        for name in ["desktop.stderr.log", "engine.stderr.log"]:
                            shutil.copy2(Path(first["paths"]["data_root"]) / name, report / name)
                        execute([xtask, "clean", "--run", first["id"]], checkout, evidence)
                finally:
                    if supervisor.poll() is None:
                        os.killpg(supervisor.pid, signal.SIGTERM)
                        supervisor.wait(timeout=20)
        if supervisor.returncode != 0 or Path(first["paths"]["data_root"]).exists():
            raise RuntimeError("development run did not stop and clean successfully")
    return {"draftRetainedWhileCandidateReady": True, "savedFileSurvivedRestart": True,
            "previousDesktopPid": int(pid), "replacementDesktopPid": second["desktop"]["pid"],
            "enginePid": first["engine_pid"], "epoch": first["ready"]["epoch"], "runCleaned": True}


def file_digest(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main():
    if sys.platform != "darwin" or not os.environ.get("CARGO_HOME"):
        raise SystemExit("run on macOS with CARGO_HOME set to the isolated prepared Cargo cache")
    reports = ROOT / "reports"
    reports.mkdir(mode=0o700, exist_ok=True)
    report = Path(tempfile.mkdtemp(prefix="native-watch-draft-", dir=reports))
    print(f"Native watch evidence in {report}", flush=True)
    # Keep the clone root short enough for the actual engine's Unix socket.
    with tempfile.TemporaryDirectory(prefix="cw", dir="/private/tmp") as directory:
        checkout = Path(directory)
        env = dict(os.environ)
        env.pop("CATE_BUILD_ID", None)
        env.setdefault("CARGO_BUILD_JOBS", "2")
        env.setdefault("CARGO_TARGET_DIR", str(checkout / "build"))
        env.setdefault("CARGO_INCREMENTAL", "0")
        env.setdefault("CARGO_NET_OFFLINE", "true")
        env.setdefault("CARGO_PROFILE_DEV_DEBUG", "0")
        driver = compile_probe(checkout, report)
        xtask = build_xtask(checkout, report, env)
        with os.fdopen(console_lock(), "rb"):
            result = run_probe(driver, checkout, xtask, report, env)
        (report / "result.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(result))


if __name__ == "__main__":
    main()
