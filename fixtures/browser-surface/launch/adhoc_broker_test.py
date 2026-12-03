#!/usr/bin/env python3
"""Run production browser XPC in a private ad-hoc development bundle."""

import argparse
from pathlib import Path
import plistlib
import secrets
import shutil
import subprocess
import tempfile

from run import FIXTURE, ROOT, write_plist


def sign(path):
    subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", path], check=True)


def compile_fixture(contents, service):
    native = ROOT / "native/browser-broker"
    source = FIXTURE / "adhoc_broker_test.m"
    compiler = [
        "/usr/bin/xcrun", "clang", "-Wall", "-Wextra", "-Werror",
        "-mmacosx-version-min=12.0", "-I", native,
    ]
    desktop = contents / "MacOS/cate-desktop"
    broker = service / "MacOS/cate-browser-broker"
    host = contents / "MacOS/cate-browser-host"
    commands = (
        ["-fobjc-arc", source, native / "client.m", "-framework", "Foundation",
         "-framework", "Security", "-framework", "CoreVideo", "-framework", "IOSurface",
         "-lbsm", "-o", desktop],
        ["-fobjc-arc", native / "main.m", "-framework", "Foundation",
         "-framework", "Security", "-o", broker],
        ["-DCATE_BROKER_OWNED_HOST", source, "-o", host],
    )
    for arguments in commands:
        subprocess.run([*compiler, *arguments], check=True)
    return desktop, host


def test(private, compile_only):
    app = private / "Cate Dev.app"
    app.mkdir(mode=0o700)
    contents = app / "Contents"
    broker = contents / "XPCServices/CateBrowserBroker.xpc"
    service = broker / "Contents"
    write_plist(contents, f"dev.cate.development.run-{secrets.token_hex(4)}", "cate-desktop",
                "APPL", CateAllowAdHocBrowserBroker=False)
    write_plist(service, "com.cate.app.browser-broker", "cate-browser-broker", "XPC!",
                XPCService={"ServiceType": "Application"})
    desktop, host = compile_fixture(contents, service)
    if compile_only:
        print("Production browser client, broker, and harmless routed host compiled.")
        return

    for path in (host, broker, app):
        sign(path)
    subprocess.run([desktop, "--denied"], check=True, timeout=10, env={})

    plist = contents / "Info.plist"
    metadata = plistlib.loads(plist.read_bytes())
    metadata["CateAllowAdHocBrowserBroker"] = True
    development_id = metadata["CFBundleIdentifier"]
    metadata["CFBundleIdentifier"] = "com.cate.app"
    plist.write_bytes(plistlib.dumps(metadata))
    sign(app)
    subprocess.run([desktop, "--denied"], check=True, timeout=10, env={})

    metadata["CFBundleIdentifier"] = development_id
    plist.write_bytes(plistlib.dumps(metadata))
    sign(app)
    subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", app], check=True)
    unbundled = private / "UnbundledPeer"
    shutil.copy2(desktop, unbundled)
    subprocess.run([unbundled, "--denied"], check=True, timeout=10, env={})

    profile = private / "profile"
    profile.mkdir(mode=0o700)
    subprocess.run([desktop, profile], check=True, timeout=28, env={})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compile-only", action="store_true")
    args = parser.parse_args()
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="production-adhoc.", dir=target) as private:
        test(Path(private), args.compile_only)


if __name__ == "__main__":
    main()
