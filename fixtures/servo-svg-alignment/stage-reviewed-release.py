#!/usr/bin/env python3
"""Run the audited native host and stage its reviewed sources for macOS assembly."""

import argparse
from hashlib import file_digest, sha256
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]
FIXTURE = Path(__file__).resolve().parent
REPORTS = ROOT / "reports/servo-embedding-probe"
LOCK_SHA256 = "620d562a3ee6ce3f3cc87e88cacfde1dc5c0457ab9950366742be48f62c40db4"
NUMBERED_LOCK_SHA256 = "6c2b5f0fa9ab6c0a8159b3e8dbb6d8a4efe37e87ee2ff50d1f6a572942fb7fac"
ROUTED_LOCK_SHA256 = "db204e823997761655d0257a62990405a19d4db0fdbedbfc9a91d3dcef6aa22e"
MAIN_RESOURCE_LOCK_SHA256 = "75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202"
# rebuild-host.py repins yanked packages and builds current first-party sources
# for the expanded favicon candidate. Retain the earlier reviewed lock.
CURRENT_SOURCE_LOCKS = frozenset((
    "7a3fdc893e6ffe0282560bf04dd06162a044ce18d9abddba9d80ab5e3ef6eee4",
    "de3caddaf7709bc6cae1d11d465155eb562d68ae8c3974511c092c4783d937a8",
))
SOURCE_EVIDENCE_SHA256 = "de5ef4f132ddd84a3ebe44ba79a12f4ef7416b05db55f8f083e41f446e2025b8"
NUMBERED_SOURCE_EVIDENCE_SHA256 = "3ee521c86b82f27523d1eca51dc162407aa7510151b5f3e60242b7c8c6c3dada"
ROUTED_SOURCE_EVIDENCE_SHA256 = "35459e2b386018c639bc77f9df66df13f959fd5b29321ca6a4caef539d6e67e8"
MAIN_RESOURCE_SOURCE_EVIDENCE_SHA256 = "08004fa1a2b33598e4086f63b307050b53d22bca571324c40e5e05e8260cf308"
TITLE_SOURCE_EVIDENCE_SHA256 = "ed3b4873c210b99677d92d5ef62823316caf5592eaa95cd7761045dfa28c3aaa"
NATIVE_PULL_SOURCE_EVIDENCE_SHA256 = "35a4fd4c84de8b8ba6bd445c8c96af01f99e15c14987a250e0b08160ca6711ec"
SCOPED_FAVICON_SOURCE_EVIDENCE_SHA256 = "c81aa1e0dcb4df4326a9479cacfe74f7e9574527695dfaf4ef21d42728d12674"
PUBLIC_SITES_SOURCE_EVIDENCE_SHA256 = "23ec7e9c6601f7cbe342c0983b2fc461b8483f3d88ba3e047014b4781a82e0f7"
EXPANDED_FAVICON_SOURCE_EVIDENCE_SHA256 = "56e22cd0b1f8ee249575267c9966d753183198351be92e1267c1cf628f4a379b"
NATIVE_PULL_HOST_SOURCES = {
    "crates/cate-browser/src/pdf.rs": "9eab0d876a06df665dc9969b109128f9e6f0a8a3b6574fa8d7e91c279b04d599",
    "crates/cate-browser/src/servo/pdf_route.rs": "43052baf614480056c0c894a128dbea80ba9e7c4cb16b2e4e9cd646f9419bd9e",
}
ATTACHMENT_PDF_HOST_SOURCES = {
    "crates/cate-browser/src/pdf.rs": "f25076129365902e6020f8aa3ee34c08676a7db195c75970eebc2598d9657bdb",
    "crates/cate-browser/src/servo/pdf_route.rs": "19626038d7ac644755f3a02eed062d775ce2ed7441a2984ed36149bf252b37e1",
}
ATTACHMENT_PDF_DESCRIPTOR_SHA256 = "f1d3c52067eff2a44f805fecb55f6476c6e7369a1e134428c4671cc0b61c86a5"
TARGET = "aarch64-apple-darwin"
BUILD = "servo-frame-probe"
NUMBERED_BUILD = "servo-native-surface"
ROUTED_BUILD = "servo-page-routing"
MAIN_RESOURCE_BUILD = "servo-main-resource-outcome"
LEFT = [29, 103, 187, 255]
RIGHT = [241, 169, 43, 255]


def digest(path):
    with path.open("rb") as contents:
        return file_digest(contents, "sha256").hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def write_json(path, record):
    path.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n")


def check_native_pull_host_sources(workspace, attachment_pdf=False, current_sources=False):
    sources = ATTACHMENT_PDF_HOST_SOURCES if attachment_pdf else NATIVE_PULL_HOST_SOURCES
    # Current-source hosts build the PDF route from the repository instead of the overlay.
    for relative, expected in ({} if current_sources else sources).items():
        source = workspace / relative
        require(source.is_file() and not source.is_symlink() and digest(source) == expected,
                f"native pull host source differs from the tested overlay: {relative}")

    if attachment_pdf:
        descriptor = workspace / "assets/browser/pdf/bundle.json"
        require(descriptor.is_file() and not descriptor.is_symlink(),
                "the attachment-restricted PDF bundle descriptor is missing")
        data = descriptor.read_bytes()
        require(sha256(data).hexdigest() == ATTACHMENT_PDF_DESCRIPTOR_SHA256,
                "the attachment-restricted PDF bundle descriptor differs from the pin")
        return json.loads(data)["overlay_sha256"]


def check_audit(path, lock, expected_lock):
    audit = json.loads(path.read_bytes())
    tools = json.loads((ROOT / "config/tools.json").read_bytes())
    release = json.loads((ROOT / "config/release.json").read_bytes())
    targets = {target for key in ("desktop_targets", "engine_targets", "mobile_targets")
               for target in release[key]}
    require(digest(lock) == expected_lock
            and audit == {
                "schema": 1,
                "candidateLockSha256": expected_lock,
                "policySha256": digest(ROOT / "deny.toml"),
                "cargoDenyVersion": tools["cargo_deny"],
                "rustVersion": tools["rust"],
                "advisoryRevision": tools["advisory_db"]["revision"],
                "targets": {
                    target: dict.fromkeys(("advisories", "bans", "licenses", "sources"), 0)
                    for target in targets
                },
            }, "the native host requires a passing audit for the exact candidate and pinned tools")


def verify_frame(host, log, numbered, routed, main_resource=False, page_titles=False,
                 *, private_protocol=False, browser_protocol_version=3):
    expected = f"Servo rendered a 64×64 offscreen loopback frame with pixels {LEFT} and {RIGHT}"
    if numbered:
        frame = subprocess.run(
            [sys.executable, "-B", ROOT / "fixtures/browser-surface/launch/run.py",
             "--host", host, "--routed-frames" if routed else "--frames",
             "--browser-protocol-version", str(browser_protocol_version),
             *(["--routed-titles"] if page_titles else ["--routed-history"] if main_resource else [])],
            capture_output=True, text=True, timeout=100,
        )
    else:
        with tempfile.TemporaryDirectory(prefix="frame-", dir=host.parent.parent) as profile:
            frame = subprocess.run(
                [host, "--servo-frame-probe", "--profile", profile],
                cwd=profile, capture_output=True, text=True, timeout=60,
            )
    log.write_text(frame.stdout + frame.stderr)
    require(frame.returncode == 0, "the audited host failed to render the local test page")
    if not numbered:
        require(frame.stdout.strip() == expected, "the audited host failed the exact one-frame probe")
        return {}
    first = f"Servo Metal RGBA samples: {LEFT} and {RIGHT}"
    second = f"Servo Metal RGBA samples: {RIGHT} and {LEFT}"
    samples = [line for line in frame.stderr.splitlines() if line.startswith("Servo Metal RGBA samples:")]
    observations = frame.stdout.splitlines()
    lifecycle = ("Servo published both routed WebView pages; busy, stale release and retained pixels verified."
                 if routed else "Servo transferred two numbered frames from one WebView; busy, stale release and retained pixels verified.")
    require(samples == [first, second, first] and lifecycle in observations
            and "Private XPC-launched Servo host exited cleanly after frame verification." in observations,
            "the audited host failed the exact numbered-frame lifecycle probe")
    evidence = {
        "sequences": [1, 2], "secondLeft": RIGHT, "secondRight": LEFT,
        "retainedFirst": True, "busyRejected": True, "staleReleaseRejected": True, "cleanExit": True,
    }
    if routed:
        require("Private connector accepted both page and CSS requests with the original HTTP authority." in observations,
                "the audited host did not route top-level and stylesheet requests")
        proof = {"routed": {**evidence, "originalAuthority": True, "routedStylesheets": True}}
        if private_protocol:
            versions = [
                int(match[1]) for line in observations
                if (match := re.fullmatch(r"Browser control protocol version ([0-9]{1,3}) verified\.", line))
            ]
            require(versions == [browser_protocol_version],
                    "the staged host must prove one private Browser control version")
            proof["browserProtocolVersion"] = versions[0]
        if main_resource:
            require("Servo reported successful main documents on two routed frame receipts." in observations,
                    "the audited host did not report successful main documents on the routed frames")
            with tempfile.TemporaryDirectory(prefix="main-resource-", dir=host.parent.parent) as profile:
                outcome = subprocess.run(
                    [host, "--servo-frame-probe", "--profile", profile],
                    cwd=profile, capture_output=True, text=True, timeout=80,
                )
            with log.open("a") as output:
                output.write(outcome.stdout + outcome.stderr)
            outcome_witness = "Servo distinguished a complete document from a disconnected and a truncated response"
            expected_outcome = [outcome_witness, expected]
            if page_titles:
                require("Servo reported exact titles on two routed frame receipts." in observations,
                        "the audited host did not report the titles of the two routed pages")
                expected_outcome.insert(1, "Servo reported the title of the current successful document")
                proof["pageTitles"] = True
            require(outcome.returncode == 0 and outcome.stdout.splitlines() == expected_outcome,
                    "the audited host failed the main resource outcome probe")
            proof["mainResourceOutcome"] = True
        return proof
    return {"numbered": evidence}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "candidate", "host", "audit", "registry-archives", "source-archives",
                 "servo-notice", "browser-host-notices", "frame-log"):
        parser.add_argument("--" + name, type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--numbered-frames", action="store_true")
    mode.add_argument("--routed-frames", action="store_true")
    mode.add_argument("--main-resource-outcome", action="store_true")
    mode.add_argument("--page-titles", action="store_true")
    mode.add_argument("--native-pull", action="store_true")
    parser.add_argument("--title-stage", type=Path)
    overlay = parser.add_mutually_exclusive_group()
    overlay.add_argument("--scoped-favicon-base", type=Path,
                         help="reviewed native-pull stage used to replay the same-origin favicon overlay")
    overlay.add_argument("--expanded-favicon-base", type=Path,
                         help="reviewed v4 stage used to replay the expanded favicon formats")
    parser.add_argument("--dev-attachment-pdf", action="store_true",
                        help="stage the pinned attachment-restricted PDF overlay for native development")
    args = parser.parse_args()
    if args.native_pull != (args.title_stage is not None):
        parser.error("--native-pull and --title-stage must be supplied together")
    if args.dev_attachment_pdf and not args.native_pull:
        parser.error("--dev-attachment-pdf requires --native-pull")
    if (args.scoped_favicon_base or args.expanded_favicon_base) and not args.dev_attachment_pdf:
        parser.error("favicon overlays require --native-pull and --dev-attachment-pdf")
    page_titles = args.page_titles or args.native_pull
    main_resource = args.main_resource_outcome or page_titles
    if args.native_pull:
        selected_lock, selected_build, selected_evidence, schema = (
            MAIN_RESOURCE_LOCK_SHA256, MAIN_RESOURCE_BUILD, NATIVE_PULL_SOURCE_EVIDENCE_SHA256, 5,
        )
        if args.scoped_favicon_base:
            selected_evidence = SCOPED_FAVICON_SOURCE_EVIDENCE_SHA256
        if args.expanded_favicon_base:
            selected_evidence = EXPANDED_FAVICON_SOURCE_EVIDENCE_SHA256
            candidate_lock = digest(args.candidate / "workspace/Cargo.lock")
            if candidate_lock in CURRENT_SOURCE_LOCKS:
                selected_lock = candidate_lock
                selected_evidence = PUBLIC_SITES_SOURCE_EVIDENCE_SHA256
    elif page_titles:
        selected_lock, selected_build, selected_evidence, schema = (
            MAIN_RESOURCE_LOCK_SHA256, MAIN_RESOURCE_BUILD, TITLE_SOURCE_EVIDENCE_SHA256, 5,
        )
    elif main_resource:
        selected_lock, selected_build, selected_evidence, schema = (
            MAIN_RESOURCE_LOCK_SHA256, MAIN_RESOURCE_BUILD, MAIN_RESOURCE_SOURCE_EVIDENCE_SHA256, 4,
        )
    elif args.routed_frames:
        selected_lock, selected_build, selected_evidence, schema = ROUTED_LOCK_SHA256, ROUTED_BUILD, ROUTED_SOURCE_EVIDENCE_SHA256, 3
    elif args.numbered_frames:
        selected_lock, selected_build, selected_evidence, schema = NUMBERED_LOCK_SHA256, NUMBERED_BUILD, NUMBERED_SOURCE_EVIDENCE_SHA256, 2
    else:
        selected_lock, selected_build, selected_evidence, schema = LOCK_SHA256, BUILD, SOURCE_EVIDENCE_SHA256, 1
    out = args.out.resolve(strict=True)
    require((ROOT / "target").resolve() in out.parents and out.is_dir() and not any(out.iterdir()),
            "the release stage must be an empty directory under target/")
    lock = args.candidate / "workspace/Cargo.lock"
    check_audit(args.audit, lock, selected_lock)
    notices = REPORTS / "release-upstream-notices"
    patched = args.candidate / "servo-src"
    source_path = out / "source-evidence.json"
    pdf_manifest = None
    if args.native_pull:
        pdf_manifest = check_native_pull_host_sources(args.candidate / "workspace", args.dev_attachment_pdf,
                                                      selected_lock in CURRENT_SOURCE_LOCKS)
    if args.expanded_favicon_base:
        source_evidence = subprocess.check_output([
            sys.executable, "-B", str(FIXTURE / "derive-expanded-favicon-source-evidence.py"),
            "--candidate", str(args.candidate),
            "--v4-stage", str(args.expanded_favicon_base),
        ])
    elif args.scoped_favicon_base:
        source_evidence = subprocess.check_output([
            sys.executable, "-B", str(FIXTURE / "derive-scoped-favicon-source-evidence.py"),
            "--candidate", str(args.candidate),
            "--native-pull-stage", str(args.scoped_favicon_base),
        ])
    elif args.native_pull:
        source_evidence = subprocess.check_output([
            sys.executable, "-B", str(FIXTURE / "derive-native-pull-source-evidence.py"),
            "--candidate", str(args.candidate),
            "--title-stage", str(args.title_stage),
        ])
    elif main_resource:
        source_evidence = subprocess.check_output([
            sys.executable, "-B", str(FIXTURE / "derive-main-resource-source-evidence.py"),
            "--candidate", str(args.candidate),
            "--archives", str(args.source_archives),
            "--servo-notice", str(args.servo_notice),
            "--upstream-notices", str(notices),
        ])
    elif args.routed_frames:
        source_evidence = subprocess.check_output([
            sys.executable, "-B", str(FIXTURE / "derive-routed-source-evidence.py"),
            "--candidate", str(args.candidate),
            "--numbered-evidence", str(ROOT / "reports/rewrite-numbered-release-source-evidence.json"),
            "--servo-archive", str(args.registry_archives / "servo-0.8.0.crate"),
            "--net-archive", str(args.source_archives / "servo-net-0.8.0.crate"),
            "--servo-notice", str(args.servo_notice),
            "--upstream-notices", str(notices),
        ])
    else:
        source_evidence = subprocess.check_output([
            sys.executable, "-B", str(FIXTURE / "verify-release-sources.py"),
            "--candidate", "syn-final",
            "--archive", str(args.registry_archives / "servo-0.8.0.crate"),
            "--notice", str(args.servo_notice),
            "--registry-archives", str(args.registry_archives),
            "--upstream-notices", str(notices),
            "--patched-sources", str(patched),
            "--source-archives", str(args.source_archives),
        ])
        source_path.write_bytes(source_evidence)
        require(digest(source_path) == SOURCE_EVIDENCE_SHA256,
                "the complete source/notice evidence differs from the reviewed replay")
        if args.numbered_frames:
            source_evidence = subprocess.check_output([
                sys.executable, "-B", str(FIXTURE / "derive-numbered-source-evidence.py"),
                "--candidate", str(args.candidate),
                "--paint-archive", str(args.source_archives / "servo-paint-api-0.8.0.crate"),
                "--servo-notice", str(args.servo_notice),
            ])
    source_path.write_bytes(source_evidence)
    require(digest(source_path) == selected_evidence,
            "the selected source evidence differs from the reviewed replay")

    staged_host = out / "cate-browser-host"
    shutil.copy2(args.host, staged_host)
    host_sha256 = digest(staged_host)
    host_notices = out / "browser-host-notices.txt"
    shutil.copyfile(args.browser_host_notices, host_notices)
    header = (
        f"Cate dependency notices\nScope: browser-host\nTarget: {TARGET}\n"
        f"Profile: dev\nBuild: {selected_build}\nCargo.lock SHA-256: {selected_lock}\n"
        f"Browser Host SHA-256: {host_sha256}\n\n"
    ).encode()
    with host_notices.open("rb") as notice_file:
        require(notice_file.read(len(header)) == header and notice_file.read(1),
                "browser host notices do not match the staged host and lockfile")
    browser_protocol = (args.candidate / "workspace/crates/cate-protocol/src/browser_host.rs").read_text()
    versions = re.findall(r'const OPEN:.* = b"CATEB\\0\\x([0-9a-f]{2})H";', browser_protocol)
    require(len(versions) == 1, "the candidate must identify its private Browser control version")
    frame_evidence = verify_frame(
        staged_host, args.frame_log, schema > 1,
        args.routed_frames or main_resource, main_resource, page_titles,
        private_protocol=args.routed_frames or main_resource,
        browser_protocol_version=int(versions[0], 16),
    )
    require(digest(staged_host) == host_sha256, "browser host changed during frame verification")
    frame_path = out / "frame-proof.json"
    write_json(frame_path, {
        "schema": schema,
        "hostSha256": host_sha256, "width": 64, "height": 64,
        "left": LEFT, "right": RIGHT, "loopback": True, **frame_evidence,
    })

    reviewed = json.loads(source_evidence)
    registry = out / "registry"
    registry.mkdir()
    patched_stage = out / "patched-sources"
    patched_stage.mkdir()
    for rows, archive_dir in (
            ([reviewed["selected_source_verified"], *reviewed["verified_registry_archives"]],
             args.registry_archives),
            (reviewed["verified_patched_sources"], args.source_archives)):
        for row in rows:
            key = f"{row['name']}-{row['version']}"
            archive = registry / f"{key}.crate"
            shutil.copyfile(archive_dir / archive.name, archive)
            require(digest(archive) == row["archive_sha256"], f"staged archive differs: {key}")
            if "source_tree_sha256" in row:
                shutil.copytree(patched / key, patched_stage / key, symlinks=True)

    staged_notices = out / "notices"
    staged_notices.mkdir()
    shutil.copyfile(args.servo_notice, staged_notices / reviewed["selected_source_verified"]["notice_sha256"])
    for path in sorted(notices.iterdir()):
        require(path.is_file() and not path.is_symlink() and digest(path) == path.name,
                f"notice input differs from its digest: {path.name}")
        shutil.copyfile(path, staged_notices / path.name)
    shutil.copyfile(lock, out / "Cargo.lock")
    shutil.copyfile(args.audit, out / "audit.json")
    receipt = out / "release.json"
    protocol = (args.candidate / "workspace/crates/cate-protocol/src/lib.rs").read_text()
    compatibility = [
        line.removeprefix("pub const COMPATIBILITY_VERSION: u32 = ").removesuffix(";")
        for line in protocol.splitlines()
        if line.startswith("pub const COMPATIBILITY_VERSION: u32 = ")
    ]
    current, = compatibility
    record = {
        "schema": 1, "build": selected_build, "target": TARGET, "compatibility": int(current),
        "candidateLockSha256": selected_lock, "hostSha256": host_sha256,
        "sourceEvidenceSha256": selected_evidence, "auditSha256": digest(out / "audit.json"),
        "frameProofSha256": digest(frame_path),
        "browserHostNoticesSha256": digest(host_notices),
    }
    if pdf_manifest is not None:
        record["boundedPdfManifestSha256"] = pdf_manifest
    if "browserProtocolVersion" in frame_evidence:
        record["browserProtocolVersion"] = frame_evidence["browserProtocolVersion"]
    write_json(receipt, record)
    print(digest(receipt))


if __name__ == "__main__":
    main()
