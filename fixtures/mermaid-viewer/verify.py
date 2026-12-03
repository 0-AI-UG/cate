#!/usr/bin/env python3
"""Verify and exercise the exact Mermaid browser bundle offline."""

import argparse
import functools
import http.server
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
PIN = ROOT / "assets/browser/diagrams/mermaid.json"
sys.dont_write_bytecode = True
sys.path.insert(0, str(PIN.parent))
from stage import mermaid_source_packages, pinned_members


def check(condition, message):
    if not condition:
        raise ValueError(message)


def stage(archive, destination, pin):
    members = pinned_members(archive, pin["archive"], pin["members"])
    packages = mermaid_source_packages(members["dist/mermaid.min.js.map"], pin)
    destination.mkdir()
    for name in ["dist/mermaid.min.js", "LICENSE"]:
        (destination / Path(name).name).write_bytes(members[name])
    return packages


def browser_probe(browser, directory, scratch):
    for name in ["probe.html", "probe.mjs"]:
        shutil.copyfile(FIXTURE / name, directory / name)
    requests = {}

    class Handler(http.server.SimpleHTTPRequestHandler):
        def end_headers(self):
            self.send_header(
                "Content-Security-Policy",
                "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; "
                "img-src data:; font-src data:; base-uri 'none'; "
                "form-action 'none'; frame-ancestors 'none'",
            )
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Referrer-Policy", "no-referrer")
            super().end_headers()

        def log_request(self, code="-", size="-"):
            requests[self.path] = int(code)

        def log_message(self, *_args):
            pass

    handler = functools.partial(Handler, directory=directory)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            result = subprocess.run(
                [
                    browser,
                    "--headless",
                    "--disable-gpu",
                    "--disable-background-networking",
                    "--disable-component-update",
                    "--disable-sync",
                    "--no-first-run",
                    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                    f"--user-data-dir={scratch / 'browser'}",
                    "--virtual-time-budget=10000",
                    "--dump-dom",
                    f"http://127.0.0.1:{server.server_port}/probe.html",
                ],
                capture_output=True,
                text=True,
                timeout=40,
            )
        finally:
            server.shutdown()
            thread.join()
    check(result.returncode == 0, f"browser failed: {result.stderr}")
    verdict = re.search(r'<output id="result">([^<]*)</output>', result.stdout)
    check(verdict and verdict[1] == "PASS", f"Mermaid probe: {verdict[1] if verdict else 'no verdict'}; {requests}")
    check(
        {url: code for url, code in requests.items() if url != "/favicon.ico"}
        == {"/probe.html": 200, "/probe.mjs": 200, "/mermaid.min.js": 200},
        f"unexpected Mermaid loopback requests: {requests}",
    )
    return requests


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="the pinned mermaid npm archive")
    parser.add_argument("--browser", help="path to a Chromium browser")
    args = parser.parse_args()
    pin = json.loads(PIN.read_bytes())
    check(pin["schema"] == 1, "unsupported Mermaid candidate descriptor")
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="mermaid-viewer-", dir=target) as path:
        root = Path(path)
        first = root / "first"
        second = root / "second"
        packages = stage(args.archive, first, pin)
        check(packages == stage(args.archive, second, pin), "Mermaid package inventory changed")
        for path in first.iterdir():
            check(path.read_bytes() == (second / path.name).read_bytes(), f"staged {path.name} differs")
        report = {
            "source": pin["source"],
            "archive": pin["archive"],
            "members": pin["members"],
            "source_count": pin["source_count"],
            "package_version_count": len(packages),
            "packages": packages,
            "repeated_staging": "identical",
        }
        if args.browser:
            report["browser"] = subprocess.check_output([args.browser, "--version"], text=True).strip()
            report["requests"] = browser_probe(args.browser, first, root)
        print(json.dumps(report, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
