#!/usr/bin/env python3
"""Characterize the pinned PDF.js range transport in an isolated local Chrome."""

import argparse
import hashlib
import http.server
import json
from pathlib import Path
import re
import subprocess
import tempfile
import threading

from viewer_host import HEADERS, child


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
PADDING = 24 * 1024 * 1024
MAX_RANGE = 1024 * 1024


def virtual_pdf():
    content = b"1 0 0 rg 0 0 48 48 re f\n"
    objects = (
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 48 48] /Resources << >> /Contents 4 0 R >>",
        b"<< /Length %d >>\nstream\n" % len(content) + content + b"endstream",
    )
    prefix = b"%PDF-1.4\n"
    offsets = []
    for number, obj in enumerate(objects, 1):
        offsets.append(len(prefix))
        prefix += b"%d 0 obj\n" % number + obj + b"\nendobj\n"
    offsets.append(len(prefix))
    prefix += b"5 0 obj\n<< /Length %d >>\nstream\n" % PADDING
    suffix = b"\nendstream\nendobj\n"
    xref = len(prefix) + PADDING + len(suffix)
    suffix += b"xref\n0 6\n0000000000 65535 f \n"
    suffix += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    suffix += b"trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % xref
    suffix_start = len(prefix) + PADDING
    return prefix, suffix_start, suffix


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stage", required=True, type=Path)
    parser.add_argument("--browser", required=True, type=Path)
    args = parser.parse_args()

    pinned = json.loads((ROOT / "assets/browser/pdf/bundle.json").read_bytes())
    manifest = (args.stage / "assets/manifest.json").read_bytes()
    if hashlib.sha256(manifest).hexdigest() != pinned["overlay_sha256"]:
        raise ValueError("PDF stage manifest differs from the pinned overlay")
    digests = {item["path"]: item["sha256"] for item in json.loads(manifest)["assets"]}
    script = "text/javascript; charset=utf-8"
    files = {
        "/": ("text/html; charset=utf-8", b'<script type="module" src="/range-retention.mjs"></script>'),
        "/range-retention.mjs": (script, (FIXTURE / "range-retention.mjs").read_bytes()),
        "/range-worker.mjs": (script, (FIXTURE / "range-worker.mjs").read_bytes()),
    }
    for name in ("pdf.mjs", "pdf.worker.mjs"):
        path = "assets/browser/pdf/build/" + name
        data = (args.stage / path).read_bytes()
        if hashlib.sha256(data).hexdigest() != digests[path]:
            raise ValueError(f"PDF stage differs from its pin for {name}")
        files["/build/" + name] = script, data

    prefix, suffix_start, suffix = virtual_pdf()
    total = suffix_start + len(suffix)
    verdict = []
    finished = threading.Event()

    class Handler(http.server.BaseHTTPRequestHandler):
        def end_headers(self):
            for name, value in HEADERS.items():
                self.send_header(name, value)
            super().end_headers()

        def do_GET(self):
            if self.path in files:
                mime, body = files[self.path]
                self.send_response(200)
                self.send_header("Content-Type", mime)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            if self.path not in {"/document.pdf", "/document.pdf?hold"}:
                self.send_error(404)
                return
            match = re.fullmatch(r"bytes=(\d{1,9})-(\d{1,9})", self.headers.get("Range", ""))
            if not match:
                self.send_error(416)
                return
            begin, last = map(int, match.groups())
            if not (begin <= last < total and last - begin < MAX_RANGE):
                self.send_error(416)
                return
            self.send_response(206)
            self.send_header("Content-Type", "application/pdf")
            self.send_header("Content-Range", f"bytes {begin}-{last}/{total}")
            self.send_header("Content-Length", str(last - begin + 1))
            self.end_headers()
            if self.path.endswith("?hold"):
                finished.wait(timeout=20)
                return
            end = last + 1
            self.wfile.write(prefix[begin:end])
            self.wfile.write(bytes(max(0, min(end, suffix_start) - max(begin, len(prefix)))))
            self.wfile.write(suffix[max(0, begin - suffix_start):max(0, end - suffix_start)])

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            if self.path != "/result" or not 0 < length <= 4096:
                self.send_error(400)
                return
            verdict.append(json.loads(self.rfile.read(length)))
            self.send_response(204)
            self.end_headers()
            finished.set()

        def log_message(self, *_args):
            pass

    with tempfile.TemporaryDirectory(prefix="pdf-range-", dir=ROOT / "target") as scratch:
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            try:
                with (Path(scratch) / "browser.log").open("w+") as log, child([
                    str(args.browser.resolve(strict=True)), "--headless", "--disable-gpu",
                    "--js-flags=--expose-gc",
                    "--disable-background-networking", "--disable-component-update", "--disable-sync",
                    "--no-first-run", "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                    f"--user-data-dir={scratch}/profile", f"http://127.0.0.1:{server.server_port}/",
                ], stdout=log, stderr=subprocess.STDOUT) as browser:
                    if not finished.wait(timeout=25):
                        log.seek(0)
                        raise RuntimeError(f"Chrome probe timed out ({browser.poll()}): {log.read()[-1500:]}")
            finally:
                server.shutdown()
                thread.join()

    if "error" in verdict[0]:
        raise RuntimeError(verdict[0]["error"])
    print(json.dumps(verdict[0], indent=2))


if __name__ == "__main__":
    main()
