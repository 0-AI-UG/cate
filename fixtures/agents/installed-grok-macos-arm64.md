# Grok Build Apple Silicon probe

The [release pins](installed-grok-macos-arm64.json) identify the published
Grok Build 1.0.83 archive, the native executable, the bundled license notices,
and the Apple Developer ID signing requirement. The release archive is
available directly from the public npm registry.

The probe requires Apple Silicon macOS, Python 3.11 or newer, and `brotli`
on the tool runner's path. Pass the downloaded archive explicitly.

```sh
python3 fixtures/agents/probe-installed-grok.py --archive /absolute/path/to/grok-darwin-arm64-1.0.83.tgz --verify-only
cargo xtask test-installed-agents --agent grok --release 1.0.83 \
  --archive /absolute/path/to/grok-darwin-arm64-1.0.83.tgz
```

The first command checks the archive digests, extracts only the expected
members, and verifies the executable digest and Apple signature. The second
command also launches the release with a private home, working directory,
configuration, and temporary directory. It supplies a synthetic credential
for a loopback model and confines the process to that endpoint. The probe
requires a host without the system managed Grok directory. Its sandbox permits
the two optional managed configuration lookups to report that they are absent.
Both commands remove their temporary files.

The gate runs the signed CLI's single-turn command and interactive TUI in
separate Cate-owned PTYs with fresh private state. The interactive fixture
types the prompt through the terminal RPC, observes the prompt and reply on
the screen, and submits `/quit`. In both scenarios the loopback model holds
its response until the runtime reports authenticated Running. The gate then
observes Idle, verifies matching live and historical usage for 19 input and
7 output tokens, and checks a clean PTY exit. The captured submit and Stop
payloads identify the same prompt, session, checkout, and transcript. Cate's
historical reader also checks the original transcript directly.

The interactive gate then restarts Cate's runtime after the Grok process exits
normally. It resumes the recovered terminal slot with Grok's exact session ID
and repeats the exact request with the original cursor. The retry must return
the same receipt and leave exactly one live terminal before the fixture sends
a follow-up through the new PTY. The loopback model requires the
original user and assistant exchange before the follow-up. The conversation
RPC and native hooks verify both turns belong to the same provider session.
Resume requires both the verified update log and the same bounded companion
chat history that the provider uses for replay.

The interactive interrupt gate holds an event stream on the loopback model
and invokes Cate's Interrupt RPC. Grok 1.0.83 closes the request and restores
its draft. The native hook capture contains the original submit followed by
the recovery submit and Stop, with no completion hook for the canceled turn.
An unbound shutdown Stop after recovery records terminal exit.
The gate checks that Cate keeps the queued prompt intact. It then withdraws
that exact prompt, clears the restored draft, and submits a recovery prompt
through the same PTY. The conversation retains both user messages and only
the successful recovery answer.

The single-turn fixture omits cost from the model response. The interactive
loopback model reports 123,456,789 synthetic USD ticks. Grok records those
ticks on both the native turn and model. After the CLI exits, Cate's
historical Usage RPC reports 12,346 microdollars. The fixture uses a
synthetic provider response and credential.

[Gate evidence](../../reports/rewrite-mobile-sync-grok-rerun.log) ·
[Official xAI cost tracking format](https://docs.x.ai/developers/cost-tracking) ·
[Official Grok configuration documentation](https://docs.x.ai/build/settings)
