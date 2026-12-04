"""A private HTTP/WebSocket origin for the native Browser-to-runtime test."""

import base64
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import sys

import connector as pages
import run


ECHO_CONFIRMATION = b"/echo-confirmed"
ECHO_PAYLOAD = b"echo"
WEBSOCKET_GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
ECHO_SCRIPT = (
    b"<script>const witness=new WebSocket('ws://'+location.host+'/socket');"
    b"witness.onopen=()=>witness.send('echo');"
    b"witness.onmessage=event=>{if(event.data==='echo')fetch('/echo-confirmed');witness.close();};"
    b"</script>"
)
pages.ROUTES[ECHO_CONFIRMATION] = (b"text/plain", b"confirmed")


class Origin(pages.Connector):
    def url(self, page):
        if self.decimal_loopback:
            return f"http://2130706433:{self.server.server_address[1]}{page}"
        return super().url(page)

    def page_response(self, route):
        media, body = self.routes[route]
        if route == b"/second":
            body += ECHO_SCRIPT
        elif route == b"/first":
            with self.lock:
                reloaded = self.parsed[route] == 2
            if reloaded:
                body += b"<style>" + (pages.CSS % pages.RELOAD_COLORS) + b"</style>"
        return media, body

    def check_pages(self, reloaded):
        if not self.websocket_ready.wait(pages.SOCKET_TIMEOUT):
            raise RuntimeError("the routed page did not confirm the echoed payload")
        super().check_pages(reloaded)


class OriginHandler(pages.Handler):
    def handle(self):
        fixture = self.server.fixture
        try:
            route, headers = self.read_route(fixture.authority)
            if b"proxy-authorization" in headers:
                raise ValueError("a connector credential appeared in the origin request")
            with fixture.lock:
                fixture.parsed[route] += 1
            if route == pages.WEBSOCKET:
                self.echo(fixture, headers)
            else:
                media, body = fixture.page_response(route)
                self.wfile.write(
                    b"HTTP/1.1 200 OK\r\nContent-Type: %s\r\nContent-Length: %d\r\n"
                    b"Cache-Control: no-store\r\nConnection: close\r\n\r\n%s"
                    % (media, len(body), body)
                )
            with fixture.lock:
                fixture.requests[route] += 1
            if route == ECHO_CONFIRMATION:
                fixture.websocket_ready.set()
        except (KeyError, OSError, ValueError) as error:
            with fixture.lock:
                fixture.errors.append(str(error))

    def echo(self, fixture, headers):
        keys = headers.get(b"sec-websocket-key", [])
        if (
            headers.get(b"origin") != [b"http://" + fixture.authority]
            or headers.get(b"upgrade") != [b"websocket"]
            or headers.get(b"sec-websocket-version") != [b"13"]
            or len(keys) != 1
            or len(base64.b64decode(keys[0], validate=True)) != 16
        ):
            raise ValueError("the tunneled WebSocket did not keep its original origin")
        accepted = base64.b64encode(hashlib.sha1(keys[0] + WEBSOCKET_GUID).digest())
        self.wfile.write(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
            b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accepted + b"\r\n\r\n"
        )
        if pages.read_exact(self.rfile, 2) != bytes((0x81, 0x80 | len(ECHO_PAYLOAD))):
            raise ValueError("unexpected Browser echo request frame")
        mask = pages.read_exact(self.rfile, 4)
        framed = pages.read_exact(self.rfile, len(ECHO_PAYLOAD))
        payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(framed))
        if payload != ECHO_PAYLOAD:
            raise ValueError("unexpected Browser echo request bytes")
        runtime = int(os.environ["CATE_NATIVE_FIXTURE_RUNTIME_PID"])
        port = self.server.server_address[1]
        sockets = subprocess.run(
            ["/usr/sbin/lsof", "-a", "-n", "-P", "-p", str(runtime), f"-iTCP:{port}"],
            capture_output=True,
            text=True,
            timeout=pages.SOCKET_TIMEOUT,
        )
        if sockets.returncode != 0 or f"->127.0.0.1:{port} (ESTABLISHED)" not in sockets.stdout:
            raise ValueError("the runtime process does not own the active HTTP origin tunnel")
        self.wfile.write(bytes((0x81, len(payload))) + payload)


def main():
    candidate, scratch, compatibility = sys.argv[1:]
    with tempfile.TemporaryDirectory(prefix="native-browser.", dir=scratch) as private:
        with pages.Server(("127.0.0.1", 0), OriginHandler) as server:
            fixture = Origin(
                server, server.server_address[1], True, None, False, False, False
            )
            # Route through the real desktop connector. This server is only
            # the runtime's HTTP and WebSocket origin. It never accepts CBP1.
            fixture.environment = lambda: {
                "CATE_PAGE_DIAL_PORT": os.environ["CATE_PAGE_DIAL_PORT"],
                "CATE_PAGE_DIAL_TOKEN": os.environ["CATE_PAGE_DIAL_TOKEN"],
            }
            fixture.decimal_loopback = os.environ.get("CATE_NATIVE_FIXTURE_DECIMAL_LOOPBACK") == "1"
            if fixture.decimal_loopback:
                fixture.authority = b"127.0.0.1:" + str(server.server_address[1]).encode()
            server.fixture = fixture
            listener = threading.Thread(target=server.serve_forever, daemon=True)
            listener.start()
            try:
                check_document_receipts = not fixture.decimal_loopback
                run.build_and_run(
                    Path(private), Path(candidate), False, fixture,
                    check_document_receipts, check_document_receipts, None, None,
                    int(compatibility),
                )
            finally:
                server.shutdown()
                listener.join()
            if fixture.requests[ECHO_CONFIRMATION] != 1:
                raise RuntimeError("the routed page did not confirm the echoed payload")
            print("Routed WebSocket echo was received by the original document.")
            print("The workspace runtime owned the established WebSocket TCP connection.")
            if fixture.decimal_loopback:
                print("Decimal loopback reached the origin with canonical authority.")


if __name__ == "__main__":
    main()
