#!/usr/bin/env python3
"""Render the joined range-only preview in a private local Chrome."""

import argparse
from base64 import b64encode
from hashlib import sha256
import http.server
import json
import mimetypes
from pathlib import Path
import re
import ssl
import subprocess
import tempfile
import threading

from viewer_host import HEADERS, child

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
CHUNK = 64 * 1024
HOST = "pdf-baedd11abe82a5000ccd0eb1e5fd01ad.invalid"

BUILD = """
import {readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {overlayBoundedClient} from './fixtures/pdf-viewer/client-bounded-overlay.mjs';
import {overlayWorkerManager} from './fixtures/pdf-viewer/worker-manager-overlay.mjs';
import {applyViewerRangeOverlay} from './fixtures/pdf-viewer/viewer-range-overlay.mjs';
import {makeLargeDocumentPdf} from './fixtures/pdf-viewer/large-document-fixture.mjs';
const [build, out] = process.argv.slice(1);
for (const [name, overlay] of [['pdf.mjs', overlayBoundedClient], ['pdf.worker.mjs', overlayWorkerManager]]) {
  await writeFile(join(out, name), overlay(await readFile(join(build, name), 'utf8')));
}
await writeFile(join(out, 'document.pdf'), makeLargeDocumentPdf());
await writeFile(join(out, 'viewer.mjs'),
  await applyViewerRangeOverlay(await readFile(join(build, '../web/viewer.mjs'), 'utf8')));
"""


def certify_loopback(server, scratch):
    key = scratch / "local.key"
    certificate = scratch / "local.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", f"/CN={HOST}", "-keyout", key, "-out", certificate],
                   check=True, capture_output=True)
    public = subprocess.check_output(["openssl", "x509", "-in", certificate, "-pubkey", "-noout"])
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=public,
                         capture_output=True, check=True).stdout
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(certificate, key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    return b64encode(sha256(der).digest()).decode("ascii")


def run(browser, stage, scratch, viewer):
    subprocess.run(
        ["node", "--input-type=module", "-e", BUILD, stage / "assets/browser/pdf/build", scratch],
        check=True, cwd=ROOT,
    )
    modules = {f"/{name}": HERE / name for name in
               ("bounded-preview-browser.mjs", "range-bootstrap.mjs", "range-worker.mjs",
                "bounded-viewer-browser.mjs", "large-document-fixture.mjs")}
    modules.update({f"/build/{name}": scratch / name for name in ("pdf.mjs", "pdf.worker.mjs")})
    if viewer:
        modules["/web/viewer.mjs"] = scratch / "viewer.mjs"
        for name in ("viewer-range-overlay.mjs", "range-bootstrap.mjs"):
            modules[f"/web/{name}"] = HERE / name
        manifest = (stage / "assets/manifest.json").read_bytes()
        pin = json.loads((ROOT / "assets/browser/pdf/bundle.json").read_bytes())
        if sha256(manifest).hexdigest() != pin["overlay_sha256"]:
            raise ValueError("PDF stage manifest differs from the pinned bundle")
        assets = {
            item["path"].removeprefix("assets/browser/pdf"): (stage / item["path"], item["sha256"])
            for item in json.loads(manifest)["assets"] if item["path"].startswith("assets/browser/pdf/")
        }
    document = scratch / "document.pdf"
    total = document.stat().st_size
    done = threading.Event()
    verdict = []
    requests = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def reply(self, status, mime, body, content_range=None):
            self.send_response(status)
            for key, value in HEADERS.items():
                self.send_header(key, value)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(body)))
            if content_range:
                self.send_header("Content-Range", content_range)
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            route = self.path.split("?", 1)[0]
            if self.path == "/" and not viewer:
                self.reply(200, "text/html", b'<script type="module" src="/bounded-preview-browser.mjs"></script>')
            elif self.path in modules:
                self.reply(200, "text/javascript", modules[self.path].read_bytes())
            elif viewer and route in assets:
                path, digest = assets[route]
                body = path.read_bytes()
                if sha256(body).hexdigest() != digest:
                    raise ValueError(f"PDF viewer asset differs from its pin: {route}")
                if route == "/web/viewer.html":
                    body += b'<script type="module" src="/bounded-viewer-browser.mjs"></script>'
                mime = mimetypes.guess_type(route)[0] or "application/octet-stream"
                self.reply(200, mime, body)
            elif self.path == "/document.pdf":
                span = self.headers.get("Range", "")
                match = re.fullmatch(r"bytes=(\d{1,9})-(\d{1,9})", span)
                requests.append(span)
                if not match:
                    self.send_error(416)
                    return
                begin, last = map(int, match.groups())
                if not (begin <= last < total and last - begin < CHUNK):
                    self.send_error(416)
                    return
                with document.open("rb") as pdf:
                    pdf.seek(begin)
                    body = pdf.read(last - begin + 1)
                self.reply(206, "application/pdf", body, f"bytes {begin}-{last}/{total}")
            else:
                self.send_error(404)

        def do_POST(self):
            size = int(self.headers.get("Content-Length", "0"))
            if self.path != "/result" or not 0 < size <= 4096:
                self.send_error(400)
                return
            verdict.append(json.loads(self.rfile.read(size)))
            self.reply(204, "text/plain", b"")
            done.set()

        def log_message(self, *_args):
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        if viewer:
            cert_pin = certify_loopback(server, scratch)
            flags = [
                "--no-proxy-server",
                f"--host-resolver-rules=MAP {HOST}:443 127.0.0.1:{server.server_port}, MAP * ~NOTFOUND",
                f"--ignore-certificate-errors-spki-list={cert_pin}",
            ]
            url = f"https://{HOST}/web/viewer.html?file=/document.pdf&catePreview=large"
        else:
            flags = ["--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"]
            url = f"http://127.0.0.1:{server.server_port}/"
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            with (scratch / "browser.log").open("w+") as log, child([
                str(browser.resolve(strict=True)), "--headless", "--disable-gpu",
                "--js-flags=--expose-gc", "--disable-background-networking", "--disable-component-update",
                "--disable-sync", "--no-first-run", *flags, f"--user-data-dir={scratch}/profile", url,
            ], stdout=log, stderr=subprocess.STDOUT) as process:
                if not done.wait(timeout=30):
                    log.seek(0)
                    raise RuntimeError(f"Chrome probe timed out ({process.poll()}): {log.read()[-1800:]}")
        finally:
            server.shutdown()
            thread.join()
    result, = verdict
    if "error" in result:
        raise RuntimeError(result["error"])
    if viewer:
        ranges = [tuple(map(int, re.fullmatch(r"bytes=(\d+)-(\d+)", span).groups())) for span in requests]
        transferred = sum(end - start + 1 for start, end in ranges)
        if len(ranges) < 2 or transferred >= 1024 * 1024:
            raise RuntimeError(f"unexpected viewer range traffic: {requests}")
        result.update(ranges=ranges, transferredBytes=transferred)
    elif sorted(requests) != sorted(f"bytes={start}-{end-1}" for start, end in result["ranges"]):
        raise RuntimeError(f"browser and server range receipts differ: {requests}")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True, type=Path)
    parser.add_argument("--stage", required=True, type=Path)
    parser.add_argument("--viewer", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pdf-bounded-browser-", dir=ROOT / "target") as path:
        print(json.dumps(run(args.browser, args.stage.resolve(), Path(path), args.viewer), indent=2))
