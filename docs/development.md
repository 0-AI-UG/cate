# Development

This is how to set up, build, test, run and release the Rust rewrite.
[Platform setup](platform-setup.md) covers toolchains and SDKs.
[Setup status](setup-status.md) records what is implemented and pending.

## Commands

| Command | Bootstrap behavior |
| --- | --- |
| `cargo xtask setup` | Fetch locked Cargo sources, install pinned cargo-deny, pin RustSec, verify existing assets, create ignored build/data/report roots |
| `cargo xtask doctor` | Check core toolchain, native compiler, Git and cargo-deny |
| `cargo xtask doctor --native` / `--mobile` | Diagnose extra SDKs and fail on missing/unimplemented native prerequisite probes |
| `cargo xtask build [--target <triple>]` | Compile the workspace and enable the native UI on macOS |
| `cargo xtask build-desktop [--target <triple>]` | Compile the macOS desktop executable with GPUI |
| `cargo xtask assemble-desktop` | Stage a macOS app with the executable, verified notices, and covered source |
| `cargo xtask build-engine [--target <triple>]` | Compile only headless engine and CLI binaries |
| `cargo xtask build-id` | Print the source-derived identity of a clean committed checkout |
| `cargo xtask check [--target <triple>]` | Formatting, clippy, compilation, resolved graph/features, assets, inventory and cargo-deny |
| `cargo xtask test` | Headless unit, public-interface integration and process startup smoke tests |
| `cargo xtask test-update --scenario engine-feed-recovery` | Exercise a truncated download from a signed fixture feed, then retry and replace the isolated workspace engine |
| `cargo xtask test-update --scenario engine-activation-recovery` | Refuse an occupied endpoint after shutdown and verify explicit restoration of the previous signed engine selection |
| `cargo xtask test-update --scenario packaged-app-recovery` | Swap private signed macOS fixture apps, restore the previous app after a failed launch, and verify the engine selection |
| `cargo xtask test-update --scenario welcome-restart <previous.app> <candidate.app>` | Press Restart to Update in a private signed macOS installation and verify the replacement reaches Welcome |
| `cargo xtask test-installed-agents --agent pi ...` | Run the installed Pi gate; see [installed agent gates](#installed-agent-gates) |
| `cargo xtask coverage [--package <name>]` | Instrumented headless tests and LLVM source coverage reports |
| `cargo xtask perf --terminal-screen` | Measure release screen projection for redraw, echo, and scroll, and retain timing and payload data in `reports/` |
| `cargo xtask perf --terminal-pty` | Measure open, resize, close, and reconnect for eight admitted views on a native PTY |
| `cargo xtask dev --headless --fresh` | Start an isolated Unix engine fixture in the foreground |
| `cargo xtask dev --native --fresh` | Build and run an isolated signed macOS desktop and its engine in the foreground |
| `cargo xtask dev --native --profile` | The same in a persistent isolated profile whose state survives restarts |
| `cargo xtask test-e2e [--filter <id>]` | Build and launch the isolated native desktop test gate |
| `cargo xtask test-native --desktop <app>` | Launch a signed Cate app with isolated data and verify the rendered workspace window on macOS |
| `cargo xtask test-native --desktop-input <app>` | Verify the signed app's native folder picker using Accessibility |
| `cargo xtask test-native --desktop-workspace <app>` | Open a seeded live workspace and verify the rendered canvas in signed Cate |
| `cargo xtask test-native --desktop-warnings <app>` | Open an isolated workspace with a damaged document and verify the rendered warning, disabled layout controls and retained recovery bytes |
| `cargo xtask test-native --desktop-power <app>` | Change shared lifetime settings and verify the fixture engine's macOS keep-awake assertion starts and releases |
| `cargo xtask test-native --desktop-skill-sources <app>` | Verify validation, registration, persistence across pane reopen, and removal of workspace skill sources |
| `cargo xtask test-native --desktop-engine-recovery <app>` | Exercise the rendered recovery action after a verified replacement exits before serving, then verify the recovered workspace and selection |
| `cargo xtask test-native --desktop-terminal <app>` | Verify keyboard receipt, PTY resize, manual scrollback, workspace scrollback settings and Terminal Find in the same live shell |
| `cargo xtask test-native --desktop-terminal-keyboard <app>` | Verify the actual Kitty press and release bytes from a native Control-C event pair |
| `cargo xtask test-native --desktop-terminal-fit <app>` | Resize the window, verify the PTY grid stays intact until Fit Terminal, then rename the terminal |
| `cargo xtask test-native --desktop-terminal-mouse <app>` | Verify exact PTY mouse-report bytes when the system pointer is already inside the first cell of the owned Cate terminal |
| `cargo xtask test-native --desktop-terminal-link <app>` | Verify an OSC 8 link replaced during Command-click is retired and a fresh click opens the exact loopback URL in Cate Browser |
| `cargo xtask test-native --desktop-live-agent <app>` | Start a private Codex PTY before opening the signed app and verify its tab caption and working status |
| `cargo xtask test-native --desktop-workspace-history <app>` | Close an isolated local workspace to recents, reopen it, and forget it without changing project files |
| `cargo xtask test-native --desktop-runtime-lifecycle <app>` | Cancel a busy Stop, confirm it, and explicitly Start the signed fixture runtime under a fresh epoch |
| `cargo xtask test-native --desktop-repository <app>` | Verify repository diffs, linked worktree adoption, and managed archive verification and restoration in signed Cate |
| `cargo xtask test-native --desktop-repository-history <app>` | Verify the primary checkout's commit and root diffs and a distinct commit in an adopted checkout in signed Cate |
| `cargo xtask test-native --desktop-review <app>` | Add Review through the canvas, verify live edits and commit grouping preserve the selected diff, and inspect a closed source's captured rename |
| `cargo xtask test-native --desktop-relations <app>` | Create a directed canvas relation between two fixture panels, change its kind and label, reject a duplicate, undo and redo removal, toggle the minimap with Shift-Command-M, and create a terminal from the empty-canvas right-click menu |
| `cargo xtask test-native --desktop-files <app>` | Verify recovered drafts after restart, file browsing, entry creation and rename, editor actions, and live updates in Markdown and standalone image previews |
| `cargo xtask test-native --desktop-pdf <app>` | Verify Preview PDF in Files against a dev bundle with a PDF.js stage |
| `cargo xtask test-native --desktop-file-drop <app>` | Verify a real AppKit file drop onto a directory row, exact workspace bytes, the visible destination row, and absence of a parent-folder copy |
| `cargo xtask test-native --desktop-canvas-drop <app>` | Verify a real AppKit file drop onto empty canvas: exact bytes in `.cate/tmp` and a Files panel on the canvas showing the copy |
| `cargo xtask test-native --desktop-editor-clients <app>` | Pair two isolated signed clients over loopback Direct, verify live draft convergence and local conflict handling, then close one client and check the survivor's exact saved bytes |
| `cargo xtask test-native --desktop-browser-library <app>` | Verify bookmark and History controls, cancel and retry a native save, then remove the workspace download and verify the exported bytes |
| `cargo xtask test-native --desktop-browser-panel <app>` | Verify visible browser pixels before and after a same-page DOM update in a team-signed routed macOS bundle |
| `CATE_NATIVE_BROWSER_WHEEL=1 cargo xtask test-native --desktop-browser-panel <app>` | Also verify scrolling in the same painted page with the system pointer over it |
| `CATE_BROWSER_FRAME_TRACE=1 CATE_NATIVE_BROWSER_WHEEL=1 cargo xtask test-native --desktop-browser-panel-dev <app>` | Record the Browser frame handoff alongside native paint and scroll evidence |
| `CATE_NATIVE_BROWSER_CLICK=1 cargo xtask test-native --desktop-browser-panel <app>` | Also verify a primary click changes the painted page with the system pointer over the local test button |
| `CATE_NATIVE_BROWSER_NAVIGATION=1 cargo xtask test-native --desktop-browser-panel <app>` | Verify a local link click updates the address and paints its destination with one request per document |
| `CATE_NATIVE_BROWSER_KEYBOARD=1 cargo xtask test-native --desktop-browser-panel <app>` | Verify native typing, Backspace, and Return in the focused local form |
| `CATE_NATIVE_BROWSER_RETRY=1 cargo xtask test-native --desktop-browser-panel-dev <app>` | Hold the private response through the first-frame timeout, press Retry, and verify that the original document paints |
| `CATE_NATIVE_BROWSER_HISTORY=1 cargo xtask test-native --desktop-browser-panel-dev <app>` | Verify a single History visit across Go, repaint, and native scrolling, with zero visits for a truncated load |
| `CATE_NATIVE_BROWSER_REDIRECT_HISTORY=1 cargo xtask test-native --desktop-browser-panel-dev <app>` | Verify one History visit at the final link destination and zero at the redirect URL |
| `CATE_NATIVE_BROWSER_TITLE=1 cargo xtask test-native --desktop-browser-panel-dev <app>` | Verify the initial title and a title-only update with one History visit |
| `CATE_NATIVE_BROWSER_WHEEL_ROUTING=1 cargo xtask test-native --desktop-browser-panel-dev <app>` | Verify that an unfocused wheel pans the Canvas and a focused wheel scrolls the page without moving the Canvas |
| `cargo xtask stop-dev --run <id>` | Stop the processes owned by one live development run |
| `cargo xtask clean --run <id>` | Remove the fixture workspace and data for one stopped development run |
| `cargo xtask package --output-root <dir> --derive-build-id` | Build a complete macOS release candidate: signed engine archive, app bundle, update archive and checksums |
| `cargo xtask release-gate <candidate>` | Verify a candidate and require complete assets, Developer ID signing, notarization, the production engine key and publication |
| `cargo xtask desktop-app-update <subcommand>` | Replace, accept, roll back, archive, prepare a feed for, or activate a macOS app update |
| `cargo xtask prepare-engine-release` | Stage a native engine and its detached signing input under an explicit private output root |
| `cargo xtask archive-engine-release` | Assemble the verified engine and CLI with dependency notices and pinned skills |
| `cargo xtask prepare-engine-feed` | Prepare an offline signing input for a verified native archive's channel feed |
| `cargo xtask verify-engine-feed` | Verify the detached feed signature against its channel and native archive |
| `cargo xtask verify-engine-archive` | Verify the signed archive and probe the staged native executables |
| `cargo xtask install-engine-archive` | Verify and atomically install a complete native engine build |
| `cargo xtask retire-engine-archive` | Retire an unused archive-installed build using its original signed package |
| `cargo xtask verify-engine-release` | Verify signed engine binary/metadata on its native host; arguments below |
| `cargo xtask retire-engine-release` | Retire one unused signed build from a lease-managed Unix installation root |
| `cargo xtask prune-engine-releases` | Discover and retire unused signed builds while preserving the selected build and pins |
| `cargo xtask architecture [--target <triple>]` | Inspect resolved normal/build dependencies and shipping features for one target |
| `cargo xtask assets --check` | Check asset and license-file digests, source/license metadata and checkout containment |
| `cargo xtask assets --check --require-complete` | Also reject pending/empty release assets |
| `cargo xtask assets --check-pdf <stage>` | Verify the pinned offline PDF.js stage, its file digests, and accompanying notices |
| `cargo xtask skills-index --sources <declarations> --candidates <snapshot>` | Validate and curate the supplied candidate snapshot to stdout |
| `cargo xtask skills-index --sources <declarations> --candidates <snapshot> --discover <output> --generated-at <UTC timestamp>` | Read public GitHub sources at resolved commits, carry over the supplied first-party candidates, and publish the validated index to a local file |
| `cargo xtask skills-index --sources <declarations> --checkout <path> --discover <output> --generated-at <UTC timestamp>` | Read first-party skill metadata from the provided local checkout and discover the public GitHub sources before publishing the validated index |
| `cargo xtask inventory` | Validate legacy scenario locations and referenced tests |
| `cargo xtask inventory --require-complete` | Reject pending behavioral replacement coverage |

`cargo xtask help` lists working commands. Reserved commands and modes fail
until implemented.

Do not use `cargo test --all-features` for ordinary tests. The `e2e` feature
builds `cate-desktop-e2e`, which carries the in-process test driver, and the
tests that use it. Both the binary and the test target require that feature, and
the production graph check rejects it.

The driver tests need a logged-in graphical session but not your attention. The
app stays behind your windows, takes no focus and never moves the pointer. What
they cannot prove is listed under
[focus emulation](rust-rewrite.md#focus-emulation-and-what-it-cannot-prove).

## Build IDs

The build commands accept `--release` and either `--build-id <id>` or
`--derive-build-id`. Derivation requires a clean Git worktree and index with
the exact committed `Cargo.lock` and `assets/manifest.json`. It hashes those
bytes with the commit and tree IDs and rechecks the source after Cargo
succeeds. The ID printed by `build-id` can be reused across release target
jobs.

The chosen ID is compiled into version and hello metadata alongside Cargo's
actual target. With neither option, the xtask build commands clear ambient
`CATE_BUILD_ID` and produce an unidentified development build. Direct Cargo
builds may inject `CATE_BUILD_ID` explicitly; the protocol build script
validates it. IDs use at most 80 ASCII letters, digits or `._-+`, and begin
with a letter or digit. A build ID does not sign or publish a release. Release
manifests must bind the exact binary digest and agree with its version,
compatibility, target and build ID.

## Data and generated output

Builds use `target/`. Dev runs use `target/dev/<run-id>` for all injected
device and workspace data, the manifest, process handles and endpoints. Never
fall back to `~/.cate` or the Electron application's user data.

Tests create unique OS-temporary fixture roots, remove only their own roots
and never alter HOME. Generated assets, bindings, packages and symbols belong
in ignored `target/staging/`. Test, coverage and diagnostic results belong in
`reports/`.

The macOS desktop reads its device root from `CATE_DESKTOP_DATA_ROOT` and its
trusted 44-byte engine release public key from the file named by
`CATE_DESKTOP_RELEASE_KEY`. `CATE_DESKTOP_ENGINE_ROOT` selects the
installation root; the default is `engines` under the device root. A build
with a bundled signed engine archive can set `CATE_DESKTOP_BUNDLED_ENGINE`
and, when needed, `CATE_DESKTOP_LEGACY_ASSETS`. Set
`CATE_DESKTOP_ENGINE_ARCHIVE_CACHE` to the absolute path of an existing signed
package cache to prune engine installations every 24 hours. Selection, saved
pins and active leases protect installed engines. Use isolated directories
and a fixture key for development runs.

Development hooks (`CATE_DESKTOP_DEV_*`, the terminal startup probe and
`CATE_BROWSER_FRAME_TRACE`) and path overrides such as
`CATE_DESKTOP_RELEASE_KEY` work only in builds without a compiled release
key. `cargo xtask package` builds ignore them and accept only an injected
data root. Packaged defaults are described under
[macOS release candidates](#macos-release-candidates).

Asset refresh is deliberate. `assets/manifest.json` pins assets with content
and license-file digests. Pending groups make release-completeness checks
fail. `assets/icons/provenance.json` records pinned archives, shape
comparisons and the pending default.

## Running the engine and desktop

### Headless engine

`cargo xtask dev --headless --fresh` builds the engine and starts it with a
disposable project under `target/dev/<id>/`. It prints the run ID to stderr
and one JSON record to stdout once the runtime is ready. The same directory
holds the private `run.json` manifest and engine diagnostics. Ctrl-C or
`cargo xtask stop-dev --run <id>` requests ordered shutdown and waits for the
engine to exit. `cargo xtask clean --run <id>` requires a recorded clean exit
and removes the run's project and state. An interrupted supervisor or unclean
engine exit leaves the run for inspection. The checkout path must leave room
for the runtime socket under the platform's socket path limit.

### Native desktop

`cargo xtask dev --native --fresh` builds the engine and native macOS desktop,
stages an ad-hoc signed `Cate Dev.app` in the run directory and opens the
fixture workspace. A fresh workspace shows the trust prompt. The run record is
published once the workspace or its trust prompt is ready. Closing the window
stops the engine. A stop request or Ctrl-C lets the desktop quit and flush
state before the engine stops. Diagnostics stay in the run directory.

`cargo xtask dev --native --profile` uses the persistent run
`target/dev/00000000`, so settings, workspace history and the project's canvas
and editor state survive restarts. It never uses HOME or a release
installation. `cargo xtask clean --run 00000000` resets it after a clean stop.

For input-free screenshots of a shell view, set `CATE_DESKTOP_DEV_SHOW`. The
desktop opens that view once the workspace shows. `--trust` skips the trust
prompt for the run's own project.

```sh
CATE_DESKTOP_DEV_SHOW=settings:agents cargo xtask dev --native --fresh --trust
CATE_DESKTOP_DEV_SHOW=palette cargo xtask dev --native --fresh --trust
CATE_DESKTOP_DEV_SHOW=whats-new cargo xtask dev --native --fresh --trust
```

Settings pages use their lowercase title with dashes: `providers`, `skills`,
`skill-sources`, `terminal`, `availability`, `appearance`, `notifications` and
`canvas`. Settings is an overlay inside the workspace window, so capture that
window. The variable works only under `cargo xtask dev`. An unknown value
stops the desktop with an error. `cargo xtask test-native` bundles ignore it.

### Browser and PDF stages for native dev

On Apple Silicon, native dev uses the reviewed routed Servo stage in
`target/servo-dev-stage-v5` for private Browser protocol 5. Use the complete
stage produced by `fixtures/servo-svg-alignment/stage-reviewed-release.py`,
including its audit, native frame proof, source and notices. The dev command
validates the stage and embeds its host and the private XPC service before
ad-hoc signing. This needs Xcode's command-line tools and a graphical session,
but no Apple account or signing certificate. Release bundles use Apple-team
authentication. Set `CATE_DEV_SERVO_STAGE` to an absolute stage path stored
elsewhere.

Native dev can bundle a verified PDF.js stage from `target/pdf-dev-stage` or
the absolute path in `CATE_DEV_PDF_STAGE`. Preview PDF in Files needs a
reviewed routed Servo stage with native PDF frames. Build the host and the
PDF.js stage against the same pinned bundle descriptor. The dev bundle
verifies the PDF.js stage before signing.

The bounded PDF development stage previews exact captures up to 32 MiB. It
paints embedded glyphs as Canvas paths for large documents and lists
attachment names in bounded previews. Payload access uses the original PDF
export. Run it from the repository root with the paired stages:

```sh
CATE_DEV_SERVO_STAGE="$PWD/target/pdf-attachment-candidate-413/servo-dev" \
CATE_DEV_PDF_STAGE="$PWD/target/pdf-attachment-candidate-413/pdf" \
cargo xtask dev --native --fresh
```

[Bounded PDF stage replay](../fixtures/servo-svg-alignment/pull-native.md)

### Engine commands

The engine supports `--version`, path-free `version --json` and
`inspect <root> --data-root <absolute-path>`. Inspect validates injected paths
and reports configuration without creating state or starting services. Unix
`serve` and `bridge` run the document runtime described in setup status. The
CLI supports `version [--json]`.

- `cate-engine serve --bundled-skills <absolute-installed-build-directory>`
  with the normal workspace and data-root arguments serves bundled skills in a
  direct development launch. The bundle directory must be outside the
  workspace.
- `cate-engine serve --resume-stopped <epoch>` with explicit workspace and
  data-root arguments restarts a deliberately stopped runtime.
- `cate-engine prune-workspace-staging <workspace> --data-root <data-root>`
  reclaims abandoned atomic-write staging for one inactive workspace on Unix.
  Use the same workspace and data root used to serve it. The command verifies
  the registration, holds the registry and inactive activity locks, and
  reports the number of removed files as JSON. It keeps the endpoint and
  persistent workspace state.
- `cate-engine prune-empty-workspace-runtime <workspace> --data-root
  <data-root>` removes an empty runtime directory left by an interrupted
  start. It takes the startup registry lock and reports a JSON `removed`
  boolean, `false` for a missing directory or one with any entry, including
  an inactive activity lock. An unsafe path or a held startup registry lock
  fails the command.

## Testing

`cargo xtask test` compiles engine, CLI and workspace tests with the explicit
`cate-test-fixture` build ID, using generated signing keys and isolated paths
for release contracts. This ID is test metadata, not a published release. The
Cargo artifact paths are injected as `CATE_TEST_ENGINE` and `CATE_TEST_CLI`.
The release gate checks the engine's explicit artifact marker and rejects the
CLI despite its otherwise matching version metadata.

### Coverage

Install the pinned toolchain's `llvm-tools` component and run
`cargo xtask coverage`. It instruments headless unit and integration tests.
Use `--package cate-protocol`, for example, to limit the selection. Each run
writes test logs, a source coverage summary and annotated HTML under
`reports/coverage/<run>/`. It removes its isolated source snapshot, profiles
and build outputs on success. Failed runs print their retained working paths.
The stable compiler collects region and line coverage. The combined report
can omit function records whose LLVM profiles do not match their coverage
maps; LLVM reports those mismatches when generating HTML.

### Legacy inventory

The committed inventory is enough for the Rust checks. To reproduce its legacy
declarations, run `node fixtures/coverage/extract-legacy-scenarios.mjs ../cate`
from the rewrite checkout with TypeScript 5.9.3 installed in the legacy
checkout and `swiftc` available. Git must have the revisions listed under
`source_snapshots`, including the archived legacy worktree snapshot. Add
`--write` to refresh extracted fields. The extractor checks every file digest
and parses source without executing the legacy tests.

### Skills index maintenance

The Skills maintenance workflow generates a candidate index from
`assets/registry/sources.json` and verifies the index and its asset digest.
Its proposal job updates the dedicated review branch when the catalog changes.
Run `python3 -B fixtures/skills-index-maintenance/test_stage.py` to verify the
local proposal staging without credentials.

### Performance

`cargo xtask perf --terminal-screen` and `--terminal-pty` measure release
terminal paths and retain timing and payload data in `reports/`.

## Native tests

Native probes send real keyboard and mouse events to the whole system. Run
them only while nobody uses the Mac, and run one graphical probe at a time.

Never hard-code US key codes for letters or punctuation in a probe. The
development Mac may use another layout (QWERTZ swaps Y and Z). Use the shared
`layoutKeyCode(for:)` helper.

The window tests take a signed bundle with `Contents/MacOS/cate-desktop` and
need an awake, unlocked graphical session with Screen Recording permission.
They provide their own device root, engine root and fixture release key. Input
tests also need Accessibility permission. The workspace gate builds the
headless fixture engine, opens its isolated workspace with
`cate-desktop --workspace <absolute directory>` and requires both fixture
panel titles in the captured window. `cargo xtask build-desktop
--dependency-notices` collects notices from the actual desktop build and
records the executable's SHA-256.

The terminal fit probe records the window dimensions and the kernel's PTY row
and column counts before and after fitting. It then renames the terminal and
checks the confirmed caption beside the same PTY output.

To run a native fixture against a dev bundle, stop the owned dev run and keep
its app. Then pass the retained bundle:

```sh
cargo xtask test-native --desktop-pdf 'target/dev/<run>/Cate Dev.app'
CATE_NATIVE_BROWSER_WHEEL=1 cargo xtask test-native --desktop-browser-panel-dev 'target/dev/<run>/Cate Dev.app'
```

The Welcome restart gate takes two signed native bundles with distinct code
hashes and increasing product versions. For a local run, build and ad-hoc sign
both from a private checkout with fixture build IDs. The test copies both into
a disposable installation, prepares a signed fixture feed and presses Restart
to Update through Accessibility. It needs Screen Recording and Accessibility
permissions. The restart action rechecks the signed bundle pair while the
current app still holds its running lease. If verification fails, Welcome
shows the failure and keeps the restart action available for a retry.

### Installed agent gates

The installed Codex fixture on macOS takes an absolute `CATE_TEST_CODEX` path
and the executable's expected `CATE_TEST_CODEX_SHA256`. Supply a reviewed
build of Codex 0.156.1. The Apple Silicon executable from the release's
`codex-aarch64-apple-darwin.tar.gz` has SHA-256
`0196e89fe5a7598f816ee54232c3d7c26d75e502ab5cfe2c9240e81d90f7255a`
([release](https://github.com/openai/codex/releases/tag/rust-v0.156.1)). The
gate copies it to a temporary root, verifies the digest and checks a synthetic
turn against its loopback-only fixture. It needs permission to apply the child
macOS sandbox. The resume case starts a second process with the original
thread ID and checks that the new request includes the prior messages and the
new prompt in order.

```sh
cargo test --locked -p cate-engine --test provider_contracts -- \
  --ignored installed_codex::macos::installed_codex_
```

The arm64 macOS Pi gate uses the official Node distribution and Pi package
tree listed in [the fixture pins](../fixtures/agents/installed-pi-macos-arm64.json).
Verify both upstream installer files and the Node archive against their
SHA-256 values. In a private scratch directory, copy the installer manifest
and insert the pinned `installer_lock_integrity` values into the matching
`package-lock.json` entries. Keep the Node distribution's `LICENSE` beside its
`bin` directory. Run the distribution's npm CLI with `ci --ignore-scripts
--no-audit --no-fund --no-update-notifier` in the installer directory, using a
private home, cache and npm configuration.

```sh
cargo xtask test-installed-agents --agent pi --release 1.6.0 \
  --node /absolute/path/to/node/bin/node \
  --package-root /absolute/path/to/installer
```

The gate verifies the interpreter and package tree digests before launch. It
uses a private workspace and PTYs. Pi sends a prompt to a loopback model and
reports authenticated lifecycle events through the fixture's Unix socket.
After exit and a runtime restart, the fixture passes the same session to a
second Pi process and verifies the follow-up request includes the prior
exchange. The sandbox permits only that model port and socket. The fixture
uses no provider credentials.

### iOS bindings

On Apple Silicon, `ios/fixtures/uniffi/run.sh` builds the pinned UniFFI
navigation probe and exercises the generated Swift bindings on an isolated
iOS simulator. It uses Xcode's Simulator SDK and an installed iOS runtime.
Use `--host-only` to run the bindings on macOS, or `--policy` to check the
probe's dependency graph against the workspace policy.

## Rebuilding the browser host

`fixtures/servo-svg-alignment/rebuild-host.py` runs the host composition first
staged as `target/servo-dev-stage-v4`, which newer hosts still build on. It exports the first-party sources from the
pinned revision and verifies 75 crate archives and the three PDF.js inputs
before extraction. It then runs the Syn replay with the retained audited
locks, the routed surface and main resource outcome attachments, the native
pull overlay, the attachment-restricted PDF overlay, and the scoped and
expanded favicon overlays. Each patch applies with zero fuzz. The run fails
unless the lock, the patched source evidence and 16 composed first-party
digests match the v4 stage. Retained evidence under `reports/` is required and
checked against pinned digests.

```sh
script=fixtures/servo-svg-alignment/rebuild-host.py
python3 -B -I "$script" --work target/servo-rebuild --dry-run
python3 -B -I "$script" --work target/servo-rebuild \
  --archive-cache target/servo-dev-stage-v4/registry
python3 -B -I "$script" --work target/servo-rebuild --build \
  --tool-wheels "$wheels" --cargo-home "$private_cargo_home"
```

- `--dry-run` checks local inputs and lists every pinned URL without fetching.
- The default mode fetches, composes and verifies, then stops before Cargo.
- `--build` also fetches the locked graph and checks the five SpiderMonkey
  helper manifests offline. It runs the eight-target audit, builds
  `cate-browser-host` with `--locked --offline -j 1`, and prints the notice
  and `stage-reviewed-release.py` commands.

The CMake and Ninja wheels have recorded digests but no recorded URLs, so
supply them in a directory. PyPI lists them at
`https://pypi.org/pypi/cmake/4.2.3/json` and
`https://pypi.org/pypi/ninja/1.13.0/json`
(`cmake-4.2.3-py3-none-macosx_10_10_universal2.whl` and
`ninja-1.13.0-py3-none-macosx_10_9_universal2.whl`). The script checks their
digests. Keep the Cargo home outside the checkout, or Cargo treats the
SpiderMonkey helper manifests as workspace members. `CARGO_BUILD_JOBS` sets
the host build's job count (default 1).

Once the composition matches v4, the rebuild repins yanked registry packages
and checks the fetched archives against their checksums. The current lock
(`de3cadd…`) uses `pin-project-lite` 0.2.19 and `serde`, `serde_core` and
`serde_derive` 1.0.230. The audit checks the exact replacement lock and confirms
that the dependency graph matches the reviewed v4 graph.

The live renderer is part of `cate-browser` (`src/servo/frame.rs` and its
`frame/` modules), so hosts build from current sources. After the repin, the
script overlays the committed `src` trees of `cate-browser`, `cate-protocol`,
`cate-foundation` and `cate-model` from `--sources` (default `HEAD`). It
refuses the overlay if their manifests changed since the composed revision,
because the reviewed lock would no longer hold. The archive digests, license
review and eight-target audit still run. Pass `--test-probes` to add the
`servo-test-probes` feature; staging needs it because
`stage-reviewed-release.py` drives the host's test probes.

Stage the result with the commands the script prints, adding
`--expanded-favicon-base target/servo-dev-stage-v4-png` so the repinned lock
is admitted. `--title-stage` and `--registry-archives` take
`target/servo-dev-stage-v4` and its `registry`. The Servo notice is the file in
the `notices` of that stage named by `selected_source_verified.notice_sha256` in
its `source-evidence.json`. Build `cate-browser-host` from committed sources, and
stage it as `target/servo-dev-stage-v<BOOTSTRAP_VERSION>`. xtask accepts the receipt as the current-source candidate. To
check an installed stage, run
`CATE_SERVO_STAGE_UNDER_TEST=<stage> cargo test -p xtask --bin xtask
native_development_admits_a_staged_current_source_host -- --ignored`.

| Resource | Requirement |
| --- | --- |
| Free disk at start | 16 GiB; the script refuses less |
| Disk reserve | 16 to 18 GiB, mostly the target directory |
| Build time | About 11 minutes cold and 1 minute warm with one job |
| Memory | 16 GB has been sufficient |

## Release

### macOS desktop assembly

Build with `cargo xtask build-desktop --release --build-id <id>
--dependency-notices` and keep its notices output. Run
`cargo xtask assemble-desktop --binary <cate-desktop> --notices <file>
--build-id <id> --output <new.app>` inside an existing private output
directory. The assembler checks the release metadata, current lockfile and
executable digest, then publishes the app with its notices and covered source
archive. It uses Xcode's Swift compiler to build
`Contents/Helpers/cate-bonjour` for the executable's architecture and minimum
macOS version. Sign that helper with the distribution identity before the
outer app. Verify the finished app with `codesign --verify --strict --deep
<app>` before notarization.

Release builds of macOS targets set `MACOSX_DEPLOYMENT_TARGET` from
`config/macos-release.json` (macOS 12.0). The assembler rejects an executable
built for another minimum and copies the pin into `LSMinimumSystemVersion`. It
writes `Contents/Resources/AppIcon.icns`, generated from
`assets/brand/cate-logo.svg` and checked against the icon digest pinned in the
same file. Add `--engine-archive <signed-archive-dir> --engine-public-key
<file>` to verify a signed engine archive and embed its exact bytes and key
under `Contents/Resources/engine`.

For a reviewed Servo-bearing candidate, add `--servo-stage <directory>
--servo-receipt-sha256 <digest>`. The stage supplies the audited host,
sources and notices. The assembler builds the app-scoped XPC broker with the
macOS SDK for the desktop architecture; the broker requires macOS 12 or later.
Sign `Contents/MacOS/cate-browser-host` and
`Contents/XPCServices/CateBrowserBroker.xpc` before the outer app, with the
same Developer ID Application identity as the app so the broker can verify
the shared signing team.
[Servo release evidence and staging](../fixtures/servo-svg-alignment/release-source-evidence.md#approved-servo-release-candidate)

For the bounded PDF candidate, pair the reviewed Servo receipt with the exact
407-asset stage using `--pdf-stage`. The assembler checks the native host, PDF
manifest, Cargo audit and covered source before publishing the unsigned app.
[Bounded PDF release replay](../fixtures/servo-svg-alignment/pull-native.md)

### macOS release candidates

`cargo xtask package --output-root <dir> --derive-build-id` builds a complete
candidate for the host's macOS target. The output root must be an existing
owner-private directory under `target/`. Derivation needs a clean committed
checkout. `--build-id <id>` builds a local candidate from a dirty tree, which
the gate rejects. The command creates a new `<build>-<target>/` directory and
never replaces an existing candidate. It:

1. builds the engine and CLI with their dependency notices, stages and signs
   the engine with a fresh candidate key, assembles the archive, signs it and
   verifies it, including both executables;
2. builds the desktop with the candidate's engine release key compiled in,
   assembles the app with the same engine archive bytes, ad-hoc signs the
   nested helpers and the app with the hardened runtime and
   `config/entitlements/desktop.plist`, then checks the signed entitlements;
3. checks every Mach-O file against the pinned minimum macOS version, archives
   the signed app for the update feed, and writes `release-candidate.json`
   and `SHA256SUMS`.

The candidate key's private half exists only while the command runs. The
receipt records asset groups still pending in `assets/manifest.json`. The
candidate does not include the Servo browser host or PDF and diagram viewer
assets.

A packaged desktop starts on its own, for example from Finder. Only a build
with a compiled release key (`CATE_DESKTOP_RELEASE_KEY_SPKI`, set by
`package`) running from an app bundle has defaults. Each path the launch does
not inject falls back to the bundle or account:

- the engine release key: the compiled key;
- the bundled engine: `Contents/Resources/engine`;
- the device data root: `~/.cate/native`. This is outside Application Support
  because workspace sockets under `workspaces/<runtime-id>/runtime.sock` must
  fit the 104-byte Unix socket path limit. It is separate from the legacy
  app's `~/.cate` data.

Development builds have no compiled key and need `CATE_DESKTOP_DATA_ROOT` and
`CATE_DESKTOP_RELEASE_KEY`. Tests and development runs keep injecting
isolated roots.

`cargo xtask release-gate <candidate>` rechecks the candidate's checksums,
reports each distribution requirement and fails until all pass:

- the build ID was derived from committed source;
- the asset manifest has no pending groups;
- the app and its nested code use the hardened runtime and carry exactly the
  entitlements in `config/entitlements/desktop.plist`, plus any passkey grant
  from the provisioning profile;
- `Contents/embedded.provisionprofile` is an unexpired Apple profile. It must
  approve `com.apple.developer.web-browser.public-key-credential` for
  `<team>.com.cate.app`, and the signed app must carry those entitlements;
- the app is signed with a Developer ID Application identity. Sign nested code
  first (`Contents/Helpers/cate-bonjour`, then any XPC service and the browser
  host), then the app, each with
  `codesign --force --options runtime --timestamp --sign "Developer ID Application: <team>"`;
- the app carries a stapled notarization ticket. Submit a zip of the app with
  `xcrun notarytool submit --wait` using an App Store Connect API key stored
  outside the checkout, then run `xcrun stapler staple`;
- Gatekeeper accepts the app (`spctl --assess --type execute`);
- the engine archive was signed offline with the production engine release
  key. Pin that key's SHA-256 as `engine_release_public_key_sha256` in
  `config/macos-release.json`;
- the release was published. Channel feeds and hosting are not implemented,
  so this requirement always fails.

Distribution signing changes the app's code hash. After signing, notarizing
and stapling, create a new update archive with
`cargo xtask desktop-app-update archive`. The `macOS release candidate`
workflow runs `package` and `release-gate` on arm64 and x86_64 runners for
version tags and manual dispatch, and keeps the candidate files. It uses no
credentials, so its gate step fails.

To exercise an update between two candidates, build them from checkouts with
increasing product versions and pass both apps to
`cargo xtask test-update --scenario welcome-restart`.

### macOS app updates

`cargo xtask desktop-app-update <replace|accept|rollback>
<private-canonical-root> <previous-cdhash> <candidate-cdhash>` operates on
`Cate.app` and `Cate-next.app` in the supplied owner-private directory. Take
both CDHashes from authenticated installation and release metadata. `replace`
journals the operation before exchanging the sibling bundles. Use `accept`
after a verified healthy launch, and `rollback` to restore the verified
previous bundle while the transaction is pending.

`cargo xtask desktop-app-update archive <signed-app> <new.tar.gz>` creates an
archive for the signed update feed. It verifies the signed `com.cate.app`
bundle for the native target and publishes to a new absolute path in an
existing owner-private directory with mode `0700`. Pass that archive and its
HTTPS URL to `cargo xtask desktop-app-update prepare-feed
<private-canonical-root> <channel> <previous-cdhash> <candidate-cdhash>
<archive-url> <archive>` to prepare the feed record for offline signing.

For an owned startup attempt after closing the desktop, run
`cargo xtask desktop-app-update activate <private-canonical-root>
<previous-cdhash> <candidate-cdhash> <data-root> <engine-root> <release-key>`.
It launches the verified candidate and waits for the desktop to open its
window and initialize device state. If startup fails, it reaps the candidate,
restores the previous bundle and relaunches it. An interrupted activation
keeps the journal and both bundles; confirm the process state before a manual
accept or rollback. An exact retry of a completed activation reports its
phase without launching another app.

### Engine releases

`prepare-engine-release` requires `--binary <file> --output-root <directory>
--build <id> --target <triple>`. On the native Unix target, supply a trusted
engine built from this checkout with a selected or derived build ID. The
command runs the private staged copy's version probe. Use an existing
mode-0700 directory under `target/`. It publishes a new `<id>/` directory with
`cate-engine`, `manifest.json` and the exact domain-separated bytes in
`manifest.signing-input`, and never overwrites an existing build directory.
Have the offline signer sign `manifest.signing-input` and supply the raw
detached `manifest.sig` to verification with the pinned public key.

`archive-engine-release` takes `--assets <signed-engine-directory>
--public-key <file> --cli <file> --dependency-notices <file> --asset-root
<checkout> --output-root <directory> --build <id> --target <triple>`. Build
both executables in one `cargo xtask build-engine --release --build-id <id>
--dependency-notices` run and save its standard output as the notice file.
The assembler checks the notice's target, build ID and both binary digests,
and probes both executables in private staging. The asset root's
`assets/manifest.json` must supply a complete, digest-pinned skill catalog
with its license notices. Use a separate mode-0700 output root under
`target/`. The command publishes a new `<id>-<target>/` with
`cate-engine.tar.gz`, `archive.json` and `archive.signing-input`. The format 3
archive contains the engine, CLI, BUILD record, signed engine manifest and
signature, `THIRD-PARTY-NOTICES.txt`, and `skill-catalog.json` with the pinned
skill files and licenses. The archive signature binds the catalog and its
contents. Formats 1 and 2 use their matching external catalog. The checkout
catalog includes the Rust `cate-cli` skill, its agent reference and its MIT
notice.

Sign `archive.signing-input` offline and place the raw 64-byte signature next
to `archive.json` as `archive.sig`. Then run `verify-engine-archive --assets
<archive-directory> --public-key <file> --scratch-root <directory> --build
<id> --target <triple>` on the native Unix host. The public key is pinned
independently. For format 1 or 2, pass `--asset-root` with the original
catalog. Use a private scratch root under `target/`. Verification
authenticates the compressed snapshot before decoding, checks the exact member
layout and skill digests, and probes the engine and CLI in scratch space.

Then run `prepare-engine-feed` with the same verification flags and
`--channel <development|beta|stable> --output-root <directory>
--archive-manifest-url <https-url> --archive-signature-url <https-url>
--archive-url <https-url>`. The private output root must exist. The command
verifies the archive and both executables, then atomically creates
`<channel>-<id>-<target>/` with `feed.json` and `feed.signing-input`. A repeat
cannot overwrite the directory. Sign `feed.signing-input` offline with the
archive's signing key and provide the raw 64-byte signature as `feed.sig`. Run
`verify-engine-feed` with the archive verification flags, the expected
`--channel`, `--feed-manifest <feed.json>` and `--feed-signature <feed.sig>`.
Verification binds the signed entry to the exact archive manifest bytes under
the pinned key. These commands operate on local files.

`install-engine-archive` takes the same inputs with `--install-root
<directory>` in place of `--scratch-root`. Use an existing private
installation root. It publishes the verified engine, CLI, signed records,
dependency notices, the embedded catalog when present, skills and licenses
under the build ID. It reports `installed` or `reused` after exact
verification and sync. The device selection flow controls activation.

`retire-engine-archive` takes the same inputs as installation and verifies the
installed layout against the original signed archive. The selected current
build is protected, and an active build lease returns `inUse`. An interrupted
removal resumes after verifying the remaining files. Callers must honor their
device pins before requesting retirement.

`verify-engine-release` requires `--binary <file> --manifest <file>
--signature <file> --public-key <file> --install-root <directory> --build <id>
--target <triple>`. Use the caller's trusted raw Ed25519 SPKI public key (44
bytes), the raw signature (64 bytes) and the exact signed manifest bytes. The
installation root must already be durable and private. The gate verifies the
input before installation or reuse, probes only the verified installed copy
and compares its metadata with the signed release. It returns the verified
copy's text and native-byte paths. It certifies the engine binary and
metadata only.

`retire-engine-release` takes the same signed metadata, build, target and
installation root arguments. Use a dedicated Unix installation root where
every launch path holds a build-use lease. It retires the exact verified
installation and reports `removed`, `alreadyAbsent` or `inUse` as JSON; all
three exit successfully. A verification or filesystem error exits nonzero.
With `inUse`, retry after the engine and any startup workers exit.

`prune-engine-releases` takes `--install-root <directory> --public-key <file>
--target <triple> --current <build>` with repeatable `--pin <build>`. Use the
same lease-managed root and supply all builds to retain. A private `current`
file, when present, must agree with the selected build. The task reports
removed, in-use and unverified builds and failures as JSON, and exits nonzero
on a retirement failure. Add `--archive-root <private-cache>` to include
archive-installed builds and resume archive cleanup, and `--asset-root
<checkout>` for format 1 and 2 packages. The cache uses the assembler's
`<id>-<target>/` layout with the archive and its detached signature. A missing
or unverified package preserves that installation and is reported as
unverified.

### Desktop engine composition

These Unix desktop APIs wire engine selection and workspace startup:

- `EngineArchiveCache` with `DeviceEnginePins::prune_selected_with_archives`
  prunes using the durable current build and pins.
  `EngineReleaseSource::cache_archive` provisions the cache from
  caller-selected HTTPS URLs and the pinned release key.
- `DeviceEnginePins::select_archive` prepares and verifies the native engine
  and CLI, publishes the package and durably selects its build.
  `DeviceEnginePins::select_from_feed` takes a channel and HTTPS endpoints for
  the feed JSON and detached signature. The format-1 feed is signed with
  `engine_feed_signing_message`, and `archiveManifestSha256` covers the exact
  bytes of `archive.json`. The selected build must match the desktop's native
  target and wire compatibility.
- `DesktopDevice` composes local workspace startup from injected data and
  engine roots, a pinned release key and an optional feed.
  `DesktopBundledEngineConfig` supplies the signed archive directory, asset
  root and bootstrap deadline. A cold start with no selection checks the
  archive against the embedded build identity and installs it. A previously
  selected build can cold-start while the archive and feed are unavailable.
- `DesktopWorkspaces` opens local, machine and saved workspaces and exposes
  combined recents and sidebar order. `DesktopNavigation` binds opens, trust
  answers, busy updates and runtime stop and Start to a window's request
  scope.
- One `EngineFeedPoller` per device drives selection on a caller-supplied
  interval and deadline. A changed selection wakes the workspace update flow,
  which applies the restart guards.
- One `InstalledEngineVerifier` is shared across workspace opens. It uses four
  bounded worker slots and the same metadata check as release tooling.
- `LocalWorkspaceHost` composes the verifier and the candidate job registry.
  On committed quit, call `begin_exit`, cancel startup leases, disconnect and
  persist document drivers, flush other shell owners, then `finish_exit` or
  `try_finish_exit` to transfer the remaining runtime children. The consumer
  must reap them or hand them to process exit. This sends no workspace stop.

## Runtime API notes

### Bundled skills

Installed runtimes with a skill catalog offer `skill.bundled` and
`skill.readBundled` on admitted workspace connections. The runtime snapshots
and checks the catalog at startup.

- `skill.installBundled` takes a catalog ID such as `cate/cate-cli` and a
  provider such as `codex` in a trusted workspace. It returns the
  project-relative entry path and whether it reused the installation. The
  skill files and their `.cate-skill.json` ownership record publish together.
  A retry reuses a matching bundle. An existing directory with different
  contents returns a conflict. A busy trust worker returns
  `ResourceExhausted`; retry the same request.
- `skill.adoptLegacyBundled` imports a copy recorded in `.cate/skills.json`.
  It validates the files against the legacy ownership hashes, keeps the
  original manifest, managed files and extra files, and reports
  `updateAvailable`. An edited managed file or ambiguous ownership returns a
  conflict.
- `skill.updateBundled` applies the bundled release to an owned installation.
  It checks recorded hashes, preserves local files and swaps the directory and
  ownership record in one operation. Upstream removals retire matching managed
  files. A managed edit, missing file or path collision returns a conflict.
  The reply reports `reused` when nothing changed. If concurrent changes
  prevent restoring an interrupted swap, the error gives the location of the
  retained files.
- `skill.reinstallBundled` writes the bundled release for every agent that has
  the skill or whose project folder exists, also after a removal. It replaces
  edited copies of the bundled files and keeps other local files. A folder that
  belongs to another skill returns a conflict. The reply counts the agents.
- `skill.removeBundled` removes the ownership record and managed files that
  still match, and the whole directory when no local entries remain. The reply
  is `removed`, `removedKeepingLocalEntries` or `alreadyUnmanaged`. It works
  for skills retired from the current catalog.

The runtime seeds bundled skills at startup and after trust or CLI policy
changes when the workspace is trusted and the `skills` opt-in is enabled. A
first seed requires an existing provider tool directory. Seeding refreshes
unmodified managed copies, restores missing installations the project still
requests and preserves local copies and edits. Intent records in
`.cate/bundled-skill-seeds` keep explicit removals across restarts and
releases. Legacy seed markers and `.cate/skills.json` records are recognized.

`skill.syncWorktree` takes a registration name from `repository.worktrees` and
a bundled skill ID and provider. The runtime rechecks the registration, copies
the source manifest's managed paths and records ownership in
`.cate-skill-mirror.json`. Later syncs update unchanged mirrors and preserve
worktree edits and independent installations. A source uninstall retires the
matching mirrored files. Missing source data without a removal record leaves
the mirror and returns an error. The runtime also reconciles ready worktrees
after install, update, adoption or removal, and on trusted start or trust or
policy changes, using the project's recorded intents. A conflict affects only
that checkout. Use `skill.syncWorktree` for a direct result when diagnosing a
mirror.

The runtime adopts an existing mirror from a version 1
`.cate/skills-mirror.json` after verifying the bundle against the legacy
digest. It publishes native ownership and removes only the matching legacy
row. A mismatch leaves the bundle and row in place. The legacy format omitted
its collation locale, so the runtime checks byte order and case-folded order
and preserves bundles with unverifiable digests.

### Skill sources and catalog

- `skill.sources`, `skill.addSource` and `skill.removeSource` manage external
  sources: a GitHub `owner/repository`, an optional `ref` and an optional
  relative `path`. Adding the same normalized repository and path returns the
  existing ID and ref. Records live at `skills/sources.json` under the private
  runtime workspace directory.
- `skill.refreshSource` resolves the ref or default branch to a commit and
  finds regular `SKILL.md` files in the configured subdirectory, up to 128 per
  source. Display names come from the containing directory or repository
  name. A failed or incomplete refresh keeps the previous results. Results
  live for the runtime's lifetime and disappear when the source is removed.
- `skill.catalog` offers offline discovery with an optional case-insensitive
  `query` and an `after` marker. Installed bundled skills come first, then
  registered sources, then the curated index embedded from
  `assets/registry/skills-index.json`. Cursors include the snapshot revision;
  a conflict after refresh calls for a fresh page.
- `skill.refreshCatalog` checks the fixed Cate index over HTTPS. Newer,
  validated metadata replaces the view; failures and older snapshots keep the
  last good one. Successes are cached for 30 minutes and failures can retry
  after 30 seconds, in the runtime process.
- `skill.preview` returns up to 128 KiB of UTF-8 Markdown. Bundled previews
  read the verified installed `SKILL.md`. Curated and registered previews use
  GitHub's Contents API, registered ones at the commit from the last source
  refresh. The runtime limits concurrency and honors GitHub's rate-limit
  retry window.
- `skill.installCatalog` installs a public curated or registered skill for a
  provider in a trusted workspace. It downloads up to 200 regular files, 4 MiB
  each and 16 MiB total, with a 128 KiB `SKILL.md` limit and a 45-second
  deadline. It checks trust again before publishing the bundle and ownership
  record together under the provider's project skills directory. The
  directory name comes from valid frontmatter or the normalized source folder.
  An independent installation there is preserved.
- `skill.updateCatalog` updates an owned bundle and preserves local files.
  Managed edits or a collision return a conflict. `skill.removeCatalog` takes
  the ID, provider and directory name and removes the ownership record and
  unmodified managed files. Removal works offline and after the entry or
  source is gone.

### Repository

These reads require workspace trust.

- `repository.worktrees` lists linked worktree registrations with lock status,
  derived from the workspace Git directory. Ready entries include their
  canonical path after reciprocal checks. Missing and unverified entries stay
  visible for diagnostics.
- `repository.adoptWorktree` records a live linked checkout from that
  inventory using the registration and its observation token. It rewrites no
  Git or working files. Identical requests share one durable record, which the
  inventory marks stale when the registration no longer resolves to it.
- `repository.createWorktree` takes a managed name and a full commit ID and
  publishes a detached checkout under `.cate/worktrees` with its reciprocal
  registration. Names have at most 64 characters, start with a lowercase ASCII
  letter or digit, and allow lowercase ASCII, digits, hyphens and underscores.
  Repeating the same name and commit resumes or returns the checkout. Trusted
  startup reconciles worktree intents and preserves occupied destinations.
- `repository.status` reads HEAD, index and working tree with Gitoxide and
  reports staged and working changes separately.
- `repository.diff` compares one relative path against HEAD and index, index
  and working tree, two full commit IDs, or
  `{"kind":"commit","id":"<full object ID>"}` against its first parent (an
  empty tree for an initial commit). Pass `previousPath` for a rename. Text
  sides carry bounded UTF-8 and half-open changed line ranges. Binary,
  oversized, missing and unsupported sides have distinct results.
- `repository.watch` waits for changes after the last revision. Samples are
  shared across clients and trust is rechecked before serving a cached
  result. The status revision tracks visible status; the content revision
  also catches index changes and bounded changes to working-tree diff sides.
- `repository.history` pages commits reachable from HEAD with full IDs,
  parents, subject and author. A cursor is tied to HEAD and the shallow
  boundary; if either changes, restart from the first page. The response
  marks the end of the bounded window and commits at a shallow boundary.
- `repository.branches` lists local and remote-tracking refs with commit IDs.
  `repository.branchComparison` returns the merge base and target commit for
  two selected tips; pass those to `repository.diff`. This does not change the
  checkout.
- `repository.remotes` lists remotes by name with their GitHub `owner/name`,
  or null outside github.com. A failed read is an error, not an empty list.
- `repository.githubConnection`, `repository.pullRequests` and
  `repository.githubLogin` run the host's `gh`. Tests put a fixture `gh` on
  the engine's `--shell-env PATH` and never run the installed one.
- `repository.changedFiles` takes the same comparisons as `repository.diff`
  and returns bounded rows with native path, change kind and exact-rename
  previous path.

The shared `RepositoryReview` session reads summaries first and queues a diff
when a file expands, with both sides of a rename. It retires replies from
superseded comparisons and refreshes mutable diffs on a new content revision.
`ReviewDiffRows` projects text sides into windows of up to 200 rows with the
original line numbers.

In Repository, Worktrees, **Merge into Primary** and **Update from Primary**
confirm the two branch tips before merging. Resolve or abort an Update
conflict in the linked checkout.

### Files and notifications

`files.search` searches names or UTF-8 contents. Name search works before
trust; an empty query samples entries and a leading dot can reveal
non-excluded dotfiles. Content search needs a nonempty literal and a trusted
workspace. Case-insensitive queries fold ASCII case. `scope` narrows traversal
to a relative directory and `excludes` adds ignore patterns. Content search
uses workspace `.gitignore` files unless `respectIgnore` is false, which also
drops default build and vendor exclusions; explicit exclusions and the Git
metadata exclusion still apply. Results carry workspace-relative native paths
and, for content, a one-based line and UTF-8 byte offsets into the snippet.
Traversal skips symlinks and fixed build and metadata paths, and reports
truncation at scan or result limits.

For incremental results, call `files.search.start` with a positive search ID
and the request, then poll `files.search.poll` from offset zero with each
returned offset until it reports completion. An idle poll can return the same
offset. Batches hold up to eight rows within the total result limit. One
stream is kept per connection and a higher ID replaces it.
`files.search.cancel` retires the ID, and closing the connection stops the
worker. Content polls recheck trust. Desktop sessions own search IDs and
offsets through the shared client controller.

`notifications.poll` returns retained document warnings, including startup
quarantine and blocked persistence. Pass the last cursor to wait for another
warning. A new runtime epoch returns a fresh snapshot.

## Usage prices

Usage costs come from what the agent recorded, then from public model rates
the runtime downloads once a day and when you press Refresh.

To price models yourself, for example in a fixture, put rates in
`agent-usage-prices.json` in the engine's private workspace runtime directory
under the injected data root. The `runtime_directory` field from
`cate-engine inspect <workspace> --data-root <data-root>` gives that path. Use
an owner-only file with mode `0600`. Its rates replace downloaded ones. They
are USD per million tokens, and optional cache rates default to the input
rate. An example with fixture rates:

```json
{
  "format": 1,
  "known": {
    "provider/example-model": {
      "inputCostPerMillionTokens": 2,
      "cacheReadCostPerMillionTokens": 0.25,
      "outputCostPerMillionTokens": 8
    }
  }
}
```

Refresh starts a scan with the current file. A started scan keeps its rates.
Without a matching rate, the panel shows token totals with an unavailable
cost. An invalid file produces a usage error and stays available for
correction.

## Runtime Git identity

Commits use the Git setup of the login shell's user. This section is for a
host whose runtime has no login shell.

For repositories that omit a Git author, place an owner-only file
`device/git-config` under the workspace runtime's data root. The device
directory uses mode `0700`, and the file uses mode `0600`.

```ini
[user]
    name = Example Name
    email = example@example.invalid
```

For local Desktop workspaces, the data root is `CATE_DESKTOP_DATA_ROOT`.
For SSH workspaces, use the configured remote data root on the SSH host.
For a foreground engine, use the path passed to `--data-root`. Restart
the workspace runtime after changing the file.

Repository settings take precedence per key. The runtime reads the author
and signing settings without following includes.

For SSH signing, place a dedicated SSH private key at
`device/git-signing-key` under the same data root with mode `0600`.
The runtime uses the host's `/usr/bin/ssh-keygen` without interactive
passphrase or agent access. Enable it in repository config or
`device/git-config`.

```ini
[commit]
    gpgSign = true
[gpg]
    format = ssh
```

If you set `user.signingkey`, use `git-signing-key` or the key's exact
absolute device path.

For OpenPGP signing, use a separate owner-private `device/git-openpgp`
directory with mode `0700` and a dedicated keyring. Add these settings
to the host's `device/git-config`.

```ini
[user]
    signingkey = <full OpenPGP fingerprint>
[commit]
    gpgSign = true
[gpg]
    format = openpgp
[gpg "openpgp"]
    program = /absolute/path/to/gpg
```

The runtime uses the host-configured executable outside the checkout
and GnuPG's batch mode. The authorized primary key can use its signing
subkeys.

For X.509 signing, configure a dedicated `device/git-x509` keyring
owned by the runtime user with mode `0700`. Import the signing
certificate and private key into that keyring before starting the
runtime. The signer must be able to use the key without a prompt.

```ini
[user]
    signingkey = <40-digit hexadecimal certificate fingerprint reported by gpgsm>
[commit]
    gpgSign = true
[gpg]
    format = x509
[gpg "x509"]
    program = /absolute/path/to/gpgsm
```

The runtime uses the host-configured GpgSM outside the checkout in
batch mode. Restart the runtime after changing device Git config.

## Staged commit hooks

Staged commits use the runtime host's `/usr/bin/git hook run` to resolve
hooks for the selected checkout. The hooks run with workspace trust, a
`/usr/bin:/bin` path, and the resolved Git identity.

The pre-commit and message hooks receive a private staged index.
A hook can revise the commit message. If a hook changes the staged index,
review and stage those changes in the live checkout before retrying.
The runtime gives the pre-publication hooks 25 seconds in total and the
post-commit hook five seconds after publishing. A post-commit warning
appears alongside the published commit ID.

## Crates

| Crate | Owner |
| --- | --- |
| cate-model | Pure domain declarations and reducers |
| cate-protocol | Pure wire/schema and API metadata |
| cate-foundation | Reusable I/O, data paths, persistence and native primitives |
| cate-transport | Secured connection establishment and generic RPC |
| cate-engine | Workspace runtime and composition root |
| cate-client | Portable UI-free client core |
| cate-desktop | GPUI application and native shell |
| cate-browser | Isolated Servo host executable |
| cate-cli | Metadata-driven native CLI |
| cate-mobile | Shared native mobile bridge |
| cate-test-support | Dev-only fixtures and process harness |

`config/architecture.json` holds the dependency allowlist. It is checked
against Cargo's resolved graph. Normal and build dependencies both count,
including transitive paths to forbidden packages, features and UI
dependencies in headless roots. Do not create placeholder services with fake
behavior.

## CI

Core CI runs on macOS, Windows and Linux with a pinned Rust toolchain and
pinned actions. It runs the same setup, check, test and build-engine tasks as
local development, checks the dependency graph for advertised targets, and
uploads logs and task summaries on failure. PR jobs have no provider or
signing secrets. The cache key includes OS, architecture, toolchain, lockfile
and configuration. Native test jobs must use a serialized graphical runner.
