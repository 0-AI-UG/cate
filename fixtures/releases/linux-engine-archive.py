"""Smoke-test a fixture-signed portable engine archive on native x86_64 Linux."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time
import tomllib


ROOT = Path(__file__).resolve().parents[2]
TARGET = "x86_64-unknown-linux-gnu"
INTERPRETER = "/lib64/ld-linux-x86-64.so.2"
X86_ISA_BASELINE = "x86-64-baseline"
NUMERIC_VERSION = r"[0-9]+\.[0-9]+(?:\.[0-9]+)?"
RELR_ABI_VERSION = "GLIBC_ABI_DT_RELR"
RELR_GLIBC_FLOOR = "2.36"
RELR_TAGS = ("RELR", "RELRENT", "RELRSZ")
ARTIFACTS = ("cate-engine", "cate")
INSTALLED_NOTICES = "THIRD-PARTY-NOTICES.txt"
PROTOCOL_SOURCE = "crates/cate-protocol/src/lib.rs"
BASELINE_CONFIG = "config/linux-engine-archive.json"
EVIDENCE_SCHEMA = 8
EVIDENCE_LOGS = (
    "os-release.txt", "cate-engine-elf.txt", "cate-elf.txt", "dependency-notices.txt",
    "tampered-archive.stderr.log", "altered-skill.stderr.log",
    "duplicate-runtime.stderr.log", "runtime.stderr.log", "recovered-runtime.stderr.log",
    "runtime-protocol.json", "archive-installation.json", "installation-retry.json",
)
EVIDENCE_INPUTS = (
    "Cargo.lock", "Cargo.toml", "rust-toolchain.toml", PROTOCOL_SOURCE, "assets/manifest.json",
    BASELINE_CONFIG,
    ".github/workflows/linux-engine-archive.yml", "fixtures/releases/linux-engine-archive.py",
)
PINNED_SKILL = "assets/skills/cate-cli/SKILL.md"
RETAINED_RUNTIME_DATA = b"runtime data retained after recovery\n"
# Replay can run on hosts whose Python signal module has no SIGKILL.
LINUX_SIGKILL = 9
# Cate control frames use a one-byte kind and a big-endian 32-bit length.
CONTROL = 1
PROBE_REPLY_LIMIT = 8192


def run(environment, *command):
    return subprocess.run(
        command, env=environment, check=True, capture_output=True, text=True, timeout=180,
    ).stdout


def expect(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def read_record(path):
    return json.loads(path.read_text(encoding="utf-8"))


def protocol_compatibility():
    source = (ROOT / PROTOCOL_SOURCE).read_text(encoding="utf-8")
    values = re.findall(r"(?m)^pub const COMPATIBILITY_VERSION: u32 = ([0-9]+);$", source)
    expect(len(values) == 1, "cannot find the checkout's native protocol compatibility")
    return int(values[0])


def verify_fixture_version(version, build):
    package = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]
    expect(isinstance(build, str) and build.startswith("cate-linux-fixture-")
           and version["build"] == {"id": build, "target": TARGET}
           and version["protocol"] == "cate-native" and version["product"] == package["version"],
           "report has the wrong fixture build identity")
    compatibility = version["compatibility"]
    expect(type(compatibility) is int and compatibility == protocol_compatibility(),
           "fixture compatibility differs from the checkout's native protocol")


def socket_identity(path):
    status = path.lstat()
    seconds, nanos = divmod(status.st_ctime_ns, 1_000_000_000)
    return {
        "device": status.st_dev, "inode": status.st_ino,
        "changed_seconds": seconds, "changed_nanos": nanos,
    }


def verify_registration(phase, workspace, identity, registration):
    expect(isinstance(identity, dict) and set(identity) == {"device", "inode", "changed_seconds", "changed_nanos"}
           and all(type(value) is int for value in identity.values())
           and identity["device"] >= 0 and identity["inode"] > 0 and 0 <= identity["changed_nanos"] < 1_000_000_000,
           f"{phase} runtime has invalid socket identity evidence")
    expected = {"format": 2, "root": list(os.fsencode(workspace)), "socket": identity}
    expect(isinstance(registration, dict) and registration == expected
           and type(registration["format"]) is int
           and all(type(value) is int for value in registration["root"])
           and all(type(value) is int for value in registration["socket"].values()),
           f"{phase} runtime registration does not match its workspace and socket")


def verify_runtime_lifecycle(protocol):
    initial, recovered = protocol["initial"], protocol["recovered"]
    retained_digest = hashlib.sha256(RETAINED_RUNTIME_DATA).hexdigest()
    for name, phase in (("initial", initial), ("recovered", recovered)):
        identity = phase.get("activity_lock_identity")
        expect(isinstance(identity, list) and len(identity) == 2
               and all(type(value) is int for value in identity) and identity[0] >= 0 and identity[1] > 0,
               f"{name} runtime has invalid activity lock identity evidence")
        expect(phase.get("retained_data_sha256") == retained_digest,
               f"{name} runtime did not retain the exact fixture data")
    expect(initial["activity_lock_identity"] == recovered["activity_lock_identity"],
           "recovery replaced the persistent activity lock")

    returncodes = {"competing_start": 1, "forced_exit": -LINUX_SIGKILL, "clean_exit": 0}
    outcomes = protocol.get("process_outcomes")
    expect(isinstance(outcomes, dict) and set(outcomes) == set(returncodes),
           "missing runtime process outcome evidence")
    for phase, expected in returncodes.items():
        outcome = outcomes[phase]
        expect(isinstance(outcome, dict) and type(outcome.get("returncode")) is int
               and outcome["returncode"] == expected, f"unexpected {phase} return code")
    for phase in ("competing_start", "forced_exit"):
        verify_registration(phase, protocol["workspace"], outcomes[phase].get("socket_identity"),
                            initial["registration"])
    expect(outcomes["competing_start"].get("stdout") == "",
           "competing runtime published unexpected stdout")
    expect(outcomes["clean_exit"].get("socket_present") is False,
           "clean exit did not remove the runtime socket")


def read_exact(connection, length, deadline):
    data = bytearray()
    while len(data) < length:
        remaining = deadline - time.monotonic()
        expect(remaining > 0, "runtime protocol probe exceeded its deadline")
        connection.settimeout(remaining)
        chunk = connection.recv(length - len(data))
        expect(chunk, "runtime closed before completing its control frame")
        data.extend(chunk)
    return data


def control_exchange(connection, message):
    payload = json.dumps(message).encode("utf-8")
    deadline = time.monotonic() + 3
    connection.settimeout(3)
    connection.sendall(bytes([CONTROL]) + len(payload).to_bytes(4, "big") + payload)
    header = read_exact(connection, 5, deadline)
    length = int.from_bytes(header[1:], "big")
    expect(header[0] == CONTROL and 0 < length <= PROBE_REPLY_LIMIT,
           "unexpected runtime control frame kind or length")
    return json.loads(read_exact(connection, length, deadline))


def probe_runtime(endpoint, version):
    metadata = endpoint.lstat()
    expect(stat.S_ISSOCK(metadata.st_mode) and stat.S_IMODE(metadata.st_mode) == 0o600
           and metadata.st_uid == os.geteuid(), "runtime endpoint is not an owner-private socket")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(3)
        connection.connect(os.fspath(endpoint))
        replies = {
            "hello": control_exchange(connection, {"type": "hello", "version": version}),
            "version": control_exchange(connection, {
                "type": "request", "id": 1, "method": "version", "params": None,
            }),
            "document_snapshot": control_exchange(connection, {
                "type": "request", "id": 2, "method": "document.snapshot", "params": None,
            }),
        }
    verify_probe_replies(replies, version)
    return replies


def verify_probe_replies(replies, version):
    expect(replies["hello"] == {"type": "hello", "version": version},
           "runtime hello differs from the installed engine identity")
    version_reply = replies["version"]
    expect(isinstance(version_reply, dict) and type(version_reply.get("id")) is int
           and version_reply == {
               "type": "response", "id": 1, "reply": {"status": "ok", "value": version},
           }, "runtime version RPC differs from the installed engine identity")
    denial = replies["document_snapshot"]
    expect(isinstance(denial, dict) and denial.get("type") == "response"
           and type(denial.get("id")) is int and denial["id"] == 2
           and isinstance(denial.get("reply"), dict) and denial["reply"].get("status") == "error"
           and isinstance(denial["reply"].get("value"), dict)
           and denial["reply"]["value"].get("code") == "unauthorized",
           "unadmitted runtime probe did not return the expected workspace-access denial")


def verify_archive_installation(evidence, manifest, directory):
    before, changed, restored = (evidence["payload"][phase] for phase in ("before", "changed", "restored"))
    size = manifest["archiveSize"]
    original = before["byte"]
    expect(type(evidence["offset"]) is int and evidence["offset"] == size // 2
           and type(original) is int and 0 <= original <= 255
           and all(type(snapshot["size"]) is int and snapshot["size"] == size
                   for snapshot in (before, changed, restored))
           and before["sha256"] == manifest["archiveSha256"]
           and type(changed["byte"]) is int and changed["byte"] == (original ^ 1)
           and re.fullmatch(r"[0-9a-f]{64}", changed["sha256"]) and changed["sha256"] != before["sha256"],
           "missing exact tampered payload observation")
    expect(type(restored["byte"]) is int and restored == before, "signed payload was not restored before retry")
    refusal = evidence["refusal"]
    expect(type(refusal["returncode"]) is int and refusal["returncode"] == 1 and refusal["stdout"] == "",
           "missing failed install result for the tampered archive")
    expect(evidence["root_entries"] == {
        "before": [], "refused": [], "installed": sorted([manifest["build"], "install.lock"]),
    },
           "install root changed after refusal or contains unexpected entries after retry")
    receipt = evidence["receipt"]
    expect(receipt["scope"] == "installedEngineArchive" and receipt["outcome"] == "installed"
           and receipt["archive"] == manifest and receipt["directory"] == directory,
           "restored archive did not install at the recorded destination")


def install_after_tamper_refusal(environment, command, payload, install_root, manifest, report):
    before_entries = sorted(path.name for path in install_root.iterdir())
    expect(not before_entries, "tamper fixture requires an empty installation root")
    # Change one compressed byte while leaving the signed manifest and length intact.
    offset = payload.stat().st_size // 2
    with payload.open("r+b") as source:
        def snapshot():
            source.seek(offset)
            byte = source.read(1)
            expect(byte, "portable archive is missing its probe byte")
            return {"size": payload.stat().st_size, "byte": byte[0], "sha256": sha256(payload)}

        before = snapshot()
        expect(before["size"] == manifest["archiveSize"] and before["sha256"] == manifest["archiveSha256"],
               "portable archive disagrees with its signed payload before tampering")
        source.seek(offset)
        try:
            source.write(bytes([before["byte"] ^ 1]))
            source.flush()
            changed = snapshot()
            run(environment, *command)
        except subprocess.CalledProcessError as error:
            (report / "tampered-archive.stderr.log").write_text(error.stderr, encoding="utf-8")
            expect(
                error.returncode == 1 and not error.stdout
                and error.stderr.startswith("xtask: engine archive integrity check failed:"),
                "tampered archive did not fail its signed payload check",
            )
            refusal = {"returncode": error.returncode, "stdout": error.stdout}
        else:
            raise ValueError("the installer accepted a tampered archive payload")
        finally:
            source.seek(offset)
            source.write(bytes([before["byte"]]))
            source.flush()
        restored = snapshot()
    refused_entries = sorted(path.name for path in install_root.iterdir())
    expect(not refused_entries, "tampered archive left files in the installation root")
    expect(restored == before, "signed payload was not restored before retry")
    installed = json.loads(run(environment, *command))
    destination = install_root / manifest["build"]
    evidence = {
        "offset": offset, "payload": {"before": before, "changed": changed, "restored": restored},
        "refusal": refusal, "receipt": installed,
        "root_entries": {"before": before_entries, "refused": refused_entries,
                         "installed": sorted(path.name for path in install_root.iterdir())},
    }
    verify_archive_installation(evidence, manifest, os.fspath(destination))
    (report / "archive-installation.json").write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8")
    return destination


def changed_notices(notices):
    expect(notices, "installed dependency notices are empty")
    return bytes([notices[0] ^ 1]) + notices[1:]


def installation_snapshot(destination):
    members = {}
    for name in (".", *ARTIFACTS, INSTALLED_NOTICES):
        status = (destination / name).lstat()
        expected_type = stat.S_IFDIR if name == "." else stat.S_IFREG
        expect(stat.S_IFMT(status.st_mode) == expected_type, f"unexpected installation entry type: {name}")
        members[name] = [status.st_dev, status.st_ino, status.st_ctime_ns, stat.S_IMODE(status.st_mode)]
    return {"members": members, "notices_sha256": sha256(destination / INSTALLED_NOTICES)}


def verify_installation_retry(evidence, manifest, notices):
    reuse = evidence["reuse"]
    reply = reuse["reply"]
    directory = reply["directory"]
    expect(reply["scope"] == "installedEngineArchive" and reply["outcome"] == "reused"
           and reply["archive"] == manifest and isinstance(directory, str)
           and directory.startswith("/") and directory.endswith(f"/{manifest['build']}"),
           "repeat install did not reuse the verified archive")
    original = reuse["before"]
    original_members = original["members"]
    expect(set(original_members) == {".", *ARTIFACTS, INSTALLED_NOTICES}
           and all(isinstance(stamp, list) and len(stamp) == 4
                   and all(type(value) is int for value in stamp) and stamp[1] > 0
                   for stamp in original_members.values())
           and original["notices_sha256"] == hashlib.sha256(notices).hexdigest(),
           "installed retry evidence does not match the signed notices and members")
    expect(reuse["after"] == original, "repeat install changed the installed files")

    refusal = evidence["refusal"]
    expect(type(refusal["returncode"]) is int and refusal["returncode"] == 1 and refusal["stdout"] == ""
           and "xtask: existing engine installation differs from the signed release"
           in refusal["stderr"].splitlines(), "missing changed-installation refusal evidence")
    changed = refusal["before"]
    changed_members = changed["members"]
    notice_stamp = changed_members[INSTALLED_NOTICES]
    original_stamp = original_members[INSTALLED_NOTICES]
    expect(set(changed_members) == set(original_members)
           and all(changed_members[name] == original_members[name] for name in (".", *ARTIFACTS))
           and len(notice_stamp) == 4 and type(notice_stamp[2]) is int
           and notice_stamp[:2] == original_stamp[:2] and notice_stamp[3] == original_stamp[3]
           and changed["notices_sha256"] == hashlib.sha256(changed_notices(notices)).hexdigest(),
           "changed-installation probe did not preserve the original member identities and alter the notices")
    expect(refusal["after"] == changed, "installer altered the changed installation")


def exercise_installation_retry(environment, command, destination, manifest, report):
    notices = (report / "dependency-notices.txt").read_bytes()
    before = installation_snapshot(destination)
    reply = json.loads(run(environment, *command))
    expect(reply["directory"] == os.fspath(destination), "repeat install returned another destination")
    reuse = {"reply": reply, "before": before, "after": installation_snapshot(destination)}
    expect(reuse["after"] == before, "repeat install changed the installed files")
    expect(before["notices_sha256"] == hashlib.sha256(notices).hexdigest(),
           "installed notices differ from the verified input")

    # The runtime has stopped and this installation is disposable. Change a
    # signed data member without writing to either of the executables.
    installed_notices = destination / INSTALLED_NOTICES
    mode = stat.S_IMODE(installed_notices.lstat().st_mode)
    installed_notices.chmod(mode | stat.S_IWUSR)
    try:
        installed_notices.write_bytes(changed_notices(notices))
    finally:
        installed_notices.chmod(mode)
    before_refusal = installation_snapshot(destination)
    try:
        run(environment, *command)
    except subprocess.CalledProcessError as error:
        refusal = {
            "returncode": error.returncode, "stdout": error.stdout, "stderr": error.stderr,
            "before": before_refusal, "after": installation_snapshot(destination),
        }
    else:
        raise ValueError("the installer accepted a changed installation")
    expect(not any(path.name.startswith(".archive-stage-") for path in destination.parent.iterdir()),
           "installation retry left staging files behind")
    evidence = {"reuse": reuse, "refusal": refusal}
    verify_installation_retry(evidence, manifest, notices)
    (report / "installation-retry.json").write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8")


def glibc_version(value):
    fields = tuple(map(int, value.split(".")))
    return (*fields, 0) if len(fields) == 2 else fields


def release_baseline():
    baseline = read_record(ROOT / BASELINE_CONFIG)
    expect(isinstance(baseline, dict) and set(baseline) == {"os_id", "os_version_id", "glibc"}
           and all(isinstance(value, str) for value in baseline.values())
           and re.fullmatch(r"[a-z0-9._-]+", baseline["os_id"])
           and re.fullmatch(r"[a-z0-9._-]+", baseline["os_version_id"])
           and re.fullmatch(r"[0-9]+\.[0-9]+", baseline["glibc"]),
           "invalid portable Linux engine archive baseline configuration")
    return baseline


def verify_baseline(host, os_release, baseline):
    expect(host["system"] == "Linux" and host["machine"] == "x86_64"
           and isinstance(host["kernel"], str) and host["kernel"]
           and re.fullmatch(f"glibc {NUMERIC_VERSION}", host["libc"]),
           "report requires a native x86_64 Linux glibc run")
    for name, field in (("ID", "os_id"), ("VERSION_ID", "os_version_id")):
        values = re.findall(rf"(?m)^{name}=(.*)$", os_release)
        expected = baseline[field]
        expect(len(values) == 1 and values[0] in (expected, f'"{expected}"', f"'{expected}'"),
               f"archive baseline requires os-release {name}={expected}")
    expected = baseline["glibc"]
    expect(glibc_version(host["libc"].removeprefix("glibc "))[:2] == glibc_version(expected)[:2],
           f"archive baseline requires a glibc {expected} runner")


def inspect_elf(environment, path, artifact, minimum_glibc, report):
    digest = sha256(path)
    with path.open("rb") as source:
        header = source.read(20)
    expect(
        header[:6] == b"\x7fELF\x02\x01" and header[16:18] in (b"\x02\x00", b"\x03\x00")
        and header[18:20] == b"\x3e\x00",
        f"{path.name} is not a little-endian x86_64 ELF executable",
    )
    diagnostics = run(environment, "readelf", "-W", "-h", "-l", "-d", "-V", "-n", path)
    (report / f"{artifact}-elf.txt").write_text(diagnostics, encoding="utf-8")
    expect(sha256(path) == digest, f"{artifact} changed during ELF inspection")
    return {"sha256": digest, **elf_requirements(diagnostics, artifact, minimum_glibc)}


def elf_requirements(diagnostics, artifact, minimum_glibc):
    header = diagnostics.split("\n\n", 1)[0]
    expect(header.startswith("ELF Header:\n"), f"{artifact} is missing the ELF header diagnostic")
    for field, pattern in (
        ("Class", r"ELF64"),
        ("Data", r"2's complement, little endian"),
        ("Type", r"(?:EXEC|DYN)(?:[ \t]+\([^\n]+\))?"),
        ("Machine", r"Advanced Micro Devices X86-64"),
    ):
        values = re.findall(rf"(?m)^[ \t]+{field}:[ \t]+([^\n]+)$", header)
        expect(len(values) == 1 and re.fullmatch(pattern, values[0].strip()),
               f"{artifact} has an unexpected ELF header {field}")
    interpreters = re.findall(r"\[Requesting program interpreter: ([^\]\n]+)\]", diagnostics)
    expect(interpreters == [INTERPRETER], f"{artifact} has an unexpected ELF interpreter")
    expect(not re.search(r"\((?:RPATH|RUNPATH)\)", diagnostics),
           f"{artifact} embeds a shared-library search path")
    libraries = re.findall(r"\(NEEDED\)\s+Shared library: \[([^\]\n]+)\]", diagnostics)
    expect(libraries and all("/" not in library for library in libraries),
           f"{artifact} has missing or path-qualified shared-library dependencies")
    needed_isa = set()
    for property_value in re.findall(
        r"(?m)^[ \t]*(?:Properties:[ \t]*)?x86 ISA needed:[ \t]*([^\r\n]*)$", diagnostics,
    ):
        if property_value.strip() != "<None>":
            needed_isa.update(level.strip() for level in property_value.split(","))
    expect(needed_isa <= {X86_ISA_BASELINE},
           f"{artifact} has mandatory x86 ISA requirements outside {X86_ISA_BASELINE}: "
           f"{', '.join(sorted(needed_isa - {X86_ISA_BASELINE}))}")

    requirements = re.findall(r"(?ms)^Version needs section[^\n]*\n(.*?)(?=^\S|\Z)", diagnostics)
    expect(len(requirements) == 1, f"{artifact} has no unique ELF version needs section")
    names = set(re.findall(r"\bName:[ \t]+(GLIBC_[^\s]+)", requirements[0]))
    numeric = sorted(
        (name.removeprefix("GLIBC_") for name in names if re.fullmatch(f"GLIBC_{NUMERIC_VERSION}", name)),
        key=glibc_version,
    )
    expect(numeric, f"{artifact} has no versioned glibc requirements")
    symbol_floor = numeric[-1]
    other = names - {f"GLIBC_{version}" for version in numeric}
    unsupported = other - {RELR_ABI_VERSION}
    expect(not unsupported, f"{artifact} has unsupported glibc requirements: {', '.join(sorted(unsupported))}")
    if RELR_ABI_VERSION in other:
        providers = re.split(r"(?m)^[ \t]+0x[0-9a-fA-F]+:[ \t]+Version:", requirements[0])[1:]
        expect("libc.so.6" in libraries and any(
            re.search(r"\bFile:[ \t]+libc\.so\.6[ \t]+Cnt:", provider.splitlines()[0])
            and re.search(rf"\bName:[ \t]+{RELR_ABI_VERSION}(?=\s|$)", provider)
            for provider in providers
        ), f"{artifact} has no {RELR_ABI_VERSION} dependency on libc.so.6")
    relr_tags = re.findall(r"(?m)^[ \t]+0x[0-9a-fA-F]+[ \t]+\((RELR|RELRENT|RELRSZ)\)", diagnostics)
    expect(not relr_tags or tuple(sorted(relr_tags)) == RELR_TAGS,
           f"{artifact} has incomplete or duplicate DT_RELR diagnostics")
    expect(not relr_tags or RELR_ABI_VERSION in other,
           f"{artifact} has DT_RELR without a {RELR_ABI_VERSION} dependency")
    loader_floor = symbol_floor
    if RELR_ABI_VERSION in other and glibc_version(loader_floor) < glibc_version(RELR_GLIBC_FLOOR):
        loader_floor = RELR_GLIBC_FLOOR
    expect(glibc_version(loader_floor) <= glibc_version(minimum_glibc),
           f"{artifact} requires glibc {loader_floor}, exceeding the declared archive baseline {minimum_glibc}")
    return {
        "interpreter": INTERPRETER,
        "needed_libraries": libraries,
        "x86_isa_needed": sorted(needed_isa),
        "glibc_symbol_floor": symbol_floor,
        "glibc_loader_floor": loader_floor,
        "other_glibc_requirements": sorted(other),
        "packed_relative_relocations": bool(relr_tags),
    }


def read_ready(stream):
    deadline = time.monotonic() + 15
    record = bytearray()
    with selectors.DefaultSelector() as selector:
        selector.register(stream, selectors.EVENT_READ)
        while len(record) < 64 * 1024:
            expect(selector.select(max(0, deadline - time.monotonic())), "installed engine did not announce readiness")
            chunk = os.read(stream.fileno(), min(4096, 64 * 1024 - len(record)))
            expect(chunk, "installed engine exited before readiness")
            record.extend(chunk)
            if b"\n" in record:
                return json.loads(record.split(b"\n", 1)[0])
    raise ValueError("installed engine readiness exceeds its limit")


def reject_altered_skill(environment, engine, workspace, data, skill_root, scratch, report):
    member = Path("skills/cate-cli/SKILL.md")
    catalog = skill_root / "skill-catalog.json"
    assets = json.loads(catalog.read_text(encoding="utf-8"))["assets"]
    [asset] = [item for item in assets if item["path"] == PINNED_SKILL]
    digest = asset["sha256"]
    expect(sha256(skill_root / member) == digest, "installed skill differs from its catalog pin")

    altered_root = scratch / "altered-skills"
    altered_root.mkdir(mode=0o700)
    shutil.copyfile(catalog, altered_root / catalog.name)
    for directory in ("skills", "licenses"):
        shutil.copytree(skill_root / directory, altered_root / directory, copy_function=shutil.copyfile)
    with (altered_root / member).open("r+b") as altered:
        original = altered.read(1)
        expect(original, "pinned skill is empty")
        altered.seek(0)
        altered.write(bytes([original[0] ^ 1]))

    result = subprocess.run(
        [engine, "serve", workspace, "--data-root", data, "--bundled-skills", altered_root],
        env=environment, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15,
    )
    (report / "altered-skill.stderr.log").write_text(result.stderr, encoding="utf-8")
    expected = f"cate-engine: pinned bundled file digest mismatch: {PINNED_SKILL}"
    expect(
        result.returncode == 1 and not result.stdout and expected in result.stderr.splitlines(),
        "installed engine did not reject the altered skill before readiness",
    )
    expect(not any(data.glob("workspaces/*/runtime.sock")), "altered skill left a workspace listener")
    expect(sha256(skill_root / member) == digest, "original installed skill was changed")
    return {"path": member.as_posix(), "sha256": digest, "altered_copy_rejected": True}


@contextmanager
def serving_runtime(environment, command, data, version, log):
    with log.open("w", encoding="utf-8") as errors:
        with subprocess.Popen(
            command,
            env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=errors,
        ) as process:
            try:
                ready = read_ready(process.stdout)
                expect(ready["version"] == version, "installed engine served another identity")
                expect(ready["local_only"] is True, "installed engine did not start in local-only mode")
                expect(re.fullmatch(r"[0-9a-f]{32}", ready["epoch"]), "invalid startup epoch")
                endpoint = Path(ready["socket"])
                runtime_id = ready["runtime_id"]
                expect(re.fullmatch(r"[0-9a-f]{32}", runtime_id), "invalid runtime identity")
                expected = data / "workspaces" / runtime_id / "runtime.sock"
                expect(endpoint == expected, "runtime socket is outside its data root")
                replies = probe_runtime(endpoint, version)
                yield process, ready, endpoint, replies
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()


def smoke_runtime(environment, command, workspace, data, version, report):
    with serving_runtime(environment, command, data, version, report / "runtime.stderr.log") as (
        process, initial, endpoint, initial_replies,
    ):
        socket_before = socket_identity(endpoint)
        registration = endpoint.with_name("workspace-root.json")
        registration_before = registration.read_bytes()
        initial_record = json.loads(registration_before)
        verify_registration("initial", workspace, socket_before, initial_record)
        activity = endpoint.with_name("activity.lock")
        activity_before = activity.stat()
        retained = endpoint.with_name("archive-smoke-retained")
        retained.write_bytes(RETAINED_RUNTIME_DATA)
        retained_before = sha256(retained)
        duplicate = subprocess.run(
            command, env=environment, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15,
        )
        (report / "duplicate-runtime.stderr.log").write_text(duplicate.stderr, encoding="utf-8")
        expect(
            duplicate.returncode == 1 and not duplicate.stdout
            and "cate-engine: runtime activity lease is still held" in duplicate.stderr.splitlines(),
            "installed engine did not reject a competing startup under the live activity lease",
        )
        expect(process.poll() is None and endpoint.is_socket(), "competing boot removed the running endpoint")
        competing_socket = socket_identity(endpoint)
        expect(competing_socket == socket_before, "competing boot changed the running socket")
        expect(registration.read_bytes() == registration_before, "competing boot rewrote the runtime registration")
        process.kill()
        forced_status = process.wait(timeout=10)
        expect(forced_status == -signal.SIGKILL, "first runtime did not exit from the forced stop")
        expect(endpoint.is_socket(), "forced stop did not retain a stale socket")
        stale_socket = socket_identity(endpoint)
        expect(stale_socket == socket_before, "forced stop did not retain the stale socket")

    with serving_runtime(environment, command, data, version, report / "recovered-runtime.stderr.log") as (
        recovered, ready, recovered_endpoint, recovered_replies,
    ):
        expect(ready["runtime_id"] == initial["runtime_id"] and recovered_endpoint == endpoint,
               "recovery changed the runtime identity")
        expect(ready["epoch"] != initial["epoch"], "recovery reused the prior runtime epoch")
        recovered_socket = socket_identity(recovered_endpoint)
        recovered_record = read_record(registration)
        verify_registration("recovered", workspace, recovered_socket, recovered_record)
        expect(recovered_socket != socket_before, "recovery did not publish new endpoint evidence")
        activity_after = activity.stat()
        expect(os.path.samestat(activity_after, activity_before),
               "recovery replaced the persistent activity lock")
        retained_after = sha256(retained)
        expect(retained_after == hashlib.sha256(RETAINED_RUNTIME_DATA).hexdigest(),
               "recovery changed retained runtime data")
        recovered.terminate()
        clean_status = recovered.wait(timeout=10)
        expect(clean_status == 0, "installed runtime failed to shut down")
        socket_present = os.path.lexists(endpoint)
        expect(not socket_present, "runtime left its socket behind")
    observations = {
        phase: {
            "ready": {key: startup[key] for key in ("epoch", "runtime_id", "local_only", "version")},
            "replies": replies,
            "socket_identity": identity,
            "registration": record,
            "activity_lock_identity": [lock.st_dev, lock.st_ino],
            "retained_data_sha256": data_digest,
        }
        for phase, startup, replies, identity, record, lock, data_digest in (
            ("initial", initial, initial_replies, socket_before, initial_record, activity_before, retained_before),
            ("recovered", ready, recovered_replies, recovered_socket, recovered_record, activity_after, retained_after),
        )
    }
    protocol = {
        "workspace": os.fspath(workspace), **observations,
        "process_outcomes": {
            "competing_start": {"returncode": duplicate.returncode, "stdout": duplicate.stdout,
                                "socket_identity": competing_socket},
            "forced_exit": {"returncode": forced_status, "socket_identity": stale_socket},
            "clean_exit": {"returncode": clean_status, "socket_present": socket_present},
        },
    }
    verify_runtime_lifecycle(protocol)
    (report / "runtime-protocol.json").write_text(json.dumps(protocol, indent=2) + "\n", encoding="utf-8")
    return {
        "epoch": ready["epoch"], "previous_epoch": initial["epoch"], "runtime_id": ready["runtime_id"],
        "local_socket_connected": True, "negotiated_version_verified": True,
        "unadmitted_workspace_rpc_denied": True, "competing_start_rejected": True,
        "stale_socket_recovered": True, "clean_exit": True,
    }


def smoke_archive(inputs, scratch, runtime, host, os_release, baseline):
    report = inputs.report_dir
    (report / "os-release.txt").write_text(os_release, encoding="utf-8")
    notices = report / "dependency-notices.txt"
    shutil.copyfile(inputs.notices, notices)
    for name in ("home", "prepared", "archive", "verify", "install"):
        (scratch / name).mkdir(mode=0o700)
    workspace, data = runtime / "workspace", runtime / "data"
    workspace.mkdir(mode=0o700)
    data.mkdir(mode=0o700)
    environment = {
        "PATH": f"{inputs.rustc.parent}:/usr/bin:/bin", "HOME": str(scratch / "home"),
        "LC_ALL": "C", "TMPDIR": str(runtime),
    }
    compiler = run(environment, inputs.rustc, "-vV").splitlines()
    pinned = tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]["channel"]
    expect(f"host: {TARGET}" in compiler and f"release: {pinned}" in compiler, "requires the pinned native Rust compiler")
    elf = {
        "cate-engine": inspect_elf(environment, inputs.engine, "cate-engine", baseline["glibc"], report),
        "cate": inspect_elf(environment, inputs.cli, "cate", baseline["glibc"], report),
    }
    engine_version = json.loads(run(environment, inputs.engine, "version", "--json"))
    expect(engine_version.pop("artifact") == "cate-engine", "wrong engine artifact")
    build = engine_version["build"]["id"]
    expect(inputs.expect_build is None or build == inputs.expect_build, "wrong Linux fixture build identity")
    verify_fixture_version(engine_version, build)
    identity = ("--build", build, "--target", TARGET)

    key, public = scratch / "fixture-key.pem", scratch / "fixture-public.der"
    run(environment, "openssl", "genpkey", "-algorithm", "ED25519", "-out", key)
    run(environment, "openssl", "pkey", "-in", key, "-pubout", "-outform", "DER", "-out", public)
    prepared = json.loads(run(
        environment, inputs.xtask, "prepare-engine-release", "--binary", inputs.engine,
        "--output-root", scratch / "prepared", *identity,
    ))
    assets = Path(prepared["directory"])
    run(environment, "openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key,
        "-in", assets / "manifest.signing-input", "-out", assets / "manifest.sig")
    assembled = json.loads(run(
        environment, inputs.xtask, "archive-engine-release", "--assets", assets, "--public-key", public,
        "--cli", inputs.cli, "--dependency-notices", notices, "--asset-root", ROOT,
        "--output-root", scratch / "archive", *identity,
    ))
    archive = Path(assembled["directory"])
    run(environment, "openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key,
        "-in", archive / "archive.signing-input", "-out", archive / "archive.sig")
    archive_inputs = ("--assets", archive, "--public-key", public, *identity)
    verified = json.loads(run(
        environment, inputs.xtask, "verify-engine-archive", *archive_inputs, "--scratch-root", scratch / "verify",
    ))
    manifest = assembled["archive"]
    expect(verified["verified"] is True and verified["archive"] == manifest, "archive verification disagrees")
    install_root = scratch / "install"
    install_command = (inputs.xtask, "install-engine-archive", *archive_inputs, "--install-root", install_root)
    payload = archive / "cate-engine.tar.gz"
    destination = install_after_tamper_refusal(environment, install_command, payload, install_root, manifest, report)
    engine, cli = destination / "cate-engine", destination / "cate"
    engine_hash, cli_hash = sha256(engine), sha256(cli)
    expect(engine_hash == elf["cate-engine"]["sha256"] and cli_hash == elf["cate"]["sha256"],
           "installed payload differs from its inspected release inputs")
    cli_version = json.loads(run(environment, cli, "version", "--json"))
    expect(cli_version.pop("artifact") == "cate-cli", "wrong installed CLI artifact")
    expect(cli_version == engine_version, "installed CLI and engine identities differ")
    bundled_skill = reject_altered_skill(environment, engine, workspace, data, destination, scratch, report)
    ready = smoke_runtime(
        environment, [engine, "serve", workspace, "--data-root", data, "--bundled-skills", destination],
        workspace, data, engine_version, report,
    )
    exercise_installation_retry(environment, install_command, destination, manifest, report)
    return {
        "schema": EVIDENCE_SCHEMA,
        "inputs": {name: sha256(ROOT / name) for name in EVIDENCE_INPUTS},
        "files": {name: sha256(report / name) for name in EVIDENCE_LOGS},
        "host": host,
        "compiler": compiler,
        "archive": manifest,
        "tampered_payload_rejected": True,
        "version": cli_version,
        "installed_sha256": {"cate-engine": engine_hash, "cate": cli_hash},
        "installed_elf": elf,
        "bundled_skill": bundled_skill,
        "runtime": ready,
    }


def verify_evidence(report, record, build):
    expect(type(record["schema"]) is int and record["schema"] == EVIDENCE_SCHEMA,
           "unsupported Linux archive evidence schema for baseline acceptance")
    pins = {name: sha256(ROOT / name) for name in EVIDENCE_INPUTS}
    expect(record["inputs"] == pins, "Linux archive evidence inputs differ from this checkout")
    files = {name: sha256(report / name) for name in EVIDENCE_LOGS}
    expect(record["files"] == files, "retained Linux archive diagnostics differ from the report")
    baseline = release_baseline()
    verify_baseline(record["host"], (report / "os-release.txt").read_text(encoding="utf-8"), baseline)
    toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))
    release = toolchain["toolchain"]["channel"]
    expect(f"host: {TARGET}" in record["compiler"] and f"release: {release}" in record["compiler"],
           "report requires the pinned native Rust compiler")
    version = record["version"]
    verify_fixture_version(version, build)
    archive = record["archive"]
    expect(archive["format"] == 3 and archive["artifact"] == "cate-engine-archive"
           and archive["build"] == build and archive["target"] == TARGET
           and archive["version"] == version["product"] and type(archive["compatibility"]) is int
           and archive["compatibility"] == version["compatibility"]
           and type(archive["archiveSize"]) is int and archive["archiveSize"] > 0
           and re.fullmatch(r"[0-9a-f]{64}", archive["archiveSha256"]),
           "archive manifest differs from the reported build identity")
    hashes = record["installed_sha256"]
    expect(set(hashes) == set(ARTIFACTS) and set(record["installed_elf"]) == set(ARTIFACTS),
           "missing required Linux archive binaries")
    for name in ARTIFACTS:
        diagnostics = (report / f"{name}-elf.txt").read_text(encoding="utf-8")
        requirements = elf_requirements(diagnostics, name, baseline["glibc"])
        expect(re.fullmatch(r"[0-9a-f]{64}", hashes[name])
               and record["installed_elf"][name] == {"sha256": hashes[name], **requirements},
               f"recorded ELF requirements or digest disagree for {name}")
    notices = (report / "dependency-notices.txt").read_bytes()
    header = notices.decode("utf-8").split("\n\n", 1)[0]
    expect(header.splitlines() == [
        "Cate dependency notices", "Scope: engine", f"Target: {TARGET}", "Profile: release",
        f"Build: {build}", f"Cargo.lock SHA-256: {pins['Cargo.lock']}",
        f"Engine SHA-256: {hashes['cate-engine']}", f"CLI SHA-256: {hashes['cate']}",
    ], "dependency notices disagree with the build, lock or installed binaries")
    retry = read_record(report / "installation-retry.json")
    verify_installation_retry(retry, archive, notices)
    verify_archive_installation(read_record(report / "archive-installation.json"), archive,
                                retry["reuse"]["reply"]["directory"])

    [asset] = [item for item in read_record(ROOT / "assets/manifest.json")["assets"]
               if item["path"] == PINNED_SKILL]
    expect(record["bundled_skill"] == {
        "path": PINNED_SKILL.removeprefix("assets/"), "sha256": asset["sha256"], "altered_copy_rejected": True,
    }, "retained evidence disagrees with the bundled skill pin")
    expect(record["tampered_payload_rejected"] is True and
           (report / "tampered-archive.stderr.log").read_text(encoding="utf-8")
           .startswith("xtask: engine archive integrity check failed:"),
           "missing signed payload rejection evidence")
    for name, line in (
        ("altered-skill", f"cate-engine: pinned bundled file digest mismatch: {PINNED_SKILL}"),
        ("duplicate-runtime", "cate-engine: runtime activity lease is still held"),
    ):
        expect(line in (report / f"{name}.stderr.log").read_text(encoding="utf-8").splitlines(),
               f"missing {name} rejection evidence")
    runtime = record["runtime"]
    expect(all(re.fullmatch(r"[0-9a-f]{32}", runtime[name]) for name in ("epoch", "previous_epoch", "runtime_id"))
           and runtime["epoch"] != runtime["previous_epoch"]
           and all(runtime[name] is True for name in (
               "local_socket_connected", "negotiated_version_verified", "unadmitted_workspace_rpc_denied",
               "competing_start_rejected", "stale_socket_recovered", "clean_exit",
           )), "missing runtime lifecycle or protocol evidence")
    protocol = read_record(report / "runtime-protocol.json")
    workspace = protocol["workspace"]
    expect(isinstance(workspace, str) and workspace.startswith("/"), "invalid fixture workspace path")
    for phase, epoch in (("initial", runtime["previous_epoch"]), ("recovered", runtime["epoch"])):
        observation = protocol[phase]
        ready = observation["ready"]
        expect(isinstance(ready, dict) and ready.get("local_only") is True and ready == {
            "epoch": epoch, "runtime_id": runtime["runtime_id"], "local_only": True, "version": version,
        }, f"{phase} runtime readiness differs from the report")
        verify_probe_replies(observation["replies"], version)
        verify_registration(phase, workspace, observation["socket_identity"], observation["registration"])
    expect(protocol["initial"]["socket_identity"] != protocol["recovered"]["socket_identity"],
           "recovered runtime reused the initial socket identity")
    verify_runtime_lifecycle(protocol)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    paths = ("xtask", "engine", "cli", "notices", "rustc", "report-dir")
    for name in paths:
        parser.add_argument(f"--{name}", type=Path)
    parser.add_argument("--verify-report", type=Path, help="replay retained evidence from a smoke report directory")
    parser.add_argument("--expect-build", help="require an exact fixture build identity")
    inputs = parser.parse_args()
    smoke_paths = [getattr(inputs, name.replace("-", "_")) for name in paths]
    if inputs.verify_report:
        if not inputs.expect_build or any(smoke_paths):
            parser.error("--verify-report requires --expect-build and no native smoke paths")
        verify_evidence(inputs.verify_report, read_record(inputs.verify_report / "accepted.json"), inputs.expect_build)
        print(f"Verified retained portable Linux archive evidence for {inputs.expect_build}.")
        return
    if not all(smoke_paths):
        parser.error("native smoke requires " + ", ".join(f"--{name}" for name in paths))
    if sys.platform != "linux" or os.uname().machine != "x86_64":
        parser.error("requires a native x86_64 Linux runner")
    libc = os.confstr("CS_GNU_LIBC_VERSION") if "CS_GNU_LIBC_VERSION" in os.confstr_names else None
    if not libc or not re.fullmatch(f"glibc {NUMERIC_VERSION}", libc):
        parser.error("requires a glibc-based Linux runner")
    baseline = release_baseline()
    host = {"system": "Linux", "machine": os.uname().machine, "kernel": os.uname().release, "libc": libc}
    os_release = Path("/etc/os-release").read_text(encoding="utf-8")
    verify_baseline(host, os_release, baseline)
    for name in ("xtask", "engine", "cli", "notices", "rustc"):
        setattr(inputs, name, getattr(inputs, name).resolve(strict=True))
    expect(inputs.rustc.name == "rustc", "supply the real native rustc executable from rustup which rustc")
    inputs.report_dir = inputs.report_dir.resolve()
    inputs.report_dir.mkdir(parents=True, exist_ok=False)
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    # Unix-domain sockets need a short path even in deep checkout directories.
    with tempfile.TemporaryDirectory(prefix="linux-archive-", dir=target) as scratch:
        with tempfile.TemporaryDirectory(prefix="cate-lnx-", dir="/tmp") as runtime:
            evidence = smoke_archive(inputs, Path(scratch), Path(runtime).resolve(),
                                     host, os_release, baseline)
    verify_evidence(inputs.report_dir, evidence, inputs.expect_build or evidence["archive"]["build"])
    (inputs.report_dir / "accepted.json").write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8")
    print(f"Accepted portable Linux x86_64 engine archive on {libc}.")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        print(error.stderr, file=sys.stderr, end="")
        raise SystemExit(f"fixture command exited {error.returncode}: {error.cmd[0]}") from error
    except (OSError, ValueError, TypeError, KeyError) as error:
        raise SystemExit(f"Linux archive fixture: {error}") from error
