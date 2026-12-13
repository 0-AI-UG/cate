#!/usr/bin/env python3
"""Run the app-scoped XPC surface fixture using a private, ad hoc signed bundle."""

import argparse
from contextlib import nullcontext
import json
import plistlib
import re
import shutil
import subprocess
import tempfile
import uuid
from pathlib import Path

from connector import PAGES, STORAGE_PAGES, STORAGE_PEER_PAGE, TITLES, connector


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[2]
RELOAD_WITNESS = "Servo reloaded the existing WebView at the same admitted navigation."
MEMORY_REOPEN_WITNESS = "Servo explicitly retired and reopened the manual slot while preserving the original unsaved form."

def browser_limit(name):
    source = (ROOT / "crates/cate-model/src/browser.rs").read_text(encoding="utf-8")
    limit, = re.findall(rf"^pub const {name}: usize = ([0-9_]+);$", source, re.M)
    return int(limit)


def write_plist(contents, identifier, executable, kind, **extra):
    (contents / "MacOS").mkdir(parents=True)
    (contents / "Info.plist").write_bytes(
        plistlib.dumps(
            {
                "CFBundleExecutable": executable,
                "CFBundleIdentifier": identifier,
                "CFBundlePackageType": kind,
                "CFBundleVersion": "1",
                **extra,
            }
        )
    )


def build_and_run(private, candidate, frames, routed, history, titles, pdf_stage, pdf_scan,
                  browser_protocol_version, workflow_isolation=False, memory_retention=False,
                  shadow_lifecycle=0, page_editing=False):
    application = private / "Probe.app"
    app_contents = application / "Contents"
    broker = app_contents / "XPCServices/Broker.xpc"
    broker_contents = broker / "Contents"
    app_id = f"com.cate.fixture.surface-launch.{uuid.uuid4().hex}"
    broker_id = f"{app_id}.broker"
    write_plist(app_contents, app_id, "Probe", "APPL")
    write_plist(
        broker_contents,
        broker_id,
        "Broker",
        "XPC!",
        XPCService={"ServiceType": "Application"},
    )
    profile = private / "profile"
    profile.mkdir(mode=0o700)
    storage = routed is not None and routed.storage
    isolated_profile = private / "isolated-profile"
    if storage:
        isolated_profile.mkdir(mode=0o700)
    producer = app_contents / "MacOS/Producer"
    desktop = app_contents / "MacOS/Probe"
    config = {
        "APP_ID": app_id,
        "BROKER_ID": broker_id,
        "HOST_PATH": str(candidate) if candidate else "",
        "PDF_STAGE_PATH": str(pdf_stage) if pdf_stage else "",
        "PDF_SCAN_PATH": str(pdf_scan) if pdf_scan else "",
        "PROFILE_PATH": str(profile),
        "ISOLATED_PROFILE_PATH": str(isolated_profile) if storage else "",
        "SYNTHETIC_PATH": str(producer),
        "ROUTED_FIRST_URL": routed.url(routed.first_page) if routed else "",
        "ROUTED_SECOND_URL": routed.url(PAGES[1]) if routed else "",
        "ROUTED_FIRST_TITLE": TITLES[0],
        "ROUTED_SECOND_TITLE": TITLES[1],
        "ROUTED_STORAGE_PEER_URL": routed.url(STORAGE_PEER_PAGE) if storage else "",
        "ROUTED_STORAGE_REOPEN_URL": routed.url(STORAGE_PAGES[1]) if storage else "",
        "ROUTED_STORAGE_ISOLATION_URL": routed.url(STORAGE_PAGES[2]) if storage else "",
        "RELOAD_WITNESS": RELOAD_WITNESS,
        "MEMORY_REOPEN_WITNESS": MEMORY_REOPEN_WITNESS,
    }
    (private / "launch-config.h").write_text(
        "".join(
            f"#define {key} {json.dumps(value, ensure_ascii=False)}\n"
            for key, value in config.items()
        ) + f"#define CHECK_FRAME_LIFECYCLE {int(frames)}\n"
        + f"#define BROWSER_PROTOCOL_VERSION {browser_protocol_version}\n"
        + f"#define CHECK_ROUTED_FRAMES {int(routed is not None)}\n"
        + f"#define CHECK_PDF_FRAMES {int(pdf_stage is not None)}\n"
        + f"#define CHECK_HISTORY {int(history)}\n"
        + f"#define CHECK_TITLES {int(titles)}\n"
        + f"#define CHECK_CHANGED_PAINT {int(routed is not None and routed.paint_gate is not None)}\n"
        + f"#define CHECK_SCROLL {int(routed is not None and routed.scroll)}\n"
        + f"#define CHECK_CLICK {int(routed is not None and routed.click)}\n"
        + f"#define CHECK_NAVIGATION {int(routed is not None and routed.navigation)}\n"
        + f"#define CHECK_KEYBOARD {int(routed is not None and routed.keyboard)}\n"
        + f"#define CHECK_KEY_PRESSES {int(routed is not None and routed.key_presses)}\n"
        + f"#define CHECK_PAGE_EDITING {int(page_editing)}\n"
        + f"#define CHECK_WEBSITE_STORAGE {int(storage)}\n"
        + f"#define CHECK_FORCE_RELOAD {int(routed is not None and routed.force_reload)}\n"
        + f"#define CHECK_PAGE_CONTROLS {int(routed is not None and routed.page_controls)}\n"
        + f"#define CHECK_WORKFLOW_ISOLATION {int(workflow_isolation)}\n"
        + f"#define CHECK_MEMORY_RETENTION {int(memory_retention)}\n"
        + f"#define CHECK_SHADOW_LIFECYCLE {shadow_lifecycle}\n"
        + f"#define MAX_BROWSER_URL_BYTES {browser_limit('MAX_BROWSER_URL_BYTES')}\n"
        + f"#define MAX_BROWSER_TITLE_BYTES {browser_limit('MAX_BROWSER_TITLE_BYTES')}\n",
        encoding="utf-8",
    )
    compiler = [
        "xcrun", "clang", "-fobjc-arc", "-Wall", "-Wextra", "-Werror", "-I", str(private),
    ]
    frameworks = [
        "-framework", "Foundation", "-framework", "CoreVideo", "-framework", "IOSurface",
        "-framework", "Metal", "-framework", "OpenGL", "-lbsm",
    ]
    for source, executable, definitions in (
        (FIXTURE.parent / "iosurface_mach.m", producer, []),
        (FIXTURE / "broker.m", desktop, []),
        (FIXTURE / "broker.m", broker_contents / "MacOS/Broker", ["-DIS_BROKER"]),
    ):
        subprocess.run(
            [*compiler, *definitions, source, *frameworks, "-o", executable],
            check=True,
        )
    for nested in (producer, broker, application):
        subprocess.run(["codesign", "--sign", "-", "--force", nested], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", application], check=True)

    try:
        timeout = 100 if storage else (70 if frames or routed else 40)
        result = subprocess.run(
            [desktop], timeout=timeout,
            env=routed.environment() if routed else None,
            pass_fds=routed.inherited_fds() if routed else (),
            stdout=subprocess.PIPE if routed and not pdf_stage else None,
            text=True,
        )
        if result.stdout is not None:
            print(result.stdout, end="", flush=True)
        result.check_returncode()
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
        if routed:
            routed.report_failure()
        raise
    if pdf_stage:
        with routed.lock:
            if routed.dials != routed.preflight or routed.errors:
                raise RuntimeError("the PDF viewer contacted the workspace connector")
        print("The PDF viewer made no workspace connector requests.")
    elif routed:
        witnesses = result.stdout.splitlines()
        routed.check_pages(RELOAD_WITNESS in witnesses or MEMORY_REOPEN_WITNESS in witnesses)
    unbundled = private / "UnbundledProbe"
    shutil.copy2(desktop, unbundled)
    subprocess.run([unbundled, "--outside-bundle"], check=True, timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, help="optional audited cate-browser-host candidate")
    parser.add_argument("--browser-protocol-version", type=int, choices=range(3, 6), default=5)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--frames", action="store_true", help="verify the numbered frame lifecycle")
    mode.add_argument("--routed-frames", action="store_true", help="verify routed WebView pages")
    mode.add_argument("--pdf-stage", type=Path, help="verify PDF frames with this admitted asset stage")
    parser.add_argument("--pdf-scan", type=Path, help="four-color scanned PDF from the PDF viewer fixture")
    witness = parser.add_mutually_exclusive_group()
    witness.add_argument("--routed-history", action="store_true",
                         help="require the routed renderer and its loaded-document frame receipts")
    witness.add_argument("--routed-titles", action="store_true",
                         help="require exact document titles on both routed frame receipts")
    witness.add_argument("--routed-websocket", action="store_true", help="also verify the routed WebSocket")
    witness.add_argument("--routed-changed-paint", action="store_true",
                         help="verify a changed-only frame on the same routed page")
    witness.add_argument("--routed-scroll", action="store_true",
                         help="verify wheel input and changed pixels on the same routed page")
    witness.add_argument("--routed-click", action="store_true",
                         help="verify button activation and changed pixels on the same routed page")
    witness.add_argument("--routed-navigation", action="store_true",
                         help="verify routed same-tab anchor navigation and generation adoption")
    witness.add_argument("--routed-keyboard", action="store_true",
                         help="verify ASCII, Unicode, editing, and keyboard form submission")
    witness.add_argument("--routed-key-presses", action="store_true",
                         help="verify the keyboard form with select all, copy, cut and paste")
    witness.add_argument("--routed-page-editing", action="store_true",
                         help="also verify undo in a field and typing and pasting in an editable element")
    witness.add_argument("--routed-website-storage", action="store_true",
                         help="verify cookies, localStorage and IndexedDB across child relaunches and profiles")
    witness.add_argument("--routed-force-reload", action="store_true",
                         help="verify that Force Reload fetches a fresh cacheable document")
    witness.add_argument("--routed-page-controls", action="store_true",
                         help="verify pointer, console, confirmation and file chooser against a live page")
    args = parser.parse_args()
    candidate = args.host.resolve(strict=True) if args.host else None
    if candidate and not candidate.is_file():
        parser.error("--host must identify a browser host executable")
    if (args.frames or args.routed_frames or args.pdf_stage) and not candidate:
        parser.error("frame modes require --host")
    if bool(args.pdf_stage) != bool(args.pdf_scan):
        parser.error("--pdf-stage and --pdf-scan must be supplied together")
    pdf_stage = args.pdf_stage.resolve(strict=True) if args.pdf_stage else None
    pdf_scan = args.pdf_scan.resolve(strict=True) if args.pdf_scan else None
    if pdf_stage and (not pdf_stage.is_dir() or not pdf_scan.is_file()):
        parser.error("PDF mode requires a stage directory and a scanned PDF file")
    if args.routed_history and not args.routed_frames:
        parser.error("--routed-history requires --routed-frames")
    if args.routed_titles and not args.routed_frames:
        parser.error("--routed-titles requires --routed-frames")
    if args.routed_websocket and not args.routed_frames:
        parser.error("--routed-websocket requires --routed-frames")
    if args.routed_changed_paint and not args.routed_frames:
        parser.error("--routed-changed-paint requires --routed-frames")
    if args.routed_scroll and not args.routed_frames:
        parser.error("--routed-scroll requires --routed-frames")
    if args.routed_click and not args.routed_frames:
        parser.error("--routed-click requires --routed-frames")
    if args.routed_navigation and not args.routed_frames:
        parser.error("--routed-navigation requires --routed-frames")
    if args.routed_keyboard and not args.routed_frames:
        parser.error("--routed-keyboard requires --routed-frames")
    if args.routed_key_presses and not args.routed_frames:
        parser.error("--routed-key-presses requires --routed-frames")
    if args.routed_page_editing and not args.routed_frames:
        parser.error("--routed-page-editing requires --routed-frames")
    if args.routed_website_storage and not args.routed_frames:
        parser.error("--routed-website-storage requires --routed-frames")
    if args.routed_force_reload and not args.routed_frames:
        parser.error("--routed-force-reload requires --routed-frames")
    if args.routed_page_controls and not args.routed_frames:
        parser.error("--routed-page-controls requires --routed-frames")
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="xpc-launch.", dir=target) as private:
        context = (
            connector(websocket=args.routed_websocket, changed_paint=args.routed_changed_paint,
                      scroll=args.routed_scroll, click=args.routed_click,
                      navigation=args.routed_navigation, keyboard=args.routed_keyboard,
                      key_presses=args.routed_key_presses or args.routed_page_editing,
                      storage=args.routed_website_storage, force_reload=args.routed_force_reload,
                      page_controls=args.routed_page_controls)
            if args.routed_frames or pdf_stage else nullcontext()
        )
        with context as routed:
            build_and_run(Path(private), candidate, args.frames, routed,
                          args.routed_history or args.routed_titles, args.routed_titles,
                          pdf_stage, pdf_scan, args.browser_protocol_version,
                          page_editing=args.routed_page_editing)


if __name__ == "__main__":
    main()
