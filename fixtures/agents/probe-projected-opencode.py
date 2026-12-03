#!/usr/bin/env python3
"""Verify projected usage and whole-session activity in pinned OpenCode V2."""

import argparse
import base64
import hashlib
import http.server
import json
import platform
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from contextlib import closing
from pathlib import Path
from queue import Empty, Queue

FIXTURES = Path(__file__).resolve().parent
VERSION = "1.19.3"
PROVIDER = "cate-fixture"
MODEL = "cate-fixture-model"
PROMPT = "Return the authoritative projected OpenCode marker."
ANSWER = "Cate projected OpenCode usage ready."
TOOL_MARKER = "Private OpenCode V2 fixture file contents."
TOKEN_USAGE = {"input": 12, "output": 4, "reasoning": 0, "cache": {"read": 0, "write": 0}}
BASIC_AUTH = "Basic " + base64.b64encode(b"cate:projected-fixture").decode()
PROMPT_OBSERVER = """
import { appendFileSync } from "node:fs";
const tracked = new Set([
  "session.next.prompt.admitted", "session.next.prompted",
  "session.next.step.started", "session.next.step.ended",
]);
export const PromptObserver = async ({ directory }) => ({
  event({ event }) {
    if (tracked.has(event.type)) {
      const { type, id, properties } = event;
      appendFileSync(`${directory}/prompt-events.jsonl`, JSON.stringify({ type, id, properties }) + "\\n");
    }
  },
});
"""

PROFILE = """(version 1)
(deny default)
(import "/System/Library/Sandbox/Profiles/dyld-support.sb")
(allow sysctl-read)
(allow process-info* (target self))
(allow process-fork)
(allow process-exec (literal (param "binary") "/usr/bin/git" "/bin/sh"))
(allow file-map-executable (subpath "/System/Library") (subpath "/usr/lib")
    (literal (param "binary") "/usr/bin/git" "/bin/sh"))
(allow file-read-metadata file-test-existence (path-ancestors (param "run")))
(allow file-read* (subpath (param "run")) (subpath "/System/Library") (subpath "/usr/lib")
    (subpath "/usr/share/icu") (subpath "/private/var/db/timezone")
    (literal "/usr/bin/git" "/bin/sh" "/dev/null" "/dev/random" "/dev/urandom" "/private/etc/localtime"))
(allow file-write* (subpath (param "run")) (literal "/dev/null"))
(allow network-outbound (remote tcp (param "model")))
(allow network-bind network-inbound (local ip (param "listener")))
"""


class ModelServer(http.server.HTTPServer):
    completed = False


class LifecycleModelServer(ModelServer):
    def __init__(self, project):
        self.file = project / "lifecycle-fixture.txt"
        self.file.write_text(TOOL_MARKER)
        self.started = Queue()
        self.release = Queue()
        self.requests = 0
        super().__init__(("127.0.0.1", 0), LifecycleModelHandler)


class ModelHandler(http.server.BaseHTTPRequestHandler):
    def setup(self):
        self.request.settimeout(5)
        super().setup()

    def log_message(self, *_args):
        pass

    def do_POST(self):
        body = self.model_request()
        if body is None:
            return
        self.send_model_stream({"role": "assistant", "content": ANSWER}, "stop", "chatcmpl-cate")
        self.server.completed = True

    def model_request(self):
        size = int(self.headers.get("Content-Length", "0"))
        if not 0 < size <= 128 * 1024:
            self.send_error(413)
            return
        body = json.loads(self.rfile.read(size))
        if (
            self.server.completed or self.path != "/v1/chat/completions"
            or body.get("model") != MODEL or body.get("stream") is not True
            or not any(
                message.get("role") == "user" and PROMPT in json.dumps(message.get("content"))
                for message in body.get("messages", [])
            )
        ):
            self.send_error(400)
            return
        return body

    def send_model_stream(self, delta, finish, identity):
        chunks = (
            {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": finish}]},
            {"choices": [], "usage": {"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16}},
        )
        frames = [
            "data: " + json.dumps({
                "id": identity, "object": "chat.completion.chunk",
                "created": 1, "model": MODEL, **chunk,
            }) + "\n\n"
            for chunk in chunks
        ]
        response = ("".join(frames) + "data: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)


class LifecycleModelHandler(ModelHandler):
    def do_POST(self):
        body = self.model_request()
        if body is None:
            return
        turn = self.server.requests
        if turn == 0 and any(tool.get("function", {}).get("name") == "read" for tool in body.get("tools", [])):
            delta = {"role": "assistant", "tool_calls": [{
                "index": 0, "id": "call_cate_read", "type": "function",
                "function": {"name": "read", "arguments": json.dumps({"path": str(self.server.file)})},
            }]}
            finish = "tool_calls"
        elif turn == 1 and any(
            message.get("role") == "tool" and message.get("tool_call_id") == "call_cate_read"
            and TOOL_MARKER in json.dumps(message.get("content"))
            for message in body["messages"]
        ):
            delta = {"role": "assistant", "content": ANSWER}
            finish = "stop"
        else:
            self.send_error(400, "expected the exact native read tool or its completed output")
            return
        self.server.requests += 1
        self.server.started.put(turn)
        try:
            released = self.server.release.get(timeout=12)
        except Empty:
            self.send_error(504, "the lifecycle fixture did not release this model call")
            return
        if released is None:
            return
        if released != turn:
            self.send_error(500, "unexpected fixture release")
            return
        self.send_model_stream(delta, finish, f"chatcmpl-cate-{turn}")
        self.server.completed = turn == 1


def prepare_model_catalog(root, model_port, tool_call=False):
    models = root / "models.json"
    models.write_text(json.dumps({PROVIDER: {
        "id": PROVIDER,
        "name": "Cate fixture",
        "env": [],
        "npm": "@ai-sdk/openai-compatible",
        "api": f"http://127.0.0.1:{model_port}/v1",
        "models": {MODEL: {
            "id": MODEL, "name": "Fixture model", "release_date": "2026-01-01",
            "attachment": False, "reasoning": False, "temperature": False, "tool_call": tool_call,
            "limit": {"context": 32768, "output": 1024},
        }},
    }}))
    return models


def verify_running_steps(request, session, model):
    # The coordinator's active map covers the full drain. Read the durable
    # history while the second model response remains held.
    running = {session: {"type": "running"}}
    if model.started.get(timeout=10) != 0 or request("/api/session/active")["data"] != running:
        raise RuntimeError("the exact session did not report active during its first model call")
    model.release.put(0)
    if model.started.get(timeout=10) != 1 or request("/api/session/active")["data"] != running:
        raise RuntimeError("the session went inactive between model calls")
    deadline = time.monotonic() + 4
    while True:
        history = request(f"/api/session/{session}/history")
        steps = [event for event in history["data"] if event["type"].startswith("session.next.step.")]
        if len(steps) >= 2 or time.monotonic() >= deadline:
            break
        time.sleep(0.05)
    step_types = [step["type"] for step in steps]
    first_step = ["session.next.step.started", "session.next.step.ended"]
    if history["hasMore"] or step_types not in (first_step, first_step + ["session.next.step.started"]):
        raise RuntimeError(f"expected the first native step to end while the next call was active: {step_types}")
    first, ended = (step["data"] for step in steps[:2])
    if (
        any(step["sessionID"] != session for step in (first, ended))
        or first["assistantMessageID"] != ended["assistantMessageID"]
        or ended["finish"] != "tool-calls"
    ):
        raise RuntimeError("the intermediate native completion did not identify the tool-call step")
    if request("/api/session/active")["data"] != running:
        raise RuntimeError("the exact session went inactive after its first durable step completion")
    wait = request(f"/api/session/{session}/wait", {}, unavailable=True)
    if wait.get("_tag") != "ServiceUnavailableError" or wait.get("service") != "session.wait":
        raise RuntimeError("the pinned wait endpoint did not report its documented availability")
    print("Pinned OpenCode V2 remained active after the first step ended and its native tool returned.", flush=True)
    model.release.put(1)
    return first["assistantMessageID"]


def admit_without_starting(request, path, session, project):
    payload = {"prompt": {"text": PROMPT}, "delivery": "queue", "resume": False}
    receipt = request(path, payload)["data"]
    message = receipt["id"]
    if not message.startswith("msg_") or not message.removeprefix("msg_").isalnum():
        raise RuntimeError("native OpenCode supplied an invalid admitted message ID")
    events = wait_for_prompt_events(project, 1)
    verify_prompt_event(events[0], "session.next.prompt.admitted", session, message)
    if len(events) != 1 or request("/api/session/active")["data"] != {}:
        raise RuntimeError("recording a prompt unexpectedly started the native session")
    if request(f"/api/session/{session}/context")["data"] != []:
        raise RuntimeError("the admitted input entered native model context before it was promoted")
    print("The native plugin observed prompt admission while the session was inactive and model context empty.", flush=True)
    wake = request(path, {**payload, "id": message, "resume": True})["data"]
    if wake != receipt:
        raise RuntimeError("retrying the exact native admission returned another receipt")
    return message, wake


def wait_for_prompt_events(project, count):
    path = project / "prompt-events.jsonl"
    deadline = time.monotonic() + 5
    while True:
        if path.is_file():
            rows = path.read_bytes().splitlines(keepends=True)
            complete = [json.loads(row) for row in rows if row.endswith(b"\n")]
            if len(complete) >= count:
                return complete
        if time.monotonic() >= deadline:
            raise RuntimeError(f"the native project plugin did not observe {count} prompt and step events")
        time.sleep(0.05)


def verify_prompt_event(event, kind, session, message):
    properties = event["properties"]
    if (
        event["type"] != kind or set(properties) != {"delivery", "messageID", "prompt", "sessionID", "timestamp"}
        or properties["sessionID"] != session or properties["messageID"] != message
        or properties["prompt"] != {"text": PROMPT} or properties["delivery"] != "queue"
    ):
        raise RuntimeError("the native prompt callback did not preserve the exact admitted text and identity")


def verify_prompt_promotion(project, session, message, context):
    events = wait_for_prompt_events(project, 4)
    if [event["type"] for event in events] != [
        "session.next.prompt.admitted", "session.next.prompted",
        "session.next.step.started", "session.next.step.ended",
    ] or len({event["id"] for event in events}) != 4:
        raise RuntimeError("the native project plugin did not observe one promotion and one distinct model step")
    verify_prompt_event(events[1], "session.next.prompted", session, message)
    start, end = (event["properties"] for event in events[2:])
    assistant = start["assistantMessageID"]
    if (
        start["sessionID"] != session or end["sessionID"] != session
        or end["assistantMessageID"] != assistant or assistant == message or end["finish"] != "stop"
        or set(start) != {"sessionID", "assistantMessageID", "agent", "model", "timestamp"}
        or set(end) != {"sessionID", "assistantMessageID", "finish", "cost", "tokens", "timestamp"}
        or [(row["id"], row["type"]) for row in context] != [(message, "user"), (assistant, "assistant")]
    ):
        raise RuntimeError("the native step did not expose the expected independent assistant identity")
    print("The separate API client's input promoted once with exact text and native user message ID. The prompt callback has no PTY origin, and model-step events carry only the independent assistant identity.", flush=True)


def read_session(port, project, lifecycle=None, prompt_evidence=False):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request(path, payload=None, unavailable=False):
        call = urllib.request.Request(
            f"http://127.0.0.1:{port}{path}",
            None if payload is None else json.dumps(payload).encode(),
            headers={"Authorization": BASIC_AUTH, "Content-Type": "application/json"},
        )
        try:
            with opener.open(call, timeout=2) as response:
                body = response.read(128 * 1024)
                return json.loads(body) if body else {}
        except urllib.error.HTTPError as error:
            if unavailable and error.code == 503:
                return json.loads(error.read(128 * 1024))
            raise RuntimeError(f"{path} failed with HTTP {error.code}") from error

    deadline = time.monotonic() + 8
    while True:
        try:
            request("/global/health")
            break
        except (urllib.error.URLError, ConnectionResetError):
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.05)

    if prompt_evidence:
        # Load the ordinary project plugin without making a conventional session.
        directory = urllib.parse.urlencode({"directory": str(project)})
        if request(f"/session?{directory}") != []:
            raise RuntimeError("expected a fresh OpenCode project when loading the prompt observer")
    session = request("/api/session", {
        "location": {"directory": str(project)},
        "model": {"id": MODEL, "providerID": PROVIDER},
        "agent": "build",
    })["data"]["id"]
    if not session.startswith("ses_") or not session.removeprefix("ses_").isalnum():
        raise RuntimeError("native OpenCode returned an invalid session ID")
    if lifecycle is not None and request("/api/session/active")["data"] != {}:
        raise RuntimeError("the fresh native session already reported active before submission")
    path = f"/api/session/{session}/prompt"
    if prompt_evidence:
        message, prompt = admit_without_starting(request, path, session, project)
    else:
        prompt = request(path, {"prompt": {"text": PROMPT}})["data"]
    if prompt["sessionID"] != session or prompt["prompt"]["text"] != PROMPT:
        raise RuntimeError("OpenCode did not admit the exact fixture prompt")
    first_step = verify_running_steps(request, session, lifecycle) if lifecycle is not None else None
    deadline = time.monotonic() + 10
    while True:
        context = request(f"/api/session/{session}/context")["data"]
        active = request("/api/session/active")["data"]
        if session not in active and any(
            row.get("tokens") and (first_step is None or (row["id"] != first_step and row.get("finish") == "stop"))
            for row in context
        ):
            break
        if time.monotonic() >= deadline:
            raise RuntimeError("OpenCode did not finish a projected model step")
        time.sleep(0.05)
    if lifecycle is not None:
        history = request(f"/api/session/{session}/history")
        events = history["data"]
        steps = [event for event in events if event["type"].startswith("session.next.step.")]
        if (
            history["hasMore"] or [step["type"] for step in steps] != [
                "session.next.step.started", "session.next.step.ended",
                "session.next.step.started", "session.next.step.ended",
            ]
            or any(event["type"].startswith("session.execution.") for event in events)
        ):
            raise RuntimeError("the pinned durable history did not have the expected final step boundary")
        start, stop = (step["data"] for step in steps[2:])
        if (
            any(step["sessionID"] != session for step in (start, stop))
            or start["assistantMessageID"] != stop["assistantMessageID"]
            or stop["assistantMessageID"] == first_step or stop["finish"] != "stop"
        ):
            raise RuntimeError("the final native completion did not identify its distinct step")
        print("The pinned V2 session became inactive after the final stop. Durable history exposed step boundaries and the wait route returned HTTP 503.", flush=True)
    if prompt_evidence:
        verify_prompt_promotion(project, session, message, context)
    return session, context


def verify_database(database, session, context, lifecycle):
    assistants = [row for row in context if row.get("type") == "assistant"]
    with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as reader:
        legacy = reader.execute("SELECT 1 FROM message WHERE session_id = ? LIMIT 1", (session,)).fetchone()
        projected = reader.execute(
            "SELECT id, time_created, data FROM session_message "
            "WHERE session_id = ? AND type = 'assistant' ORDER BY seq",
            (session,),
        ).fetchall()
    finishes = ("tool-calls", "stop") if lifecycle else ("stop",)
    if legacy is not None or len(assistants) != len(finishes) or len(projected) != len(finishes):
        raise RuntimeError("expected native projected assistants and no conventional rows")
    for message, (identity, created, payload), finish in zip(assistants, projected, finishes, strict=True):
        data = json.loads(payload)
        if (
            {"id": identity, "type": "assistant", **data} != message
            or data["model"]["id"] != MODEL or data["model"]["providerID"] != PROVIDER
            or data["time"]["created"] != created or data["time"]["completed"] < created
            or data["tokens"] != TOKEN_USAGE or data["cost"] != 0 or data["finish"] != finish
        ):
            raise RuntimeError("provider-written SQLite usage differs from the native projected response")
    if not any(part["type"] == "text" and part["text"] == ANSWER for part in assistants[-1]["content"]):
        raise RuntimeError("the final native projected assistant did not contain the fixture answer")
    print(f"Verified OpenCode {VERSION} projected-only model {MODEL}: {len(finishes)} step(s), 12 input and 4 output tokens per step, zero cost.", flush=True)


def probe(root, executable, history_test, lifecycle, prompt_evidence):
    binary = root / "opencode"
    shutil.copyfile(executable, binary)
    with binary.open("rb") as source:
        expected = json.loads((FIXTURES / "installed-opencode-macos-arm64.json").read_text())[VERSION]
        if hashlib.file_digest(source, "sha256").hexdigest() != expected["executable_sha256"]:
            raise RuntimeError("OpenCode executable does not match the pinned release")
    binary.chmod(0o500)
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", str(binary)], check=True)
    project = root / "project"
    for path in (project, *(root / name for name in ("data", "config", "state", "cache", "home", "tmp"))):
        path.mkdir(mode=0o700)
    database = root / "data/opencode.db"
    sandbox = root / "sandbox.sb"
    sandbox.write_text(PROFILE)
    server = LifecycleModelServer(project) if lifecycle else ModelServer(("127.0.0.1", 0), ModelHandler)
    with server as model:
        model_port = model.server_address[1]
        models = prepare_model_catalog(root, model_port, tool_call=lifecycle)
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            port = reservation.getsockname()[1]
        environment = {
            "OPENCODE_MODELS_PATH": str(models), "OPENCODE_DB": str(database),
            "OPENCODE_DISABLE_MODELS_FETCH": "1", "OPENCODE_DISABLE_DEFAULT_PLUGINS": "1",
            "OPENCODE_DISABLE_AUTOUPDATE": "1", "OPENCODE_DISABLE_EMBEDDED_WEB_UI": "1",
            "OPENCODE_DISABLE_LSP_DOWNLOAD": "1", "OPENCODE_DISABLE_PROJECT_CONFIG": "1",
            "OPENCODE_SERVER_USERNAME": "cate", "OPENCODE_SERVER_PASSWORD": "projected-fixture",
            "npm_config_offline": "true", "npm_config_fetch_retries": "0",
            "PATH": "/usr/bin:/bin", "HOME": str(root / "home"), "TMPDIR": str(root / "tmp"),
            **{f"XDG_{name.upper()}_HOME": str(root / name) for name in ("config", "cache", "data", "state")},
        }
        if prompt_evidence:
            plugin = root / "prompt-observer.js"
            plugin.write_text(PROMPT_OBSERVER)
            config = root / "prompt-observer.json"
            config.write_text(json.dumps({"plugin": [plugin.as_uri()]}))
            environment["OPENCODE_CONFIG"] = str(config)
        command = [
            "/usr/bin/sandbox-exec", "-D", f"run={root}", "-D", f"binary={binary}",
            "-D", f"model=localhost:{model_port}", "-D", f"listener=localhost:{port}",
            "-f", str(sandbox), str(binary), "--print-logs", "serve",
            "--hostname", "127.0.0.1", "--port", str(port),
        ]
        log = root / "server.log"
        worker = threading.Thread(target=model.serve_forever, daemon=True)
        worker.start()
        try:
            with log.open("wb") as output:
                child = subprocess.Popen(command, cwd=project, env=environment,
                                         stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT)
            try:
                session, context = read_session(port, project, model if lifecycle else None, prompt_evidence)
                if not model.completed:
                    raise RuntimeError("projected assistant did not come from the fixture model")
                verify_database(database, session, context, lifecycle)
            finally:
                child.terminate()
                try:
                    child.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
        except Exception:
            if log.is_file():
                print(log.read_text(errors="replace")[-12000:], flush=True)
            raise
        finally:
            if lifecycle:
                model.release.put(None)
            model.shutdown()
            worker.join()

    if history_test is not None:
        output = subprocess.check_output(
            [str(history_test), "--ignored", "--exact",
             "agent_usage::opencode::history::tests::opencode_history_reads_installed_projected_usage"],
            cwd=root,
            env={"TMPDIR": str(root / "tmp"), "CATE_TEST_OPENCODE_DB": str(database),
                 "CATE_TEST_OPENCODE_WORKSPACE": str(project)},
            text=True,
            timeout=10,
        )
        print(output, end="", flush=True)
        if "test result: ok. 1 passed;" not in output:
            raise RuntimeError("Cate did not run its installed projected usage test")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executable", type=Path, required=True)
    parser.add_argument("--history-test", type=Path, help="absolute path to the cate-engine lib test binary")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--lifecycle", action="store_true", help="observe a projected session across two native steps")
    modes.add_argument("--prompt-evidence", action="store_true", help="observe native plugin admission and promotion callbacks")
    args = parser.parse_args()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        parser.error("the installed OpenCode fixture requires Apple Silicon macOS")
    if args.lifecycle and args.history_test is not None:
        parser.error("--history-test expects the single-step usage probe")
    for path in (args.executable, args.history_test):
        if path is not None and (not path.is_absolute() or not path.is_file()):
            parser.error("fixture binaries must be explicit absolute paths")
    target = FIXTURES.parent.parent / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="opencode-projected-run.", dir=target) as directory:
        probe(Path(directory).resolve(), args.executable, args.history_test, args.lifecycle, args.prompt_evidence)


if __name__ == "__main__":
    main()
