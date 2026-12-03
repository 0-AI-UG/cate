#!/usr/bin/env python3
"""Stage and check the pinned PDF.js viewer using a supplied release archive."""

import argparse
import functools
import hashlib
import http.server
import json
import mimetypes
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import zlib


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "assets/browser/pdf"))
from stage import MANIFEST, PAYLOAD, TARGET, check, read_descriptor, stage


def encode_pdf(objects):
    pdf = b"%PDF-1.4\n"
    offsets = []
    for index, obj in enumerate(objects, start=1):
        offsets.append(f"{len(pdf):010d} 00000 n \n".encode())
        pdf += f"{index} 0 obj\n".encode() + obj + b"\nendobj\n"
    return pdf + (
        f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode()
        + b"".join(offsets)
        + f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{len(pdf)}\n%%EOF\n".encode()
    )


def test_pdf():
    contents = b"BT /F1 24 Tf 24 110 Td (Local PDF.js) Tj ET\n"
    return encode_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 160] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        b"<< /Length " + str(len(contents)).encode() + b" >>\nstream\n" + contents + b"endstream",
    ])


def scanned_pdf():
    contents = b"q 48 0 0 48 0 0 cm /Scan Do Q\n"
    pixels = zlib.compress(bytes((240, 32, 64, 16, 208, 96, 40, 80, 224, 248, 216, 32)))
    return encode_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 48 48] /Resources << /XObject << /Scan 4 0 R >> >> /Contents 5 0 R >>",
        b"<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 /ColorSpace /DeviceRGB "
        b"/Filter /FlateDecode /Interpolate false /Length " + str(len(pixels)).encode()
        + b" >>\nstream\n" + pixels + b"\nendstream",
        b"<< /Length " + str(len(contents)).encode() + b" >>\nstream\n" + contents + b"endstream",
    ])


def browser_probe(browser, stage_dir, scratch):
    for name in ["probe.html", "probe.mjs"]:
        shutil.copyfile(FIXTURE / name, stage_dir / name)
    (stage_dir / "fixture.pdf").write_bytes(test_pdf())
    (stage_dir / "scan.pdf").write_bytes(scanned_pdf())

    requests = {}
    completed = threading.Event()
    verdict = []

    class Handler(http.server.SimpleHTTPRequestHandler):
        def end_headers(self):
            self.send_header("Cache-Control", "no-store")
            self.send_header(
                "Content-Security-Policy",
                "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; "
                "connect-src 'self'; style-src 'self' 'unsafe-inline'; font-src blob:; img-src 'self' data:",
            )
            super().end_headers()

        def log_request(self, code="-", size="-"):
            requests[self.path] = int(code)

        def log_message(self, *_args):
            pass

        def do_POST(self):
            if self.path != "/result" or not 0 < int(self.headers.get("Content-Length", 0)) < 4096:
                self.send_error(400)
                return
            verdict.append(self.rfile.read(int(self.headers["Content-Length"])).decode())
            self.send_response(204)
            self.end_headers()
            completed.set()

    mimetypes.add_type("application/javascript", ".mjs")
    handler = functools.partial(Handler, directory=stage_dir)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            with (scratch / "browser.log").open("w+") as log, subprocess.Popen(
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
                    f"http://127.0.0.1:{server.server_port}/probe.html",
                ],
                stdout=log,
                stderr=subprocess.STDOUT,
            ) as process:
                try:
                    deadline = time.monotonic() + 25
                    while process.poll() is None and time.monotonic() < deadline:
                        if completed.wait(0.2):
                            break
                    log.seek(0)
                    check(completed.is_set(), f"browser probe timed out: {requests}; {log.read()[-1500:]}")
                finally:
                    if process.poll() is None:
                        process.terminate()
                        try:
                            process.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            process.kill()
        finally:
            server.shutdown()
            thread.join()
    check(verdict == ["PASS"], f"browser probe failed: {verdict}; {requests}")
    check(all(status == 200 for url, status in requests.items() if url not in {"/favicon.ico", "/result"}), f"missing assets: {requests}")
    for path in ["/build/pdf.worker.mjs", "/web/standard_fonts/LiberationSans-Regular.ttf", "/fixture.pdf", "/scan.pdf"]:
        check(requests.get(path) == 200, f"missing renderer request: {path}")
    return requests


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="the official pinned PDF.js distribution ZIP")
    parser.add_argument("font_source", type=Path, help="the exact original Liberation 1.07.4 source archive")
    parser.add_argument("font_debian_source", type=Path, help="the corresponding Debian Liberation source packaging archive")
    parser.add_argument("--browser", help="path to a Chromium browser for the isolated loopback probe")
    parser.add_argument("--browser-host", type=Path, help="path to the isolated browser host for the complete viewer probe")
    args = parser.parse_args()
    if args.browser_host and not args.browser:
        parser.error("--browser-host requires --browser")
    descriptor = read_descriptor()
    TARGET.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="pdf-viewer-", dir=TARGET) as path:
        scratch = Path(path)
        inputs = (args.archive, args.font_source, args.font_debian_source)
        first = stage(*inputs, scratch / "first")
        check(first == stage(*inputs, scratch / "second"), "staged asset bytes changed between runs")
        check((scratch / "first" / MANIFEST).read_bytes() == (scratch / "second" / MANIFEST).read_bytes(), "manifest bytes changed between runs")
        report = {
            "distribution": descriptor["distribution"],
            "font_source": descriptor["font_source"],
            "font_debian_source": descriptor["font_debian_source"],
            **first,
            "repeated_staging": "identical",
        }
        if args.browser:
            report["browser"] = subprocess.check_output([args.browser, "--version"], text=True).strip()
            report["loopback_requests"] = browser_probe(args.browser, scratch / "first" / PAYLOAD, scratch)
        if args.browser_host:
            from viewer_host import verify_viewer

            host = args.browser_host.resolve()
            with host.open("rb") as executable:
                host_sha256 = hashlib.file_digest(executable, "sha256").hexdigest()
            result, requests = verify_viewer(
                args.browser, str(host), scratch / "second", scratch, scanned_pdf()
            )
            report["host_viewer"] = {**json.loads(result), "host_sha256": host_sha256, "requests": requests}
        print(json.dumps(report, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
