# Debugging and failure artifacts

Use symbol-bearing dev builds with LLDB on macOS/Linux or the Visual Studio
native debugger on Windows. Compile optimized diagnostics with
`cargo build --profile profiling`; this profile retains symbols. Keep private
paths, workspace content, tokens and real account files out of reports.

Every xtask invocation writes reports/last-task.json with task, duration, outcome
and error. CI retains its console logs alongside this summary even when an
assertion or command fails. These files are ignored. Save a task's summary before
running another command if you need to retain both results. An inability to write
the summary is a task failure.

For a core failure, reproduce with `cargo xtask check` or `cargo xtask test`, then
run the failing crate/test with `cargo test -p <crate> <name> -- --nocapture`.
Include tool versions (`cargo xtask doctor`), target triple and the sanitized
failure output. A failed dependency/advisory fetch is a failure, not evidence of
a passing security check.

## Restore a quarantined workspace document on Unix

Create a backup while the workspace runtime is stopped. Use an existing
owner-private directory with mode `0700` outside the workspace and runtime data.
The backup records the workspace identity and durable sequence.

```sh
cate-engine backup-document /path/to/workspace --data-root /path/to/data \
  --to /path/to/private-backups/document.json
```

After the runtime quarantines a corrupt document, stop it and use the saved
backup. An existing private `document.json` copy from that workspace also works.

```sh
cate-engine restore-document /path/to/workspace --data-root /path/to/data \
  --from /path/to/private-backups/document.json
```

The command requires a missing destination and retained quarantine evidence. It
reports the restored durable sequence. Start the runtime separately and retry
the desktop connection. A client with a newer durable checkpoint stays blocked
until the runtime can account for that history.

## Native verification

`cargo xtask test-native --gpui-probe /path/to/probe.app` checks the signed
GPUI prototype on macOS. The runner requires an awake console session and
Screen Recording permission. It uses the launched process ID to select the
probe window, checks the expected background color in a ScreenCaptureKit
image, and retains evidence under `reports/native-window/`.

`cargo xtask test-native --gpui-input /path/to/probe.app` additionally requires
an unlocked console with Accessibility permission. It selects the unique
increment button in the launched process's foreground window, invokes a native
Accessibility press, checks the counter, and captures the window before and
after the action.

### App driver

`cargo xtask test-e2e` builds `cate-desktop-e2e`, which is the desktop's own UI
with a test driver inside, and runs every scenario in
`crates/cate-desktop/tests/e2e/driver.rs` on macOS. Run one scenario with:

```sh
cargo xtask test-e2e --filter \
  driver::editor_takes_typed_text_and_saves_its_exact_bytes
```

You can keep using the Mac. The app stays behind your windows, its key presses
and clicks exist only inside its own process, and your keyboard focus, pointer
and clipboard stay yours. Each scenario uses a temporary folder and its own
runtime. Only the `e2e` feature compiles the driver; no product build has it.

When a scenario fails it writes the accessibility tree (`tree.txt`), the window
list, a window image and the app's log to the directory named in its message.
Read the tree first: a missing or disabled element, or focus on another element,
usually explains the failure. Retain each test attempt's own outcome.

The driver also runs while the display sleeps and the session is locked, so
tests can run overnight. macOS stops the app's frames then, so the driver asks
for them itself, and nothing wakes or unlocks the Mac. macOS composes no window
image either: the evidence holds `no-window-image.txt` with the reason instead
of `window.png`. Such a run checks the accessibility tree, the app's behaviour
and the bytes on disk, but nothing about the pixels or the pace of frames. Runs
on a locked Mac whose display is on, or with several displays, are untested.

"built without the native-ui feature" means that another Cargo build replaced
`cate-desktop-e2e` in the target directory you use. Build it again with
`--features e2e,native-ui`, or use a target directory of your own.

A passing scenario does not prove:

- that macOS gives the app real focus, or anything about activation, window
  order, Spaces, full screen and input methods;
- that VoiceOver or another real Accessibility client can read or press
  anything: the driver reads the tree inside the app;
- the signed bundle, its sandbox and its entry point;
- page loading in the Browser, as this binary has no Browser host.

Use the signed native probes for these. The full list is under
[focus emulation](rust-rewrite.md#focus-emulation-and-what-it-cannot-prove).
