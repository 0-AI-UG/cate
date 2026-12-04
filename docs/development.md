# Development

## Working commands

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
| `cargo xtask test-native --desktop-terminal-mouse <app>` | Verify exact PTY mouse-report bytes when the system pointer is already inside the first cell of the owned Cate terminal |
| `cargo xtask test-native --desktop-terminal-link <app>` | Verify an OSC 8 link replaced during Command-click is retired and a fresh click opens the exact loopback URL in Cate Browser |
| `cargo xtask test-native --desktop-agent-resume <app>` | Resume an authenticated Codex fixture in a second PTY and verify the retained terminal output and exact resume arguments |
| `cargo xtask test-native --desktop-workspace-history <app>` | Close an isolated local workspace to recents, reopen it, and forget it without changing project files |
| `cargo xtask test-native --desktop-runtime-lifecycle <app>` | Cancel a busy Stop, confirm it, and explicitly Start the signed fixture runtime under a fresh epoch |
| `cargo xtask test-native --desktop-repository <app>` | Verify repository diffs, linked worktree adoption, and managed archive verification and restoration in signed Cate |
| `cargo xtask test-native --desktop-repository-history <app>` | Verify the primary checkout's commit and root diffs and a distinct commit in an adopted checkout in signed Cate |
| `cargo xtask test-native --desktop-worktree-integration <app>` | Verify merge confirmation, fast-forward update, and linked-checkout conflict isolation in signed Cate |
| `cargo xtask test-native --desktop-review <app>` | Add Review through the canvas, verify live edits and commit grouping preserve the selected diff, and inspect a closed source's captured rename |
| `cargo xtask test-native --desktop-relations <app>` | Create a directed canvas relation between two fixture panels, change its kind and label, reject a duplicate, undo and redo removal, toggle the minimap with Shift-Command-M, and create a terminal from the empty-canvas right-click menu |
| `cargo xtask test-native --desktop-files <app>` | Verify recovered drafts after restart, file browsing, entry creation and rename, editor actions, and live updates in Markdown and standalone image previews |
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

Native probes send real keyboard and mouse events to the whole system. Run them
only while nobody uses the Mac. Never hard-code US key codes for letters or
punctuation in a probe: the development Mac may use another layout (QWERTZ swaps
Y and Z). Look the key up with the shared `layoutKeyCode(for:)` helper instead.

The Skills maintenance workflow generates a candidate index from
`assets/registry/sources.json` and verifies the index and its asset digest.
Its proposal job updates the dedicated review branch when the catalog changes.
Run `python3 -B fixtures/skills-index-maintenance/test_stage.py` to verify
the local proposal staging without credentials.

The committed inventory is sufficient for the Rust checks. To reproduce its
legacy declarations, run `node fixtures/coverage/extract-legacy-scenarios.mjs
../cate` from the rewrite checkout with TypeScript 5.9.3 installed in the legacy
checkout and `swiftc` available. Git must have the two objects listed under
`source_snapshots`, including the archived legacy worktree snapshot. Add
`--write` to refresh extracted fields. The extractor checks every file digest
and parses source without executing the legacy tests.

The build commands also accept `--release` and either `--build-id <id>` or
`--derive-build-id`. Derivation requires a clean Git worktree and index with
the exact committed `Cargo.lock` and `assets/manifest.json`. It hashes those
bytes with the commit and tree IDs and rechecks the source after Cargo succeeds.
The result printed by `build-id` can be reused across release target jobs.
The chosen ID is compiled into version/hello metadata alongside Cargo's actual
target. With neither ID option, the xtask build commands clear ambient
`CATE_BUILD_ID` and produce an unidentified development build. Direct Cargo
builds may inject `CATE_BUILD_ID` explicitly. The protocol build script validates it. IDs use at
most 80 ASCII letters/digits or `._-+`, beginning with a letter/digit. This does
not sign or publish a release; release manifests must bind the exact binary
digest and agree with its version, compatibility, target and build ID.

The macOS desktop reads its device root from `CATE_DESKTOP_DATA_ROOT` and
its trusted 44-byte engine release public key from the file selected by
`CATE_DESKTOP_RELEASE_KEY`. Set `CATE_DESKTOP_ENGINE_ROOT` to select the
installation root. Its default is the `engines` directory under the device
root. A build with a bundled signed engine archive can set
`CATE_DESKTOP_BUNDLED_ENGINE` and, when needed, `CATE_DESKTOP_LEGACY_ASSETS`.
Set `CATE_DESKTOP_ENGINE_ARCHIVE_CACHE` to the absolute path of an existing
signed package cache to enable engine installation pruning every 24 hours.
Selection, saved pins, and active leases protect installed engines.
Use isolated directories and a fixture key for development runs.

In workspace **Usage**, open **Price Overrides** to edit or remove an exact
model's rates. The runtime saves the change against the displayed revision.
Reload the overrides if another client changes the file first.

Historical Usage for Codex and Claude Code reads rates from
`agent-usage-prices.json` in the
engine's private workspace runtime directory under the injected data root.
The `runtime_directory` field from
`cate-engine inspect <workspace> --data-root <data-root>` gives that path.
Use an owner-only file with mode `0600`. Each rate is USD per million tokens.
The optional cache rates default to the input rate. `overrides` uses the
exact model ID. An example with fixture rates is:

```json
{
  "format": 1,
  "known": {
    "provider/example-model": {"inputPerMillion": 2, "outputPerMillion": 8}
  },
  "overrides": {
    "example-model": {"inputPerMillion": 1.5, "cacheReadPerMillion": 0.25, "outputPerMillion": 6}
  }
}
```

Refresh starts a scan with the current file. Continue keeps the rate snapshot
of the existing scan. With no file or matching rate, the panel shows token
totals with an unavailable cost. An invalid file produces a usage error and
remains available for correction.

`cargo xtask build-desktop --dependency-notices` collects notices from the
actual desktop build and records the executable's SHA-256. The native window
test takes a signed bundle with `Contents/MacOS/cate-desktop` and requires an
awake, unlocked graphical session with Screen Recording permission. It
provides its own device root, engine root, and fixture release key.
The input gate additionally requires Accessibility permission. The workspace
gate builds the headless fixture engine and opens its isolated workspace
through `cate-desktop --workspace <absolute directory>`. It requires both
fixture panel titles to appear in the captured window.
Use `cargo xtask test-native --desktop-terminal-keyboard <app>` to verify
the actual Kitty press and release bytes from a native Control-C event pair.
Use `cargo xtask test-native --desktop-terminal-fit <app>` to resize the
native window and verify the real PTY grid stays intact until an explicit
Fit Terminal press. The probe records the window dimensions and reports the
kernel's PTY row and column counts before and after fitting. It then renames
the terminal and checks the confirmed caption beside the same PTY output.

The installed Codex fixture on macOS takes an absolute `CATE_TEST_CODEX` path
and the executable's expected `CATE_TEST_CODEX_SHA256`. Supply a reviewed
build of Codex 0.156.1. The gate copies it to a temporary root, verifies the
digest, and checks a synthetic turn against its loopback-only fixture. It
needs permission to apply the child macOS sandbox.

The verified Apple Silicon executable from the release's
`codex-aarch64-apple-darwin.tar.gz` had SHA-256
`0196e89fe5a7598f816ee54232c3d7c26d75e502ab5cfe2c9240e81d90f7255a`.
[Codex 0.156.1 release](https://github.com/openai/codex/releases/tag/rust-v0.156.1)

```sh
cargo test --locked -p cate-engine --test provider_contracts -- \
  --ignored installed_codex::macos::installed_codex_
```

The arm64 macOS Pi gate uses the official Node distribution and Pi package
tree listed in [the fixture pins](../fixtures/agents/installed-pi-macos-arm64.json).
Verify both upstream installer files and the Node archive against their SHA-256
values. In a private scratch directory, copy the installer manifest and insert
the pinned `installer_lock_integrity` values into the corresponding
`package-lock.json` entries. Keep the official Node distribution's `LICENSE`
alongside its `bin` directory. Run the distribution's npm CLI with `ci
--ignore-scripts --no-audit --no-fund --no-update-notifier` in the installer
directory, using a private home, cache and npm configuration.

```sh
cargo xtask test-installed-agents --agent pi --release 1.6.0 \
  --node /absolute/path/to/node/bin/node \
  --package-root /absolute/path/to/installer
```

The gate verifies the interpreter and package tree digests before launch.
It uses a private workspace and PTYs. The installed Pi process sends a
prompt to a loopback model and reports authenticated lifecycle events through
the fixture's Unix socket. After exit and a runtime restart, the fixture
passes the same session to the second Pi process and verifies the follow-up
request includes the prior exchange. The sandbox permits only that model
port and socket, and the fixture uses no provider credentials.

The resume case starts a second process with the original thread ID. It checks
that the new request includes the prior messages and the new prompt in order.

The arm64 macOS Grok gate checks the signed CLI, a loopback turn, and Cate's
read of the original provider transcript. The archive and fixture
prerequisites are documented in the [Grok gate](../fixtures/agents/installed-grok-macos-arm64.md).

On Apple Silicon, `ios/fixtures/uniffi/run.sh` builds the pinned UniFFI
navigation probe and exercises the generated Swift bindings on an isolated
iOS simulator. It uses Xcode's installed Simulator SDK and an installed iOS
runtime. Use `--host-only` to exercise the bindings on macOS, or `--policy`
to evaluate the probe's dependency graph against the workspace policy.

For desktop assembly, build with `cargo xtask build-desktop --release
--build-id <id> --dependency-notices` and retain its notices output. Run
`cargo xtask assemble-desktop --binary <cate-desktop> --notices <file>
--build-id <id> --output <new.app>` inside an existing, private output
directory. The assembler checks the release metadata, current lockfile,
and executable digest, then publishes the app with its notices and covered
source archive. The assembler uses Xcode's Swift compiler to build
`Contents/Helpers/cate-bonjour` for the desktop executable's architecture
and minimum macOS version. Sign that nested helper with the distribution
identity before signing the outer app. Verify the finished app recursively
with `codesign --verify --strict --deep <app>` before notarization.

Release builds of macOS targets set `MACOSX_DEPLOYMENT_TARGET` from
`config/macos-release.json` (macOS 12.0). The assembler rejects a desktop
executable built for another minimum and copies the pin into
`LSMinimumSystemVersion`. It also writes `Contents/Resources/AppIcon.icns`,
generated from `assets/brand/cate-logo.svg` and checked against the icon
digest pinned in the same file. Add `--engine-archive <signed-archive-dir>
--engine-public-key <file>` to verify a signed engine archive and embed its
exact bytes and key under `Contents/Resources/engine`.

### macOS release candidates

`cargo xtask package --output-root <dir> --derive-build-id` builds a
complete candidate for the host's macOS target. The output root must be an
existing owner-private directory under `target/`. Derivation needs a clean
committed checkout; `--build-id <id>` builds a local candidate from a dirty
tree, and the gate rejects it. The command creates a new
`<build>-<target>/` directory and never replaces an existing candidate. It:

1. builds the engine and CLI with their dependency notices, stages and
   signs the engine with a fresh candidate key, assembles the archive,
   signs it and verifies it, including both executables;
2. builds the desktop with the candidate's engine release key compiled in,
   assembles the app with the same engine archive bytes, and ad-hoc signs
   the nested helpers and the app with the hardened runtime and
   `config/entitlements/desktop.plist`, then checks the signed entitlements;
3. checks every Mach-O file against the pinned minimum macOS version,
   archives the signed app for the update feed, and writes
   `release-candidate.json` and `SHA256SUMS`.

The candidate key's private half exists only while the command runs, so
nothing else can be signed with it.

A packaged desktop starts on its own, for example from Finder. Only a
build with a compiled release key (`CATE_DESKTOP_RELEASE_KEY_SPKI`, set by
`package`) running from an app bundle has defaults. Each path the launch
does not inject falls back to the bundle or account:

- the engine release key: the compiled key;
- the bundled engine: `Contents/Resources/engine`;
- the device data root: `~/.cate/native`. This is outside Application
  Support because workspace sockets under
  `workspaces/<runtime-id>/runtime.sock` must fit the 104-byte Unix socket
  path limit. It is also separate from the legacy app's `~/.cate` data.

Development builds have no compiled key and still need
`CATE_DESKTOP_DATA_ROOT` and `CATE_DESKTOP_RELEASE_KEY`. Tests and
development runs keep injecting isolated roots. The receipt records any asset groups
still pending in `assets/manifest.json`. The candidate does not include the
Servo browser host or PDF and diagram viewer assets.

`cargo xtask release-gate <candidate>` rechecks the candidate's checksums,
then reports each distribution requirement and fails until all of them
pass:

- the build ID was derived from committed source;
- the asset manifest has no pending groups;
- the app and its nested code use the hardened runtime and carry exactly
  the entitlements in `config/entitlements/desktop.plist`, plus any
  passkey grant from the provisioning profile;
- `Contents/embedded.provisionprofile` is an unexpired Apple profile. It
  must approve `com.apple.developer.web-browser.public-key-credential` for
  `<team>.com.cate.app`, and the signed app must carry those entitlements;
- the app is signed with a Developer ID Application identity. Sign nested
  code first (`Contents/Helpers/cate-bonjour`, then any XPC service and the
  browser host), then the app, each with
  `codesign --force --options runtime --timestamp --sign "Developer ID Application: <team>"`;
- the app carries a stapled notarization ticket. Submit a zip of the app
  with `xcrun notarytool submit --wait` using an App Store Connect API key
  stored outside the checkout, then run `xcrun stapler staple`;
- Gatekeeper accepts the app (`spctl --assess --type execute`);
- the engine archive was signed offline with the production engine release
  key. Pin that key's SHA-256 as `engine_release_public_key_sha256` in
  `config/macos-release.json`;
- the release was published. Channel feeds and hosting are not implemented,
  so this requirement always fails.

Distribution signing changes the app's code hash. After signing,
notarizing and stapling, create a new update archive with
`cargo xtask desktop-app-update archive`. The `macOS release candidate`
workflow runs `package` and `release-gate` on arm64 and x86_64 runners for
version tags and manual dispatch, and retains the candidate files. It uses
no credentials, so its gate step fails.

To exercise an update between two candidates, build them from checkouts
with increasing product versions and pass both apps to
`cargo xtask test-update --scenario welcome-restart`.

For a reviewed Servo-bearing macOS candidate, add
`--servo-stage <directory> --servo-receipt-sha256 <digest>` to desktop
assembly. The stage supplies the audited host, sources, and notices.
The assembler builds the app-scoped XPC broker with the macOS SDK for the
desktop architecture. The broker requires macOS 12 or later. Sign
`Contents/MacOS/cate-browser-host` and
`Contents/XPCServices/CateBrowserBroker.xpc` before signing the outer app.
Use the same Developer ID Application identity for the broker and app so
the broker can verify their shared signing team.
[Servo release evidence and staging](../fixtures/servo-svg-alignment/release-source-evidence.md#approved-servo-release-candidate)

For the bounded PDF release candidate, pair the reviewed Servo receipt
with the exact 407-asset stage using `--pdf-stage`. The assembler checks
the native host, PDF manifest, Cargo audit, and covered source before
publishing the unsigned app. The retained host was built with workspace
compatibility 181. Its browser control protocol is compatible with the
release Desktop's compatibility 182 runtime. The receipt retains the
original value. [Bounded PDF release replay](../fixtures/servo-svg-alignment/pull-native.md)

The Welcome restart gate takes two signed native Cate bundles with distinct
code hashes and increasing product versions. For a local run, build and
ad-hoc sign both bundles from a private checkout using fixture build IDs.
The test copies both bundles into a disposable installation, prepares a
signed fixture feed, and presses Restart to Update through Accessibility.
It requires an awake, unlocked macOS console with Screen Recording and
Accessibility permissions.
The restart action rechecks the signed bundle pair while the current app
still holds its running lease. If verification fails, Welcome displays the
failure and keeps the restart action available for a later retry.

On macOS, `cargo xtask desktop-app-update <replace|accept|rollback>
<private-canonical-root> <previous-cdhash> <candidate-cdhash>` operates on
`Cate.app` and `Cate-next.app` in the supplied owner-private directory.
Supply both CDHashes from authenticated installation and release metadata.
`replace` journals the operation before exchanging the sibling bundles.
After a verified healthy launch, use `accept`. Use `rollback` to restore
the verified previous bundle while the transaction is pending.

Create an archive for the signed macOS update feed with
`cargo xtask desktop-app-update archive <signed-app> <new.tar.gz>`.
The command verifies the signed `com.cate.app` bundle for the native
target and publishes to a new absolute path in an existing owner-private
directory with mode `0700`.
Pass that archive and its HTTPS release URL to
`cargo xtask desktop-app-update prepare-feed <private-canonical-root>
<channel> <previous-cdhash> <candidate-cdhash> <archive-url> <archive>`
to prepare the exact feed record for offline signing.

For an owned startup attempt after closing the desktop, run
`cargo xtask desktop-app-update activate <private-canonical-root>
<previous-cdhash> <candidate-cdhash> <data-root> <engine-root> <release-key>`.
The helper launches the verified candidate and waits for the desktop to open its
window and initialize device state. If startup fails, it reaps the candidate,
restores the previous bundle, and relaunches it. An interrupted activation keeps
the journal and both bundles. Confirm the process state before using manual
accept or rollback. An exact retry of a completed activation reports its phase
without launching another app.

`prepare-engine-release` requires `--binary <file> --output-root <directory>
--build <id> --target <triple>`. On the native Unix target, supply a trusted
engine built from this checkout with a selected or derived build ID. The
command executes the private staged copy's version probe. Use an existing
mode-0700 directory under `target/` for the target's assets. The command
publishes a new `<id>/` directory containing `cate-engine`, `manifest.json`
and the exact domain-separated bytes in `manifest.signing-input`. It refuses
to overwrite an existing build directory. Have the offline signer sign the
contents of `manifest.signing-input` and supply the raw detached
`manifest.sig` to the verification command along with the pinned public key.

`archive-engine-release` takes `--assets <signed-engine-directory> --public-key
<file> --cli <file> --dependency-notices <file> --asset-root <checkout>
--output-root <directory> --build <id> --target <triple>`. Build both
executables in one `cargo xtask build-engine --release --build-id <id>
--dependency-notices` invocation and save its standard output as the notice
file. The assembler checks the notice's target, build ID and both binary
digests, and probes both executables in private staging. The asset root's
`assets/manifest.json` must supply a complete, digest-pinned skill catalog
with the corresponding license notices. Use a separate mode-0700 output root
under `target/`. The command publishes a new `<id>-<target>/` containing
`cate-engine.tar.gz`, `archive.json`, and `archive.signing-input`. The
format 3 archive includes the engine, CLI, BUILD record, signed engine
manifest and signature, `THIRD-PARTY-NOTICES.txt`, and `skill-catalog.json`
with the pinned skill files and licenses. The archive signature binds the
catalog and its contents to the release. Formats 1 and 2 still use their
matching external catalog. The checkout catalog includes the Rust `cate-cli`
skill, its agent reference and its MIT notice.

Sign the bytes in `archive.signing-input` offline and place the raw 64-byte
signature next to `archive.json` as `archive.sig`. Then run
`verify-engine-archive --assets <archive-directory> --public-key <file>
--scratch-root <directory> --build <id> --target
<triple>` on the native Unix host. The public key is pinned independently.
For format 1 or 2, pass `--asset-root` with the original catalog. Use a private
scratch root under `target/`. Verification authenticates the compressed snapshot
before decoding, checks the exact member layout and skill digests, and probes
the engine and CLI in scratch space.

After signing the archive, run `prepare-engine-feed` with the same archive
verification flags and `--channel <development|beta|stable> --output-root
<directory> --archive-manifest-url <https-url> --archive-signature-url
<https-url> --archive-url <https-url>`. Its private output root must already
exist. It verifies the archive and both native executables, then atomically
creates `<channel>-<id>-<target>/` with `feed.json` and
`feed.signing-input`. A repeated preparation cannot overwrite the directory.

Sign the exact bytes of `feed.signing-input` offline with the archive's signing
key. Provide the raw 64-byte detached signature as `feed.sig`. Run
`verify-engine-feed` with the archive verification flags, the expected
`--channel`, `--feed-manifest <feed.json>` and `--feed-signature <feed.sig>`.
Verification binds the signed entry to the exact archive manifest bytes under
the pinned key. The commands operate on local files. Release CI publication
and production channel endpoints remain pending.

`install-engine-archive` takes the same inputs with `--install-root
<directory>` in place of `--scratch-root`. Use an existing private
installation root. The command publishes the verified engine, CLI, signed
records, dependency notices and embedded catalog when present, skills and
licenses under the build ID. It reports `installed` or
`reused` after exact verification and sync. The existing device selection
flow controls activation.

Installed runtimes with a skill catalog offer `skill.bundled` and
`skill.readBundled` on admitted workspace connections. The runtime snapshots
and checks the catalog at startup. For direct development launches, pass
`cate-engine serve --bundled-skills <absolute-installed-build-directory>`
with the normal workspace and data-root arguments. The bundle directory must
be outside the workspace.

On Unix, reclaim abandoned atomic-write staging for one inactive workspace
with `cate-engine prune-workspace-staging <workspace> --data-root <data-root>`.
Use the same explicit workspace and data root used to serve the workspace.
The command verifies the existing registration, holds the registry and
inactive activity locks, and reports the number of removed staging files as
JSON. It retains the endpoint and persistent workspace state.

If an interrupted start left an empty runtime directory, run
`cate-engine prune-empty-workspace-runtime <workspace> --data-root <data-root>`.
The command takes the existing startup registry lock and reports a JSON
`removed` boolean. It returns `false` for a missing directory or one containing
any entry, including an inactive activity lock. An unsafe path or a held
startup registry lock causes the command to fail.

Admitted workspace clients can call `skill.installBundled` with a catalog ID
such as `cate/cate-cli` and a provider such as `codex`. The workspace must be
trusted. The reply contains the project-relative entry path and whether the
runtime reused the installation. The runtime publishes the skill files and
their `.cate-skill.json` ownership record together. A retry reuses the bundle
if the ownership record and managed files still match. An existing directory
with different contents returns a conflict. A busy trust worker returns
`ResourceExhausted` and the client can retry the same request.

Use `skill.adoptLegacyBundled` with the same ID and provider to import an
existing copy recorded in `.cate/skills.json`. The trusted runtime derives
the project-relative path from the provider and validates the files against
the legacy ownership hashes. It retains the original manifest, managed files,
and any extra files. The reply contains the entry path and `updateAvailable`,
which indicates whether the installed managed files differ from the bundled
release. An edited managed file or ambiguous ownership returns a conflict.

Use `skill.updateBundled` with the ID and provider to apply the bundled
release to an owned installation. The runtime checks all recorded hashes,
preserves local files, and swaps the skill directory and ownership record in
one operation. Upstream removals retire matching managed files. A managed
edit, missing file, or path collision returns a conflict. The reply reports
`reused` when the installation already matches. If concurrent changes prevent
the runtime from restoring an interrupted swap, the error gives the location
of the retained files.

Use `skill.removeBundled` with the ID and provider to remove an owned bundle
in a trusted workspace. The runtime removes the ownership record and any
managed files that still match their recorded hashes. It removes the whole
skill directory when no local entries remain. The reply is `removed`,
`removedKeepingLocalEntries`, or `alreadyUnmanaged`. The operation also works
for owned skills retired from the current catalog.

The runtime seeds bundled skills at startup and after workspace trust or CLI
policy changes when the workspace is trusted and the CLI policy's `skills`
opt-in is enabled. A first seed requires an existing provider tool directory.
The runtime refreshes managed copies whose files still match their ownership
record and restores missing installations the project still requests. It
preserves local copies and edits. Intent records in `.cate/bundled-skill-seeds`
keep explicit removals across restarts and releases. Legacy seed markers and
ownership records in `.cate/skills.json` are recognized during reconciliation.

In a trusted workspace, `repository.worktrees` lists linked Git worktree
registrations, including lock status. A ready entry includes its canonical
runtime path after reciprocal registration checks. Missing and unverified
entries remain visible for diagnostics. The inventory is derived from the
workspace Git directory and takes no client paths.

`repository.adoptWorktree` records a live linked checkout from the verified
inventory without rewriting its Git or working files. Pass the registration
and its observation token from `repository.worktrees`. The runtime rechecks
the observed checkout before adopting it. Identical requests share one
durable record. The inventory marks a record stale when its registration no
longer resolves to the adopted checkout.

`repository.createWorktree` takes a managed name and a full commit object
ID. It publishes a detached checkout under `.cate/worktrees` and the reciprocal
Git registration. The name is at most 64 characters, starts with a lowercase
ASCII letter or digit, and allows lowercase ASCII, digits, hyphens and
underscores. Repeating the same name and commit resumes the operation or
returns its verified checkout. The runtime prepares a private copy beside
each destination so its final rename stays on one filesystem. Trusted
startup reconciles worktree intents and preserves occupied destinations.

In Repository → Worktrees, **Merge into Primary** captures the attached
branches of the linked and primary checkouts for confirmation. It merges
their committed history with the primary checkout clean. Git checks for
conflicts before changing the primary index and files. The merge preserves
the linked checkout's branch, index, and working files.

**Update from Primary** confirms the same two branch tips in the other
direction. It applies the local primary history in the clean linked
checkout. If Git encounters conflicts, resolve or abort the merge in that
linked checkout.

`repository.status` reads the workspace checkout's HEAD, index and working
tree with Gitoxide. It reports staged and working changes separately.
`repository.diff` compares one relative file path against HEAD and index,
index and working tree, or two full commit object IDs. Compatibility 117 also
accepts `{"kind":"commit","id":"<full object ID>"}` to compare a commit
against its first parent. An initial commit uses an empty tree. Pass
`previousPath` for a rename. Text sides carry bounded UTF-8 and half-open
changed line ranges.
Binary, oversized, missing and unsupported sides have distinct results.
These reads require workspace trust. Pass the last revision to
`repository.watch` to wait for changes in the active checkout. The runtime
shares on-demand samples across clients and checks trust before serving a
cached result. The status revision tracks visible status. The content revision
also detects index changes and bounded changes to working-tree diff sides.
Clients can use it to refresh a file diff whose status label stayed the same.
The native Repository view uses this watch for working-tree and staged diffs.
Linked-checkout subscriptions remain pending.

`repository.history` pages through commits reachable from the current
checkout's HEAD. Each row carries a full object ID, parent IDs, the subject,
and author information. The History view passes the selected commit ID to
the first-parent comparison. A cursor is tied to HEAD and the shallow-clone
boundary. If either changes between pages, start again from the first page.
The response marks the end of the bounded commit window and identifies
commits at a shallow boundary.

`repository.branches` lists locally available branch and remote-tracking
refs with their observed commit IDs. Pass the selected tip IDs to
`repository.branchComparison` to get the merge base and target commit.
Use those two immutable IDs with `repository.diff`. Selecting a branch
comparison does not change the checkout.

`repository.changedFiles` accepts the same staged, working-tree or commit
comparison as `repository.diff`. Each row gives the native path, change
kind, and previous path for an exact rename. The runtime bounds the
inventory before returning it. Request individual file diffs as needed.

The shared `RepositoryReview` session reads summaries first. Expanding a
file queues its diff with the original native paths, including both sides of
a rename. The desktop control connection executes those requests. The
session retires replies from superseded comparisons and refreshes mutable
diffs when it observes a new content revision. `ReviewDiffRows` projects the
two text sides into windows of up to 200 rows, preserving original line
numbers. Unavailable sides remain available to the renderer as typed results.
Native review rendering remains pending.

Admitted clients can call `notifications.poll` to read retained document
warnings, including startup quarantine and blocked persistence. Pass the last
snapshot cursor to wait for another warning. A new runtime epoch returns a
fresh snapshot. Native warning presentation remains pending.

`files.search` searches names or UTF-8 contents in the workspace. Admitted
clients can search file and directory names before granting trust. An empty
name query samples entries and a leading dot can reveal non-excluded
dotfiles. Content search requires a nonempty literal and a trusted workspace.
Case-insensitive queries fold ASCII case. Set `scope` to a relative directory
to narrow traversal. `excludes` adds search-specific ignore patterns.
Content search also uses workspace-local `.gitignore` files by default.
Set `respectIgnore` to false to bypass those rules and default build and
vendor exclusions. Explicit exclusions and the Git metadata exclusion still apply.
Results contain workspace-relative native
paths and, for content, a one-based line number and UTF-8 byte offsets into
the snippet. Traversal skips symlinks and fixed build and metadata paths.
The response reports truncation when scan or result limits are reached.
For incremental results, call `files.search.start` with a positive search ID
and the same request. Poll `files.search.poll` from offset zero and continue
with each returned offset until the reply reports completion. An idle poll can
return the same offset. Results arrive in batches of up to eight rows, and
the existing total result limit applies. One stream is retained per connection.
A higher search ID replaces the previous stream. `files.search.cancel` retires
the ID, and closing the connection stops its worker. Content polls check the
workspace trust decision again before returning results. Regular-expression
matching remains pending.

Desktop workspace sessions own search IDs and poll offsets through the
shared client controller. The shell starts or cancels a search and takes
updates as the session steps. Taking a batch allows the controller to fetch
the next one. Replacing a query retires its predecessor, and a disconnected
session reports the interruption. A view can explicitly start a new query
after reconnect.

Call `skill.syncWorktree` with a registration name from `repository.worktrees`
and a bundled skill ID and provider. The runtime rechecks the registration
before opening the checkout. It copies the current bytes at the source
manifest's managed paths and records ownership in `.cate-skill-mirror.json`.
Subsequent syncs update unchanged mirrors and preserve worktree edits and
independent installations. An explicit source uninstall retires the matching
mirrored files. Missing source data without a removal record leaves the mirror
in place and returns an error.

The runtime also reconciles ready worktrees after a successful install, update,
legacy adoption, or removal, and when a trusted workspace starts or changes
trust or CLI policy. Startup uses the project's recorded skill intents, including
removals for skills absent from the current catalog. Each checkout is rechecked
before writing. A conflict affects only that checkout. Use `skill.syncWorktree`
for a direct result when diagnosing a mirror.

The runtime can adopt an existing mirror from a version 1
`.cate/skills-mirror.json`. It verifies the complete bundle against the legacy
digest, publishes native ownership, and removes the matching legacy row while
preserving other rows. A digest mismatch leaves the bundle and its legacy row
in place. The legacy format omitted its collation locale. The runtime checks
byte order and case-folded order and preserves bundles with unverifiable digests.

Admitted workspace clients can list, add, and remove external skill sources
through `skill.sources`, `skill.addSource`, and `skill.removeSource`. A source
stores a GitHub `owner/repository`, an optional `ref`, and an optional relative
`path` under the repository. Adding the same normalized repository and path
returns its existing ID and ref. Source records live at `skills/sources.json`
under the private runtime workspace directory.

`skill.refreshSource` takes a registered source ID and returns the number of
skills found. The runtime resolves the configured GitHub ref or the default
branch to a commit, then looks for regular `SKILL.md` files within the
configured subdirectory. Display names come from the containing directory
or the repository name. Each refresh reads a bounded commit response and
repository tree, with a limit of 128 skills per source. An incomplete tree
or failed refresh preserves the previous results. Results are cached for the
life of the runtime and disappear from discovery when the source is removed.

`skill.catalog` provides offline discovery with an optional case-insensitive
`query` and the preceding page's `after` marker. Installed bundled skills appear
first and take precedence over matching curated entries. Registered sources
appear before the curated index. Each page carries the curated snapshot
timestamp. The engine embeds the pinned metadata snapshot at
`assets/registry/skills-index.json`. It preserves the legacy catalog's IDs,
names, repository locations, stars, and update timestamps. Catalog cursors
include the snapshot revision. A conflict after refresh calls for a fresh page.

`skill.refreshCatalog` checks the fixed Cate index over HTTPS on request.
The runtime accepts newer, validated metadata and keeps the last good view
when a request fails or returns an older snapshot. Successful checks are
cached for 30 minutes and failures can retry after 30 seconds. The cache lives
in the runtime process.

`skill.preview` takes a catalog entry ID and returns up to 128 KiB of UTF-8
Markdown. A bundled preview uses the verified installed `SKILL.md`. A curated
preview uses the current catalog's repository, ref, and path to request the
public file through GitHub's Contents API. Registered previews use the same
API and the commit from the last successful source refresh. The runtime limits
concurrent requests and honors GitHub's rate-limit retry window. Private-source
credentials and the native Markdown preview view remain pending.

Use `skill.installCatalog` with the ID of a public curated or registered skill
and the target provider. The workspace must be trusted. The runtime resolves
the catalog reference to a commit and downloads the selected skill directory's
regular files through fixed GitHub endpoints. Registered catalog entries
already carry a commit from source discovery. The runtime downloads up to 200
files, 4 MiB per file, and 16 MiB total, with a 128 KiB limit on `SKILL.md`
and a 45-second network deadline. It checks trust again before publishing the
complete bundle and its ownership record together under the provider's project
skills directory. The installed directory uses a valid name from the skill's
frontmatter or the normalized source folder name. An independent installation
at that location is preserved.

Use `skill.updateCatalog` with the same ID and provider to update an owned
bundle. Local files are preserved. Edits to managed files or a destination
collision return a conflict. Use `skill.removeCatalog` with the installed
skill's ID, provider, and directory name to remove the ownership record and
the managed files whose hashes still match. Local files and edited copies
remain in place. Removal works offline and after the catalog entry or source
has been removed.

Private GitHub access, legacy external skill ownership adoption, and
worktree mirrors for external skills remain pending.

`retire-engine-archive` takes the same inputs as installation. It verifies
the installed layout against the original signed archive.
The selected current build is protected, and an active build lease returns
`inUse`. An interrupted removal can resume after verifying the remaining
files of the retired build. Callers must honor their device pins before
requesting explicit retirement.

`verify-engine-release` requires `--binary <file> --manifest <file> --signature
<file> --public-key <file> --install-root <directory> --build <id> --target
<triple>`. Use the caller's trusted raw Ed25519 SPKI public key (44 bytes) and raw
signature (64 bytes), with the exact signed manifest bytes. The installation root
must already be durable and private. The gate verifies the selected input before
installation/reuse, probes only the verified installed copy, and compares its
metadata with the signed release. It returns the verified copy's text/native-byte
paths for subsequent release work. This certifies the engine binary and metadata;
archives, CLI/skills/assets, platform signing and publication remain separate
pending release gates. Windows verification is not implemented.

`retire-engine-release` takes the same signed metadata, build, target and
installation root arguments. Use a dedicated Unix installation root where
every launch path holds a build-use lease. The task reads the manifest,
signature and key, then retires the exact verified installation. Its JSON
outcome is `removed`, `alreadyAbsent` or `inUse`. All three exit successfully.
A verification or filesystem error exits nonzero. With `inUse`, retry after
the engine and any startup workers have exited.

`prune-engine-releases` takes `--install-root <directory> --public-key <file>
--target <triple> --current <build>` with repeatable `--pin <build>`. Use the same
lease-managed root contract and supply all builds that should be retained.
A private `current` file, when present, must agree with the selected build.
The task reports removed, in-use and unverified builds and individual failures
as JSON. A reported retirement failure makes it exit nonzero.

Supply `--archive-root <private-cache>` to include archive-installed builds and
resume archive cleanup. Add `--asset-root <checkout>` for format 1 and 2
packages that use that pinned catalog. The cache uses the assembler's
`<id>-<target>/` layout with the archive and its detached signature. A missing or
unverified package preserves that installation and is reported as unverified.
Unix desktop composition can supply those paths with `EngineArchiveCache`
and call `DeviceEnginePins::prune_selected_with_archives` to use the durable
current build and pins. `EngineReleaseSource::cache_archive` can provision
that cache from caller-selected HTTPS URLs and the pinned release key.
With `DeviceEnginePins::select_archive`, the desktop prepares and verifies the
native engine and CLI, publishes the package, and durably selects its build.
`DeviceEnginePins::select_from_feed` takes a configured channel and two HTTPS
endpoints for the feed JSON and detached signature. The format-1 feed is signed
with `engine_feed_signing_message`, and `archiveManifestSha256` covers the exact
bytes of `archive.json`, including any whitespace. The release source uses its
pinned key for both signatures. The selected build must match the desktop's
native target and wire compatibility.
The Unix `DesktopDevice` composes local workspace startup from injected data
and engine roots, a pinned release key and an optional feed. Identity and
workspace recovery records are stored under the device data directory.
`DesktopBundledEngineConfig` can supply the signed native archive directory,
asset root and a bootstrap deadline. A cold start with no selection checks the
archive against the desktop's embedded build identity and installs it before
starting the runtime. Local workspaces can also cold-start a previously selected
build while both the original archive and feed are unavailable.
Drive `LocalSelectedWorkspace::step` to synchronize the workspace and receive
its `HistoryRecorded` event. Open a prepared remote folder with
`DesktopWorkspaces::open_machine` and drive `MachineSelectedWorkspace::step`
to receive the same event. `DesktopWorkspaces::history` exposes combined
recents and sidebar order. Select an entry with `DesktopWorkspaces::open_saved`
and supply the prepared machine and its data root for remote entries. Local
startup can return `DocumentTransportError::WorkspaceOverlap` with the
requested and currently active roots. A selected machine bridge can report
the equivalent `DocumentTransportError::MachineWorkspaceOverlap` with its
remote paths. Closing a sidebar record
keeps its recent entry. Restoring or forgetting a history record changes
device navigation state without starting a workspace runtime.
Create `DesktopNavigation` through `DesktopWorkspaces::navigation`, register
the shell's window IDs, and drive its sidebar reconciliation events.
`begin_workspace_open` binds a local, prepared-machine or saved open to that
window before the workspace is listed. Drive `DesktopOpeningWorkspace::step`
and answer any first-open trust request through `answer_trust`. Transfer the
driver with `take_connection` after the history event, then select its canonical
`location` in the window. Bind an
unanswered dialog to the window's request scope so removing its workspace,
switching selection or closing the window withdraws the pending answer.
Use `DesktopWorkspaceConnection::request_busy_update` and
`answer_busy_update` for a busy runtime. The answer must belong to the
live window scope and the same pending runtime update. For deliberate runtime
shutdown, use `request_runtime_stop` and `answer_runtime_stop`. Show the
client count and busy state before confirming a shared or busy stop. Client
membership changes require fresh readiness and confirmation. The native local
workspace exposes Stop under Power. A committed reply records the stopped
connection state and replaces the live view with Start for that epoch. A saved
workspace that opens onto a durable stop record also offers Start. The driver emits
`LocalReconnectProgress::RuntimeStopped` when it receives a valid terminal
notice or finds the durable stop during reconnect. In either
case `LocalReconnectSession::stopped_runtime` exposes the epoch. Runtime
child exit remains the job owner's responsibility. Opening a local or selected
machine workspace may return `WorkspaceStopped`. Release the stopped
connection's recovery lease. Bind Start to the selected window and reported
epoch with `DesktopNavigation::begin_workspace_start`, then call
`DesktopWindowStart::start` and drive the resulting open as usual. Machine
Start also uses the prepared machine and its data root. The native engine
accepts `serve --resume-stopped <epoch>` with
explicit workspace and data-root arguments.
One `EngineFeedPoller` per device can drive selection on a caller-supplied
interval and deadline. Open local workspaces with
`LocalWorkspaceHost::open_feed_selected` and drive the poller and workspaces
concurrently. A changed durable selection wakes the workspace update flow,
which applies the existing restart guards. Production feed configuration and
graphical application wiring remain pending.

`cargo xtask test` compiles its engine, CLI and workspace tests with the explicit
`cate-test-fixture` build ID, using generated signing keys and isolated paths for
release contracts. This ID is test metadata and is not a published release.
The actual Cargo artifact paths are injected as `CATE_TEST_ENGINE` and
`CATE_TEST_CLI`; the release gate checks the engine's explicit artifact marker
and rejects the CLI despite its otherwise matching version metadata.

Native desktop composition supplies one `InstalledEngineVerifier` shared across
workspace opens. The installed boot port connects to a ready runtime first;
selected-artifact verification is needed only before starting one. Verification
uses four bounded worker slots and the same pure metadata check as release
tooling. Cancelled callers leave admitted workers responsible for their probe and
permit until exit/deadline cleanup. Full application-root wiring remains pending.

`LocalWorkspaceHost` composes that verifier and the candidate job registry. Reserve
a workspace-bound startup lease and call its `open`; document drivers stay owned
by the caller. Drive host `step` while the application lives. On committed quit,
call `begin_exit`, cancel/drop startup leases, disconnect/persist document drivers
and flush other shell owners, then `finish_exit` (or `try_finish_exit`) to transfer
remaining actual runtime children. The consumer must reap them or hand ownership
to process exit; this sends no workspace stop. Dropping a host freezes admission
but does not replace explicit reaping/handoff. The real native app root is pending.

`cargo xtask dev --headless --fresh` builds the engine and starts it with a
disposable project under `target/dev/<id>/`. It prints the run ID to stderr and
one JSON record to stdout after the runtime is ready. The same directory
contains the private `run.json` manifest and engine diagnostics. Ctrl-C or
`cargo xtask stop-dev --run <id>` requests ordered shutdown and waits for the
owned engine to exit. Cleanup requires recorded clean exit and removes the
named run's project and state. An interrupted supervisor or unclean engine
exit leaves the run in place for inspection. The checkout path must leave
enough space for the runtime socket under the platform's socket path limit.

For input-free screenshots of a shell view, set `CATE_DESKTOP_DEV_SHOW` on the
dev command. The desktop opens that view in the workspace window once the
workspace shows (`--trust` skips the trust prompt for the run's own project):

```sh
CATE_DESKTOP_DEV_SHOW=settings:providers cargo xtask dev --native --fresh --trust
CATE_DESKTOP_DEV_SHOW=palette cargo xtask dev --native --fresh --trust
CATE_DESKTOP_DEV_SHOW=whats-new cargo xtask dev --native --fresh --trust
```

Settings pages are named by their title in lowercase with dashes: `providers`,
`skills`, `skill-sources`, `terminal`, `availability`, `appearance`,
`notifications` and `canvas`. Settings is an overlay inside the workspace
window, not a separate window, so capture the Cate workspace window. The
variable works only under `cargo xtask dev` (development control); an unknown
value stops the desktop with an error, and `cargo xtask test-native` bundles
ignore it.

`cargo xtask dev --native --fresh` builds the engine and native macOS desktop,
stages an ad-hoc signed `Cate Dev.app` in the run directory, and opens the
fixture workspace. The trust prompt is available for a fresh workspace. The
run record is published after the named workspace or its trust prompt is ready.
Closing the desktop window stops the engine. A stop request or Ctrl-C lets the
owned desktop quit and flush state before stopping the engine. Desktop and
engine diagnostics stay in the isolated run directory.

`cargo xtask dev --native --profile` runs the same way in the persistent
profile run `target/dev/00000000`, so settings, workspace history and the
project's canvas and editor state survive restarts. It never uses HOME or a
release installation. `cargo xtask clean --run 00000000` resets it after a
clean stop. Development hooks (`CATE_DESKTOP_DEV_*`, the terminal startup
probe and `CATE_BROWSER_FRAME_TRACE`) and path overrides such as
`CATE_DESKTOP_RELEASE_KEY` work only in builds without a compiled release key;
`cargo xtask package` builds ignore them and accept only an injected data root.

On Apple Silicon, native dev uses the reviewed routed Servo stage in
`target/servo-dev-stage-v4` for private Browser protocol 4. Use the complete
stage produced by `fixtures/servo-svg-alignment/stage-reviewed-release.py`,
including its audit, native frame proof, source and notices. The dev command
validates the stage and embeds its host and the private XPC service before
ad-hoc signing. This path needs Xcode's command-line tools and a graphical Mac
session. An Apple account and signing certificate are unnecessary. Release
bundles use Apple-team authentication.

### Rebuilding the v4 browser host

`fixtures/servo-svg-alignment/rebuild-host.py` runs the documented host
composition for `target/servo-dev-stage-v4` in order. It exports the
first-party sources from the pinned revision recorded with workspace
compatibility 217. It verifies 75 crate archives and the three PDF.js inputs
before extraction. The composition then runs the complete Syn replay with the
retained audited locks, the routed surface and main resource outcome
attachments, the native pull overlay, and the attachment-restricted PDF
overlay. It also applies the scoped and expanded favicon overlays. Each patch
applies with zero fuzz. The run fails unless the lock, the patched source
evidence and 16 composed first-party digests match the v4 stage. Retained
evidence under `reports/` is required and checked against pinned digests.

```sh
script=fixtures/servo-svg-alignment/rebuild-host.py
python3 -B -I "$script" --work target/servo-rebuild --dry-run
python3 -B -I "$script" --work target/servo-rebuild \
  --archive-cache target/servo-dev-stage-v4/registry
python3 -B -I "$script" --work target/servo-rebuild --build \
  --tool-wheels "$wheels" --cargo-home "$private_cargo_home"
```

`--dry-run` checks local inputs and lists every pinned URL without fetching.
The default mode fetches, composes and verifies, then stops before Cargo.
`--build` also fetches the locked graph and checks the five SpiderMonkey helper
manifests offline. It runs the eight-target audit and builds
`cate-browser-host` with `--locked --offline -j 1`. It then prints the notice
and `stage-reviewed-release.py` commands. The CMake and Ninja wheels have
recorded digests but no recorded URLs, so supply them in a directory. Keep the
Cargo home outside the checkout. Otherwise Cargo treats the SpiderMonkey
helper manifests as members of the repository workspace.

The pinned wheels are on PyPI:
`https://pypi.org/pypi/cmake/4.2.3/json` and
`https://pypi.org/pypi/ninja/1.13.0/json` list the download URLs of
`cmake-4.2.3-py3-none-macosx_10_10_universal2.whl` and
`ninja-1.13.0-py3-none-macosx_10_9_universal2.whl`. The script checks their
digests. `CARGO_BUILD_JOBS` sets the host build's job count (default 1).

crates.io yanked `pin-project-lite` 0.2.1 through 0.2.18 after the v4
audit, and the policy denies yanked crates. After the composition matches
v4, a declared step repins it to 0.2.19 (lock
`7a3fdc89…`, fetched archive checked against its checksum). The audit
script accepts only that change with `--repinned-yanked`. The repinned
build passed all eight audit targets and compiled in about 6 minutes with
`CARGO_BUILD_JOBS=6`. The work tree took 5.1 GiB and the private Cargo home
1.7 GiB.

The live renderer is part of `cate-browser` (`src/servo/frame.rs` and its
`frame/` modules), so hosts build from current sources. After the repin,
the script overlays the committed `src` trees of `cate-browser`,
`cate-protocol`, `cate-foundation` and `cate-model` from `--sources`
(default `HEAD`). It refuses the overlay if their manifests changed since
the composed revision, because the reviewed lock would no longer hold. The
archive digests, license review and eight-target audit still run. Pass
`--test-probes` to add the `servo-test-probes` feature. Staging needs it,
because `stage-reviewed-release.py` drives the host's test probes. The
script refuses to build with less than 16 GiB free. A current-source build
took about 3.5 minutes with `CARGO_BUILD_JOBS=6`.

Stage the result with the commands the script prints, adding
`--expanded-favicon-base target/servo-dev-stage-v4-png` so the repinned
lock `7a3fdc89…` is admitted. xtask accepts the receipt as the
current-source candidate. To check an installed stage, run
`CATE_SERVO_STAGE_UNDER_TEST=<stage> cargo test -p xtask --bin xtask
native_development_admits_a_staged_current_source_host -- --ignored`.
[Yanked audit](../reports/browser-lane-r5/servo-build-audit-yanked.log)
[Repinned build](../reports/browser-lane-r6/servo-rebuild.log)

Composition used 370 MiB and took 15 seconds with cached archives, as
measured on December 3. The full build has these requirements:

| Resource | Requirement | Basis |
| --- | --- | --- |
| Free disk at start | 16 GiB; the script refuses less | Current-source builds used 5.1 GiB of work tree and 1.7 GiB of Cargo home |
| Disk reserve | 16 to 18 GiB, mostly the target directory | Recorded measurements: 7 to 8.4 GiB target trees, 11 to 13 GiB candidates, a 2.6 GiB Cargo home with 192 MiB of archives |
| Build time | About 11 minutes cold, about 1 minute warm | Recorded single-job builds: 629 s and 661 s cold, 64 s warm |
| Memory | 16 GB has been sufficient | Recorded builds on this 16 GB Mac; peak resident memory was not measured |

[Rebuild plan](../reports/browser-pdf-lane/2026-12-02-servo-rebuild-plan.md) ·
[Expanded favicon build](../reports/browser-pdf-lane/2026-12-03-servo-expanded-favicon-build.md)

Native dev can bundle a verified PDF.js stage from `target/pdf-dev-stage` or
an absolute path supplied in `CATE_DEV_PDF_STAGE`. To exercise Preview PDF in
Files, use a reviewed routed Servo stage with native PDF frames. Set
`CATE_DEV_SERVO_STAGE` to the absolute path of that stage when it is stored
outside the default location. Build the host and the PDF.js stage against the
same pinned bundle descriptor. The dev bundle verifies the PDF.js stage before
signing it. The normal app window witness runs against the retained bundle
after stopping the owned dev run.

```sh
cargo xtask test-native --desktop-pdf 'target/dev/<run>/Cate Dev.app'
```

On Apple Silicon, the verified bounded PDF development stage lets Files
preview exact captures up to 32 MiB. Use the paired browser host and PDF.js
stage from the repository root. The attachment-restricted stage paints
embedded glyphs as Canvas paths for large documents and lists attachment
names in bounded previews. Payload access uses the original PDF export.

```sh
CATE_DEV_SERVO_STAGE="$PWD/target/pdf-attachment-candidate-413/servo-dev" \
CATE_DEV_PDF_STAGE="$PWD/target/pdf-attachment-candidate-413/pdf" \
cargo xtask dev --native --fresh
```

The capture uses the compatibility 182 runtime and an isolated browser host.
The separate release assembly uses Apple-team authentication and its own
reviewed asset pins. [Bounded PDF stage replay](../fixtures/servo-svg-alignment/pull-native.md)

To run the native screenshot and wheel fixture against a dev bundle, stop the
owned dev run and retain its app. On an unlocked Mac with Accessibility and
Screen Recording available to the test runner, run:

```sh
CATE_NATIVE_BROWSER_WHEEL=1 cargo xtask test-native --desktop-browser-panel-dev 'target/dev/<run>/Cate Dev.app'
```

`cargo xtask help` lists working commands. Reserved commands and modes return
failure until implemented. Watch mode, full native E2E, distribution signing,
and release remain pending.
Do not use `cargo test --all-features` for ordinary tests: `e2e` enables a deliberately
failing native test gate until AppDriver is implemented. Both its binary and test
target require that feature, and the production graph check rejects it.

The engine supports `--version`, path-free `version --json` and
`inspect <root> --data-root <absolute-path>`. Inspect validates injected paths and
reports configuration without creating state or starting services. Unix `serve`
and `bridge` support the limited document runtime described in setup status;
full domain boot remains pending. The CLI supports `version [--json]`; sharing is pending.
No native process can connect to the TypeScript runtime using this scaffold.

## Runtime Git identity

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

The design's module directories are tracked with .gitkeep until their owning
implementation exists. Do not create placeholder services with fake behavior.
The allowlist in config/architecture.json is checked using Cargo's resolved graph;
normal and build dependencies both count, including transitive paths to forbidden
packages, features and UI dependencies in headless roots. No GPUI/Servo versions
are selected yet; pin them together with their native prototype and graph audit.

## Data and generated output

Builds use target/. Future dev runs must use target/dev/<run-id> for all injected
device/workspace data, manifest, process handles and endpoints. Never fall back to
~/.cate or the existing Electron application's user data. The current scaffold
does not start a process set and has no dev run to clean up.

Tests create unique OS-temporary fixture roots, remove only their own roots and
never alter HOME. Generated assets, bindings, packages and symbols belong in
ignored target/staging/; test/coverage/diagnostic results belong in reports/.

Run `cargo xtask coverage` with the pinned toolchain's `llvm-tools`
component installed. The command instruments headless unit and integration
tests. Use `--package cate-protocol`, for example, to limit the Cargo selection.
Each run writes test logs, a source coverage summary and annotated HTML under
`reports/coverage/<run>/`. It removes its isolated source snapshot, profiles
and build outputs on success. Failed runs print their retained working paths.
The stable compiler collects region and line coverage. The combined report
can omit function records whose LLVM profiles do not match their coverage
maps. LLVM reports those mismatches when generating HTML. Branch
instrumentation and doctest coverage remain pending.

Asset refresh is deliberate. The schema-2 assets/manifest.json pins 105 control
SVGs and their original notices, including both content and license-file digests.
The GitHub default still needs intended-use/permitted-asset review, and the
remaining product assets are pending, so release-completeness verification fails.
See assets/icons/provenance.json for pinned archives, shape comparisons and the
exact pending default.

## CI

Core CI runs on macOS, Windows and Linux with a pinned Rust toolchain and pinned
actions. It runs the same setup/check/test/build-engine tasks as local development,
checks the dependency graph for advertised targets, and uploads logs/task summaries
on failure. PR jobs have no provider/signing secrets. The cache key includes OS,
architecture, toolchain, lockfile and configuration. Native test jobs must use a
serialized graphical runner when the integration exists; the manual gate workflow
currently fails explicitly for each pending suite. There is no release publisher.
