#!/usr/bin/env python3
"""Verify the pinned MathJax SVG components and exercise them offline."""

import argparse
import functools
import hashlib
import http.server
import io
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import threading
import time


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
ASSETS = ROOT / "assets/browser/diagrams"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def stage(archives, directory, pin):
    tree = {}
    for name, source in archives.items():
        package = pin["inputs"][name]
        with source.open("rb") as archive:
            data = archive.read(package["bytes"] + 1)
        require(
            len(data) == package["bytes"] and sha256(data) == package["sha256"],
            f"{name} archive differs from the pin",
        )
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
            for asset, digest in package["members"].items():
                member = archive.getmember(f"package/{asset}")
                require(member.isfile(), f"expected archive file {asset}")
                body = archive.extractfile(member).read()
                require(sha256(body) == digest, f"{name}/{asset} digest mismatch")
                relative = f"{name}/{asset}"
                destination = directory / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes(body)
                tree[relative] = digest
    notice = pin["stix_notice"]
    text = (ASSETS / notice["file"]).read_bytes()
    require(sha256(text) == notice["sha256"], "STIX notice digest mismatch")
    (directory / "font" / notice["file"]).write_bytes(text)
    tree[f"font/{notice['file']}"] = notice["sha256"]
    require(sha256(json.dumps(tree, sort_keys=True).encode()) == pin["tree_sha256"], "staged MathJax tree digest mismatch")
    return tree


def probe(browser, directory, scratch, tree):
    requests, verdict = {}, []
    complete = threading.Event()
    fixture_files = {"/probe.html", "/configure.js", "/probe.js"}
    allowed = fixture_files | {f"/{path}" for path in tree}
    for path in fixture_files:
        name = path.removeprefix("/")
        shutil.copyfile(FIXTURE / name, directory / name)

    class Handler(http.server.SimpleHTTPRequestHandler):
        def end_headers(self):
            self.send_header(
                "Content-Security-Policy",
                "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; "
                "connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            )
            self.send_header("X-Content-Type-Options", "nosniff")
            super().end_headers()

        def log_request(self, code="-", size="-"):
            requests[self.path] = int(code)

        def log_message(self, *_args):
            pass

        def do_POST(self):
            length = int(self.headers.get("Content-Length", 0))
            if self.path != "/result" or not 0 < length <= 4096:
                self.send_error(400)
                return
            verdict.append(self.rfile.read(length).decode())
            self.send_response(204)
            self.end_headers()
            complete.set()

    handler = functools.partial(Handler, directory=directory)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        server.timeout = 0.2
        with (scratch / "browser.log").open("w+") as log, subprocess.Popen(
            [
                browser, "--headless", "--disable-gpu", "--disable-background-networking",
                "--disable-component-update", "--disable-sync", "--no-first-run",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                f"--user-data-dir={scratch / 'browser'}",
                f"http://127.0.0.1:{server.server_port}/probe.html",
            ],
            stdout=log,
            stderr=subprocess.STDOUT,
        ) as process:
            try:
                deadline = time.monotonic() + 25
                while not complete.is_set() and process.poll() is None and time.monotonic() < deadline:
                    server.handle_request()
                log.seek(0)
                require(complete.is_set(), f"MathJax startup timed out: {requests}; {log.read()[-1500:]}")
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
    require(verdict == ["PASS"], f"MathJax probe failed: {verdict}; {requests}")
    assets = {url: code for url, code in requests.items() if url not in {"/favicon.ico", "/result"}}
    require(all(url in allowed and code == 200 for url, code in assets.items()), f"unexpected asset request: {assets}")
    require("/font/svg.js" in assets, "STIX2 SVG font was not requested")
    glyphs = {f"/font/svg/dynamic/{name}.js" for name in ("calligraphic", "cyrillic", "fraktur")}
    require(glyphs <= assets.keys(), f"missing dynamic STIX2 glyphs: {glyphs - assets.keys()}")
    return requests


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mathjax", type=Path, help="the pinned MathJax distribution archive")
    parser.add_argument("stix", type=Path, help="the pinned MathJax STIX2 font archive")
    parser.add_argument("--browser", help="path to a Chromium browser")
    args = parser.parse_args()
    pin = json.loads((ASSETS / "mathjax.json").read_bytes())
    require(pin["schema"] == 1, "unsupported MathJax pin")
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="mathjax-viewer-", dir=target) as path:
        scratch = Path(path)
        archives = {"mathjax": args.mathjax, "font": args.stix}
        first, second = scratch / "first", scratch / "second"
        tree = stage(archives, first, pin)
        require(tree == stage(archives, second, pin), "staged MathJax assets changed")
        for name in tree:
            require((first / name).read_bytes() == (second / name).read_bytes(), f"staged {name} differs")
        report = {
            "inputs": pin["inputs"],
            "stix_notice": pin["stix_notice"],
            "tree_sha256": pin["tree_sha256"],
            "files": len(tree),
            "repeated_staging": "identical",
        }
        if args.browser:
            report["browser"] = subprocess.check_output([args.browser, "--version"], text=True).strip()
            report["requests"] = probe(args.browser, first, scratch, tree)
        print(json.dumps(report, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
