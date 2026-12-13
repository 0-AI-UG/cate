"""Private CBP1 and HTTP fixture for the routed browser surface witness."""

from collections import Counter
from contextlib import ExitStack, contextmanager
import base64
import hashlib
import hmac
import os
import secrets
from select import select
import socket
import socketserver
import struct
import sys
import threading


HOST = b"cate-frame.localhost"
PAGES = ("/first", "/second")
TITLES = ("Cate first routed page", "Cate second routed page")
HTML = (
    b"<!doctype html><meta charset=utf-8><link rel=icon href='data:,'>"
    b"<link rel=stylesheet href='%s.css'><aside></aside>"
)
CSS = (
    b"html{background:#%s}body{margin:0}"
    b"aside{position:fixed;inset:0 0 0 50%%;background:#%s}"
)
COLORS = (b"1d67bb", b"f1a92b")
RELOAD_COLORS = (b"55bf6d", b"a245af")
ROUTES = {
    path.encode(): (
        b"text/html; charset=utf-8",
        (HTML % path.encode()).replace(
            b"<link rel=icon", b"<title>" + title.encode() + b"</title><link rel=icon", 1,
        ),
    )
    for path, title in zip(PAGES, TITLES, strict=True)
}
ROUTES.update({
    (path + ".css").encode(): (b"text/css; charset=utf-8", CSS % colors)
    for path, colors in zip(PAGES, (COLORS, COLORS[::-1]), strict=True)
})
MAX_HEADERS = 4096
SOCKET_TIMEOUT = 5
WEBSOCKET = b"/socket"
WEBSOCKET_TEXT = b"cate-routed"
WEBSOCKET_SCRIPT = (
    b"<script>const witness=new WebSocket('ws://'+location.host+'/socket');"
    b"witness.onopen=()=>witness.send('cate-routed');</script>"
)
PAINT_PAGE = "/animated"
PAINT_READY = b"/paint-change"
PAINT_SCRIPT = (
    b"<script>fetch('/paint-change').then(response=>response.text()).then(body=>{"
    b"if(body==='paint')document.documentElement.classList.add('changed')});</script>"
)
PAINT_ROUTES = {
    PAINT_PAGE.encode(): (b"text/html; charset=utf-8", (HTML % PAINT_PAGE.encode()) + PAINT_SCRIPT),
    (PAINT_PAGE + ".css").encode(): (
        b"text/css; charset=utf-8",
        (CSS % COLORS) + b"html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}",
    ),
    PAINT_READY: (b"text/plain; charset=utf-8", b"paint"),
}
SCROLL_PAGE = "/scroll"
SCROLL_ROUTES = {
    SCROLL_PAGE.encode(): (
        b"text/html; charset=utf-8",
        b"<!doctype html><meta charset=utf-8><link rel=icon href='data:,'>"
        b"<link rel=stylesheet href='/scroll.css'>"
        b"<section><aside></aside></section><section><aside></aside></section>",
    ),
    b"/scroll.css": (
        b"text/css; charset=utf-8",
        b"html{scrollbar-width:none}body{margin:0}"
        b"section{height:64px;position:relative;background:#1d67bb}"
        b"aside{position:absolute;inset:0 0 0 50%;background:#f1a92b}"
        b"section+section{background:#f1a92b}section+section aside{background:#1d67bb}",
    ),
}
CLICK_PAGE = "/click"
CLICK_ROUTES = {
    CLICK_PAGE.encode(): (
        b"text/html; charset=utf-8",
        (HTML % CLICK_PAGE.encode())
        + b"<button id=activate type=button aria-label='Swap colors'></button>"
        b"<script>document.getElementById('activate').addEventListener('click',()=>{"
        b"document.documentElement.classList.add('changed')});</script>",
    ),
    b"/click.css": (
        b"text/css; charset=utf-8",
        (CSS % COLORS)
        + b"button{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;"
        b"appearance:none;padding:0;border:0;background:transparent;outline:0}"
        b"html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}",
    ),
}
NAVIGATION_PAGE = "/link"
NAVIGATION_ROUTES = {
    NAVIGATION_PAGE.encode(): (
        b"text/html; charset=utf-8",
        (HTML % NAVIGATION_PAGE.encode())
        + b"<a href='/second' aria-label='Open second page'></a>",
    ),
    b"/link.css": (
        b"text/css; charset=utf-8",
        (CSS % COLORS)
        + b"a{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;outline:0}",
    ),
    b"/second": ROUTES[b"/second"],
    b"/second.css": ROUTES[b"/second.css"],
}
KEYBOARD_PAGE = "/keyboard"
KEYBOARD_ROUTES = {
    KEYBOARD_PAGE.encode(): (
        b"text/html; charset=utf-8",
        (HTML % KEYBOARD_PAGE.encode())
        + b"<form id=entry><input type=text id=editor aria-label='Fixture text' autocomplete=off></form>"
        b"<script>const editor=document.getElementById('editor');const before=[],edits=[];"
        b"let backspaces=0,enters=0;"
        b"editor.addEventListener('beforeinput',e=>before.push([e.inputType,e.data,editor.value]));"
        b"editor.addEventListener('input',e=>edits.push([e.inputType,e.data]));"
        b"editor.addEventListener('keydown',e=>{if(e.key==='Backspace')backspaces++;"
        b"if(e.key==='Enter')enters++});"
        b"document.getElementById('entry').addEventListener('submit',e=>{e.preventDefault();"
        b"const expectedBefore=[['insertText','Cate ',''],['insertText','\\u00e9!','Cate '],"
        b"['deleteContentBackward',null,'Cate \\u00e9!']];"
        b"const expectedEdits=expectedBefore.map(([type,data])=>[type,data]);"
        b"if(document.activeElement===editor&&editor.value==='Cate \\u00e9'&&"
        b"JSON.stringify(before)===JSON.stringify(expectedBefore)&&"
        b"JSON.stringify(edits)===JSON.stringify(expectedEdits)&&backspaces===1&&enters===1)"
        b"document.documentElement.classList.add('changed')});</script>",
    ),
    b"/keyboard.css": (
        b"text/css; charset=utf-8",
        (CSS % COLORS)
        + b"input{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;"
        b"appearance:none;padding:0;border:0;outline:0;background:transparent;"
        b"color:transparent;caret-color:transparent}"
        b"html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}",
    ),
}
KEY_PRESS_ROUTES = {
    **KEYBOARD_ROUTES,
    KEYBOARD_PAGE.encode(): (
        KEYBOARD_ROUTES[KEYBOARD_PAGE.encode()][0],
        KEYBOARD_ROUTES[KEYBOARD_PAGE.encode()][1].replace(
            b"'Cate \\u00e9!']];",
            b"'Cate \\u00e9!'],['deleteByCut',null,'Cate \\u00e9'],"
            b"['insertFromPaste','Cate \\u00e9','']];"),
    ),
}
STORAGE_PAGES = ("/storage/seed", "/storage/reopen", "/storage/isolation")
STORAGE_PEER_PAGE = "/storage/peer"
SESSION_COOKIE = b"cate-storage-session=active"
STORAGE_HTML = b"""<!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
<style>
html{background:#d54351}body{margin:0}
aside{position:fixed;inset:0 0 0 50%%;background:#6c35ae}
html.clear{background:#1d67bb}html.clear aside{background:#f1a92b}
html.stored{background:#f1a92b}html.stored aside{background:#1d67bb}
</style><aside></aside>
<script>
const stage='%s';
const storageKey='cate-storage-proof', cookieKey='cate-cookie-proof';
function cookieValue() {
  const cookie=document.cookie.split(';').map(value=>value.trim())
    .find(value=>value.startsWith(cookieKey+'='));
  return cookie === undefined ? null : cookie.slice(cookieKey.length+1);
}
function clear() { return localStorage.getItem(storageKey) === null && cookieValue() === null; }
function stored() {
  return localStorage.getItem(storageKey) === 'local-value' && cookieValue() === 'cookie-value';
}
function seed() {
  if (!clear()) return false;
  localStorage.setItem(storageKey,'local-value');
  document.cookie=cookieKey+'=cookie-value; Max-Age=3600; Path=/; SameSite=Lax';
  return stored();
}
const validStorage = stage === 'seed' ? seed() : stage === 'isolation' ? clear() : stored();
if (validStorage && !document.cookie.includes('cate-storage-session=')) {
  const request = indexedDB.open('cate-indexeddb-proof', 1);
  let created = false;
  request.onupgradeneeded = () => {
    created = true;
    request.result.createObjectStore('proof');
  };
  request.onsuccess = () => {
    const database = request.result;
    const writing = stage === 'seed';
    const transaction = database.transaction('proof', writing ? 'readwrite' : 'readonly');
    const store = transaction.objectStore('proof');
    const done = writing ? store.add('indexed-value', 'key') : store.get('key');
    transaction.oncomplete = () => {
      database.close();
      const isolated = stage === 'isolation';
      const valid = writing ? created : isolated
        ? created && done.result === undefined
        : !created && done.result === 'indexed-value';
      if (valid) document.documentElement.classList.add(isolated ? 'clear' : 'stored');
    };
  };
}
</script>"""
STORAGE_ROUTES = {
    path.encode(): (b"text/html; charset=utf-8", STORAGE_HTML % path.rsplit("/", 1)[1].encode())
    for path in (*STORAGE_PAGES, STORAGE_PEER_PAGE)
}
CONTROLS_PAGE = "/page-controls"
CONTROLS_ROUTES = {
    CONTROLS_PAGE.encode(): (
        b"text/html; charset=utf-8",
        b"<!doctype html><meta charset=utf-8><title>Page controls</title><link rel=icon href='data:,'>"
        b"<style>" + (CSS % COLORS) + b"""
button{position:absolute;top:24px;width:16px;height:16px;padding:0;appearance:none;
       background:transparent;border:0;outline:0}
#ask{left:16px}#choose{left:32px}
</style>
<aside></aside><button id="ask" aria-label="Ask"></button>
<button id="choose" aria-label="Choose"></button><input id="files" type="file" hidden>
<script>
const ask = document.querySelector('#ask');
const files = document.querySelector('#files');
document.addEventListener('mousemove', event => {
    if (event.clientX === 24 && event.clientY === 32) console.log('fixture pointer arrived');
});
ask.onclick = () => setTimeout(() => {
    if (confirm('fixture confirmation')) console.log('fixture dialog accepted');
}, 0);
document.querySelector('#choose').onclick = () => files.click();
files.onchange = async () => {
    const file = files.files[0];
    if (file.name === 'proof.txt' && await file.text() === 'routed bytes') {
        console.log('fixture received exact file bytes');
    }
};
console.log('fixture script ready');
</script>""",
    ),
}


def read_exact(stream, length):
    data = stream.read(length)
    if len(data) != length:
        raise ValueError("incomplete private dial record")
    return data


def dial_record(token, scheme, port, host):
    return token + struct.pack("!4sBHB", b"CBP1", scheme, port, len(host)) + host


class Handler(socketserver.StreamRequestHandler):
    timeout = SOCKET_TIMEOUT

    def handle(self):
        fixture = self.server.fixture
        try:
            provided = read_exact(self.rfile, 32)
            version, scheme, port, length = struct.unpack("!4sBHB", read_exact(self.rfile, 8))
            host = read_exact(self.rfile, length)
            denial = fixture.dial_denial(provided, version, scheme, port, host)
            with fixture.lock:
                fixture.dials[denial or ("accepted-websocket" if scheme == 3 else "accepted-http")] += 1
            if denial:
                self.wfile.write(b"\x01")
                return
            self.wfile.write(b"\x00")
            route, headers = self.read_route(fixture, port)
            with fixture.lock:
                known_route = route in fixture.routes or route == WEBSOCKET
                fixture.parsed[route if known_route else b"<unknown>"] += 1
            if scheme == 3:
                self.websocket(fixture, route, headers)
            else:
                body_expected = fixture.expected_bodies.get(route)
                if body_expected is not None:
                    length = str(len(body_expected)).encode()
                    announced = headers.get(b"content-length")
                    if announced != [length]:
                        raise ValueError(f"unexpected native Browser body length {announced!r}, expected {length!r}")
                    if read_exact(self.rfile, len(body_expected)) != body_expected:
                        raise ValueError("unexpected body in the native Browser fixture")
                cookie = fixture.required_cookies.get(route)
                if cookie is not None and headers.get(b"cookie") != [cookie]:
                    raise ValueError("the private native Browser session cookie was missing")
                media, body = fixture.page_response(route)
                cookie_header = (
                    fixture.storage_response_header(route, headers) if fixture.storage
                    else fixture.response_cookies.get(route, b"")
                )
                cache_policy = b"max-age=3600" if fixture.force_reload else b"no-store"
                self.wfile.write(
                    b"HTTP/1.1 %s\r\nContent-Type: %s\r\nContent-Length: %d\r\n"
                    b"Cache-Control: %s\r\nConnection: close\r\n%s\r\n%s"
                    % (fixture.request_contract(route)[1], media, len(body), cache_policy, cookie_header, body)
                )
            with fixture.lock:
                fixture.requests[route] += 1
        except (KeyError, OSError, ValueError) as error:
            with fixture.lock:
                fixture.errors.append(str(error) if type(error) is ValueError else type(error).__name__)

    def read_route(self, fixture, port):
        request = self.rfile.readline(MAX_HEADERS + 1)
        left = MAX_HEADERS - len(request)
        words = request.removesuffix(b"\r\n").split(b" ")
        if (len(words) != 3 or not request.endswith(b"\r\n") or words[2] != b"HTTP/1.1"
                or words[0] != fixture.request_contract(words[1])[0]):
            raise ValueError("expected an origin-form HTTP request through the connector")
        headers = {}
        while left > 0:
            header = self.rfile.readline(left)
            left -= len(header)
            if header == b"\r\n":
                authority = HOST + b":" + str(port).encode()
                if headers.get(b"host") != [authority] or fixture.port_for(words[1]) != port:
                    raise ValueError("HTTP authority changed in the connector")
                return words[1], headers
            name, colon, value = header.partition(b":")
            if not colon or not header.endswith(b"\r\n"):
                raise ValueError("invalid HTTP fixture headers")
            headers.setdefault(name.lower(), []).append(value.strip())
        raise ValueError("HTTP fixture headers exceed their bound")

    def websocket(self, fixture, route, headers):
        keys = headers.get(b"sec-websocket-key", [])
        connection = b",".join(headers.get(b"connection", [])).lower().split(b",")
        if (route != WEBSOCKET or headers.get(b"origin") != [b"http://" + fixture.authority]
                or headers.get(b"upgrade", [b""])[0].lower() != b"websocket"
                or b"upgrade" not in (value.strip() for value in connection)
                or headers.get(b"sec-websocket-version") != [b"13"] or len(keys) != 1
                or len(base64.b64decode(keys[0], validate=True)) != 16):
            raise ValueError("unexpected same-origin WebSocket upgrade")
        # RFC 6455 defines this SHA-1 handshake value.
        accepted = base64.b64encode(hashlib.sha1(
            keys[0] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        ).digest())
        self.wfile.write(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
            b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accepted + b"\r\n\r\n"
        )
        if read_exact(self.rfile, 2) != bytes((0x81, 0x80 | len(WEBSOCKET_TEXT))):
            raise ValueError("unexpected WebSocket fixture frame")
        mask = read_exact(self.rfile, 4)
        payload = read_exact(self.rfile, len(WEBSOCKET_TEXT))
        if bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload)) != WEBSOCKET_TEXT:
            raise ValueError("unexpected WebSocket fixture message")
        fixture.websocket_ready.set()
        self.wfile.write(b"\x88\x02\x03\xe8")


class Server(socketserver.ThreadingTCPServer):
    daemon_threads = True


class Connector:
    def __init__(self, server, origin_port, websocket, paint_gate, scroll, click, navigation,
                 keyboard=False, key_presses=False, storage=False, force_reload=False,
                 page_controls=False):
        self.server = server
        self.origin_port = origin_port
        self.authority = HOST + b":" + str(origin_port).encode()
        self.token = secrets.token_bytes(32)
        self.schemes = (1, 3) if websocket else (1,)
        self.websocket_ready = threading.Event() if websocket else None
        self.paint_gate = paint_gate
        self.scroll = scroll
        self.click = click
        self.navigation = navigation
        self.keyboard = keyboard or key_presses
        self.key_presses = key_presses
        self.storage = storage
        self.force_reload = force_reload
        self.page_controls = page_controls
        if page_controls:
            self.first_page = CONTROLS_PAGE
            self.routes = CONTROLS_ROUTES
        elif force_reload:
            self.first_page = PAGES[0]
            self.routes = {route: ROUTES[route] for route in (b"/first", b"/first.css")}
        elif storage:
            self.first_page = STORAGE_PAGES[0]
            self.routes = STORAGE_ROUTES
        elif self.keyboard:
            self.first_page = KEYBOARD_PAGE
            self.routes = KEY_PRESS_ROUTES if key_presses else KEYBOARD_ROUTES
        elif navigation:
            self.first_page = NAVIGATION_PAGE
            self.routes = NAVIGATION_ROUTES
        elif click:
            self.first_page = CLICK_PAGE
            self.routes = CLICK_ROUTES
        elif scroll:
            self.first_page = SCROLL_PAGE
            self.routes = SCROLL_ROUTES
        elif paint_gate:
            self.first_page = PAINT_PAGE
            self.routes = PAINT_ROUTES
        else:
            self.first_page = PAGES[0]
            self.routes = ROUTES
        self.lock = threading.Lock()
        self.dials = Counter()
        self.preflight = Counter()
        self.parsed = Counter()
        self.requests = Counter()
        self.errors = []
        self.request_overrides = {}
        self.expected_bodies = {}
        self.required_cookies = {}
        self.response_cookies = {}
        self.alternate_ports = {}
        self.history_revisit = None

    def port_for(self, route):
        return self.alternate_ports.get(route, self.origin_port)

    def request_contract(self, route):
        return self.request_overrides.get(route, (b"GET", b"200 OK"))

    def url(self, page):
        return f"http://{HOST.decode()}:{self.port_for(page.encode())}{page}"

    def environment(self):
        environment = {
            "CATE_PAGE_DIAL_PORT": str(self.server.server_address[1]),
            "CATE_PAGE_DIAL_TOKEN": self.token.hex(),
        }
        if self.paint_gate:
            environment["CATE_FIXTURE_PAINT_GATE_FD"] = str(self.paint_gate[1])
        return environment

    def inherited_fds(self):
        return (self.paint_gate[1],) if self.paint_gate else ()

    def page_response(self, route):
        media, body = self.routes[route]
        if (self.routes is ROUTES or self.force_reload) and route == b"/first":
            with self.lock:
                reload = self.parsed[route] == 2
            if reload:
                body += b"<style>" + (CSS % RELOAD_COLORS) + b"</style>"
        if self.paint_gate and route == PAINT_READY:
            descriptor = self.paint_gate[0]
            if not select([descriptor], [], [], 45)[0] or os.read(descriptor, 1) != b"\x01":
                raise ValueError("the native witness did not release the paint mutation gate")
        if self.websocket_ready is not None:
            if route == b"/second":
                body = body.replace(b"<link rel=stylesheet", WEBSOCKET_SCRIPT + b"<link rel=stylesheet", 1)
            elif route == b"/second.css" and not self.websocket_ready.wait(SOCKET_TIMEOUT):
                raise ValueError("the WebSocket witness did not complete before the second stylesheet")
        return media, body

    def storage_response_header(self, route, headers):
        cookies = b";".join(headers.get(b"cookie", [])).split(b";")
        has_session = any(cookie.strip() == SESSION_COOKIE for cookie in cookies)
        needs_session = route in (STORAGE_PEER_PAGE.encode(), STORAGE_PAGES[1].encode())
        if has_session != needs_session:
            raise ValueError(f"incorrect authenticated session on {route.decode()}")
        if route == STORAGE_PAGES[0].encode():
            return b"Set-Cookie: " + SESSION_COOKIE + b"; Max-Age=3600; Path=/; HttpOnly; SameSite=Lax\r\n"
        return b""

    def dial_denial(self, token, version, scheme, port, host):
        if not hmac.compare_digest(token, self.token):
            return "token-mismatch"
        if version != b"CBP1":
            return "version-mismatch"
        if scheme not in self.schemes:
            return "scheme-refused"
        if port != self.origin_port and port not in self.alternate_ports.values():
            return "port-refused"
        if host != HOST:
            return "host-refused"
        return None

    def check_denials(self):
        wrong_token = bytes([self.token[0] ^ 1]) + self.token[1:]
        unwanted = (
            (wrong_token, 1, self.origin_port, HOST),
            (self.token, 2, self.origin_port, HOST),
            (self.token, 1, self.server.server_address[1], HOST),
            (self.token, 1, self.origin_port, b"other.localhost"),
        )
        for request in unwanted:
            with socket.create_connection(self.server.server_address, timeout=SOCKET_TIMEOUT) as dial:
                dial.sendall(dial_record(*request))
                if dial.recv(1) != b"\x01":
                    raise RuntimeError("fixture connector admitted an unexpected dial")
        with self.lock:
            self.preflight = self.dials.copy()

    def report_failure(self):
        with self.lock:
            print(
                f"Routed connector observations (dials {dict(self.dials - self.preflight)}, "
                f"parsed {dict(self.parsed)}, completed {dict(self.requests)}, "
                f"errors {self.errors})",
                file=sys.stderr,
                flush=True,
            )

    def check_pages(self, reloaded):
        expected = Counter(self.routes.keys())
        if self.websocket_ready is not None:
            expected[WEBSOCKET] = 1
        if reloaded or self.force_reload:
            expected[b"/first"] = 2
        with self.lock:
            # The preload scanner can attempt a stylesheet before the script
            # runs. Accept a repeated fetch of the same completed stylesheet.
            wrong_count = any(
                self.requests[route] not in (
                    (count, count + 1) if route == self.history_revisit else (count,)
                )
                for route, count in expected.items() if not route.endswith(b".css")
            )
            if self.errors or self.requests.keys() != expected.keys() or wrong_count:
                raise RuntimeError(
                    f"routed HTTP witness mismatch (request counts {dict(self.requests)}, "
                    f"errors {self.errors})"
                )
        if self.paint_gate:
            print("Private connector served the same page and gated mutation with the original HTTP authority.")
        elif self.scroll:
            print("Private connector served the scroll page and stylesheet with the original HTTP authority and without a second navigation.")
        elif self.click:
            print("Private connector served the click page and stylesheet with the original HTTP authority and without a second navigation.")
        elif self.navigation:
            if b"/second" not in self.routes:
                print("The private origin served only the original document during both in-page navigations.")
            elif self.history_revisit is None:
                print("Private connector served both link-navigation documents exactly once at the original HTTP authority.")
            else:
                print("Private connector preserved the original HTTP authority through the history traversal.")
        elif self.keyboard:
            print("Private connector served the keyboard form at its original HTTP authority without navigating on submit.")
        elif self.page_controls:
            print("The private origin served the page-controls document without navigation.")
        elif self.force_reload:
            print("The private origin served the cacheable page exactly once before and once after Force Reload.")
        elif self.storage:
            print("Private origin received the HttpOnly cookie from the second live page and the relaunched child only.")
        else:
            print("Private connector accepted both page and CSS requests with the original HTTP authority.")
        if self.websocket_ready is not None:
            print("Private connector witnessed a same-origin WebSocket upgrade and message.")


@contextmanager
def connector(websocket=False, changed_paint=False, scroll=False, click=False, navigation=False,
              keyboard=False, key_presses=False, storage=False, force_reload=False,
              page_controls=False):
    # Reserve the logical port without listening. The advertised origin cannot
    # supply a direct response even when a platform resolver maps .localhost.
    with ExitStack() as cleanup, socket.socket(socket.AF_INET, socket.SOCK_STREAM) as logical:
        paint_gate = os.pipe() if changed_paint else None
        if paint_gate:
            for descriptor in paint_gate:
                cleanup.callback(os.close, descriptor)
        logical.bind(("127.0.0.1", 0))
        with Server(("127.0.0.1", 0), Handler) as server:
            fixture = Connector(
                server, logical.getsockname()[1], websocket, paint_gate, scroll, click, navigation,
                keyboard=keyboard, key_presses=key_presses, storage=storage,
                force_reload=force_reload, page_controls=page_controls,
            )
            server.fixture = fixture
            listener = threading.Thread(target=server.serve_forever, daemon=True)
            listener.start()
            try:
                fixture.check_denials()
                yield fixture
            finally:
                server.shutdown()
                listener.join()
