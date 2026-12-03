#!/usr/bin/env python3
"""Probe Pi's native per-turn attachment context with pinned, private inputs."""

import argparse
import errno
import fcntl
import hashlib
import http.server
import json
import os
import platform
import pty
import select
import signal
import struct
import subprocess
import tempfile
import termios
import threading
import time
from pathlib import Path
from queue import Queue

FIXTURES = Path(__file__).resolve().parent
VERSION = "1.6.0"
PROVIDER = "cate-fixture"
MODEL = "cate-fixture-model"
KEY = "cate-loopback-fixture"
FIRST = "First manually submitted Pi turn."
ATTACHED = "Pi attachment turn."
MANUAL = "Pi manual follow-up turn."
ORIGINAL = "private snapshot Ω\nsecond line 437"
EDITED = "new checkout contents 865"
ANSWERS = ("CATEPIFIRST", "CATEPIATTACHED", "CATEPIMANUAL")

PROFILE = """(version 1)
(deny default)
(import "/System/Library/Sandbox/Profiles/dyld-support.sb")
(allow sysctl-read)
(allow process-info* (target self))
(allow process-fork)
(allow process-exec (literal (param "node")))
(allow file-map-executable (literal (param "node")) (subpath (param "modules"))
    (subpath "/System/Library") (subpath "/usr/lib"))
(allow file-read-metadata file-test-existence (path-ancestors (param "run"))
    (path-ancestors (param "node")) (path-ancestors (param "modules")))
(allow file-read* (literal (param "node")) (subpath (param "run")) (subpath (param "modules"))
    (subpath "/System/Library") (subpath "/usr/lib")
    (literal "/dev/null" "/dev/random" "/dev/urandom" "/private/etc/localtime"))
(allow file-write* (subpath (param "run")) (literal "/dev/null"))
(allow file-ioctl (literal (param "tty")))
(allow network-outbound (remote tcp (param "endpoint")))
"""


def sha256(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def verify_pin(node, modules):
    pin = json.loads((FIXTURES / "installed-pi-macos-arm64.json").read_text())[VERSION]
    assert sha256(node) == pin["node_executable_sha256"], "Pi Node executable digest mismatch"
    assert sha256(node.parent.parent / "LICENSE") == pin["node_license_sha256"], "Pi Node license digest mismatch"
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", str(node)], check=True)
    rows = []
    for path in modules.rglob("*"):
        name = path.relative_to(modules).as_posix()
        assert len(rows) < 25_000 and len(path.relative_to(modules).parts) < 32
        assert not any(char in name for char in "\r\n\0")
        if path.is_symlink():
            target = os.readlink(path)
            assert not any(char in target for char in "\r\n\0")
            assert path.resolve(strict=True).is_relative_to(modules), f"alias outside pinned modules: {name}"
            row = f"L {name} {target}\n"
        elif path.is_dir():
            row = f"D {name}\n"
        else:
            assert path.is_file() and path.stat().st_size <= 32 * 1024 * 1024
            row = f"F {name} {path.stat().st_size} {sha256(path)}\n"
        rows.append((name, row))
    digest = hashlib.sha256("".join(row for _, row in sorted(rows)).encode()).hexdigest()
    assert digest == pin["node_modules_sha256"], f"Pi module tree digest mismatch: {digest}"
    print(f"Verified Pi {VERSION} module tree and signed Node executable.", flush=True)


class ModelServer(http.server.HTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), ModelHandler)
        self.requests = Queue()
        self.answers = Queue()


class ModelHandler(http.server.BaseHTTPRequestHandler):
    def setup(self):
        self.request.settimeout(5)
        super().setup()

    def do_POST(self):
        size = int(self.headers.get("Content-Length", "0"))
        if not 0 < size <= 128 * 1024:
            self.send_error(413)
            return
        body = json.loads(self.rfile.read(size))
        assert self.path == "/v1/chat/completions" and self.headers.get("Authorization") == f"Bearer {KEY}"
        assert body["model"] == MODEL and body["stream"] is True
        self.server.requests.put(body["messages"])
        answer = self.server.answers.get(timeout=12)
        frames = []
        for delta, finish in (({"role": "assistant", "content": answer}, None), ({}, "stop")):
            frames.append("data: " + json.dumps({
                "id": answer, "object": "chat.completion.chunk", "created": 1, "model": MODEL,
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
            }) + "\n\n")
        response = ("".join(frames) + "data: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)


def write_extension(path, snapshot):
    # The isolated probe has no Cate queue. Selection names one explicit fixture
    # turn so the model request can prove Pi's actual extension boundary.
    path.write_text(f'''import {{ readFileSync, writeFileSync }} from "node:fs";
const prompt = {json.dumps(ATTACHED)};
const snapshot = {json.dumps(str(snapshot))};
const run = {json.dumps(str(path.parent))};
export default function (pi) {{
  let turn = 0;
  let attachment;
  pi.on("session_start", () => writeFileSync(`${{run}}/started`, ""));
  pi.on("before_agent_start", (event) => {{
    turn++;
    attachment = event.messageType === "user" && event.prompt === prompt
      ? readFileSync(snapshot, "utf8") : undefined;
  }});
  pi.on("context", (event) => {{
    if (attachment === undefined) return;
    const index = event.messages.findLastIndex((message) => message.role === "user");
    const user = event.messages[index];
    if (user?.content[0]?.text !== prompt) throw Error("wrong attached user turn");
    event.messages[index] = {{ ...user, content: [...user.content, {{ type: "text", text: attachment }}] }};
    return {{ messages: event.messages }};
  }});
  pi.on("agent_settled", () => {{
    attachment = undefined;
    writeFileSync(`${{run}}/settled-${{turn}}`, "");
  }});
}}
''', encoding="utf-8")


def start_pi(root, node, modules, port, extension):
    project, home, pi, temporary = (root / name for name in ("project", "home", "pi", "tmp"))
    for directory in (project, home, pi, temporary):
        directory.mkdir(mode=0o700)
    environment = {
        "HOME": str(home), "TMPDIR": str(temporary), "PATH": "/usr/bin:/bin", "TERM": "xterm-256color",
        "PI_OFFLINE": "1", "PI_CODING_AGENT_DIR": str(pi),
    }
    for kind in ("CONFIG", "CACHE", "DATA", "STATE"):
        directory = home / kind.lower()
        directory.mkdir(mode=0o700)
        environment[f"XDG_{kind}_HOME"] = str(directory)
    (pi / "settings.json").write_text(json.dumps({
        "defaultProjectTrust": "always", "cacheWarming": "off", "defaultTools": [], "theme": "dark",
        "defaultProvider": PROVIDER, "defaultModel": MODEL, "defaultThinkingLevel": "off",
    }))
    (pi / "models.json").write_text(json.dumps({"providers": {PROVIDER: {
        "baseUrl": f"http://127.0.0.1:{port}/v1", "api": "openai-completions", "apiKey": KEY,
        "models": [{"id": MODEL, "contextWindow": 32768, "maxTokens": 1024}],
    }}}))
    profile = root / "pi.sb"
    profile.write_text(PROFILE)
    # Fork before the loopback server starts its thread.
    child, terminal = pty.fork()
    if child != 0:
        return child, terminal
    try:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        os.chdir(project)
        sandbox = "/usr/bin/sandbox-exec"
        values = {"run": root, "node": node, "modules": modules, "tty": os.ttyname(0), "endpoint": f"localhost:{port}"}
        arguments = [arg for name, value in values.items() for arg in ("-D", f"{name}={value}")]
        entry = modules / "@earendil-works/pi-coding-agent/dist/bundle/cli.js"
        os.execve(sandbox, [sandbox, *arguments, "-f", str(profile), str(node), str(entry),
                            "--no-context-files", "--no-mcp", "-e", str(extension)], environment)
    except OSError as failure:
        os.write(2, f"Pi fixture launch failed: {failure}\n".encode())
    os._exit(127)


def message_parts(message):
    content = message["content"]
    return [content] if isinstance(content, str) else [part["text"] for part in content]


def expect_prompt(messages, expected_users, has_attachment=False):
    users = [message_parts(message) for message in messages if message["role"] == "user"]
    assert users == expected_users, f"wrong Pi user messages: {users!r}"
    text = [part for message in messages for part in message_parts(message)]
    assert sum(ORIGINAL in part for part in text) == int(has_attachment)
    assert not any(EDITED in part for part in text), "Pi read the edited checkout file"


def probe(root, node, modules):
    stage = root / "stage"
    stage.mkdir(mode=0o700)
    snapshot = stage / "notes.txt"
    extension = root / "fixture.ts"
    write_extension(extension, snapshot)
    with ModelServer() as server:
        child, terminal = start_pi(root, node, modules, server.server_address[1], extension)
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        screen = bytearray()

        def drain(duration):
            if select.select([terminal], [], [], duration)[0]:
                try:
                    screen.extend(os.read(terminal, 8192))
                except OSError as failure:
                    if failure.errno != errno.EIO:
                        raise

        def wait(check, missing):
            deadline = time.monotonic() + 15
            while not check():
                assert time.monotonic() < deadline, missing
                drain(0.03)

        def submit(prompt):
            offset = len(screen)
            os.write(terminal, prompt.encode())
            wait(lambda: prompt.encode() in screen[offset:], f"Pi did not render typed input {prompt!r}")
            os.write(terminal, b"\r")

        def request(prompt):
            submit(prompt)
            wait(lambda: not server.requests.empty(), f"no native model request for {prompt!r}")
            return server.requests.get_nowait()

        def finish(turn):
            server.answers.put(ANSWERS[turn - 1])
            wait(lambda: (root / f"settled-{turn}").is_file(), f"Pi did not settle turn {turn}")

        try:
            source = root / "project/notes.txt"
            source.write_text(ORIGINAL, encoding="utf-8")
            wait(lambda: MODEL.encode() in screen, "Pi TUI did not render the fixture model")
            wait(lambda: (root / "started").is_file(), "Pi session startup did not finish")
            expect_prompt(request(FIRST), [[FIRST]])
            snapshot.write_bytes(source.read_bytes())
            snapshot.chmod(0o400)
            source.write_text(EDITED, encoding="utf-8")
            finish(1)
            expect_prompt(request(ATTACHED), [[FIRST], [ATTACHED, ORIGINAL]], has_attachment=True)
            finish(2)
            snapshot.unlink()
            expect_prompt(request(MANUAL), [[FIRST], [ATTACHED], [MANUAL]])
            finish(3)
            submit("/quit")
            deadline = time.monotonic() + 5
            while True:
                exited, status = os.waitpid(child, os.WNOHANG)
                if exited:
                    child = None
                    assert os.waitstatus_to_exitcode(status) == 0, "Pi did not exit successfully"
                    break
                assert time.monotonic() < deadline, "Pi did not exit after /quit"
                drain(0.05)
            transcripts = list((root / "pi").rglob("*.jsonl"))
            assert len(transcripts) == 1, "expected one native Pi session"
            transcript = transcripts[0].read_text(encoding="utf-8")
            assert all(prompt in transcript for prompt in (FIRST, ATTACHED, MANUAL))
            assert "private snapshot" not in transcript and EDITED not in transcript
            assert server.requests.empty(), "Pi sent an unexpected model request"
        except Exception as failure:
            raise RuntimeError(f"{failure}\nPi terminal tail: {bytes(screen[-4000:])!r}") from failure
        finally:
            if child is not None:
                try:
                    os.kill(child, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                os.waitpid(child, 0)
            os.close(terminal)
            server.shutdown()
            worker.join()
    print("Pinned Pi sent the original staged bytes only in the selected user turn, omitted them from the manual follow-up and native transcript, and exited cleanly.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--node", required=True, type=Path)
    parser.add_argument("--package-root", required=True, type=Path)
    options = parser.parse_args()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        parser.error("the installed Pi attachment fixture requires Apple Silicon macOS")
    if not __debug__:
        parser.error("the fixture requires enabled assertions")
    node = options.node.resolve(strict=True)
    modules = (options.package_root / "node_modules").resolve(strict=True)
    verify_pin(node, modules)
    target = FIXTURES.parent.parent / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="pi-context-", dir=target) as scratch:
        probe(Path(scratch).resolve(), node, modules)


if __name__ == "__main__":
    main()
