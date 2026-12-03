#!/usr/bin/env python3
"""Probe the pinned Grok CLI against a loopback model in a private macOS sandbox."""

import argparse
import base64
import hashlib
import http.server
import io
import json
import platform
import shutil
import socket
import subprocess
import tarfile
import tempfile
import threading
import time
from pathlib import Path
from urllib.parse import quote

FIXTURES = Path(__file__).resolve().parent
VERSION = "1.0.83"
MODEL = "cate-fixture"
PROMPT = "Return the Grok fixture marker."
ANSWER = "Cate Grok fixture ready."
FOLLOW_UP = "Continue the same Grok fixture conversation."
FOLLOW_UP_ANSWER = "Cate Grok fixture continued."
EDIT_PROMPT = "Edit fixture-edit.txt and write fixture-written.txt."
EDIT_ANSWER = "Cate Grok fixture edited."
# The loopback model drives Grok's native edit tools in this order. The Rust
# contract creates fixture-edit.txt and asserts the files and Review records.
EDIT_STEPS = [
    ("call_cate_grok_replace", "search_replace", lambda project: {
        "file_path": "fixture-edit.txt",
        "old_string": "original Grok fixture line",
        "new_string": "updated Grok fixture line",
    }, "The file fixture-edit.txt has been updated successfully."),
    ("call_cate_grok_write", "write", lambda project: {
        "file_path": str(project / "fixture-written.txt"),
        "content": "created by the Grok write fixture\n",
    }, "has been created."),
]
KEY = "cate-loopback-fixture"
# xAI cost tracking reports synthetic fixture cost in 10^-10 USD units.
# https://docs.x.ai/developers/cost-tracking
REPORTED_COST_TICKS = 123_456_789

PROFILE = """(version 1)
(deny default)
(import "/System/Library/Sandbox/Profiles/dyld-support.sb")
(allow sysctl-read)
(allow process-info* (target self))
(allow process-fork)
(allow process-exec (literal (param "binary") "/bin/sh" "/bin/bash" "/usr/bin/git"))
(allow file-map-executable (subpath "/System/Library") (subpath "/usr/lib")
    (literal (param "binary") "/bin/sh" "/bin/bash" "/usr/bin/git"))
(allow file-read-metadata file-test-existence (path-ancestors (param "root")))
(allow file-read* (subpath (param "root")) (subpath "/System/Library") (subpath "/usr/lib")
    (literal "/bin/sh" "/bin/bash" "/usr/bin/git" "/private/var/select/sh"
        "/dev/null" "/dev/random" "/dev/urandom" "/private/etc/localtime"))
;; Missing optional system configuration must produce ENOENT. The probe
;; requires the entire managed directory to be absent before launching.
(allow file-read-metadata file-test-existence
    (literal "/etc" "/private/etc" "/etc/grok" "/private/etc/grok"))
(allow file-read* (literal "/etc/grok/requirements.toml" "/etc/grok/managed_config.toml"
    "/private/etc/grok/requirements.toml" "/private/etc/grok/managed_config.toml"))
(allow file-write* (subpath (param "root")) (literal "/dev/null"))
(allow network-outbound (remote tcp (param "endpoint")))
%PTY%
"""

PTY_PROFILE = """(allow process-exec file-map-executable (literal (param "bridge")))
(allow file-read* file-write* file-ioctl (literal (param "tty")))
(allow file-read-metadata file-test-existence (path-ancestors (param "socket")) (literal (param "socket")))
(allow network-outbound (remote unix-socket (literal (param "socket"))))
"""


def extract_verified(archive: Path, root: Path) -> Path:
    pins = json.loads((FIXTURES / "installed-grok-macos-arm64.json").read_text())[VERSION]
    size_limit = 256 * 1024 * 1024
    with archive.open("rb") as source:
        payload = source.read(size_limit + 1)
        if len(payload) > size_limit:
            raise SystemExit("Grok archive exceeds the fixture size limit")
        integrity = "sha512-" + base64.b64encode(hashlib.sha512(payload).digest()).decode("ascii")
        if integrity != pins["archive_integrity"] or hashlib.sha256(payload).hexdigest() != pins["archive_sha256"]:
            raise SystemExit("Grok archive does not match the release pins")
        with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as bundle:
            for member, destination, expected in [
                ("package/bin/grok.br", root / "grok.br", None),
                (pins["notices_path"], root / "THIRD_PARTY_NOTICES.md", pins["notices_sha256"]),
            ]:
                member_info = bundle.getmember(member)
                if not member_info.isfile():
                    raise SystemExit(f"Invalid archive member: {member}")
                data = bundle.extractfile(member_info).read(size_limit + 1)
                if len(data) > size_limit or expected and hashlib.sha256(data).hexdigest() != expected:
                    raise SystemExit(f"Invalid data for archive member: {member}")
                destination.write_bytes(data)

    binary = root / "grok"
    subprocess.run(["brotli", "--decompress", str(root / "grok.br"), "-o", str(binary)], check=True)
    with binary.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != pins["executable_sha256"]:
            raise SystemExit("Grok executable does not match the release pin")
    binary.chmod(0o500)
    requirement = (
        f'=identifier "{pins["signing_identifier"]}" and anchor apple generic and '
        f'certificate leaf[subject.OU] = "{pins["signing_team"]}"'
    )
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "-R", requirement, str(binary)], check=True)
    return binary


class ModelServer(http.server.HTTPServer):
    completed = 0
    cancelled = 0
    resume = False
    interrupt = False
    hold: Path | None = None
    cost_ticks: int | None = None
    edit: Path | None = None


def turn_text(message):
    content = message.get("content")
    if (
        message.get("role") == "user"
        and isinstance(content, str)
        and content.startswith("<user_query>\n")
        and content.endswith("\n</user_query>")
    ):
        return content.removeprefix("<user_query>\n").removesuffix("\n</user_query>")
    return content


class ModelHandler(http.server.BaseHTTPRequestHandler):
    def setup(self):
        self.request.settimeout(5)
        super().setup()

    def log_message(self, *_args):
        pass

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= 128 * 1024:
            self.send_error(413)
            return
        request = json.loads(self.rfile.read(length))
        if (
            self.path != "/v1/chat/completions"
            or self.headers.get("Authorization") != f"Bearer {KEY}"
            or request.get("model") != MODEL
            or request.get("stream") is not True
        ):
            self.send_error(400)
            return
        messages = request.get("messages", [])
        if self.server.edit is not None:
            if request.get("tools"):
                self.edit_step(messages)
            else:
                # Grok summarizes the finished turn without tools.
                self.stream("chatcmpl-cate-summary", {"role": "assistant", "content": EDIT_ANSWER}, "stop")
            return
        turn = self.server.completed + self.server.cancelled + 1
        if self.server.resume:
            expected = [("user", PROMPT)]
            if turn == 2:
                expected += [("assistant", ANSWER), ("user", FOLLOW_UP)]
            markers = (PROMPT, ANSWER, FOLLOW_UP, FOLLOW_UP_ANSWER)
            exchange = [(message.get("role"), text) for message in messages
                        if (text := turn_text(message)) in markers]
            if turn > 2 or exchange != expected:
                self.send_error(400)
                return
        elif self.server.interrupt:
            prompts = [turn_text(message) for message in messages if message.get("role") == "user"]
            if (
                turn > 2
                or not prompts
                or prompts[-1] != (PROMPT if turn == 1 else FOLLOW_UP)
                or any(
                    message.get("role") == "assistant" and turn_text(message) == ANSWER
                    for message in messages
                )
            ):
                self.send_error(400)
                return
        elif not any(
            message.get("role") == "user" and PROMPT in json.dumps(message.get("content"))
            for message in messages
        ):
            self.send_error(400)
            return
        marker = "-2" if (self.server.resume or self.server.interrupt) and turn == 2 else ""
        if (hold := self.server.hold) is not None:
            if self.server.interrupt and turn == 1:
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.flush()
                (hold / "model-request").touch()
                self.request.settimeout(8)
                try:
                    if self.rfile.read(1) != b"":
                        return
                except ConnectionResetError:
                    pass
                except socket.timeout:
                    return
                self.server.cancelled += 1
                (hold / "model-cancelled").touch()
                return
            (hold / f"model-request{marker}").touch()
            deadline = time.monotonic() + 20
            while not (hold / f"release-model{marker}").is_file():
                if time.monotonic() >= deadline:
                    self.send_error(504)
                    return
                time.sleep(0.01)
        answer = FOLLOW_UP_ANSWER if marker else ANSWER
        self.stream(f"chatcmpl-cate{marker}", {"role": "assistant", "content": answer}, "stop")

    def edit_step(self, messages):
        prompts = [turn_text(message) for message in messages if message.get("role") == "user"]
        results = [message for message in messages if message.get("role") == "tool"]
        step = len(results)
        if not prompts or prompts[-1] != EDIT_PROMPT or step > len(EDIT_STEPS):
            self.send_error(400)
            return
        if step:
            call, _, _, success = EDIT_STEPS[step - 1]
            result = results[-1]
            if result.get("tool_call_id") != call or success not in str(result.get("content")):
                self.send_error(400)
                return
        else:
            (self.server.hold / "model-request").touch()
            deadline = time.monotonic() + 20
            while not (self.server.hold / "release-model").is_file():
                if time.monotonic() >= deadline:
                    self.send_error(504)
                    return
                time.sleep(0.01)
        if step == len(EDIT_STEPS):
            self.stream("chatcmpl-cate-edited", {"role": "assistant", "content": EDIT_ANSWER}, "stop")
            return
        call, name, arguments, _ = EDIT_STEPS[step]
        self.stream(f"chatcmpl-cate-edit-{step}", {"role": "assistant", "tool_calls": [{
            "index": 0, "id": call, "type": "function",
            "function": {"name": name, "arguments": json.dumps(arguments(self.server.edit))},
        }]}, "tool_calls")

    def stream(self, response_id, delta, finish_reason):
        chunks = [
            {"delta": delta, "finish_reason": None},
            {"delta": {}, "finish_reason": finish_reason},
        ]
        body = "".join(
            "data: " + json.dumps({
                "id": response_id, "object": "chat.completion.chunk", "created": 1,
                "model": MODEL, "choices": [dict(index=0, **chunk)],
            }) + "\n\n"
            for chunk in chunks
        )
        usage = {"prompt_tokens": 19, "completion_tokens": 7, "total_tokens": 26}
        if self.server.cost_ticks is not None:
            usage["cost_in_usd_ticks"] = self.server.cost_ticks
        body += "data: " + json.dumps({
            "id": response_id, "object": "chat.completion.chunk", "created": 1,
            "model": MODEL, "choices": [],
            "usage": usage,
        }) + "\n\n"
        response = (body + "data: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)
        self.server.completed += 1


def probe(
    root: Path,
    binary: Path,
    history_test: Path | None,
    cate_live_test: Path | None,
    cate_cli: Path | None,
    interactive: bool,
    reported_cost: bool,
    resume: bool,
    interrupt: bool,
    edit: bool,
) -> None:
    try:
        Path("/private/etc/grok").lstat()
    except FileNotFoundError:
        pass
    else:
        raise SystemExit("Run this fixture on a host without managed Grok configuration")
    state = root / "state"
    home = root / "home"
    tmp = root / "tmp"
    project = root / "project"
    for directory in [state, home, tmp, project]:
        directory.mkdir(mode=0o700)
    hooks = project / ".grok" / "hooks"
    hooks.mkdir(parents=True, mode=0o700)
    events = state / "fixture-events"
    events.mkdir(mode=0o700)
    capture = {
        "type": "command",
        "command": "IFS= read -r event; printf '%s\\n' \"$event\" >> \"$GROK_HOME/fixture-events/turn-hooks.jsonl\"",
        "timeout": 5,
    }
    (hooks / "fixture.json").write_text(json.dumps({
        "hooks": {
            event: [{"hooks": [capture]}]
            for event in (
                ("UserPromptSubmit", "StopCancelled", "Stop") if interrupt
                else ("UserPromptSubmit", "Stop")
            )
        },
    }))
    profile = root / "grok.sb"
    profile.write_text(PROFILE.replace("%PTY%", PTY_PROFILE if cate_live_test else ""))
    cost_ticks = REPORTED_COST_TICKS if reported_cost else None
    cost_environment = {"CATE_TEST_GROK_REPORTED_COST": "1"} if reported_cost else {}
    with ModelServer(("127.0.0.1", 0), ModelHandler) as server:
        port = server.server_address[1]
        server.hold = root if cate_live_test else None
        server.cost_ticks = cost_ticks
        server.resume = resume
        server.interrupt = interrupt
        server.edit = project if edit else None
        (state / "config.toml").write_text(f"""[models]
default = "{MODEL}"
[model.{MODEL}]
name = "Cate fixture"
model = "{MODEL}"
base_url = "http://127.0.0.1:{port}/v1"
env_key = "CATE_FIXTURE_KEY"
api_backend = "chat_completions"
context_window = 65536
max_completion_tokens = 256
supports_backend_search = false
""")
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            environment = {
                "HOME": str(home), "GROK_HOME": str(state), "TMPDIR": str(tmp),
                "PATH": "/usr/bin:/bin", "CATE_FIXTURE_KEY": KEY,
                "XAI_API_KEY": "xai-cate-loopback-fixture",
            }
            if cate_live_test:
                environment |= {
                    "CATE_TEST_GROK_RUN": str(root), "CATE_TEST_GROK_BINARY": str(binary),
                    "CATE_TEST_GROK_ENDPOINT": f"localhost:{port}", "CATE_TEST_CLI": str(cate_cli),
                    **cost_environment,
                }
                if edit:
                    contract = "edits::installed_grok_records_its_native_edits"
                elif interrupt:
                    contract = "installed_grok_interrupts_an_interactive_turn"
                elif resume:
                    contract = "installed_grok_resumes_across_a_runtime_restart"
                elif interactive:
                    contract = "installed_grok_reports_usage_from_interactive_input"
                else:
                    contract = "installed_grok_reports_cate_owned_usage"
                args = [
                    str(cate_live_test), "--ignored", "--exact", "--nocapture",
                    f"installed_grok::{contract}",
                ]
            else:
                args = [
                    "/usr/bin/sandbox-exec",
                    "-D", f"root={root}", "-D", f"binary={binary}",
                    "-D", f"endpoint=localhost:{port}", "-f", str(profile),
                    str(binary), "--single", PROMPT, "--model", MODEL,
                    "--disable-web-search", "--no-subagents", "--verbatim", "--max-turns", "1", "--trust",
                ]
            result = subprocess.run(
                args,
                cwd=project,
                env=environment,
                check=False,
                capture_output=True,
                text=True,
                timeout=90 if resume else 50 if cate_live_test else 30,
            )
        finally:
            if cate_live_test:
                (root / "release-model").touch()
            if resume or interrupt:
                (root / "release-model-2").touch()
            server.shutdown()
            worker.join()
        if cate_live_test:
            print(result.stdout, end="", flush=True)
            if "test result: ok. 1 passed;" not in result.stdout:
                raise SystemExit(
                    f"Cate did not verify the owned Grok PTY: {result.stderr.strip()[:2000]}\n"
                    f"Generated bridge: {(hooks / 'cate-hook.json').is_file()}. "
                    f"Observed hooks: {sorted(path.name for path in events.iterdir())}."
                )
        if (
            result.returncode != 0
            or (server.completed != 2 if resume else not server.completed)
            or (interrupt and (server.cancelled, server.completed) != (1, 1))
            or (not cate_live_test and ANSWER not in result.stdout)
        ):
            raise SystemExit(
                f"Grok local-model probe failed (exit {result.returncode}, "
                f"loopback model reached: {server.completed}): {result.stderr.strip()[:600]}"
            )
    bucket = quote(str(project), safe="-_.!~*'()")
    transcripts = list((state / "sessions" / bucket).glob("*/updates.jsonl"))
    if len(transcripts) != 1:
        raise SystemExit("Expected one Grok transcript in the exact checkout bucket")
    transcript, = transcripts
    session = transcript.parent.name
    path = events / "turn-hooks.jsonl"
    if not path.is_file():
        raise SystemExit("Grok did not emit the expected turn hooks")
    if interrupt:
        verify_interruption(path, session, project, transcript)
        return
    turns = []
    for line in transcript.read_text().splitlines():
        params = json.loads(line).get("params", {})
        update = params.get("update", {})
        if params.get("sessionId") == session and update.get("sessionUpdate") == "turn_completed":
            turns.append(update)
    if len(turns) != (2 if resume else 1):
        kinds = [json.loads(line).get("params", {}).get("update", {}).get("sessionUpdate")
                 for line in transcript.read_text().splitlines()]
        raise SystemExit(f"Unexpected number of completed turns in the Grok session: {len(turns)} in {kinds}")
    expected_prompt = (
        EDIT_PROMPT if edit
        else f"Complete this coding task:\n\n{PROMPT}" if cate_live_test and not interactive
        else PROMPT
    )
    prompts = [expected_prompt, FOLLOW_UP] if resume else [expected_prompt]
    submitted = 0
    stopped = set()
    for line in path.read_text().splitlines():
        event = json.loads(line)
        name = event.get("hookEventName")
        if (
            event.get("sessionId") != session
            or event.get("cwd") != str(project)
            or event.get("workspaceRoot") != str(project)
        ):
            raise SystemExit(f"Grok {name} hook did not identify the exact session and checkout")
        if name == "user_prompt_submit":
            if (
                submitted >= len(turns)
                or event.get("prompt") != prompts[submitted]
                or event.get("promptId") != turns[submitted].get("prompt_id")
            ):
                raise SystemExit("Grok submit hook did not identify the completed prompt")
            submitted += 1
        elif name == "stop":
            if submitted == 0 or event.get("transcriptPath") != str(transcript):
                raise SystemExit("Grok Stop hook did not identify the completed transcript")
            stopped.add(submitted)
        else:
            raise SystemExit(f"Unexpected Grok turn hook: {name!r}")
    if submitted != len(turns) or stopped != set(range(1, len(turns) + 1)):
        raise SystemExit("Grok did not submit and stop each completed turn")
    if edit:
        print("Pinned Grok matched the submit and Stop hooks of its native edit turn.", flush=True)
        return
    for turn in turns:
        usage = turn.get("usage", {})
        models = usage.get("modelUsage", {})
        model = models.get(MODEL, {})
        if set(models) != {MODEL} or (model.get("inputTokens"), model.get("outputTokens")) != (19, 7):
            raise SystemExit("Grok transcript did not record the loopback model's exact usage")
        if (usage.get("costUsdTicks"), model.get("costUsdTicks")) != (cost_ticks, cost_ticks):
            raise SystemExit("Grok transcript did not preserve the expected turn and model cost")
    if reported_cost:
        print(f"Pinned Grok preserved {cost_ticks} synthetic USD ticks for the turn and model.", flush=True)
    print(
        f"Pinned Grok {VERSION} matched the submit and Stop hooks to the checkout, "
        f"session, and transcript, and recorded 19 input and 7 output tokens for {MODEL}.",
        flush=True,
    )
    if history_test is not None and not resume:
        subprocess.run(
            [str(history_test), "--ignored", "--exact",
             "agent_usage::grok::tests::grok_history_reads_installed_loopback_transcript"],
            env={
                "TMPDIR": str(tmp),
                "CATE_TEST_GROK_HOME": str(state),
                "CATE_TEST_GROK_WORKSPACE": str(project),
                **cost_environment,
            },
            cwd=root,
            check=True,
            timeout=10,
        )


def verify_interruption(path: Path, session: str, project: Path, transcript: Path):
    events = [json.loads(line) for line in path.read_text().splitlines()]
    kinds = [event.get("hookEventName") for event in events]
    expected = ["user_prompt_submit", "user_prompt_submit", "stop"]
    if kinds not in (expected, [*expected, "stop"]):
        identities = [
            (event.get("hookEventName"), event.get("promptId"),
             event.get("transcriptPath") == str(transcript), event.get("reason"))
            for event in events[:12]
        ]
        raise SystemExit(f"Grok interrupt emitted unexpected hooks before recovery: {identities!r}")
    for event in events:
        if (
            event.get("sessionId") != session
            or event.get("cwd") != str(project)
            or event.get("workspaceRoot") != str(project)
        ):
            raise SystemExit("Grok interrupt hooks did not identify the exact session and checkout")
    first, second, completed, *shutdown = events
    keys = [event.get("promptId") for event in (first, second)]
    if (
        [first.get("prompt"), second.get("prompt")] != [PROMPT, FOLLOW_UP]
        or not all(isinstance(key, str) and key for key in keys)
        or keys[0] == keys[1]
        or completed.get("promptId") != keys[1]
        or completed.get("reason") != "end_turn"
        or completed.get("transcriptPath") != str(transcript)
    ):
        raise SystemExit("Grok interrupt hooks did not preserve the native prompt and transcript identities")
    if shutdown and (
        shutdown[0].get("promptId") is not None
        or shutdown[0].get("reason") != "shutdown"
        or shutdown[0].get("transcriptPath") != str(transcript)
    ):
        raise SystemExit("Unexpected Grok terminal shutdown hook")
    print("Pinned Grok closed the canceled request without a completion hook and completed manual recovery in the same session.")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", required=True, type=Path)
    parser.add_argument("--verify-only", action="store_true")
    parser.add_argument("--history-test", type=Path, help="absolute path to the cate-engine lib test binary")
    parser.add_argument("--cate-live-test", type=Path, help="absolute path to the provider contract test binary")
    parser.add_argument("--cate-cli", type=Path, help="absolute path to the Cate hook relay binary")
    parser.add_argument("--interactive", action="store_true", help="exercise normal input in the Cate-owned Grok TUI")
    interactive_checks = parser.add_mutually_exclusive_group()
    interactive_checks.add_argument("--resume", action="store_true", help="restart the runtime and resume the interactive session")
    interactive_checks.add_argument("--interrupt", action="store_true", help="interrupt the held turn and verify manual recovery")
    interactive_checks.add_argument("--edit", action="store_true", help="drive native edit tools and verify their Review records")
    parser.add_argument("--reported-cost", action="store_true", help="include synthetic provider-reported cost")
    options = parser.parse_args()
    if options.history_test is not None:
        if options.verify_only or not options.history_test.is_absolute():
            parser.error("--history-test requires a model probe and an absolute binary path")
    if (options.cate_live_test is None) != (options.cate_cli is None):
        parser.error("--cate-live-test and --cate-cli must be supplied together")
    if options.interactive and options.cate_live_test is None:
        parser.error("--interactive requires the Cate provider contract and hook relay binaries")
    if options.resume and not options.interactive:
        parser.error("--resume requires --interactive")
    if options.interrupt and (not options.interactive or options.history_test is not None):
        parser.error("--interrupt requires --interactive and runs its own conversation assertions")
    if options.edit and (not options.interactive or options.history_test is not None or options.reported_cost):
        parser.error("--edit requires --interactive and runs its own Review assertions")
    if options.reported_cost and options.verify_only:
        parser.error("--reported-cost requires a model probe")
    if options.cate_live_test is not None and (
        options.verify_only or not options.cate_live_test.is_absolute() or not options.cate_cli.is_absolute()
    ):
        parser.error("the Cate-owned fixture requires a model probe and absolute binary paths")
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise SystemExit("The installed Grok fixture requires Apple Silicon macOS")
    target = FIXTURES.parent.parent / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="grok-provider-", dir=target) as scratch:
        root = Path(scratch).resolve()
        binary = extract_verified(options.archive, root)
        print(f"Verified Grok {VERSION} archive, notices, executable, and Apple signature.", flush=True)
        if not options.verify_only:
            probe(
                root, binary, options.history_test, options.cate_live_test, options.cate_cli,
                options.interactive, options.reported_cost, options.resume, options.interrupt,
                options.edit,
            )


if __name__ == "__main__":
    main()
