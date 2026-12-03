"""Drive the complete pinned viewer through the real host's PDF control pipe."""

from collections import Counter
from contextlib import contextmanager
import http.server
import os
from pathlib import Path
import re
import select
import struct
import subprocess
import threading
import time


VIEWER = "/web/viewer.html?file=/document.pdf"
CHUNK = 1024 * 1024
MIME = (
    None, "application/pdf", "text/html; charset=utf-8", "text/javascript; charset=utf-8",
    "text/css; charset=utf-8", "image/svg+xml", "image/gif", "application/wasm",
    "application/json", "application/octet-stream", "application/octet-stream", "font/ttf",
    "application/octet-stream", "application/octet-stream",
)
HEADERS = {
    "Content-Security-Policy": "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; "
    "worker-src 'self'; connect-src 'self'; style-src 'self' 'unsafe-inline'; "
    "img-src 'self' data:; font-src 'self' blob: data:; base-uri 'none'; "
    "form-action 'none'; frame-ancestors 'none'",
    "Referrer-Policy": "no-referrer",
    "X-Content-Type-Options": "nosniff",
    "Cache-Control": "no-store",
}


@contextmanager
def child(arguments, **kwargs):
    with subprocess.Popen(arguments, **kwargs) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()


class PdfPipe:
    def __init__(self, process, document):
        self.process = process
        self.lock = threading.Lock()
        bootstrap = b"CATEB\0\x04H" + os.urandom(32)
        process.stdin.write(bootstrap)
        if self.read(40) != bootstrap[:7] + b"A" + bootstrap[8:]:
            raise ValueError("PDF host refused private bootstrap")
        process.stdin.write(b"\x02" + struct.pack(">Q", len(document)) + document)
        if self.read(1) != b"\0":
            raise ValueError("PDF host refused document capture")
        self.origin = self.read(43)
        if re.fullmatch(rb"cate-pdf://[0-9a-f]{32}", self.origin) is None:
            raise ValueError("PDF host returned an invalid origin")

    def read(self, size):
        received = bytearray()
        deadline = time.monotonic() + 5
        while len(received) < size:
            if not select.select([self.process.stdout], [], [], max(0, deadline - time.monotonic()))[0]:
                raise TimeoutError("PDF host response timed out")
            chunk = os.read(self.process.stdout.fileno(), size - len(received))
            if not chunk:
                raise EOFError("PDF host closed its pipe")
            received.extend(chunk)
        return bytes(received)

    def resource(self, path, offset, length):
        if not path.isascii() or len(path) + len(self.origin) > 1024:
            return 2, None, 0, b""
        url = self.origin + path.encode("ascii")
        with self.lock:
            self.process.stdin.write(
                b"\x03" + self.origin + struct.pack(">BH", path == VIEWER, len(url))
                + url + struct.pack(">QI", offset, length)
            )
            status = self.read(1)[0]
            if status != 0:
                return status, None, 0, b""
            mime, total, size = struct.unpack(">BQI", self.read(13))
            if not 0 < mime < len(MIME) or size != min(length, total - offset):
                raise ValueError("invalid PDF resource response")
            return status, MIME[mime], total, self.read(size)

    def close(self):
        with self.lock:
            self.process.stdin.write(b"\x04" + self.origin)
            if self.read(1) != b"\0":
                raise ValueError("PDF host did not close the capture")


def verify_viewer(browser, host, stage, scratch, document):
    profile = scratch / "host-profile"
    profile.mkdir(mode=0o700)
    with (scratch / "host-viewer.log").open("w+") as log, child(
        [host, "--profile", str(profile), "--pdf-assets", str(stage)],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, bufsize=0,
    ) as process:
        pipe = PdfPipe(process, document)
        requests = Counter()

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                range_header = self.headers.get("Range")
                if range_header:
                    match = re.fullmatch(r"bytes=([0-9]{1,10})-([0-9]{1,10})", range_header)
                    if self.path != "/document.pdf" or match is None:
                        self.send_error(416)
                        return
                    start, end = map(int, match.groups())
                    if not 0 <= end - start < CHUNK:
                        self.send_error(416)
                        return
                else:
                    start, end = 0, CHUNK - 1
                status, mime, total, body = pipe.resource(self.path, start, end - start + 1)
                if status:
                    self.send_error({1: 404, 2: 404, 3: 416}.get(status, 500))
                    return
                if not range_header and len(body) < total:
                    blocks = [body]
                    for offset in range(len(body), total, CHUNK):
                        other = pipe.resource(self.path, offset, CHUNK)
                        if other[:3] != (status, mime, total):
                            self.send_error(500)
                            return
                        blocks.append(other[3])
                    body = b"".join(blocks)
                response = 206 if range_header else 200
                requests[(self.path, response)] += 1
                self.send_response(response)
                self.send_header("Content-Type", mime)
                self.send_header("Content-Length", str(len(body)))
                if self.path == "/document.pdf":
                    self.send_header("Accept-Ranges", "bytes")
                if range_header:
                    self.send_header("Content-Range", f"bytes {start}-{start + len(body) - 1}/{total}")
                self.end_headers()
                self.wfile.write(body)

            def end_headers(self):
                for header, value in HEADERS.items():
                    self.send_header(header, value)
                super().end_headers()

            def log_message(self, *_args):
                pass

        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            browser_profile = scratch / "host-viewer-browser"
            try:
                with child([
                    browser, "--headless", "--disable-gpu", "--disable-background-networking",
                    "--disable-component-update", "--disable-sync", "--no-first-run",
                    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                    "--remote-debugging-port=0", f"--user-data-dir={browser_profile}", "about:blank",
                ], stdout=log, stderr=subprocess.STDOUT) as chrome:
                    debug_port = browser_profile / "DevToolsActivePort"
                    deadline = time.monotonic() + 8
                    while not debug_port.is_file():
                        if chrome.poll() is not None or time.monotonic() >= deadline:
                            raise RuntimeError("Chromium did not open its private DevTools endpoint")
                        time.sleep(0.05)
                    viewer_url = f"http://127.0.0.1:{server.server_port}{VIEWER}"
                    result = subprocess.check_output([
                        "node", str(Path(__file__).with_suffix(".mjs")),
                        debug_port.read_text().splitlines()[0], viewer_url,
                    ], text=True, timeout=30)
            finally:
                server.shutdown()
                thread.join()
        for required in [(VIEWER, 200), ("/build/pdf.worker.mjs", 200), ("/document.pdf", 200), ("/document.pdf", 206)]:
            if requests[required] == 0:
                raise ValueError(f"viewer did not read resource from the private host: {required}")
        pipe.close()
        if pipe.resource("/document.pdf", 0, 8)[0] != 1:
            raise ValueError("closed PDF origin remained readable")
        process.stdin.close()
        if process.wait(timeout=5) != 0:
            raise ValueError("PDF host failed to exit after its launcher disconnected")
        return result, [{"path": path, "status": status, "count": count} for (path, status), count in sorted(requests.items())]
