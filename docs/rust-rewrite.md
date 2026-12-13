# Native Rust rewrite

Status: implementation specification for the canonical Cate architecture.

Rewrite Cate's client, runtime and CLI in Rust to reduce CPU, GPU and RAM
usage. Design around native rendering and explicit resource ownership.
Use existing Cate workflows as requirements, rather than translating the
TypeScript structure module by module.

Cate is a workspace for agents, terminals, browsers and reviewing work.
Text editing supports those workflows. Language servers, semantic indexing,
completion engines, diagnostics, debuggers and an IDE extension system are
outside the scope of the rewrite.

## Application structure

| Component | Responsibility |
| --- | --- |
| Native desktop client | Canvas, dock, input, rendering, panel views and native OS integration |
| Rust client core | Connections, synchronized models, optimistic commands, subscriptions and client actions |
| Workspace engine | One process per workspace; owns files, processes, buffers, agents and shared state |
| Browser host | Web execution, page rendering and automation; started when needed |
| Native CLI | Parses commands and calls the workspace engine without Node |

The workspace engine survives the client closing when its lifetime policy
allows it. Local and remote clients use the same workspace protocol. Browser
pages remain client resources; the engine chooses a driving client by its
declared features.

Keep the useful architectural rules: one owner for each state, explicit
resource operations, runtime enforcement of trust, and views asking before
destructive actions. The Rust client must not link the engine implementation.

[architecture.md](architecture.md) is the single canonical architecture of Cate.
This document specifies its Rust implementation: selected technologies, physical
layout, dependency rules, system coverage and verification. Architecture rules
live there; implementation details live here. Neither document is a statement
that the rewrite has already been implemented.

## Technology policy

Use native Rust implementations in preference to bindings chosen for
compatibility with today's Cate. Preserve the product workflows through the new
implementation. The rewrite has its own protocol and persisted binary formats.

Use established projects with sustained maintenance and substantial downstream
use. Do not introduce small standalone projects. Review the actual crate and its
enabled transitive dependencies, including ownership, releases, advisories,
licenses, supported platforms and native build requirements. Pin the selected
dependency graph and update it through reviewed changes.

OS adapters call native platform APIs. Servo includes SpiderMonkey and media
libraries; Rustls uses AWS-LC for cryptographic primitives. PDF.js, Mermaid and
MathJax execute inside Servo. These are explicit boundaries of the Rust
application. The desktop interface, workspace engine, client core and CLI run
without Electron or Node.

For every reviewed dependency: Cargo.lock records archive digests, unmodified
upstream notices are retained under `docs/licenses/`, and no advisory ignore or
duplicate-version skip is added. License allowances are scoped to exact package
versions. Release packaging must retain compiled dependency notices; the full
distribution inventory remains pending.

### SQLite for OpenCode transcripts

The Unix engine pins `rusqlite 0.42.0` and its bundled SQLite 3.54.1 through
`libsqlite3-sys 0.40.0`. Their notices and SQLite's public domain notice are
retained.

### Confined file read dependencies

The Unix foundation pins `cap-std =3.4.6` without default features, resolving
`cap-primitives 3.4.6`, the patched release named in the
[upstream confinement advisory](https://github.com/sunfishcode/cap-std/security/advisories/GHSA-hp8f-xmx4-4qrg).
The [project](https://github.com/sunfishcode/cap-std) provides maintained
capability-based filesystem primitives used by Wasmtime. The build is Rust-only,
reuses the workspace's Rustix version and adds no native SDK. The review covered
manifests, the Unix resolver and trailing-slash handling, file options, platform
dependencies and build scripts. It is not an independent audit of upstream
unsafe code.

Unix identities: `cap-std 3.4.6`, `cap-primitives 3.4.6`,
`ambient-authority 0.0.2`, `fs-set-times 0.20.3`, `io-extras 0.18.4`,
`io-lifetimes 2.0.4`, `ipnet 2.12.2`, `maybe-owned 0.3.4`, `once_cell 1.21.4`
and Linux-only `rustix-linux-procfs 0.1.1`. MIT is elected for each
(`docs/licenses/<package>-<version>-LICENSE-MIT`); no license allowance was
added. The lock also lists Windows-only metadata dependencies of this subtree;
they are absent from every selected artifact graph.

### Native identity dependencies (AWS-LC)

Device identities use the architecture-required AWS-LC provider through
`aws-lc-rs =1.19.0` with only `alloc` and `non-fips`, resolving
`aws-lc-sys 0.47.0` ([release](https://github.com/aws/aws-lc-rs/releases/tag/v1.19.0)).
This is a dependency review, not a FIPS-validation claim. AWS-LC's composite
license elects the allowed Apache-2.0/MIT alternatives where available. These
two exact versions get scoped ISC and BSD-3-Clause allowances, with their
copyright, permission and non-endorsement notices (including Fiat Crypto's)
retained. Other packages keep the original allowlist. The OS-entropy adapter and
build tooling unify on `getrandom =0.4.3`; the narrow `fill_random` port uses
`getrandom::fill`.

Retained notice digests (SHA-256):

| Notice | SHA-256 |
| --- | --- |
| `docs/licenses/aws-lc-rs-1.19.0-LICENSE` | `b50b376e7d24a0598488b730c3034ffcd0b58dd36c0913a24b9903a3cfd04bf7` |
| `docs/licenses/aws-lc-sys-0.47.0-LICENSE` | `728536b4160e051f86d7c9c388f704866b3d512cd7df97ac3516c65279523c4e` |
| `docs/licenses/aws-lc-sys-0.47.0-FIAT-LICENSE` | `43e358d7b6eb109d0f51f7b3a090fd82607965767c25fadee39e922475de2061` |

#### Device identity storage

Key primitives live behind foundation's narrow signing interface. The Unix
desktop owns `DeviceIdentity::open` with an injected directory, a short
exclusive creation lease and strict bounded identity JSON. A new key is returned
only after file and directory sync. A new creation lock appears together with a
setup mark, which is cleared once the key is stored and before anyone gets it. A
process that ended in between therefore creates the key at the next start, while
a missing key under an unmarked lock is refused. The runtime's direct host key
and the desktop's engine pins use the same lock. Invalid or mismatched key
material and unknown formats fail without regeneration or quarantine. Public
keys are canonical Ed25519 SubjectPublicKeyInfo DER. Private material uses
PKCS#8 and redacted debug types, and owned serialized bytes are cleared on drop.
Foundation exports the `cate-device-v1` SHA-256 identity function, so engine
registration and document ClientId use the same identity. RFC 8032 vectors
verify signing.

Pending: network TLS possession proofs, key rotation and recovery UX, Windows
ACL storage and native app boot.

## Native desktop

Use [GPUI](https://gpui.rs/) for native windows, GPU rendering, text and input.
Use [GPUI Kit](https://github.com/longbridge/gpui-kit) for controls, virtual lists,
dock widgets and basic editing components, pinned to a matching upstream GPUI
revision. Cate owns the infinite canvas, panel placement and application state.
Use GPUI's renderer and text system for the interface, and Servo's renderer for
web content. Do not introduce an additional UI toolkit or scripting extension
runtime.

Enable GPUI Kit's Syntect integration with Tree-sitter features disabled. Isolate
the selected component dependencies through upstream feature boundaries; implement
that isolation upstream where a component currently pulls unrelated code
unconditionally. Type-only language-protocol definitions do not authorize starting
a language server. The shipped dependency graph must obey the technology policy,
including dependencies introduced by a selected component.

### Desktop design system

`native_ui/design` is the one place desktop views take their look from. The
theme (`cx.cate()`) parses the 19 pinned legacy theme files in `assets/themes/`
(`design::catalog()`; System maps the OS appearance to a dark and a light theme,
Graphite and Light Subtle by default). The choice is this device's
`appearance-settings.json`, saved through the worker. It mirrors onto GPUI Kit's theme, so
stock GPUI Kit components already use Cate's palette, radii and 13px text. Do not
hard-code colors; read `cx.cate().app` (surfaces, borders, text, accent, git and
panel colors) or `cx.cate().terminal`. `design::metrics` holds legacy sizes.
Every overlay's card goes through `design::dialog(id, card)`. It takes the
keyboard when it opens, keeps Tab and Shift-Tab inside and gives the keyboard
back when it goes away, unless something else took it meanwhile.
Controls: `icon_button` (quiet square button; label is its tooltip and accessible
name), `button`/`primary_button`, `nav_item` (full-width row), `section_label`,
`card`, `setting_row`, `inline_notice` and `icon(Glyph)`/`logo`. Use GPUI Kit's
tabs, menus, switches, inputs and tooltips directly; they are themed. Icons load
through `design::Assets` (GPUI Kit defaults plus pinned Lucide glyphs).
`native_ui/shell` owns the window chrome, settings overlay (with search),
dialogs and welcome screen; `sidebar` the resizable sidebar (workspaces, views,
panel tree, agent threads, utilities); `palette` the Cmd+K command palette and the
shell shortcuts (Cmd+K, Cmd+, and Cmd+B); `app_menu` the macOS menu bar (legacy
menu skeleton) and the other shell shortcuts, which run palette commands through
`RunCommand`; `settings_pages` the device pages (`terminal_settings` and
`editor_settings` own their pages' inputs); `workspace_picker` the legacy
`WorkspacePicker` on Welcome and as the popover of the sidebar's plus button
(Open Workspace…, Cmd+O); `connection_blocker` the legacy `ConnectionBlocker`
card over the main area of a workspace that cannot be used (a connection that
stopped retrying, an engine that could not start, a runtime update waiting for
consent, refused or stopped access). There is no workspace header bar: Show
Sidebar sits beside the window controls (legacy `LeftSidebarReopen`), and
collaborators show as avatars on the shown workspace's row. Skills (Option-Cmd-S)
is its own overlay; Settings > Skills holds the workspace's skill sources. A view
that needs a new settings page adds a `SettingsPage` with its search keywords.
To open a page from a canvas or panel (legacy `openSettings(id)`), dispatch
`window.dispatch_action(Box::new(shell::OpenSettingsPage(SettingsPage::Providers)), cx)`
(Hooks off and "Set up agents" go to `Providers`, titled Agents); the
shell's root handles it while a workspace shows. The sidebar width and the
version whose What's New was read are this device's `ui-state.json`. For
input-free screenshots, `cargo xtask dev --native --fresh --trust` trusts only
the run's disposable project, and under development control
`CATE_DESKTOP_DEV_SHOW=settings:<page>|palette|whats-new` opens that view once
the workspace shows.

### Native dependencies

The macOS desktop graph uses GPUI Kit 0.10.0 with default features disabled and
only `syntect` enabled, on `gpui-pre`/platform 0.3.12. The published packages
fail the repository policy as released (unmaintained dependencies, duplicate
versions, unreviewed licenses), so Cate builds them from patched sources.
`third_party/gpui-sources/` holds the patched packages, wired through
`[patch.crates-io]` in the root `Cargo.toml`. Its `provenance.json` pins each
registry archive URL and SHA-256, license expression, retained notices and
source digests, plus the replay patches under `patches/` and the generated
Syntect codec assets. `third_party/README.md` describes the update procedure:
replay each patch against the verified archive under `target/`, compare every
retained byte, update provenance and notices, then run the root security and
native tests. No advisory ignore, duplicate-version skip or global license
allowance is used for this graph.

The compiled macOS set excludes Tree-sitter, Onig, lsp-server, `instant`,
`paste`, `ttf-parser`, `rustybuzz` and Bincode. Inactive optional dependencies
in the lockfile are not compilation evidence; compiler-artifact messages
establish what a target actually builds. Other targets and feature selections
are not certified by the macOS result.

#### Rejected dependencies and their replacements

| Rejected | Reason | Replacement in the patched sources |
| --- | --- | --- |
| instant 0.1.13 | [RUSTSEC-2024-0384](https://rustsec.org/advisories/RUSTSEC-2024-0384) unmaintained | [web-time 1.1.0](https://docs.rs/crate/web-time/1.1.0) in Base/Component (native reexports std time; Wasm behavior not certified) |
| paste 1.0.15 | [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436) | Component's private palette macros take explicit function identifiers; public color functions and all palette outputs unchanged |
| ttf-parser 0.25.1 | [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192) | Resvg/Usvg 0.50.0 (Harfrust/Skrifa stack); GPUI glyph-presence lookup uses Skrifa 0.49.0 with the database face index |
| rustybuzz 0.20.1 | [RUSTSEC-2026-0206](https://rustsec.org/advisories/RUSTSEC-2026-0206) | Same Resvg 0.50.0 move |
| bincode 1.3.3 | [RUSTSEC-2025-0141](https://rustsec.org/advisories/RUSTSEC-2025-0141) via Syntect/Two-face dumps | JSON dump/parsing features in Syntect 5.3.0 and a matching Fancy Regex feature in Two-face 0.4.5 |

Constraints that follow from these repairs:

- Syntect uses `regex-fancy`, not Onig.
- Skrifa reports no glyph for U+FFFF where ttf-parser returned `.notdef` as
  present. The repair keeps Skrifa's missing-glyph behavior. Existing SVG text,
  system-font, memory-mapped-font and raster-image features stay enabled.
- Selecting both the JSON and Bincode codecs fails compilation explicitly. JSON
  covers the selected parsing/default-syntax and theme paths only; legacy
  metadata, YAML and HTML feature combinations are unsupported. General
  upstream feature composition still needs design.
- The seven JSON syntax/theme assets are generated by a separately locked,
  non-shipping converter that uses the original Bincode reader on the trusted
  published assets. Reconversion reproduces all seven digests. The assets grow
  from 2.64 MB to 8.40 MB raw (about 3.2 times).
- The published and converted no-newlines catalogs both stall on empty input
  to the Command Help grammar.
- No Cate protocol or persisted workspace format depends on these codecs.

#### Version alignment

The patched sources align the desktop graph on single versions:

| Area | Selected |
| --- | --- |
| Utilities | Itertools 0.14.0, Spin 0.10.1 (Flume), Dirs 6.0.0 (zed-font-kit), TOML 1.2.1 |
| Build | Cbindgen 0.29.4 (changes enum order in the generated `scene.h`; declarations are otherwise identical) |
| Common | Bitflags 2.13.2 (LSP-types/Fluent URI derive former implicit traits; Globwalk 0.9.1 removes the Bitflags 1 path), Hashbrown 0.17 (AccessKit), Miniz Oxide 0.9.1 (PNG/EXR) |
| Random | Rand 0.10.4 with `sys_rng` and Rand Core 0.10.1 in GPUI core, scheduler and the PHF generator (`RngExt`, `StandardUniform`); PHF table layouts change, lookups stay correct |
| Macros | Syn 3.0.10 for all macro/build callers, including Cbindgen |
| Objective-C | objc2 0.6.5, objc2-app-kit/objc2-foundation 0.3.2; AccessKit macOS 0.26.3 is ported to these bindings |

Rules carried by the ports:

- Syn 3 ports keep attributes when rewriting inferred types. Tracing and
  pinned-drop transforms reject unsupported item modifiers instead of dropping
  them. Pinned drop still requires a typed `Pin<&mut Self>` receiver and
  rejects user-declared unsafe implementations and methods.
- Cbindgen sends newly retained type attributes and item modifiers into its
  existing unsupported-declaration paths. These may skip a declaration or emit
  an opaque type rather than fail generation.
- AccessKit macOS uses the current class-definition API with explicit
  main-thread ownership; constructors receive an existing main-thread marker.
  Local downcast and CGColor shims are replaced by the bindings' APIs.
- Rand Core's `try_from_os_rng` exposes its provider's concrete error type,
  which these ports change. No source-compatibility claim is made for other
  consumers.
- Modified packages declare raised Rust floors (Syn 3 needs 1.71, the selected
  entropy provider 1.85). Only the pinned workspace toolchain is tested.
- No ported package introduces an LSP process or changes native adapter APIs.

#### Workspace-wide selections

Shared with the GPUI graph and the rest of the workspace:

- Bytes 1.12.2, signal-hook-registry 1.4.8 (uses the existing `errno`
  package) and serde_json 1.0.154.
- serde_json 1.0.154 changes finite float spellings even when values round
  trip. The document owner keeps the old Ryū encoding for compact batch receipt
  digests so committed edits are still recognized after restart; the runtime's
  receipt code owns Ryū. The new encoder's `zmij` runtime is `no_std` numeric
  conversion with no enabled dependencies; its build script queries the
  compiler version. The pure crate allowlist selects `zmij`.
- Syn 3.0.10 with Clap 4.6.7, Serde 1.0.229, Thiserror 2.0.21 and Tokio macros
  2.7.2. The Tokio runtime stays at 1.54.1.
- Vendored Automerge uses explicit tracing spans for six formerly annotated
  functions, keeping span names, fields and error events. Its tracing dependency
  selects `std` without the attribute macro. Vendored Filedescriptor follows the
  selected Thiserror.
- Alacritty's clipboard codec uses Base64 0.23.1 with `std` and the default SIMD
  feature disabled.

#### License review and retained notices

The base allowance stays MIT, Apache-2.0 and Unicode-3.0. The GPUI graph adds
exact-version exceptions in `deny.toml`. Bumping any listed version restores its
license rejection.

| License | Exact versions |
| --- | --- |
| BSD-2-Clause | arrayref 0.3.9 |
| BSD-3-Clause | accesskit_macos 0.26.3; encoding_rs 0.8.44; exr 1.74.3; lebe 0.5.3; tiny-skia and tiny-skia-path 0.12.0 |
| 0BSD | enum-iterator 2.3.0; enum-iterator-derive 1.5.0 |
| Zlib | foldhash 0.2.0; slotmap 1.1.1 |
| CC0-1.0 | notify 8.2.2 |
| MPL-2.0 | cbindgen 0.29.4 (build dependency only); option-ext 0.2.0 (normal edge) |

- A package's top-level license identifier is not its notice inventory. The
  review retains license/copyright files and per-package source-attribution
  blocks, including Encoding RS's mandatory WHATWG data notice (needed alongside
  its Apache/MIT alternative) and the Android/Google/author notices in
  Skia-derived files.
- BSD notices, conditions, disclaimers and non-endorsement terms are retained.
  Zlib origin and alteration notices stay intact.
- The published AccessKit macOS archive omits the license files its headers
  reference. The retained Apache, MIT and Chromium notices come from its
  embedded upstream revision, whose published Rust files match byte for byte.
  Chromium-derived source carries BSD terms, so the package declares
  `(MIT OR Apache-2.0) AND BSD-3-Clause`.
- MPL-2.0 ([sections 3.1 to 3.4](https://www.mozilla.org/en-US/MPL/2.0/))
  requires preserving notices and making covered source and modifications
  available when the software is distributed. Cbindgen, EXR and
  enum-iterator-derive modifications are recorded as patches. A local review
  bundle does not prove that a release includes or exposes the covered source.

#### Icon provenance

- `assets/icons/lucide/` retains 94 Lucide 1.43.0 SVGs required by GPUI Kit's
  default control bundle. They match both the verified GPUI Kit assets archive
  and the pinned Lucide archive byte for byte. The combined Lucide/Feather
  notice is retained unchanged in `assets/licenses/lucide-1.43.0.txt` (ISC/MIT).
  The ISC Lucide notice shipped in the GPUI Kit assets archive as
  `LICENSE-LUCIDE` has SHA-256
  `b495047bd93a9b06913511076f504daba17d5bbeb3e0650f3bb53a4220329c57`. The
  crate's Apache declaration does not replace embedded asset notices.
- `assets/icons/gpui-kit/` retains 11 further GPUI Kit defaults (105 retained
  inputs of the 106-icon default bundle). Five reuse Lucide geometry with GPUI
  Kit styling, the filled star matches Feather 4.29.2, and five keep GPUI Kit's
  Apache-2.0 terms. `assets/licenses/gpui-kit-custom-icons.txt` preserves the
  original Apache, Lucide/Feather and Feather texts.
- `assets/icons/provenance.json` records archive hashes, canonical shape and
  source hashes, applicable license expressions and pinned notice contents.
  Its schema verifies notice contents as well as asset contents and confines
  both paths to the checkout.
- The GitHub glyph matches Simple Icons 15.0.0, but that project's CC0 does not
  license individual brand icons, and GitHub's
  [logo terms](https://brand.github.com/foundations/logo) carry use conditions.
  It stays pending review rather than being recorded as CC0.

#### Build toolchain

GPUI Kit can build with runtime-compiled Metal shaders. Full Xcode and the macOS
SDK do not certify the offline Metal compiler or a working render surface: an
SDK-qualified lookup can select a launcher that reports the downloadable Metal
Toolchain missing while the default lookup finds it. The native doctor compiles
and links a shader with a workspace-local module cache and verifies the library
signature. The toolchain check and the graphical integration gate report
independently.

#### Graph policy

Graph policy recognizes the repackaged GPUI core/platform names and GPUI Fast
aliases, so renamed packages cannot enter headless, client or browser paths.
Native test-support features stay out of shipping graphs. GPUI's script
shell/QuickJS and Wry webview packages are excluded by the no-extension-runtime
rule and the isolated Servo host.

#### Pending

- Windows and Linux compilation and rendering, including the changed
  Windows-only Resvg dependency and Dirs behavior.
- Visual typography review of SVG text; syntax asset size and startup budgets.
- Upstream acceptance of the patches, feature ergonomics and MSRV review.
- Release packaging of the complete product notice and asset inventory and the
  MPL source offer. The release-completeness command fails until the remaining
  asset groups and application, provider and platform icons are pinned.
- GitHub glyph attribution review.
- Native accessibility (cache, AX events, screen reader) beyond the detached
  probes, and real native window presentation, input and AppDriver gates.

## Canvas and rendering

Represent the canvas as a scene of panel bounds, content, transforms, clipping,
relations and overlays. Keep content resources independent of panel placement.

- Pan and zoom update the camera and visible set without rebuilding text layout.
- Share glyph atlases and rendering resources across panels.
- Batch compatible drawing work and cache unchanged content.
- Draw only visible content and virtualize long lists and text.
- Show titles and inexpensive summaries at distant zoom levels.
- Prepare full detail within a frame budget, without a large restoration hitch.
- Schedule frames for changes and animation; stop when idle.

A hidden view does not destroy its terminal, agent or buffer. Visibility
controls drawing and subscriptions, while resource lifetime follows explicit
policies. All retained resources need byte or count limits.

### Nodes, docks and tools

A node draws its mini dock: each stack has a tab bar and shows one tab,
chosen per client. A stack node is grabbed by its tab bar and a split
node by a strip above its stacks. A tab drag resolves through the shared
drop rules: the tab bar joins a stack, an edge band splits it, and empty
canvas adds a node. A lone tab never splits its own stack, a dragged
node never targets its own dock, and a canvas panel never lands on a
canvas. Each drop or divider release submits one placement or ratio
change, which participates in layout history.

The window dock uses the same stacks and drop rules. The canvas draws
inside the stack showing its tab and sizes its camera from the measured
scene. Maximize is client state for one window stack; canvas nodes do not
maximize, as in Electron.

Canvas tools float over the scene as in legacy Cate: the toolbar at the
bottom, the zoom card and minimap at the bottom right, and the canvas
menu on a right press. Each document window other than the main one opens
its own native window, which publishes its shown panels with the canvas.

### Relations

The native canvas projects shared panel relations between distinct visible
nodes. It resolves panel IDs through each node's mini dock, uses stored sides
or the closest edges, and routes the curve through an optional stored waypoint.
The shell draws neutral paths below the nodes, without arrowheads, and
places one midpoint control from the same projection. Relations are untyped
connections: do not add relation kinds, labels, a label library or a meaning
picker. Dragging a node grip onto another node connects the facing sides.
Clicking the grip, or choosing "Connect to…" in the node menu, lists the
panels on other nodes that are not yet connected. Clicking the midpoint
control offers "Remove connection"; a stored waypoint bends the curve. The
worker binds each request to a trusted live document and submits a compare
operation against the observed relation. Connecting a pair that is already
connected in either direction updates that relation. Confirmed relation
changes participate in conditional layout history.

### Layout history

The canvas and dock toolbars expose workspace layout undo and redo.
Command-Z and Shift-Command-Z reach layout history while the canvas has
focus. Terminal, text and relation input keep their keyboard ownership.
Availability comes from the confirmed client history and the live trusted
workspace epoch. The worker waits for the current inverse and reports an
expired terminal restore by its exact local edit ID.

### Move, resize and arrange

Dragging a node by its title previews the position in the local viewport,
including the node's relation endpoints. Release inside the canvas submits
one conditional rectangle change. A peer's newer coordinates and dimensions
are preserved, and layout history records only the fields that actually
changed. Escape, release outside the canvas, loss of window focus, and a
retired workspace or node cancel the gesture.

Resize uses all four edges and corners with the same local preview and
release flow:

- Minimum sizes come from panel definitions and mini-dock splits. On an
  undersized restored node, a gesture can grow the existing rectangle without
  jumping to the minimum.
- Dragging a top or left edge holds the opposite edge fixed. The origin and
  extent are compared together during the edit, undo and redo.
- The runtime checks the node's current minimum against the gesture before
  applying the guarded geometry.
- Shared-border resize: a cardinal edge captures neighbors with positive
  overlap along that border. The preview uses one displacement clamped by
  every participant's minimum, and grid snapping acts on that displacement.
  Release submits one guarded operation. Undo and redo keep the same affected
  nodes and check the adjacency at each end of the operation.

Snap to Grid is a device setting, off by default, with 20 canvas units
between grid lines. Dragging with snapping enabled previews the snapped
origin. Resize tracks the pointer and snaps the moving edges on release,
subject to the node's minimum dimensions. Holding Option bypasses the grid
for the gesture input. At a size limit the resize grab point follows the
clamped edge, so reversing the gesture responds immediately. The device
store saves each toggle before publishing the toolbar state.

Arrangement:

- Auto Layout Canvas (canvas menu, Shift-Command-L) sizes a grid from the
  current viewport, respects dock minimums and orders nodes by ID. The runtime
  also compares canvas membership.
- Tidy Grid (Command-G) arranges the selected nodes from their current upper
  left and keeps their sizes. Stack in Row and Stack in Column remain layout
  functions of the legacy contract with no menu entry, as in Electron.
- Shift-click a node title to toggle selection.
- Each command records one layout change for undo and redo. The runtime
  compares every participating rectangle and its dock minimum.

### Device settings stores

Device settings stores load each key on its own: an unknown key is ignored
and an invalid value takes its default, and the next save rewrites both.
Unreadable JSON, a non-object or a repeated key fails with the file intact.
The desktop worker rereads the device settings it shows once per second and
publishes an outside edit once, keeping the shown value when a read fails.

## Workspace engine

Use [Tokio](https://docs.rs/tokio/latest/tokio/) for asynchronous I/O. Keep
domain logic in ordinary structs. Introduce owner tasks where resources need
asynchronous coordination, without a general actor framework.

The workspace owner orders structural commands. Terminal resources own their
PTY and screen. Buffer resources own text and save state. The agent coordinator
owns prompt queues and conversation state. Repository monitors own checkout
status and invalidation revisions.

Communicate through bounded queues and explicit replies. Use latest-value
subscriptions for replaceable status and ordered streams for lossless data.
Avoid a global mutable application behind one lock.

Limit expensive work separately from I/O. Git, diff generation, transcript
processing and preview conversion must not block interaction or protocol
handling. Cancellation must reach the actual job or child process. Size thread
pools for several workspace engines running at once.

## Files and trust

### Runtime file reads

`ConfinedDirectory` (foundation, on `cap-std`) opens one caller-authorized
canonical root as a descriptor. Reads stay relative to it, keep native names,
reject parent traversal and special files, and enforce a caller byte limit.
Relative symlinks may resolve inside the root; absolute symlinks fail closed
even when they point inside. Root identity is checked before and after reads,
and changed size or timestamps fail. This is not an atomic snapshot against
concurrent writers. Reads are synchronous on a bounded blocking worker. The
primitive grants nothing and does not expose its handle. Invalid UTF-8 names
error rather than being lossily substituted.

The local runtime opens one file owner for its canonical workspace root at
startup; only that root is readable. `files.read` returns a `BulkHandle` for raw
bytes (never JSON); `files.release` revokes a handle of the same control
session. Document and file methods share one admitted `BulkSession` (two
resources, 24 MiB, expiry, disconnect revocation); new publication never exceeds
it. Download streams require the admitted device and exact ticket. Pending,
recovery-only and incompatible peers cannot start file work. Safe reads do not
execute content or imply trust.

A read carries a positive connection-local read ID, an explicitly encoded path
(UTF-8, Unix bytes or Windows UTF-16, at most 4096 units, no client-side
interpretation; the Unix owner rejects Windows encoding) and a limit up to
8 MiB. One read may be pending per session. The latest capture and its exact
request are kept: an exact retry returns the same bytes and handle even after
disk changes. Changed or retired IDs conflict. Release, expiry or a newer
capture retires the previous one; failed requests consume no ID. When another
resource fills the budget, the client must release before replacing.

The four-worker capture semaphore covers file I/O and hashing, including
canceled RPCs. Work keeps its permit, root descriptor and runtime lease until it
exits. A dropped waiter revokes an unobserved publication. Shutdown freezes
publication, stops transfers and drains workers. No detached service or
unbounded queue.

#### Client file reads

`FileConnection` owns one active read, one result and one cleanup handle, does no
I/O at construction and takes a runtime `FilePath` without client conversion.
A checked attachment generation keeps stale replies out. The controller checks
grant length against the bound and verifies length and SHA-256 before returning
`FileBytes`. Content types have no Debug implementation.

`LocalDocumentSession` multiplexes file, document and optional presence requests
on the control connection through one bounded wire-ID router and writer.
Downloads use the dedicated bulk transport (8 MiB, 30 s total, 5 s idle), and the
session keeps the transfer across canceled `step` calls. Cancellation drops a
known transfer and orders release before the next capture; before a grant it
keeps resolving the read ID until release or a forced disconnect, never
abandoning an unknown capture. Read and release allow three attempts with new
control IDs and fixed payload. A file deadline does not expire the document
projection; exhaustion closes the transport. Rejections and download failures
become typed results followed by release; malformed replies and corrupt content
fail the transport. Reconnect keeps no read intent. Disconnect invalidates
unconsumed captures; a taken capture is immutable historical data, not a shared
editor buffer. `LocalReconnectSession` exposes read, cancel and result. File
reads do not delay readiness.

### Paginated runtime directories

`files.list` and `files.closeListing` give each connection up to
`MAX_FILE_VIEWS` (8) live directory cursors and one extra cursor for advisory
refreshes, each with one cached page. A request names a positive listing ID, a runtime-encoded
relative path (`.` for root) and `after` (null or the previous page number). A
page holds at most 128 entries and 32 KiB of names, with one lookahead entry; the
directory is not capped or pre-scanned. Native order is kept. Types are file,
directory, symlink or other, without following symlinks. Names are native Unix
bytes with no lossy conversion. `FilePath::join_name` joins a name using the
path's declared encoding, not the client OS.

The cursor keeps its directory and iterator and verifies root identity plus the
directory's identity, mtime and ctime around each page. Moves out of scope,
replaced paths or changed entries reject continuation; clients restart and
reconcile (not an atomic snapshot). Symlink entries may be shown even when
their targets cannot be opened.

- Page numbers increase; only the latest exact request and page are retryable.
- A listing keeps observations for the current group, at most
  `MAX_DIRECTORY_PAGES` (80) pages. The next group continues the same cursor
  and retires the previous group's observations as its first page is published.
  Entry actions cite the current group's last page.
- Listings are keyed by ID and live side by side; opening one never retires
  another. A start beyond the bound is refused as resource exhausted. Failed
  starts consume no ID and leave other cursors alone.
- Completion closes iteration but keeps the final page for retries.
- Close retires that cursor and cache and fences queued work for that ID, even
  if no cursor opened yet. The last 18 closed IDs are fenced exactly and older
  ones fall below a floor, so a session holds bounded fence state. Closing one
  ID cannot affect another listing. The boolean reply reports whether close
  matched the cache, not whether the ID is reusable.
- Disconnect retires the session. No expiry task: at most nine cursors per
  session under the 64-session limit. Cursors sit outside the bulk budget.

Listing work uses the capture permits. Iteration and cache publication happen in
the same worker, so cancellation cannot skip a page on retry. Jobs hold runtime
and session leases, closed sessions cannot publish late pages, and page
serialization is bounded against the control frame.

#### Directory client

`DirectoryConnection` is one view's listing: one active cursor and one latest
navigation intent. Views on a connection draw listing IDs from one
`DirectoryListingIds` source, so their IDs never collide. A listing asks page
after page without a watch and hands the caller the whole folder once as a
`ListedDirectory` (entries of every page, the last page number, and whether
the folder ended before `MAX_DIRECTORY_PAGES`); the watch starts after it.
Pages must match the listing ID and next page number, carry bounded unique
names and a valid completion marker. Views get
their runtime path and attachment generation, so names can be joined and opened
through the same runtime. Obsolete responses cannot restore a retired view.
Navigation cancels the previous list RPC, orders close of its listing and starts
only the latest path after acknowledgement. List and close allow three attempts
with exact parameters; close may retry Conflict while a worker runs. Exhausted
deadlines or uncertain cleanup disconnect. Ordinary rejections retire the cursor
without losing the document projection. A changed directory needs a fresh open;
a stale listing is never extended. Disconnect clears pages, cursors and intent;
reconnect revisits nothing. Directory, file, document and presence controllers
share the router and writer, directory deadlines are separate from document
liveness, and the passive controller adds no socket or task.

### Shared trust decisions

The Unix local runtime opens one trust owner per endpoint epoch before serving
clients. Missing state is undecided and untrusted. A strict owner-private
`trust.json` (format 1, at most 4096 bytes) records an explicit trusted or
untrusted choice. Invalid schemas, duplicate fields, oversized or unsafe files
and symlinks fail startup without quarantine, replacement or default grant. The
injected data namespace and endpoint lease isolate writers; a second authority
in one epoch is refused even after shutdown.

`trust.snapshot`, `trust.change` and `trust.poll` are workspace-scoped typed
methods; public, version-only and incompatible peers cannot change decisions.
Snapshots carry the epoch, an observation revision, `trusted`, `decided` and
Ready/Changing/Blocked/Stopped health. Only Ready, decided snapshots can be
trusted. An explicit untrusted choice is written and survives restart. Revisions
are per-epoch, so old compare-and-set requests cannot change a restarted owner.

A change carries the exact expected cursor. The owner verifies disk evidence,
publishes Changing with trusted=false, stops and reaps registered children,
saves through `JsonStore`, then publishes Ready and acknowledges. It never
publishes a pending grant. One exact last request and reply is cached for
retries; conflicting cursors are rejected, never rebased. Storage failures,
external semantic edits and publication conflicts permanently block the owner
and clear trusted. Failed revocation is never reported complete; startup
revalidates whatever record exists. Observation exhaustion blocks without
wrapping.

Snapshots verify disk evidence, including no-op updates. Polling coalesces
in-memory changes with a 25-second idle response and one pending poll per
control service; it is not a filesystem watcher. Security I/O has one
immediately admitted worker, no unbounded queue. Cancellation keeps the worker's
permit and lease. Shutdown stops publication and admission, wakes observers and
drains I/O. Blocked stays visible; stopped handles cannot grant. Safe document
and file reads stay independent of trust. `TrustHandle::current` is
observation, not an execution permit.

### Registered trusted native children

`TrustHandle::start_process` verifies persisted evidence and an explicit Ready
grant on the same native worker and lock as trust changes, and checks the
workspace root's device and inode before spawning. Missing or replaced roots
block the authority and stop registered children. The port takes an absolute
executable, bounded arguments and an explicit environment; it clears inherited
environment, uses the workspace as cwd, null stdio and a Unix process group. It
is an engine composition port with no wire method, not a filesystem sandbox.

- The registry owns each `Child` until `wait` or `try_wait` confirms exit. IDs
  never wrap or reuse; at most 64 entries including exit receipts.
- Dropping a `TrustedProcess` lease or an unobserved start result requests stop.
  A request is not exit evidence. The reaper releases activity only after
  reaping. Cached status survives shutdown without signaling a reaped PID.
- A trust transition publishes Changing, signals groups and joins direct
  children before saving and acknowledging. Cleanup errors block trust. RPC
  revocation uses the same owner.
- Shutdown joins children on the native worker. Emergency drop attempts kill and
  wait synchronously and may block; it is not a crash-cleanup guarantee.
- Group signals are best-effort help for descendants; direct-child kill and wait
  is required. Daemonized descendants are not contained.
- Active children keep an idle runtime alive. Idle shutdown freezes process
  admission on the same owner before closing client admission; if a client wins
  the race, admission resumes.

### Client trust resolution

`TrustConnection` holds one snapshot, one pending choice, at most one
observation and one change RPC, and one retry timer. It never reads native state
or grants execution. Ready snapshots distinguish AwaitingDecision, Untrusted and
Trusted; Changing, Blocked, Stopped and disconnected cannot resolve a workspace
open. Each attachment binds one epoch, and invalid or contradictory
same-revision snapshots are rejected.

- A choice keeps its exact cursor. Conflicts give a typed result and a fresh
  observation, never a rebase or repeated grant.
- A newer observed revocation beats an older acknowledgement: the receipt is
  historical, the snapshot controls display.
- Disconnect clears observation and intent; reconnect queries the actual
  decision and never replays a choice.
- Busy uses exponential backoff (100 ms to 6.4 s, eight failures) on one
  generation-tagged timer owned across canceled `step` calls. Deadline retries
  stop at three.
- The shared writer queues at most 24 effects; the router keeps 16 pending
  routes.

`LocalDocumentSession::enable_trust` serves read-only compositions; sessions
without it never report `workspace_ready`. Workspace open enables it
automatically. `workspace_ready` needs a live document, any enabled presence, an
epoch-matching resolved choice and no pending choice. Refusal and grant both
resolve opening; untrusted views keep only safe behavior. Readiness is not an
execution permit. No UI or default path silently trusts a workspace; fixtures
choose untrusted explicitly.

### Pending

- Files: worktree and grant scopes, range reads, native file tree, dialogs,
  sorting and filtering. (Writes, shared buffers, watches and saves are
  described under [Text editing](#text-editing).)
- Trust: repository, search, skill and executable-preview owners, native prompts
  and UI, API token invalidation, full process-tree containment, engine-crash
  cleanup, terminal and agent resources and process RPCs on the child port.
- Remote transport for file, directory and trust clients.
- Linux, iOS and Windows execution of file, directory and trust adapters is
  unverified.

## State and protocol

Share typed IDs, commands, validation and deterministic state changes between
the engine and client. Keep one authoritative workspace model in the engine;
clients hold projections and bounded optimistic commands.

Use ordered commands for workspace structure and Automerge for collaborative text.
Do not make every setting or panel rectangle a CRDT.

### Document model and validation

- IDs are typed validated strings: 1 to 128 ASCII letters, digits, hyphen,
  underscore or dot, excluding `.` and `..`. Map keys own record IDs.
- The `main` window always exists and may be empty. Other empty windows and
  empty canvas mini docks normalize away. Stack tabs have no persisted active
  selection.
- Splits have two or more children with positive finite weights summing to one.
  Same-axis adjacent splits add siblings and keep the existing split ID. A
  caller-supplied wrapper split ID is used only when a new wrapper is needed.
- Placements and their indexes are derived from dock trees, never stored twice.

| Document bound | Limit |
| --- | --- |
| Panels, windows, canvases, worktrees | 4096 each (plus the main window) |
| Relations | 65536 |
| Dock depth | 64 |
| Operations per batch | 256 |
| Titles and labels | 1024 bytes |
| Panel fields | 128 entries |

Rectangles must be finite with positive sizes and finite far edges. Each panel
has one placement. Each canvas has exactly one canvas-panel owner, and a canvas
panel cannot be placed on a canvas. Relation and worktree references must resolve
at commit. Repository-native path and panel-field validation stay with their
owners, not the client's OS.

Atomic batches validate the original document, prepare a candidate, validate its
final structure and call an injected guard once before replacing state. Canvas
removal includes its contained panels and prunes related edges. Guards receive
before/after documents, the complete removal set and explicit discard intent. A
batch cannot remove and recreate an existing panel ID to bypass session guards.
Model code starts and stops no resources.

Pin JSON's `float_roundtrip` feature at workspace scope. Geometry and batch
identity must survive finite-float round trips exactly; the default parser's
occasional one-bit drift is not a valid document change.

#### Panel registry

The pure `PanelRegistry` holds immutable definitions and rejects duplicate kinds,
multiple placeholders, invalid sizing and unregistered kinds. Surface and Canvas
declare labels, default titles, logical default/minimum/drop sizes,
placement/creation flags and field validators once. Like legacy, both have no
custom fields and no session state; Canvas nodes and docks are document data. No
default definition makes Terminal, Editor, Browser or Review appear implemented.

`PanelDocumentGuard` pairs each definition with an injected read-only resource
guard plus a document-wide owner guard. It validates original and proposed
documents before calling owners; a shared owner instance runs once per change.
The executable's stateless owners have no native resources; its global guard
rejects worktree record changes.

#### Replace, split and close operations

`Operation::ReplacePanel` keeps the ID, placement, dock/node geometry and edges
and replaces the record. Only an ID present before the batch can be replaced.
Replacing an empty Canvas removes its canvas record; a new Canvas gets a new empty
record (normal ID and no-nesting rules). Nonempty canvas replacement fails
atomically. The guard receives disjoint final `removed` and `replaced` sets whose
union names retired resources. Discard can name either, not an unrelated panel.
Replace-then-remove appears only in `removed`.

`SetSplitRatios` changes weights only. Split IDs resolve across window docks and
canvas mini docks. Weights must match the child count and be positive and finite;
normalization scales by the largest weight first so large inputs cannot overflow.
Unrepresentable results, wrong counts and missing IDs reject the batch before
guards.

Split placement can target a stack or a whole split through the `stack` field. A
matching-axis target group gains a child at its edge and keeps its ID; a
matching-axis parent can add a sibling beside a differently oriented child. Either
way all siblings get equal shares, as in legacy, and the requested ratio applies
only to a new wrapper. Otherwise placement wraps the target with the caller's new
split ID. Targeting an inner same-axis group keeps its identity. Removal
renormalizes without subtracting nearly equal values to zero.

`CloseWindow` removes a detached window's panels, owned canvases and their
contents, and related edges. The main window cannot be closed; absent windows
fail. The single guard sees every retired panel and discard intent before commit.
These operations edit shared layout, not device window bounds, canvas viewport or
terminal dimensions.

### Resource guards and session ownership

Runtime document guards have a prepare/commit boundary after all model, receipt
and persisted-size checks. Default preparation runs the read-only check once.
Stateful owners return an owned reservation of bounded session state: dropping it
aborts; its infallible commit runs after acceptance and before the event and ACK
are published. A composite owner prepares each distinct owner once and drops
earlier reservations if one rejects. No rejected batch starts or disposes
resources. Commit only updates owner metadata and signals retirement; native
children stay in the process registry until its worker joins them. A close ACK is
structural acceptance, not a claim that native cleanup finished.

Terminal composition registers a field-free terminal definition, at most 64
runtime panel sessions and at most eight managed PTYs.

- Restore creates idle metadata only. Unsupported fields stay blocked and
  readable. An oversized restored session set reports unavailable rather than
  truncating; strict reductions can proceed in stages until it fits.
- Native starts bind epoch, panel and generation and adopt their process lease on
  the native worker, so canceled observers do not dispose an accepted resource.
  Preparation fences new starts across the accepted transaction.
- A live process running a program (or not a shell) needs explicit discard for
  removal or replacement. An answered close discards the session generation and
  program name `document.prepareClose` reported, not its process group: a shell
  loop starts a new group every moment and could otherwise never be closed. A shell at its prompt, an idle session and one still
  starting close without it, as in legacy. Finished sessions close after reaping
  and output completion.
- Move, hide and rename keep the session. Removal and replacement fence late
  adoption and request retirement without blocking document dispatch.
- A separate cleanup flag keeps dropped exit-lease work even if its watch
  notification was consumed; the worker clears it before scanning.
- A root-owned lifetime token stops and fences session ports on emergency runtime
  drop and releases their endpoint reference even if observation handles survive.
- Screen visibility follows panel-session lifetime, not native cleanup:
  retirement hides the screen from discovery and captures, invalidates cached
  frame replies and wakes subscribers.

Normal engine boot composes this owner and advertises its registered panel
definitions.

### Runtime document owner

The Unix document owner consumes the unique runtime endpoint before restoring
`document.json` and inherits its typed epoch. It exposes a bounded 32-command
queue and ordered apply, snapshot, subscription, flush and shutdown ports.

Clients identify mutations by a stable client ID and increasing counter,
independent of RPC request IDs. A mutation names the current epoch/base revision
and the next counter. Invalid or guarded batches consume no counter. Identical
retries return the original revision, even after restart; changed content
conflicts. A persisted high-water mark stops an old retry whose receipt expired.

| Owner bound | Limit |
| --- | --- |
| Active client counters | 128 |
| Receipts | 256 |
| Subscription events | 64 |
| Subscribers | 128 |
| Batch serialization | 1 MiB |
| Pretty-printed persisted state | 16 MiB, checked before acceptance |
| Coalescing window | 50 ms from the first unflushed mutation, never extended |

Snapshot and receiver attachment are ordered with writes; receiver lag requires a
new snapshot. Accepted revisions publish immediately; durability advances only
after native file and directory sync. Flush, shutdown and last-handle disconnect
drain accepted state.

#### Persistence and external edits

Load and save run in blocking workers that hold the endpoint lease even if the
awaiting actor aborts; fsync is not claimed to be cancellable. Before launching
owners, Unix boot removes orphaned store staging files in its private runtime
directory and nothing else.

Corruption recovery keeps a local quarantine artifact and a retained warning
code. The warning survives restarts while a private quarantine file for this
document exists, even after newer saves; a restart after the last one is gone
clears it. At most eight artifacts are kept, and those older than 30 days at
startup (by inode change time) are removed.

While running, the owner is the single writer. Once a second it compares inode
metadata and rereads only on change; a save that finds a change does the same. A
file written or replaced by someone else (including with another mode) is
quarantined, never adopted; the owner republishes with no-replace publication and
keeps the warning. A removed file is republished without a warning. An entry that
cannot be moved aside, such as a directory, blocks persistence. Persistence errors
keep the in-memory state and old durable watermark, publish blocked health and
reject new mutations until reconciliation or restart.

Hand edits belong to a stopped runtime, as in legacy: the next start loads a valid
file and quarantines an invalid one. Load drops unknown fields and malformed
optional metadata (terminal incarnations, which retires their resume authority,
and last-seen times) instead of quarantining the document. Format, sequence,
document, counters and receipts stay strict.

#### Idle client counter retirement

As legacy forgot clients unseen for a week, each stored counter carries the Unix
time of the client's last accepted mutation (a record without one takes its load
time). Only startup retires: a client unseen for seven days with no retained
receipt loses its counter, except reserved runtime authors, and the counter moves
into a persisted `retiredCounters` total. Invariant: client counters plus
`retiredCounters` equal the sequence. The 128-client cap counts active clients; a
new client past it gets `LimitExceeded` until a restart retires idle ones.
Exactly-once execution does not rely on the forgotten counter: an old retry names
an old epoch and base sequence and fails as stale.

Clients see retirement only in a new epoch's snapshot. Each counter still listed
is checked against its floor (cached counter minus the non-durable tail). Floors
of unlisted counters must fit, in total, in the growth of `retiredCounters`, or
the client reports missing durable history. Its own missing counter counts as
retired only when that sum grew; otherwise it is a rollback of non-durable edits,
which replay under their original keys. If its own counter was retired, keyed
edits within its floor count as included; one beyond the floor has an unknowable
outcome, so the projection stops with `IdentityRetired` and keeps the checkpoint
for explicit recovery. Otherwise new edits restart at counter 1.

#### Offline backup and restore

On Unix, `cate-engine backup-document <workspace> --data-root <data-root> --to
<absolute-backup>` exports the validated document while the workspace is offline.
It writes a private, versioned backup outside project and runtime data to a fresh
filename in an existing private directory, binds it to the workspace's runtime ID
and reports the durable sequence.

`cate-engine restore-document <workspace> --data-root <data-root> --from
<absolute-backup>` restores a missing document while offline and a private
quarantine file remains. It accepts a bound backup (runtime ID checked) or a
private plain `document.json` copy chosen by the operator, and validates
ownership, permissions, size, schema and invariants. It verifies the registration
and holds the registry and activity locks through no-replace publication and
directory sync. Both commands leave a present socket untouched and proceed only
when it matches the registration. Restore reports the durable sequence as JSON and
keeps the backup and quarantine files. It does not start the runtime, and clients
still need proof of their durable history.

### Terminal incarnations and resume security model

The document owner records a random incarnation for each new terminal in the same
durable commit as the panel and receipt. Title and placement changes keep it.
Replacement, removal, recreation and changes to the worktree ID or Ready path
retire it. It is exposed only once its creating operation is durable. Documents
without incarnations still load. Backup recovery drops historical incarnations,
so a restored panel cannot inherit earlier resource authorization. The ID is
workspace-private and never appears in client snapshots or events.

An exited Codex terminal can publish a bounded private resume stamp after its
authenticated hook established the transcript identity. The stamp binds the
verified native workspace directory and trust grant, the durable incarnation, the
confined transcript directory and file and the exact session header. Worktree
stamps also bind the shared worktree ID, the verified native Git registration
observation and the checkout directory's creation time.

The next runtime can show a fresh exited screen (empty, original size and
palette) for the configured Codex profile once those bindings revalidate. Resume
stays explicit, using the new epoch's screen cursor: it rechecks trust and
transcript identity, retires the stamp before launch and uses the same receipt as
an in-epoch resume. Worktree values are checked against the repository owner's
live checkout; a replaced checkout at the same path and commit does not revive the
stamp. Stamps are recorded on process exit after draining the PTY, so an
interrupted or force-stopped process may have none.

### Document RPC

The per-connection service declares workspace-scoped `document.snapshot`,
`apply`, `flush`, `subscribe`, `poll`, `unsubscribe`, `resume`, `prepareUpload`,
`applyUpload` and `releaseBulk`, plus public version recovery. Results are a typed
`DocumentRpcResult` value or a rejection with domain details. Malformed
parameters, scope denial, deadlines and framing/size failures use the outer RPC
error. A cancelled or timed-out mutation may already be accepted: retry its
original operation key, never a new one.

#### Subscription and poll

Each connection has one feed. Subscribe takes a positive, caller-allocated,
increasing ID and atomically attaches snapshot and receiver. Retrying the ID
returns the cached initial snapshot until the first event; retired IDs cannot
recreate a feed; a higher ID replaces the old feed. Unsubscribe is idempotent and
interrupts a pending poll. Disposal releases the receiver.

Poll carries the subscription ID and `after`, a connection-local delivery cursor
independent of revision. Starting at zero, the client acks the last cursor to get
the next event. The last delivery stays cached, so retrying the previous cursor
returns it even if a cancelled RPC consumed the event; cache and cursor publish
without an await after receipt. Concurrent polls conflict. An idle poll returns
after 25 seconds (RPC deadline 30). Lag, stopped ownership or an oversized event
yield a cached terminal resync item that requires a fresh subscription.

Control responses are preflighted against the 1 MiB frame limit with room for the
largest request ID; both caches respect it, and the initial cache is dropped on
the first event. The control-only constructor fails oversized snapshots before
replacing the feed; the resource-enabled service sends bulk handles.

#### Resume

`document.resume` takes a positive subscription ID and cached epoch/revision. The
owner atomically attaches the live feed and supplies either every later retained
Applied change or a full snapshot. History is runtime-local, at most 64 changes
and 8 MiB; it survives client disconnect, not restart. Wrong epochs, future
revisions and evicted history fall back to a snapshot. A caught-up client still
gets current durability, warnings and health. Live events start after the
returned head. Resume shares IDs, retry cache, bulk quotas and release with
subscribe; reusing an ID with different metadata conflicts.

On attachment the controller resumes from its confirmed epoch/revision when it
has cached state (including a restored checkpoint). Resynchronization after
invalid stream state requests a full snapshot and keeps cleanup queued for any
rejected subscription. A resume rebuilds a candidate from strictly contiguous
Applied events and validates it as an ordinary snapshot before going live, so bad
replay never partially replaces the projection. Fresh attachments never reuse old
cursors or tickets.

#### Mutation uploads

A mutation whose full request envelope (with the largest RPC ID) exceeds the
control limit is uploaded. `prepareUpload` carries a positive caller-allocated
increasing upload ID, length and SHA-256; the service keeps one grant. Exact
retries return the same handle; changed metadata conflicts; retired or released
IDs cannot recreate resources. Only success advances the ID and replaces the old
grant. Incoming JSON is limited to 2 MiB; the 1 MiB batch limit and all guards
still apply. Resource-disabled services reject these methods.

`applyUpload` takes the current grant after verified transfer, decodes strict
`DocumentMutation` JSON and submits through the ordinary owner with key replay and
conflict checks. The upload stays retryable until release, replacement, expiry or
control close. Decode, submit and ack share the four-worker capture budget;
cancellation never frees a permit or byte charge before the work exits, and
shutdown drains workers. The interaction executor never decodes uploads. Transfer
success alone applies nothing.

The pure controller keeps one immutable serialized mutation per upload. Retries
reuse the ID and data; echoed length and hash are checked before a
generation-tagged upload effect; only completion of the current effect enables
apply. A failed transfer never guesses an outcome or allocates a new key. Upload
IDs, tickets and bytes are not checkpointed; the batch and key are.

The local session owns one upload future beside its download future. Cancelled
steps keep stream progress; disconnect or retirement drops it. It checkpoints new
keys before prepare, transfers on a separately admitted stream, then applies. Two
known resources can await ordered idempotent release; unexpected cleanup overflow
blocks document work instead of growing a queue.

#### Bulk snapshots and events

`DocumentService::with_bulk` captures each subscription snapshot as JSON
`DocumentSubscribed` on a bounded worker, reserving the permit before atomically
taking the immutable snapshot and its receiver; no clone or encoding runs on the
RPC executor. The cached initial reply owns the ticket; replacement, unsubscribe,
first event, expiry or control close revokes it. Retries reuse the live handle;
released or expired handles need a higher subscription ID. `releaseBulk` is
idempotent and keeps the receiver attached.

A poll reply over the control limit becomes `DocumentFeedItem::Bulk`, a handle for
JSON `DocumentPollReply` with the same subscription, cursor and Event. Small
events, idle and resync stay inline. The consumed event is retained before
awaiting capture, so cancellation or failure leaves it retryable. One pending
event and one cached reply are kept per feed. An unreleased handle replays
unchanged; released or expired ones require resubscription.

The pure client emits a generation-tagged `DocumentBulkFetch` (snapshot or poll,
with previous and proposed cursor) and pauses polls and mutations until length,
SHA-256, strict JSON, subscription/cursor/Event shape and projection validation
pass. The core rechecks bytes so adapters cannot bypass integrity. Events apply
before the cursor advances. Installation queues release before further sends.
Obsolete callbacks are ignored, failed fetches keep edits and resubscribe, and
malformed payloads block. Unary snapshot responses stay control-only.

### Client projection and recovery

The UI-free projection keeps confirmed state separate from its optimistic view.
Local edits get local IDs; counters are allocated at send time, one mutation in
flight per client identity. Ordered changes advance confirmed state and reapply
queued edits. Rejected or rebase-invalid edits stay visible as issues. Gapped
stream state requires a snapshot; stale epochs never mutate the projection;
duplicate events never execute twice.

The journal holds at most 256 edits and 8 MiB of batches (1 MiB each). An edit
stays until included in confirmed state and proven durable. Ack-before-event and
snapshot-before-receipt orders work: snapshot membership gives a conservative
revision bound refined by the receipt. A new-epoch snapshot that lost non-durable
edits queues their original keys and batches for replay. Recovery conflicts and
missing durable history block replay: the desktop reports a storage conflict with
both durable watermarks and the quarantine indication, keeps checkpoint and
queue, and an explicit retry resumes once the runtime can prove the history.
Uncertain edits stay until reconciled. Resource commands never enter the journal.

#### Recovery checkpoint

The projection exports a version-1 JSON checkpoint bound to the exact client
identity and a caller-supplied workspace scope: confirmed snapshot, pending
batches, keys, acceptance/rejection provenance, local ID allocator and durability
hints, without optimistic or transport state. Restore validates model, IDs,
counters, edit state and journal bounds; the file is capped at 32 MiB. Unknown
versions or fields, identity or scope mismatch and truncated input fail without
inventing an empty journal. Restored state is recovery data: sending or editing
needs a fresh snapshot or validated catch-up first. New controllers start
disconnected without RPC IDs, cursors or tickets. Fresh snapshots must preserve
the observed durability frontier across epochs; counter floors subtract the whole
non-durable tail. Rejected snapshots leave the projection intact.

`LocalDocumentSession::open_recoverable` (Unix) takes an injected scope and
private directory; a persistent kernel lock admits one writer. Strict loads refuse
malformed, unsupported or wrong-identity evidence without quarantine. Checkpoints
are compact JSON with a trailing newline, written through the shared atomic JSON
store. JSON's workspace-pinned `raw_value` feature avoids escaping or
pretty-printing the embedded checkpoint.

The session persists post-key-allocation state before enqueueing a mutation. One
blocking save survives cancelled waiters; edits arriving meanwhile stay dirty and
need another publication before sends resume. Storage failure stops the writer
and disconnects; no frame bypasses a failed publication. RPC timers keep running
during a save; request deadlines start at enqueue after the storage barrier.
Offline edits and shutdown use explicit `persist`; submit success is only
optimistic and disconnect keeps pending storage work. Composition disconnects and
awaits persistence before releasing the owner; a dropped owner's native write
keeps the kernel lease to completion. In-memory constructors report that storage
is not configured.

#### Multiple windows per workspace

Several main windows may show one workspace, as in legacy. Each window is its own
runtime client; there is no process-wide shared client. Concurrent clients on one
device need distinct identities and recovery writers, so recovery opens in a
window slot under the workspace's recovery directory: slot 0 is the directory with
the device ID; slot n is `window-n` with client `<device ID>.window-n`. A slot's
lease and checkpoint stay bound to its identity. A free slot holding unconfirmed
edits is taken before the lowest free slot, so a crashed window's edits replay
under their own identity. At most 8 slots; when all are held, open reports that
the workspace is open in too many Cate windows. Shared device resources, such as
a workspace's browser host, live until the last window releases them.

### Conditional undo and redo

The client keeps an in-memory conditional history built from ordered
confirmations; inverses go through the ordinary journal. A peer's later change to
the same record leaves an inverse without effect.

| Change | Inverse |
| --- | --- |
| Canvas geometry | Restores recorded geometry; a peer's different value is kept, even on retry. |
| Panel moves (single or batch, collapsed splits, detached windows, canvas nodes) | Compares and restores all affected roots atomically; keeps geometry when a node survives; skipped after a newer dock edit on either root; omitted if it cannot preserve unselected panels' layout. Up to 64 KiB each. |
| Split resize | Only while child order and weights match. Combined with placement/geometry inverses in one entry; the ratio inverse runs first on a shared, compatible split. |
| Title, relation add/remove | Compares the confirmed title or full relation; missing endpoints skip; redo records only what applied. |
| Create stateless Surface/Canvas | Conditional close; redo reopens. Resource-owning panels get no inverse, since undo never stops resource execution. |
| Replace a non-Terminal/Editor record | `ComparePanelRecord` conditional replacement; the model refuses one naming a session panel. |
| Worktree color or label | `CompareWorktree` metadata restore. Path, status, pull request, add and remove belong to the worktree lifecycle: no inverse. |
| Close stateless Surface/Canvas (incl. session-free detached windows) | Keeps records, dock roots, child canvases and relations in history; preserves newer dock or relation records. |
| Close finished terminal, or detached window of stateless panels and finished terminals | Recoverable close bound to runtime epoch and close sequence (below). |

Recoverable terminal close keeps up to four joined terminal leases in memory,
across groups. A window's leases share one receipt and are admitted, restored and
evicted together; a running terminal or unavailable member blocks close or
reopen. Reopen restores panel and screen under a fresh session generation; the
screen identifier keeps naming the retained screen and old views stay retired.
Ordinary closes release leases. Restart, trust changes and eviction can invalidate
retained output. Restored command sessions keep one explicit shell continuation
and start with fresh receipt counters. Screen transfer retires the source view so
cached frames cannot replay. An expired close receipt is a typed rejection: its
history entry is removed, document and counter are untouched, older history stays
usable.

History clears when a newer snapshot bypasses the ordered evidence. The Unix
reconnect owner exposes the same history submission. On snapshot fallback, layout
inverses survive if epoch and local counter are unchanged; a new epoch or unseen
local operations clear history.

### Document connection controller

The pure controller owns one projection per client identity, request bookkeeping
and the feed cursor; it has no sockets, clock, UI, storage or engine link.
Adapters supply transports, route generation-tagged messages, deliver replies,
report loss and own framing, cancellation-safe writes, timers, backoff, keys,
admission and device persistence. Each attachment starts with a new subscription
and a validated snapshot or catch-up; nothing is live before that, and old
generations cannot touch the new attachment. Edits stay available offline after
the first snapshot, and the journal survives every transport replacement.

- In flight: one subscription request or poll, plus one mutation, with bounded
  close effects for retired work. Deadline retries keep the subscription ID,
  resume metadata or poll cursor.
- Events advance the cursor only after validation. Malformed payloads block; lag
  or gaps resubscribe. Oversized events use the bulk path if composed, otherwise
  block until explicit recovery.
- Retired response IDs need no tombstones. Zero or future IDs and unexpected
  frame directions are invalid.
- Timed-out mutations stay uncertain and need a fresh snapshot before their
  original key replays. Counter-only membership never clears a definitive
  rejection (the counter may name another batch); exact ordered content or an ack
  may. A lost ack can be proven by snapshot; it never creates another operation.
- Definitive rejections stay visible and allow safe withdrawal. Persistence,
  limit, stop, authorization and protocol failures stop automatic sends until an
  explicit resynchronize.
- Requests are preflighted against the control limit; oversized edits stay in the
  journal.

`LocalDocumentSession` (Unix) is the transport port: control framing, declared RPC
timers, a five-second write deadline and one verified bulk download with a
thirty-second total deadline. Dropping a `step` keeps partial I/O; resync drops an
abandoned bulk stream; disconnect disposes I/O but keeps the journal. Oversized
binary control headers fail before buffering.

### Reconnect

The UI-free `ReconnectController` owns the retries with injected monotonic time
and bounded jitter. It never gives up by itself. Attempt IDs never repeat; retired callbacks cannot change
state or its clock. A handshake enters synchronization; only a validated snapshot
is ready. Short-lived successes do not erase flapping history.

| Retry limit | Bound |
| --- | --- |
| Consecutive failures | Unlimited while the workspace is open |
| Exponential base delay | 250 ms, capped at 30 seconds |
| Jitter | Up to 20 percent around the base, capped at 30 seconds |
| Verified live interval to reset failures | 30 seconds |
| Successful wake-hint acceleration interval | At least 5 seconds |
| Answer to a liveness check | 5 seconds |

Faults of identity, trust, version or storage block, and only a user retry dials
again. A wake or network hint dials a waiting connection at once and starts the
backoff over. A live connection is asked for any answer instead, since a socket
can be dead without an error; silence fails it. Stopped and blocked states
ignore hints.

`ConnectionHints` reaches every open connection of the device, shown or kept. It
looks at the device every two seconds: the wall clock ran ahead of the app
(sleep), or the address the system would send from changed (network). Reading
that address sends nothing.

Deliberate stop: a Stop ack exposes its epoch on the driver. A post-disconnect
dial that finds the workspace absent can learn the stopped epoch from durable
evidence; generic EOF reconnects normally. Cold local and machine opens consult a
durable stop record before starting a runtime (machines report it through the
authenticated bootstrap for the canonical folder). Explicit Start passes the
epoch to the verified engine, which clears the record after restoring state. A
terminal `runtimeStopped` frame with a matching epoch moves a live client to
Stopped.

`LocalReconnectSession` (Unix) keeps one dial future across cancelled steps, drops
it on stop or retry and keeps the document owner usable during backoff. It never
starts an engine. `LocalSelectedWorkspace`, the shown local workspace, does: once
the runtime is gone for a second, the next dial connects or starts the installed
engine, unless the runtime was stopped on purpose or a failed update first needs
an answer. Until an engine is found, the retries go on. OS entropy supplies jitter; without it retries block. Liveness
expiry closes the transport and requests a snapshot on retry. Permission, version,
protocol, resource-limit and storage failures block automatic sends. A typed
stopped document owner is transient, not a deliberate stop. Retry never silently
repairs storage or authorization. Readiness alone clears the last transport
error.

### Wire framing

Use [Serde](https://docs.rs/serde/latest/serde/) for typed control messages and
[Bytes](https://docs.rs/bytes/latest/bytes/) for binary payloads. Start with
readable control messages and separate binary streams. Preserve operation
identity, acknowledgements, cancellation, reconnect snapshots and runtime epochs.

Frames are a one-byte kind (`1` control JSON, `2` binary) and a four-byte
big-endian length. Control payloads are at most 1 MiB, binary 8 MiB. Decoders
check the header before buffering and yield one frame at a time. Unknown kinds,
invalid envelopes, oversized frames and truncated EOF close the connection; there
is no resynchronization. The pure protocol crate declares hello, request,
response and cancellation envelopes; admission, negotiation, dispatch and stream
lifecycle belong to transport and runtime. Framing provides no authentication.

Tokio adapters keep read buffers and pending write offsets on the connection
across cancelled futures. A writer takes one frame and rejects another until
flush; a resumed flush continues without retransmission. I/O errors fail that
direction permanently. Callers own deadlines, shutdown and admission; adapters
spawn no tasks.

Protocol JSON decoding first walks the bounded bytes to reject duplicate object
keys at every depth (compared after escape decoding, names only, serde_json's
nesting limit), then decodes the original bytes into the declared type without an
intermediate tree. Duplicates are terminal `InvalidControl` before admission.
Verified downloads, uploaded mutations and the engine metadata probe use the same
rule; a valid hash does not excuse ambiguous JSON.

### Bulk resource transfer

Finite binary resources move on a dedicated, already-admitted stream. The
descriptor holds a positive owner resource ID, exact length and SHA-256; the
receiver takes the expected descriptor from its resource owner, never from the
offer. Both sides enforce an injected maximum length and progress timeout. Handles
and cancellation come from the owner; transfer code opens no paths and grants no
admission. Ordinary RPC sessions reject bulk frames.

The exchange is offer, ready/window, chunks with cumulative byte acks, finish and
verified completion. Chunks have a 16-byte resource-ID/offset prefix and at most
64 KiB; the window is at most 256 KiB and no read exceeds credit. The receiver
acks after writing and flushing staging; the sender reads acks concurrently so
small buffers cannot deadlock. Hash, identity, offsets, length and completion are
checked; EOF, malformed controls, replayed credit, overrun, mismatch or stall fail.
Empty resources still complete. Resource readers lower limits to 1 KiB control and
64 KiB plus prefix binary at a frame boundary; `BulkChannel::from_parts` keeps
bytes prefetched during negotiation.

Cancellation is terminal; partial staging is discarded. Flush is not durable
publication. `receive_bulk_and_commit` / `receive_and_commit` let the owner
publish verified staging before Complete is sent; the callback returns only
success or failure, never a guard that could revoke acknowledged bytes. Once
committed, cancellation or ack failure does not undo it, so callers retry with the
original operation key. Deadlines, concurrency limits and continuous streams
belong to resource owners; there is no detached transfer task or global queue.

#### Memory resource owner

The Unix memory-backed owner claims one registry per endpoint; local admission
proofs are bound to that endpoint instance. Each admitted control service owns
one bulk session for its connection lifetime (raw sockets get none); publishers
hold weak references. Dropping the owner closes the session, revokes tickets and
stops transfers; late captures cannot commit.

| Memory-resource limit | Bound |
| --- | --- |
| Immutable payload | 20 MiB |
| Retained payload bytes per session / runtime | 24 MiB / 64 MiB |
| Resources per session / runtime | 2 / 128 |
| Live control-session owners | 64 |
| Ticket and transfer lifetime | 60 seconds |
| Ticket collision attempts | 4 |
| Concurrent JSON captures per runtime | 4 |

- Publication reserves capacity, then creates a 128-bit OS-random ticket and a
  monotonic descriptor ID (no clock or PID fallback), off registry locks and the
  interaction executor. Failure restores charges. Ticket bytes are redacted in
  debug output and never logged.
- Claims need the admitted device, exact descriptor and live session and ticket;
  one read lease per ticket. Bytes stay charged, holding endpoint exclusion, until
  the last read lease ends. Expired tokens never reuse descriptor IDs. Release,
  close, expiry and cancellation interrupt streams. Claims and publication sweep
  expired tickets; composition drives expiry when idle.
- Uploads reserve the same budget before staging. An upload ticket fixes length
  and hash and binds control owner, device and runtime; directions are distinct.
  Verified bytes install under the registry lock before Complete, only while the
  ticket and session live. Completed uploads are immutable and reachable only via
  their owning publisher, even for the same device. Byte guards keep the charge.
  Failed transfers may retry while the ticket lives. Wrong direction, descriptor
  or device fails before staging.
- JSON capture takes one of four permits before the snapshot and runs in a
  blocking worker whose permit and lease outlive cancellation, with a 20 MiB
  output cap enforced while encoding. The publication owns its ticket; dropping
  it revokes the ticket without freeing active reads.
- Shutdown freezes new work, revokes tickets and acquires every capture permit
  before returning; composition stops stream peers first.

#### Resource streams and supervisor

The dialer's hello may carry an optional `bulk` handle beside its declared client;
the outer envelope stays readable by older version-only parsers and acceptors
never select this role. Incompatible, undeclared or disabled resource requests
fail before device registration. Version exchange proves neither admission nor a
claim.

The opt-in resource supervisor checks that device and resource owners share its
endpoint and allows 128 negotiating or active streams (control owners still 64);
RPC-only modes keep 64 and refuse resource routing. Each resource stream passes
OS-user verification, durable device admission and the owner's
device/descriptor/lifetime/exclusive-read checks before any bytes. Resource
streams never reach the RPC factory or dispatch methods. Admitted control
factories get their client and bulk-session owner; recovery peers get neither.
Close, release, expiry and stop cancel transfers. Expiry runs once per second;
stop joins peers and drains device admission. Wrong-runtime wiring fails before
accepting.

### Version negotiation and compatibility

Negotiation is a dialer-first hello exchange, so bounded buffers cannot deadlock.
Buffered post-hello bytes pass to the next consumer. The exchange is capped at
five seconds. Product-version strings are at most 128 UTF-8 bytes.

Compatibility rule: each hello carries a native integer compatibility version
owned by `cate-protocol`. Equal integers yield compatible metadata; different
integers yield recovery-only metadata. A foreign protocol or non-hello first frame
fails. Hello additions stay optional so older version-only readers still parse
the outer envelope, and declaration-free hellos keep their shape. Incompatible
clients may use only version and update recovery operations.

The optional client declaration holds an opaque public key (1 to 4096 bytes), a
nonempty display name (at most 128 UTF-8 bytes, no controls) and at most 64
feature names of at most 64 bytes. Recognized features follow the closed
architecture set; unknown names are ignored. Key format and possession proof
belong to key/TLS ports. Acceptors never declare a client. Negotiation neither
authenticates nor admits; admission and dispatch enforce scope.

### RPC sessions and typed methods

An RPC session takes a negotiated connection and a trusted admission result from
composition; peer JSON never selects admission. Pending peers get public recovery
methods; API callers and admitted clients get their declared scopes on compatible
connections. On a mismatched connection an owner-verified Unix runtime can grant a
declared client with a higher wire version the local repair scope (version and
repair methods, no workspace operations). The version method takes null and
returns `VersionInfo`.

Method declarations bind wire name, parameter type, output type, scope and
timeout in one protocol-owned list. A private macro generates marker types, a
typed dispatch enum and decoder, name constants and catalogs; `RpcMethod` supplies
JSON codecs. Callers cannot pair a method with another's parameter type; dispatch
decodes only the selected method's type, after admission. Snapshot and resume
capture use generic record shapes with private Serialize adapters.

- Request IDs strictly increase (rejected requests included); invalid IDs or
  directions close the connection. They are not mutation identities.
- Per connection: 16 handler tasks, four queued responses, one writing.
  Serialization stops at 1 MiB (oversize becomes resource-exhausted). Queueing and
  writing each have five-second deadlines.
- Deadlines and cancellation drop handler futures; EOF or failure aborts owned
  tasks; a cancel/complete race yields one response. Handlers propagate disposal
  to native jobs through resource-owner ports.

### Local runtime composition

The Unix local supervisor is an explicit port on an acquired endpoint; the root
supplies its acceptor, service and shutdown future. RPC-only modes cap peer tasks
at 64 (negotiating included) and close excess connections without a task.
Negotiation has five seconds from accept. Per-connection failures stay isolated; a
fatal listener error stops supervision. Diagnostic counts saturate.

The recovery supervisor leaves peers pending. Its local-device variant admits
compatible declared clients after OS-user verification and durable registration.
Shutdown interrupts negotiation, reads and backpressure, then aborts and joins
handlers and writers before peers. Every task holds the endpoint until disposed.
The domain owner orders flush and resource shutdown before releasing its lease.

`EngineConfig::start_local` composes endpoint acquisition, document restoration,
strict device records and the memory resource owner, with an injected document
guard (no permissive default). Security startup failure drains the document owner
before releasing the endpoint. `LocalRuntime::serve` stops on unexpected owner
failure. Ordered stop joins peers and device workers, drains captures, flushes and
joins the document owner, then releases the endpoint.

#### `cate-engine serve`

On Unix, `cate-engine serve ROOT --data-root ABSOLUTE_PATH` runs in the
foreground; runtime data must be outside the project. SIGINT/SIGTERM request
ordered stop. One stdout JSON line announces readiness once restoration and
admission are ready: version, epoch, runtime ID, socket, `local_only: true` and a
`document_mutations` record with registered panel kinds and
`requires_supported_document: true`. Output failure drains the runtime. Direct
invocation opens no network listener and writes no full `runtime.json`. The
bridge launcher's child-only option starts a new OS session first, stdio null.

The executable registers the stateless Surface and Canvas guards and rejects
mutations of documents with unregistered resource types or unsupported fields;
such documents stay readable, not quarantined. Reads, subscriptions, bulk
downloads and flush stay available. The library accepts more kinds only with
registered definitions and guards.

CLI inspection and readiness metadata do not require UTF-8 paths: text fields are
null when unrepresentable, and `inspect.native_paths` / `serve.socket_native`
carry tagged `unixBytes` / `windowsUtf16` records.

#### Idle lifetime

Auto-started engines use a thirty-second client-free grace (1 to 3600 seconds).
Direct `serve` runs until signalled unless `--idle-timeout-seconds` is set. Only
admitted control-session owners keep the runtime alive. Every count change,
including quick connect/disconnect, restarts a full grace. Expiry finalizes under
the admission locks. Managed terminal jobs and text buffers take part in lifetime.
Deliberate stop persists its epoch and sends it to admitted clients before
closing their streams.

### Bridge and launcher

Unix `cate-engine bridge ROOT --data-root PATH` dials the existing private
endpoint first. If absent or refusing, it launches its own executable once with
explicit arguments and a new OS session, never a shell or project executable.
Unsafe endpoints fail without launching. Every dial enforces the private socket
and user checks. A declaration-free hello probe confirms readiness before the
client stream opens, so a bound socket cannot hide failed security restoration;
the probe grants no scope. Competing launchers share the endpoint and do not
respawn. The engine waits up to three seconds for registry contention;
endpoint/hello startup has a ten-second budget.

The child handle goes into a caller-owned slot before readiness, so cancellation
cannot lose it. A daemon is owned by the runtime lifetime policy, not the bridge.
With `--install-root`, the bridge checks that its executable is the compiled build
under that private root and holds the build-use lease, inherited by a launched
engine.

The shared launcher is transport's `connect_or_launch_local` (injected endpoint,
trusted command, caller slot). Foundation's `local_runtime_command` builds the
invocation from `WorkspacePaths`, an executable and an idle grace, revalidating
aliases, using OS-string arguments, private stdio and the detached flag.

Forwarding copies opaque bytes, preserving hellos and frame boundaries; stdout is
protocol only. Each direction queues two 64 KiB chunks. Writes and flushes have
five-second stall limits; EOF drains within the same bound. Two process-contained
OS threads own stdio and queues, never leases. A failed or stalled pipe ends the
bridge process. This adapter stays in the standalone binary.

#### Desktop open

Before cold startup the desktop can inspect the active registrations used by the
runtime's overlap check (shared lock, no records created) and get the requested
and active paths when roots overlap. The runtime still decides under its exclusive
lock. A startup timeout can report an overlap that appeared during launch. A
machine bridge uses the same proof after its probe and returns a dedicated status
before any install upload; the desktop checks the bounded report's roots against
the requested folder.

`open_local_workspace` opens a strict recovery owner before it can spawn, refuses
recovery directories inside the project (also via symlinks), connects or starts
the runtime, negotiates and adopts the connection into the reconnect driver,
which stays synchronizing until a validated snapshot.

Desktop `LocalRuntimeJobs` is an application-owned registry of at most 128
startup reservations with endpoint-bound leases. Dropped leases keep their child.
The application drives `reap` or `step`; exits are reported once. An exited active
slot keeps its status to prevent repeated launch. `handoff` transfers handles
after admission closes and leases end. Neither connection closure nor polling
kills live runtimes.

The desktop machine launcher owns the bridge process and framed connection per
connection, with an absolute startup deadline. Reconnects and bulk transfers run
the bootstrap engine's `bridge --existing-only`, which never starts a runtime or
consults engine selection; the primary connection follows connect-first signed
startup.

### Presence

Each admitted control connection may publish ephemeral presence: up to 32 viewed
panels, an optional focused panel among them, attention and an interaction flag.
Identity, name and features come only from admitted device metadata. Polling
publishes nothing. One device's connections keep separate IDs; consumers group by
device without merging features or focus. Panel IDs are hints, never resource
authority. Each snapshot names the requesting device so a client can filter its
own connections, even when slots are full.

One presence authority per runtime epoch, even after shutdown, so IDs and
revisions never reset. At most 64 published connections, no disk state. Report IDs
are positive and connection-local: exact retries return the original cursor
without refreshing activity, changed or retired IDs conflict, failures consume no
ID. Identical non-interaction data creates no revision. Interaction uses
runtime-monotonic milliseconds; snapshots carry observation time for age
calculation. Dropping a publisher removes it; shutdown clears presence and
interrupts polls. Counters fail rather than wrap.

`presence.poll` returns the latest full snapshot at once for a new, changed,
future or foreign cursor; an unchanged cursor waits up to 25 seconds, one waiter
per connection. Revisions may coalesce. `presence.update` returns the accepted
cursor. Both are workspace-scoped on the document control endpoint.

The pure presence controller keeps one poll and one report in flight. Retries
keep the exact report while newer view state coalesces and interactions
accumulate per attachment. At capacity the poll stays live; the latest view is
sent once a slot frees, discarding activity from the refusal. A new attachment
validates a snapshot, then reannounces the view without old activity. Acks never
roll back the poll cursor. Snapshots validate whole; disconnect clears online
state.

The Unix document session runs presence on the same connection. An adapter maps
logical request IDs onto one wire sequence and ignores retired replies; there is
no second connection or detached task, and document checkpoints still precede
queued frames. When enabled, readiness requires document and presence state from
the same epoch; a mismatch closes the transport and keeps the journal. The desktop
enables presence before showing the workspace and uses it for collaborator
indicators, window attention and viewed panels. It reports canvas or terminal
focus only when window and target are active; mouse and keyboard input record
activity. Peers are grouped by device.

### Local device registry

The Unix local-device owner holds the endpoint lease, one writer per endpoint, and
stores format-1 `devices.json`. Device IDs are lowercase SHA-256 of
`cate-device-v1\0` plus the declared public key. Records keep key, name, whether
the device paired and when it was last seen; features live only on the
connection. Reconnection keeps identity and may update the name. Network devices
are recorded here after their grant admits them. The last-seen time is saved at
most once a minute, and failing to save it refuses no one. The runtime's own key
is not listed. At most 256 devices in 8 MiB. Strict loads leave corrupt evidence in
place and fail startup (no quarantine or fresh default); missing state is created
on the first registration.

Admission runs off the executor with at most eight workers, which keep permits,
endpoint and writer claim through completion despite cancellation or the
five-second deadline. Before admitting a known device the owner checks disk still
matches memory; publication uses the store's optimistic check. External edits,
I/O or uncertain durability block admissions until restart; capacity rejection
does not block known devices. Shutdown acquires all permits; the supervisor drains
after peer shutdown. Factories get an unforgeable admission result (device ID and
features, or none for recovery). Removing a record ends that device's local
connections. These records admit no network device: `direct-devices.json` holds
the grants, and removing a device there works with the listener off.

### JSON storage

Keep configuration and workspace structure in hand-editable JSON with one writer
per file, debounced atomic writes, external-edit handling and corrupt-file
quarantine. Give terminal history, buffer recovery and recorded changes explicit
retention policies.

The Unix JSON store is single-owner, with an injected owner-private directory and
a positive byte limit. Load returns missing, a valid value or a quarantine
warning, never a default. Files must be owner-owned, mode 0600, one link;
symlinks, special files and unsafe modes fail without repair. Malformed, invalid
and oversized files move to unique quarantine siblings.

Save needs a prior load, validates, writes an exclusive private staging file,
syncs it, atomically replaces and syncs the directory. Cleanup checks inode
identity. The last fingerprint is checked before staging and before publication;
an observed external change requires reload. A missing slot publishes with
no-replace rename. These checks are optimistic, not compare-and-swap; owner
watchers reconcile the remaining window. A failed post-publication directory sync
means uncertain durability: drop the baseline and give no durable ack.

Storage uses descriptor-relative Unix calls and blocking I/O off the interaction
executor; owners supply writer exclusion and keep warnings.
`quarantine_external` and `expire_quarantined_artifacts` serve owners that keep
in-memory authority (the document owner); others load strictly and fail startup on
invalid evidence. Fault tests kill the writer at each publication step and build
power-loss images (torn or empty staging, unpersisted rename); they do not cut
power, so kernel write ordering is unverified.

### Pending

- Model and guards: resource guards for other kinds, dirty-buffer guards, native
  resource factories, session channels and operations,
  settings/API/keyboard/feature metadata, retained removed-session state, more
  layout operations, the worktree resource owner.
- Terminal: RPC start/stop, tokens, native views, rendered surface, remote session
  mapping, durable retention, recovery for other session types, resource
  lifecycle undo, rendered undo controls.
- Document owner: automatic conflict resolution, watcher reconciliation for
  external changes racing the final check, session lifecycle integration. The
  owner is not the full engine boot sequence.
- Client: Windows device keys, cross-language connection/RPC and capability
  bindings, mobile/API client export, resource-stream generation,
  recovery-conflict UI, runtime launch and identity wiring, full shell boot.
- Bulk and upload: other platforms.
- Engine: full domain/session startup, status publication, other platforms'
  native boot, network-device/token authenticators, network security.
- Launcher: installation, build selection/update, diagnostics, remote selection
  of the install root, application-root integration of `LocalRuntimeJobs`,
  final-exit wiring, automatic relaunch after later crashes, graphical overlap
  presentation, native workspace picker.
- Remote: authenticated remote-host tests, native credential prompts, Windows WSL.
- Presence: feature-broker composition.
- Storage: Windows ACL and durability.

## Terminals

Use [portable-pty](https://docs.rs/portable-pty/latest/portable_pty/) for PTY
hosting and
[alacritty_terminal](https://docs.rs/alacritty_terminal/latest/alacritty_terminal/)
for parsing and screen state.

Principles:

- Parse terminal output once, in the engine. Clients receive a screen snapshot
  followed by compact changes and render cells natively.
- The engine answers terminal-generated queries. Client input is encoded with
  the terminal's current modes. Fit and resize are explicit operations.
- Send scrolling operations and changed regions, not repeated full grids.
  Measure the screen-change protocol against byte replay as a bandwidth and
  throughput acceptance check.
- Preserve configured history while letting intermediate display frames
  coalesce. A slow viewer must not create an unbounded queue or block other
  viewers.
- Validate actual agent TUIs, Unicode width, alternate screens, resizing, mouse
  reporting, paste, selection, search, links, clipboard policy and reconnects.

Application crates forbid unsafe code, except the Desktop's private macOS
browser broker binding, which owns the native C ABI boundary.

### PTY hosting

The pinned Unix PTY adapter uses a reviewed source patch to portable-pty 0.9.0.
Its `new_explicit` command path never inherits the parent environment, consults
the OS account database, resolves a default shell, adds SHELL, searches PATH or
substitutes a home directory for a missing cwd. Upstream default-shell behavior
is unchanged and unused. The patch also:

- pins nix 0.29.0 to align the resolved graph (the direct Quinn graph shares the
  same build-time `cfg_aliases`);
- marks non-stdio descriptors close-on-exec in pre-exec instead of closing them,
  so Rust's private exec-error pipe survives until exec succeeds and a missing or
  non-executable program fails to spawn. No program-existence precheck replaces
  the actual exec result;
- provides the macOS process identity edge for detached Claude Code and Codex
  hooks. It ties the peer's kernel audit token to a current process
  incarnation. The runtime checks live ancestry to the owned PTY child and
  revalidates the chain immediately before admission. The installed Codex gate
  (reviewed hook, confined account-free CLI, isolated Responses service) and the
  installed Claude Code fixture (signed CLI, isolated Messages service) verify
  terminal association and unrelated-peer denial. Claude transcript traversal may
  follow internal attachment parent links on the selected branch while the
  visible conversation stays limited to user and assistant text.

`third_party/portable-pty` retains the upstream archive digest, MIT notice,
exact patch and per-file digests. The root workspace owns resolution and lock.
`xtask setup/check` verify the complete source inventory.

`NativePty` owns a portable-pty master and a nonblocking handle duplicated
through the reviewed filedescriptor safe API before startup. The trust registry
starts PTY children through the same atomic grant/root checks as ordinary native
processes and retains the actual `std::process::Child`. Rules:

- The registry cap of 64 includes PTYs and reaped receipts.
- Raw engine ports read or write at most 16 KiB per call, report WouldBlock
  separately from EOF and preserve partial-write counts. There are no I/O
  threads or input/output queues; kernel buffers provide backpressure.
- Raw ports have no byte-delivery retry protocol. Canceling after a native read
  can discard bytes, so the managed terminal owner reads and parses together.
- Reads never resize. Explicit resize is validated: nonzero, at most 4096 rows
  and columns, at most 1,048,576 cells.
- Stop, revoke and shutdown signal the directly owned child, close every master
  handle, then wait for actual exit before releasing activity. Closing first is
  required on macOS, where a child exiting with unread output can otherwise stay
  in a kernel drain forever.
- Natural exit keeps the master for output drain until the receipt is consumed,
  abandoned or stopped. Linux EIO after slave closure is EOF. No cached PID is
  signaled after reaping. Process-group signaling is best effort, with no claim
  of full descendant containment.
- The PTY primitive does no shell or login environment discovery.

Native PTY execution on Linux, iOS and Windows is unverified. The non-Unix
adapter is not enabled.

The enabled Unix graph adds eleven identities: portable-pty 0.9.0,
filedescriptor 0.8.3, nix 0.29.0, serial2 0.2.39, shell-words 1.1.1,
downcast-rs 1.2.1, cfg_aliases 0.2.2, anyhow 1.0.104, log 0.4.35,
thiserror 1.0.69 and thiserror-impl 1.0.69. MIT is elected for ten and
Apache-2.0 for serial2. Unmodified notices are in `docs/licenses` (including
[nix 0.29.0 MIT license](licenses/nix-0.29.0-LICENSE)). The source review covered
PTY allocation, controlling-terminal setup, sessions, stdio and descriptor
duplication, child ownership and environment construction. It is not a full
audit of upstream unsafe code. The build uses native OS APIs and no new SDK.
Windows-only metadata dependencies are absent from shipping graphs. No license
exceptions, duplicate skips or advisory ignores were added.

### Terminal parser ownership and bounds

The engine uses alacritty_terminal 0.26.0 without default or serde features. A
pinned VTE 0.15.0 source patch bounds OSC storage to 64 KiB, discards oversized
OSC commands without dispatch and exposes a sticky overflow observation. The
runtime blocks a managed screen on overflow instead of continuing from truncated
control commands. Parsing output never performs an external clipboard action.

`TrustHandle::start_terminal` creates an Alacritty screen and a real PTY under
the same serialized trust/root authority, in the same runtime process entry.

- At most eight managed screens, including retained exit receipts, share the
  64-process registry.
- Configuration injects history and a complete ANSI/default palette.
- Screen size: nonzero, at most 256 rows, 512 columns and 16,384 visible cells.
  Visible plus history is at most 65,536 cells, history at most 4096 lines.
  Invalid size or history is rejected before PTY creation. Resize validates both
  screen and PTY dimensions before changing either.
- The runtime native reaper reads and parses at most four 16 KiB chunks per entry
  per pass on its retained worker. Caller cancellation cannot consume bytes
  without installing them in the screen. Managed screens exclude raw byte reads.
  The runtime drives parsing without a client.
- Natural exit keeps activity and the master until EOF parsing completes.
  Synchronized output flushes after its 150 ms parser timeout, EOF or explicit
  stop, so a final update survives exit.
- Generated replies (cursor, device, size, palette queries) are handled in the
  engine, bounded at 16 KiB, sent before more output is parsed or user input is
  written, and the screen retains any unwritten suffix.
- Clipboard load/store events are counted and denied. Any future clipboard
  support must go through a declared client policy.
- Metadata limits: 4096-byte title, 64 pending events, 256-byte link ID,
  4096-byte URI. After each parse: at most 64 combining characters per cell and
  1 MiB of combined extra-cell/link bytes. VTE synchronized buffering keeps its
  upstream 2 MiB bound.
- An exceeded limit or pump failure blocks only that screen, closes its PTY and
  joins its child. It does not revoke trust for unrelated work.

Native snapshots (cells, styles, combining/wide flags, hyperlinks, cursor, modes,
dynamic colors, palette, title, history length, revision, blocked status) are
engine values using upstream cell types, not wire records. Tests run isolated
fixture programs and never resolve account shell or home state.

The parser enables Kitty keyboard negotiation and its bounded mode stacks.

#### One-column parser source fix

alacritty_terminal 0.26.0 panicked when feeding a wide scalar into a valid
one-column grid. Cate keeps accepting one-column sizes. A minimal pinned patch
writes the scalar into the sole cell (one physical column, original Unicode text
retained) without an out-of-bounds spacer. Narrowing existing wide cells removes
spacer footprints and remaps the cursor before reflow, so wide cells are not
reinserted at width one. Clipped cells keep their one-cell footprint when later
widened, with text and attributes preserved. Fresh wider input keeps upstream
behavior.

The registry dependency is patched to reviewed vendored 0.26.0 source, excluded
from workspace membership. Original manifests and licenses are intact;
Apache-2.0 is elected. Source URL, archive digest, file/patch/notice inventory
and exact patch replay are verified by root setup/check alongside the PTY and
VTE forks. No new identity, version, feature, unsafe code or license exception.

### Screen records and codecs

Screen records are pure protocol data, separate from parser types. They do not
authorize PTY starts, resizing, clipboard or link actions.

- A cursor binds runtime epoch, terminal ID, revision and effective history
  offset.
- Snapshots encode repeated cells as runs and carry attributes, modes, Unicode
  text, link tables, cursor shape/blinking, palette, title, history, blocked
  state and denied clipboard count.
- A delta names its exact base and next cursor, may shift the viewport by rows,
  and carries changed cell runs and only changed metadata. Resize and viewport
  changes use a snapshot. Deltas stay within one offset; coalescing may skip
  intermediate revisions.
- The current format is 3 (binary `CTS3`). It carries the total lines scrolled
  from the top and the selection generation in snapshots and deltas. A row's
  absolute line is `scrolled_lines - viewport_offset + viewport_row`.

Bounds: nonzero size up to 256 rows, 512 columns, 16,384 cells. Cell text at most
65 scalars and 260 UTF-8 bytes; HT is kept as the parser's tab-cell sentinel,
other controls are refused. 269 palette entries. At most 256 distinct link
ID/URI pairs (256/4096 bytes). Strings, references, RLE counts, flags, expansion
lengths and sorted non-overlapping patch ranges are checked. A packet is at most
8 MiB; this does not exceed the 1 MiB control-envelope limit because screen
payloads travel as bulk resources. Invalid native projections return an error,
never silent truncation. Projection limits may be stricter than native storage.

Attribute and mode bit assignments belong to the format and are explicitly
mapped from upstream names.

Codecs (`ScreenEncoding`):

- **JSON**: strict, unknown and duplicate fields refused. Kept for diagnostics
  and comparison.
- **Binary**: `CTS` plus version byte, then snapshot/delta tag 0/1. Scope holds
  bounded UTF-8 epoch, terminal ID and revision; deltas add only the next
  revision. Canonical unsigned LEB128; scroll rows use bounded zigzag LEB128. RGB
  is three raw bytes, booleans exactly 0/1, shape/color tags checked. Cell mask
  bits 0..4 mark non-default foreground, background, underline, flags and link;
  5..7 reserved. Metadata mask bits 0..7 mark caret, modes, palette, links,
  title, history, blocked state and denied clipboard count. Counts and lengths
  are checked before allocation. Unknown tags or versions, trailing bytes,
  overlong integers and invalid UTF-8 are refused, and the decoder checks
  canonicality against the encoder. Unknown codec or format data is rejected,
  never downgraded.

No compression or serialization dependency is used.

`Frame::apply` validates into a separate candidate, including metadata and link
rebinding, and installs nothing on failure. Blocked state and denied clipboard
counts never roll back.

The pure client `ScreenProjection` keeps one expanded grid and one exact delta
receipt. Reconnect discards the baseline, retired attachments cannot deliver or
disconnect current state, equal-cursor conflicts never overwrite, and exact
retries are harmless. It parses no PTY bytes and performs no clipboard or link
action.

`ScreenPublisher` keeps one acknowledged baseline and one immutable pending
packet. Only the matching acknowledgement advances the baseline. The owner keeps
latest state independently, so slow observers neither queue updates nor block
parsing. The producer picks a full-viewport row shift via bounded row-hash
comparison (collisions affect only candidate choice), computes exact patches, and
chooses the smallest encoding among snapshot, direct patch and one scroll
candidate, measured in the publisher's fixed codec. Existing callers default to
JSON; screen stream composition selects Binary at its composition root.

In debug measurements Binary is about 91 to 95% smaller than
JSON, but still larger than raw PTY payload for echo and scroll workloads. No
shipping bandwidth, CPU, memory or rendering acceptance has passed.

### Screen feeds

Read-only `screen.next` and `screen.close` are workspace methods on admitted
workspace controls. Version-only and incompatible peers cannot subscribe. They
cannot execute, resize or write input.

- The control supplies positive, strictly increasing viewer IDs: at most eight
  per control, 64 per runtime. Each binds one managed terminal and an immutable
  history offset.
- Close fences its ID and older unopened IDs before replying. Active lower IDs
  stay independent. Control disconnect fences every viewer. Canceled workers keep
  their slot, endpoint, bulk capture and scratch permits until they actually end.
- A revision watch wakes `screen.next` only on change, close or cursor
  exhaustion. Idle replies come after 25 seconds and hold no capture or scratch
  worker. One pending request per viewer.
- `after` acknowledges the exact pending cursor and releases its publication.
  Without it, retries return the same handle. A lost or expired publication is
  never replaced under the same cursor; the client opens a fresh viewer ID.
- Replies are a small typed cursor, bulk handle and optional final exit. Binary
  payloads travel on the shared admitted BulkSession with device/control
  ownership, digest, quotas, expiry and disconnect revocation.
- Final revision and exit appear only after direct-child reaping and either
  output drain or explicit master closure during stop. Revision exhaustion
  returns unavailable; it never wraps or invents an exit.
- Retained viewer state has a 128 MiB global capacity-accounting budget. One
  globally admitted preparation job reserves 64 MiB scratch. Preparation is
  transactional: quota or capture failure does not advance the baseline. The
  bulk owner separately enforces 64 MiB global, 24 MiB and two publications per
  control, and four captures. These are accounting bounds, not an RSS gate.

The pure client screen controller owns at most eight views, each with one
next/close request, one verified projection and one bounded retry state.

- One native bulk download is selected fairly across views. Metadata, digest,
  length, canonicality, scope and base cursor are verified before install and ACK.
- Close cancels outstanding poll/download and fences the viewer ID. Final frames
  stay visible locally after remote close.
- Reconnect clears views and intent; engine terminal IDs are not replayed into a
  new epoch.
- Busy replies use bounded per-view exponential retry. Capacity retries are
  staggered across rotating connection slots. Three timeouts or download
  failures stop the view. Close exhaustion disconnects the transport.
- Timers and download futures belong to the native session and keep absolute
  deadlines across canceled steps. Screen progress never resets document
  liveness.

The shared wire routing map stays at 16 entries. A bounded 48-message logical
queue defers requests until a route is free and assigns wire IDs only then.
Cancellation removes unsent requests or sends a wire cancel. Recovery
publication still precedes mutation socket enqueue.

### Terminal discovery and ordered control

`terminal.list` returns the epoch and up to eight managed terminals (ID, cursor,
size, blocked state, final joined exit). It exposes no process handles,
commands or paths, starts nothing and resizes nothing. Live catalogs always name
offset zero.

`terminal.control` accepts nonempty byte input up to 16 KiB, an explicit
validated resize, or `setPalette` (see Live palette).

- Each control connection has one ordered sequence, one active native job and
  one exact command/reply receipt. Sequence 1 starts a connection; later commands
  need the next sequence. Exact last-command retries return the same result;
  changed, stale or gapped commands conflict.
- The receipt is committed inside the serialized trust worker. Cancellation
  cannot lose it. Disconnect fences unadmitted work; admitted work may finish.
  Receipts are dropped after the work ends and never replayed on reconnect.
- Capacity, validation and conflict errors consume no sequence. Completed native
  failures do, as typed rejections. An internal worker failure is fatal with an
  unknown outcome; reconnect must discard intent.
- One nonblocking write reports the accepted prefix, including zero under
  backpressure. The caller sends the suffix with a new sequence.
- Native input follows engine-generated replies. Mutation re-verifies ready
  state, explicit trust and root on the revocation worker. Only managed, live,
  unblocked terminals accept control. Raw PTYs are not discoverable or
  controllable. Version-only streams inherit no input authority.

The pure client binds discovery to the confirmed document epoch. It owns at most
sixteen intents/results, 64 KiB of queued input, one ordered native command and
one discovery request. Result slots are reserved on intent acceptance, so unread
results apply backpressure.

- Only typed matching receipts advance the sequence. A partial write sends the
  suffix next, before later intents. Zero acceptance retries with a bounded
  absolute delay and eventually reports the confirmed prefix.
- Busy and lost replies retry the exact command with bounded timers. Timeout,
  capacity exhaustion or uncertain protocol failure disconnects the control so no
  intent reuses an unknown sequence.
- Canceling queued or not-admitted intent reports zero acceptance. Canceling an
  active unknown command first resolves its receipt, then drops the suffix.
- Disconnect reports confirmed prefixes, marks outstanding work uncertain,
  discards intent, keeps bounded results and clears the catalog. Reconnect
  replays nothing. Generation and token fences ignore old replies and timers.

### Session lifecycle

`terminal.sessions` returns a bounded epoch/panel/generation catalog from the
session owner, including completed launch and accepted stop operation heads and
continuation state, so another client can pick its next operation without
guessing.

`terminal.launch` takes an explicit absolute program, UTF-8 arguments and
environment, native-encoded program path, initial size, history and palette. It
resolves no shell and inherits no environment. Caller-supplied CATE_SOCKET and
CATE_TOKEN are rejected.

- One latest launch request/result (at most 64 KiB command data) and one stop
  receipt per session, each with its own positive increasing sequence. Exact
  retries return the completed result; changed, stale or gapped operations
  conflict.
- Actual native completion adopts the lease and records the outcome despite
  canceled observers or disconnects. Completed native rejection consumes a
  sequence; pre-native admission failure restores the prior head and receipt.
- A different generation never replays an old launch. Gone or internal
  rejections do not prove no code ran; clients keep that uncertainty and never
  replay into a replacement generation. Nothing persists across restart.

`terminal.stop` needs explicit discard for starting or uncompleted resources.
Acceptance fences unadmitted launch work. An admitted launch may finish, but the
session requests retirement and keeps the lease through reaping and output
drain. Replies distinguish pending, no-process, rejected and joined stopped;
only joined includes exit proof. Pending may advance to a final receipt on exact
retry. Final screen state stays until document close. Stopping idle metadata
returns a stable no-process result. Replacement or removal ends the receipt scope
and fences late native adoption. Custom runtimes without session owners expose
no lifecycle ports.

The portable session controller shares the native session's control routing. It
owns one launch/stop/shell/continuation intent or unread result, one catalog,
one logical request and one retry timer.

- New operations use the observed head plus one. A catalog is never proof of a
  command's outcome.
- Pending stop receipts poll the exact operation with bounded delays. Capacity
  and deadline failures retry the exact body with new logical IDs. Busy alone
  cannot prove non-execution. Exhaustion returns an explicit uncertain result.
- A canceled or disconnected unknown operation keeps one recovery body in memory.
  Results and diagnostics omit command and environment data. Nothing is written
  to the journal or device storage.
- Reconnect sends nothing automatically. Recovery needs a fresh catalog with the
  same epoch/panel/generation and a head that has not superseded the operation.
  Forgetting recovery releases the body without asserting it never ran.
- An action marks the catalog stale. No further action is admitted until fresh
  discovery, but views keep reading `last_catalog` with the session marked
  pending, so screens stay mounted through a launch.

### Caller credentials, admission and targeting

Session-owned PTY starts receive the injected local endpoint and a fresh 256-bit
opaque caller token after trust/root/capacity checks on the serialized worker.

- Runtime values replace stale CATE_SOCKET and CATE_TOKEN entries and count
  against command limits. Raw ports without a panel session mint no credential.
  Receipts and catalogs never contain the token.
- The process entry stores only a domain-separated SHA-256 digest, the
  epoch/panel/generation and its document gate. No credential registry, worker
  or persisted secret.
- The portable token type has a canonical bounded environment encoding, no Debug
  value, and clears its string on drop via workspace-pinned Zeroize 1.9.2
  (no-std/alloc, no platform or I/O port, no build script, no transitive package;
  allowed in pure crates for memory clearing only, not minting or
  authentication). OS environment copies cannot be erased.
- Authentication is a native owner port on the same worker. It rechecks trust
  and root, observes child exit and rejects revoked, retired or stopping
  resources. It is an identity result, not a permission or lease.
- Exit, stop, panel removal, trust revocation, storage failure and shutdown drop
  the credential. Failed spawns publish none. Fresh generations and restarted
  runtimes reject old tokens.

Caller hellos carry one redacted PTY token and cannot also declare a device or
bulk channel. The local runtime authenticates them with the native owner before
selecting API-only admission. Callers never register devices, presence or
document/bulk sessions and never receive workspace methods. Every API operation
rechecks live caller identity, trust, root and CLI policy.

CLI policy is the `cliEnabled`, `cliControlEnabled`, `cliBrowserPasswordsEnabled`
and `cliSkillInstallEnabled` workspace settings. The CLI and its control methods
are on in a fresh workspace. A method can declare an opt-in of its own, which is
off until the person turns it on. Malformed or unsafe settings refuse the CLI
until a valid file exists. Policy never grants workspace trust.

`api.panels` returns bounded point-in-time pages by panel ID (at most 128) with
epoch, document sequence, calling session, title, kind and next-page marker. It
does not change focus. Shared command metadata declares access, opt-in, target,
timeout, CLI words/arguments and formatting; the `cate` CLI uses it for help,
selection and typed validation. The CLI accepts only the injected endpoint and
token, starts no runtime, and refuses host `serve` inside a PTY context.

`api.panel` (`cate panels get`) resolves one eligible panel in order: exact ID
(before prefix), caller sticky selection, containing dock stack, recent active
client focus, unique eligible panel. Explicit missing, wrong-kind or ambiguous
selectors and stale sticky selections fail rather than fall through. A nonempty
placement group bounds focus and uniqueness to that stack; with no eligible panel
there, the workspace is considered. Results name the resolution source and never
change focus. Focus recency comes from presence: only real activity from
attentive connected clients counts, for thirty seconds, and focus changes without
activity do not transfer old observations.

Each credential owns one transient sticky panel ID, revision and exact last-change
receipt. `api.target` reads it (panels read or control permission);
`api.target.change` sets by ID/prefix or clears by compare-and-set (control).
Every completed change, including a typed rejection, advances the revision and
keeps its result; rejection keeps the prior selection. Nothing is persisted.
Sticky IDs grant no resource handle; resource operations bind and revalidate the
session generation in its owner. The CLI retries exact changes on the same
connection only and never replays an uncertain mutation on a new one.

### Caller terminal operations

External terminal operations use the panel resolver with terminal-only
eligibility and the actual session owner. No second process handle, registry or
I/O worker.

**Inspect, send, resize.** A control binds epoch/panel/generation and native
terminal ID before admission; suffixes pin that binding and removal or
replacement closes its gate. Each credential owns one control sequence and
latest exact request/result. The cursor is readable with terminal read or
control; inspect needs read, input and resize need control. The worker rechecks
caller, trust, root, policy, sticky revision, target gate and native state, does
one nonblocking operation and commits the receipt. Typed rejections consume a
sequence; capacity before admission does not. Exact retries survive disconnect
and return the original result even after focus or placement changes. Inspect
returns bounded metadata, not contents or a bulk grant. CLI send owns at most 16
KiB, tracks confirmed prefixes, sends suffixes pinned to the first binding with
bounded zero-progress and deadline limits, and reports uncertainty without
reconnecting.

**Prepare, launch, stop.** Preparation is a control method and returns only
session identity, lifecycle state, operation heads and an optional observed native
cursor (zero viewport, validated against the bound session). The mutation names
the exact generation and does not resolve the target again. Launch takes the same
explicit request as workspace launch; the runtime injects cwd and fresh
credentials. The native spawn worker reauthorizes the initiating credential and
policy; cached observations are authorized too. Stop applies the session stop
operation on the same worker. Without discard, live work is refused. Pending
never means joined success. Stopping the caller's own PTY can revoke its token
before a final observation; that proves neither failure nor success. CLI stop
polls the exact operation; a stopped launch fence reuses the accepted stop head.
Both commands prepare once and never reconnect to replay.

**Continue.** See Command-to-shell continuation.

### Shell profile

The native composition root may inject one frozen shell profile: optional
preferred candidate, bounded ordered fallbacks, explicit home and environment,
terminal type and per-candidate arguments.

- The resolver never reads ambient SHELL/HOME/PATH, account records or login
  files. Candidates must be absolute supported POSIX shells, regular and
  executable; spawn is the final authority. Invalid structure fails. A missing
  or unusable preferred shell may select a fallback, with source and rejection
  visible.
- Resolution happens once before terminal ownership is composed, so exact retry
  mapping cannot change if executables appear or disappear.
- HOME, SHELL and TERM come from the profile. Foreign Electron, npm and
  login-capture markers are removed. Reserved runtime names cannot be overridden.
  Arguments and environment have no Debug value and are not persisted.
- Home and shell paths must be UTF-8; others are rejected, not converted.
- Shell launch uses the existing generation/operation request, receipt, trust
  checks, native adoption and joined stop. It never launches on restore, attach
  or profile inspection.

The desktop composition root resolves the account shell once, like the legacy
resolver: `SHELL` when it names a supported executable shell, else the platform
fallbacks, with the desktop's `HOME`. Installed local runtimes it starts receive
`--shell`, `--shell-home`, the desktop session's `SSH_AUTH_SOCK` as a `--shell-env`
value and `/usr/bin/env` as the login environment program, so terminals and agent discovery see the login PATH. Remote and
Direct runtimes keep their own configuration. Standalone `serve` accepts an
explicit shell, home, arguments, environment and terminal type, not persisted;
an invalid profile fails startup.

Workspace `terminal.shellProfile` / `terminal.shell` and caller
`api.terminal.shell.profile` / `api.terminal.shell` expose the profile and its
launch. Metadata names epoch, program, source and preferred rejection only, never
HOME, arguments or environment; unconfigured is explicit. Profile reads need
terminal read; shell launch needs control, the same class as explicit launch.
Shell requests cannot supply program, arguments, environment or credentials and
map into the same frozen request and session receipt. `cate terminal launch` and
`cate terminal shell` check the grid and scrollback budget before connecting;
`shell` prepares once, pins session and operation, and retries only on the
current connection. `cate terminal shell-profile` is a metadata read.

#### Worktree-bound launches

On Unix, an explicit shell or command launch can use a panel's Ready worktree
binding. The runtime holds that worktree's durable binding and verifies that
native Git still resolves the managed or adopted checkout to the recorded
identity. The PTY child uses the verified directory descriptor, so a path swap
between verification and spawn cannot redirect it. Binding changes retire the
idle generation. Agent starts use the same checkout for the PTY, generated hooks
and transcript discovery. A continuation reopens the same checkout as its
retained screen. The desktop Repository panel can open a shell for a verified
managed checkout after the bound panel is durable. Worktree agent recovery across
runtime restart uses the persisted checkout-scoped resume identity and opens a
retained screen before the user explicitly resumes the agent.

### Owned login environment capture design

A bounded nonblocking stdout capture is a resource in the trusted process
registry. Admission verifies trust, root and capacity. Stdin and stderr are null,
cwd and environment explicit, and probes mint no caller credentials. The same
worker pumps at most four reads per tick, keeps activity until child and pipe
finish, closes output before kill/wait, and commits completion only after joined
exit. Output is limited to 64 KiB and deadlines to eight seconds. Timeout,
overflow, I/O error, shutdown and lease retirement never yield success. Pipe
setup happens before fork. No second worker, child registry, detached cleanup or
global environment mutation.

The frozen POSIX shell runs an injected absolute environment dumper with
login/interactive arguments and nonce-delimited framing. Banners are bounded and
excluded. The parser requires complete framing, NUL-terminated UTF-8 entries,
unique valid names and a nonempty PATH. It keeps values containing `=` or
newlines, removes foreign launcher variables, and preserves runtime-owned
HOME/SHELL/TERM and credential names. The merge is validated atomically against
launch limits. Values have no Debug value, never enter metadata, replies,
diagnostics or storage, and never modify the service environment. Failure keeps
the base profile. Unsupported shells fail explicitly. Tests inject home, login
files, executables, cwd and environment.

Ownership and sealing:

- The terminal owner has one checked operation head and exact latest
  request/summary. Pre-admission capacity restores the prior receipt; admitted
  probes complete despite observer cancellation.
- Capture is allowed only before any shell request seals the environment. Any
  mapped shell intent seals it, including rejected launches, so retries keep the
  same derived request.

Protocol: workspace and caller status and capture methods expose epoch,
configured/sealed state, operation head and pending/completed summaries. Requests
name an absolute UTF-8 dumper and bounded timeout, nothing else. Status needs
terminal read or control; capture needs control before receipt lookup and again
on the native worker. CLI status is a metadata read; CLI capture derives or
resumes a head, accepts an explicit operation for recovery, polls and never
reconnects to replay. Pending or failed is not success.

Startup: standalone startup may opt into capture with an explicit dumper. The
probe is admitted before serving but readiness does not wait for it. A shell
request waits for an admitted capture before mapping, within the launch deadline.
If startup was untrusted, the first explicit shell intent (or continuation)
retries the capture after trust is granted; trust grant alone runs nothing. Other
failures keep the prior profile and appear in shell receipts. Shell receipts carry
the final capture summary for control-only clients. Spawn reauthorizes after any
wait.

### Input encoding

The UI-free client encodes explicit key, committed text, paste, focus and mouse
intents with the installed screen's modes. Shared code inspects no platform and
reads no clipboard or physical pointer state.

- Keys: native shells supply unshifted, shifted and base-layout identity, text and
  modifier/event state. One bounded encoder covers xterm cursor/function and
  application keypad sequences, legacy control/Alt text and all five Kitty
  enhancements. Unknown events fail. Empty release/focus events consume no
  intent. The desktop forwards a Kitty release only when the terminal negotiated
  event reporting and the adapter kept the matching press; the press registry
  retires on focus or mode change and never crosses to a replacement session.
- Text and paste: committed text refuses controls. Paste normalizes line endings
  to CR, removes controls other than TAB and newlines, and adds one bracket pair
  in bracketed-paste mode. Oversized payloads are rejected.
- Mouse: cell press/release, cell motion with an adapter-selected held button,
  and one normalized wheel step. Coordinates are zero-based grid cells checked
  against the observed frame; out-of-grid events fail, with no clamping. Tracking
  modes 9/1000/1002/1003 and encodings legacy, 1005 and 1006 are supported, with
  checked one-based coordinates. SGR keeps the released button; legacy uses the
  generic release code. Modifiers, wheel directions and buttons 8..11 use xterm
  codes. Like xterm.js, one tracking mode is active at a time: a new one
  replaces the last, and switching any off ends tracking. X10 (mode 9) reports
  button presses without modifiers; the wheel acts as without tracking. Motion without tracking emits nothing. Without tracking, vertical wheel
  in alternate-scroll plus alternate-screen mode goes through the key encoder;
  other wheel steps stay local. History cells are never application
  coordinates.
- View input names the exact screen cursor. Missing, changed or blocked views
  are refused before queuing. The desktop names the screen a click was made on,
  but the current screen for keys, text, paste and focus, since output may arrive
  while a person types. It holds typing in order while the connection is full and
  drops what is held when the connection is lost or the terminal restarts. Bytes are encoded once at admission and stay fixed
  across later mode changes and prefix retries. One event becomes at most one
  bounded terminal intent on the existing shared connection.

Platform paste: on macOS, Command-V in a focused writable terminal reads bounded
text and submits one paste intent at the displayed cursor. On iOS, a native Paste
control receives one UIKit text item; the shell rechecks attachment, cursor and
input authority before submitting. A focused writable iOS input sends hardware
Tab and Escape through the cursor-bound send path, keeping the draft and yielding
to UIKit during marked-text composition.

Sources: [Xterm control sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html),
[Xterm mouse tracking](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h2-Mouse-Tracking),
[Kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/).

### Scrollback, copy, links and search

**Per-view scrollback.** A screen feed can project a bounded history offset
without changing the shared grid, cursor, size, modes or other viewers. Offset
zero follows live output. Requests allow at most 4096 lines and clamp to retained
history (zero on the alternate screen). Native work copies one viewport from the
grid; it never replays bytes or changes the grid's display offset. History carets
are hidden. Changing offset keeps one local view ID: the client retires old
RPC/bulk work, closes the old remote feed and opens a fresh one at the latest
offset, coalescing rapid scrolling, with no extra viewer slot. Late replies cannot
install. Connection loss discards viewport intent. Exited screens can reopen at a
new offset. Offsets measure distance from live output, not a persistent row
identity.

**Scrollback preference.** `terminal.scrollback` and `terminal.setScrollback`
change workspace history capacity. The terminal process owner serializes changes
with screen operations; an epoch and revision guard the write to
`terminal-history.json`, and an exact retry returns the same receipt. A committed
override applies to existing screens before ACK and is restored at startup. No
preference, or a cleared override, uses each terminal's launch value. Resize
recomputes effective capacity within wire and cell budgets. The desktop Terminal
Settings control saves or clears against the displayed epoch and revision; a
conflict refreshes it and reconnect retires a stale editor snapshot.

**Copy.** Linear, rectangular, whole-line and exact visible-viewport selections
are read intents. Revision-bound captures identify a screen cursor and inclusive
cell endpoints in live-relative rows (negative for history). The native worker
checks epoch, resource, revision, viewport and retained bounds.

Desktop pointer selections identify the epoch, terminal, selection generation
and absolute row and column of each endpoint. The worker resolves them in the
current grid and refuses a read when either endpoint was evicted. Resize,
history clear (ED 3), terminal reset, screen switches and scrolling that moves
only part of the grid increment the generation. Completed captures stay
immutable. Wrapped lines, wide/combining text and tabs keep terminal semantics.
Linear endpoints expand to whole wide glyphs; rectangular copies exclude wrap
padding; whole-line follows soft wraps and appends a newline. Visible-viewport
capture masks concealed cells, keeps visible tabs and soft wraps and stops at the
last visible row.

At most 2 MiB of UTF-8 goes into the per-admission bulk registry; replies echo
the scope and carry only a descriptor. One latest read/publication and busy guard
own exact retries; worker completion publishes even if the observer is canceled.
Explicit release shares the scoped bulk owner. The pure text-copy controller
verifies length, digest, UTF-8 and scope before yielding text, discards canceled
content, and never journals or replays copying. Copied text has no Debug value.
The shell writes the clipboard only if the selection still matches the
completed capture.

macOS selection: drag across observed cells with highlighting; Shift-drag selects
locally while an application tracks unmodified mouse events; double-click selects
and extends by words; triple-click by logical lines, expanded in the retained grid
including continuation outside the frame. Highlights follow soft wraps. Spacer
cells never split a glyph. Copy Selection and Command-C request the capture. On
iOS the shell writes the clipboard after matching the capture to the current view
and cursor.

**Links.** The macOS terminal opens an OSC 8 web link when Command-click presses
and releases the same visible link in the same panel, revision and paint grid.
The shell accepts a bounded HTTP or HTTPS URL without embedded credentials.
Literal loopback, localhost names, and hostnames whose observed answers include
loopback open in the workspace Browser panel; the bounded lookup runs off the UI
thread and the result still needs the initiating terminal. Other web links go to
the OS with the original URL. File targets need a separate resolver and
capability.

**Search.** Literal search runs on the native worker over the full retained
grid. Requests bind a screen cursor, bounded nonempty UTF-8 query, case
sensitivity, direction and optional exclusive origin.

- Default matching lowercases scalars on both sides; no Unicode normalization or
  regex. Combining scalars stay in their cell, wide spacers are skipped, soft
  wraps join, hard line breaks reset the matcher. Empty and concealed cells count
  as spaces at visible width.
- A streaming prefix matcher keeps only the query, prefix table and a ring of
  cell coordinates. It finds one match, wrapping at most once, without copying
  history or touching the shared viewport. Results are inclusive cell coordinates
  plus a wrap flag, never contents.
- Successful latest receipts stay exact after later output; fresh stale requests
  conflict. One busy guard and latest receipt follow actual worker completion.
- The pure client owns one search and result, with cancellation and deadline
  completion. Reconnect drops results and replays nothing. Result-to-selection
  helpers require the current revision, epoch, resource and frame bounds, so
  stale highlights are rejected.
- Clients: macOS and iOS use it for case-insensitive Find, Previous and Next,
  cell highlighting and per-view scrollback. Closing Find restores live output.
  A capacity refusal retries at most three times (100, 200, 400 ms), each with a
  fresh search ID and the original query, direction, origin and viewport.
  Closing Find, scrolling, changing the viewport or disconnecting retires the
  retry. iOS **Cancel Search** retires an active read or deferred retry, keeping
  query and viewport. The iOS bridge maps a confirmed match to UTF-16 highlight
  ranges for the visible part: one row each, whole visible glyphs including
  combining marks, none on synthetic breaks or trimmed cells, cleared when the
  query, result or view retires.

### iOS terminal surface

- A selected terminal can precede its PTY. An absent catalog entry, or an Idle
  or Starting session without a terminal, leaves the view loading and retries the
  catalog read with backoff from 100 ms to one second for up to ten seconds. The
  first matching terminal starts screen observation. Closing or replacing the
  view or attachment retires the timer.
- Conversation replaces the terminal viewport until Back to Terminal. A view
  receipt fences one shared conversation connection to the trusted attachment
  and terminal. Latest polls and older reads share the request router and
  pagination limit. The bridge reports generation and prepended count so UIKit
  keeps the visible row. Jump to Latest is available while loaded rows sit below
  the viewport. Returning to Terminal starts fresh discovery before restoring
  input. Retiring the terminal or attachment clears the conversation and its
  requests.
- The composer uses the existing queue under the same attachment, terminal and
  generation. Queue Prompt needs the current queue revision and one valid
  plain-text draft; the draft clears only after the matching acceptance receipt.
  Queued, sending, awaiting-consumption and failed items show confirmed queue
  contents. Withdraw (queued and failed items) and Edit/Save (queued items, in a
  separate multiline draft) send the exact generation, revision and item ID on
  the single mutation lane. A stale edit can be copied or canceled.
- Interrupt uses the Conversation receipt with the confirmed generation and
  snapshot version, for a terminal with running or approval-waiting activity.
  The runtime `agent.interrupt` handler checks terminal and active turn before
  sending the provider's keys. A matching ACK shows "Interrupt requested." A
  deadline or ambiguous result ends with unknown outcome and disables another
  request for that generation. Provider activity decides turn completion.

### Command-to-shell continuation

Only explicit command launches (`terminal.launch`) can continue. Configured shell
launches and unclassified native starts stay exited. Continuation is an explicit
session operation with its own operation counter, bound to the exited command's
final native cursor.

- Requires joined child/PTY completion. Rejects stale generations or revisions,
  stopped or blocked resources. Uses only the frozen shell profile; never reuses
  command arguments or environment or reruns the program. Unavailable shell
  configuration fails before admission. Pending startup login capture is awaited
  (see the capture section), and recovery does not repeat a completed capture.
- The native worker rechecks trust, root, session lifetime and admission. Failed
  spawn keeps the old entry and screen.
- On success the screen owner moves into a fresh native terminal entry and the
  old resource retires. Nothing is serialized or rebuilt from cells. Size,
  primary history, palette, Unicode and primary text remain. The transfer leaves
  the alternate screen, clears input modes and keyboard stacks, and starts a
  fresh escape parser. Subscriptions attach to the new resource ID; old inputs
  and cursors cannot target it. Fresh credentials bind the new child. Capacity
  counts the transfer, not a ninth screen.
- A pending/latest receipt owns the job through native completion. Exact retries
  return it; changed operations conflict. Stop and removal treat in-flight
  continuation as work; discard stops any admitted child before joined stop. A
  continued shell cannot continue again.
- iOS shows Continue in Shell for an eligible exited session once its final
  live frame settles, bound to the attachment and displayed cursor. An
  uncertain outcome offers an explicit retry of the same request. The desktop
  has no Continue in Shell, as in Electron.

The caller API exposes continuation as a control method. The native spawn reauthorizes the initiating
token, and a stored receipt is readable only by a currently authorized caller.
`cate terminal continue [--target ...]` prepares once (requiring an eligible
exited command with a source cursor), freezes operation and source, and retries
exactly. `--request-json` excludes target selection and retries the original
strict request, even after a handoff changed the current resource. Unknown
outcomes print the non-secret request JSON; no reconnect or new operation.

### Live palette

`terminal.control` accepts `setPalette { palette }` (outcome `paletteSet`) with
the launch palette type. The runtime replaces the colors a live screen uses for
OSC 4/10/11/12 replies and publishes a new revision when they change. Program
OSC overrides keep precedence. Admission is the ordinary control path. The caller
API refuses it: theme colors belong to the workspace client. Desktop views send
the theme palette to each writable screen whenever it differs from the last one
sent, through the ordered control queue, so input queued after a theme change is
answered with the new colors.

### Shell working directory across restart

Legacy saved the shell's last cwd in `sessions/<panelId>.json`. The runtime
keeps the same per-panel state privately; no client or wire field carries a path.

- Recording: a scan reads the shell's cwd at most every 5 s
  while a catalog is observed (`/proc/<pid>/cwd` on Linux, one `lsof -d cwd` on
  macOS). For a document-panel shell, the owner makes it relative to the launch
  root (workspace root or bound checkout). Outside the root, non-UTF-8 or the
  root itself records nothing (the root clears the entry). Changes go to
  `terminal-directories.json` in the private runtime directory: panel, bound
  worktree ID, relative path; at most 256 entries, oldest dropped.
- Launch: a panel shell without a continuation source looks up its entry. A
  missing entry or different worktree binding starts in the launch root.
  Otherwise the runtime opens the root as a `ConfinedDirectory` (for a checkout,
  with the pinned identity), walks the relative path component by component
  without following symlinks, and the PTY child changes into that descriptor. A
  missing, replaced or escaping directory falls back to the root. Agent and
  command launches always use the launch root.

### Hidden terminals keep running

Cate never stops a terminal's processes because no client shows it, as in
Electron. Silent processes are often servers, watchers or agents waiting on the
network. The runtime parses output without a client, so hidden terminals cost no
rendering, and an idle prompt uses no CPU. Listening ports are not scanned.

### Terminal parser dependency review, 2026-11-19

alacritty_terminal 0.26.0 is pinned without default or serde features. It is the
maintained Alacritty project's parsing and grid library; its GPU/window frontend
is not linked, and its PTY, event loop and account discovery APIs are unused
(Cate keeps portable-pty and its own runtime owner). The Unix graph adds 18
identities:

alacritty_terminal 0.26.0, vte 0.15.0, aho-corasick 1.1.5, arrayvec 0.7.8,
base64 0.22.1, cursor-icon 1.2.0, home 0.5.12, lock_api 0.4.14,
parking_lot 0.12.5, parking_lot_core 0.9.12, polling 3.11.0,
regex-automata 0.4.19, regex-syntax 0.8.12, rustix-openpty 0.2.0,
scopeguard 1.2.0, signal-hook 0.4.6, smallvec 1.16.6, unicode-width 0.2.3.

The review covered grid allocation, resize and history, cell extras and
hyperlinks, VTE OSC/UTF-8 and synchronization buffers, event/query/clipboard
paths, manifests and native I/O dependencies. It is not a full audit of upstream
unsafe code. No new native SDK or unsafe Cate code.

Apache-2.0 is elected for alacritty_terminal, MIT for the other 17. Unmodified
notices are in `docs/licenses`. `third_party/vte/provenance.json` pins the
upstream archive and the patched source/notice inventory. Setup/check verify all
three source forks (portable-pty, vte, alacritty_terminal). Full-lock
advisory/source checks and all eight target bans/licenses pass without new
exceptions, skips or ignores. Windows-only metadata dependencies of this Unix
adapter are absent from shipping Windows graphs.

### Pending

- Full distribution notice packaging for the PTY and parser graphs.
- Native PTY execution on Linux, iOS and Windows; non-Unix adapter.
- Shipping bandwidth, throughput, CPU, wakeup, memory/RSS and UI latency
  acceptance for screens and feeds. JSON and binary echo/scroll overhead versus
  raw PTY bytes remains an optimization requirement. Decode and apply still run
  synchronously.
- Transport-level presentation of screen projection resource errors.
- Physical key, IME, pointer and gesture adapters beyond those above, and
  rendered/native keyboard and mouse verification.
- Mouse pixel and highlight tracking; only 9/1000/1002/1003 and 1005/1006 are
  claimed.
- Stable content anchoring and persistent row anchors while output evicts rows;
  local scrollbar and gesture UI.
- Rendered one-column glyph clipping.
- General settings registry and rendered CLI policy and profile settings flows;
  profile mutation.
- Login capture for Windows and with a real fish; broader environment contributors;
  cross-platform shell adapters; non-UTF-8 home and shell paths.
- Installed launchers; additional caller API areas and resource mutations;
  network sharing.
- Dynamic cwd for continuation and broader platforms for continuation UI.
- Rendered confirmation flows for lifecycle actions.

## Agents

### OpenCode transcript storage

The host launch profile supplies `OPENCODE_DB`. Cate opens the database and WAL
index read-only and reads one SQLite snapshot per request, observing the file
and sidecars before and after the query. Queries use [OpenCode's indexed
timestamp and message ID order][opencode-v1-page] for legacy messages and
sequence order for projected messages. Workspace binding uses the authenticated
session ID and the top-level session's directory. The same snapshot can supply a
bounded session title for the Conversation heading; a title-only read updates a
terminal's automatic caption without loading messages.

Resume records the database's file and directory identities and a fingerprint
of the authenticated top-level session ID, workspace path and creation time. The
runtime rechecks it before restoring the terminal and before launching OpenCode
with `--session`. Main file and WAL stamps must stay stable across the
observation. A cleanly checkpointed WAL-mode database is read without creating
sidecars. Conversation paging uses the same checkpoint validation and keeps its
cursor across the transition from a live WAL. Terminal incarnation, trust and
operation fences apply. The next resume record needs fresh authenticated
activity in the resumed process.

Usage: live usage reads OpenCode through the same RPC as Codex and Claude
Code. The runtime reads completed model steps from one
snapshot of the authenticated session, falling back to assistant message usage
where step records are missing. A changed database or WAL restarts the bounded
scan and replaces prior totals, because OpenCode can update or remove records.
Workspace Usage includes OpenCode with the same token normalization; discovery
admits top-level sessions from the primary and verified linked checkouts. A
continuation keeps one database and WAL image through final checkout
verification; refresh opens a new image.

[opencode-v1-page]: https://github.com/anomalyco/opencode/blob/v1.18.30/packages/opencode/src/session/message-v2.ts#L402-L442

### Desktop agent activity

The desktop terminal has no conversation view, prompt queue, live usage or
Resume agent, as in Electron. An agent's tab shows its logo, a pulsing title
while it works and the attention color while it waits. The agent overlay over
the terminal output (legacy `AgentOverlay`) shows the lines the agent changed;
its card's Review changes opens Review filtered to that agent's session, and a
Review that never lists the session shows "Could not open agent changes" in
the card.

Sidebar agent threads (`AgentThreadWatches`) read a one-line activity from their
own conversation watches: at most four, only while visible, each retired when
its thread stops running or hides. The runtime keeps six feeds per connection.
Each feed numbers revisions in its own range, so `after` names its feed; any
other poll gets a snapshot from a free feed. A seventh concurrent poll fails
with Conflict, and a refused watch shows no activity.

The runtime decides whether an agent's hooks reach Cate, and publishes each
reason they do not with the activity (`hooks_issues`): `off` when it runs
without Cate's hooks, `needsApproval` when its CLI has not approved them, and
`unconfirmed` after two answers in a row that do not say. Only Codex has a trust
of its own. For a Codex agent no hook came from yet, the runtime runs `codex
app-server` (`initialize`, then `hooks/list` for the agent's checkout) with the
agent's launch environment minus `CATE_*` variables, under the limits probe's
deadline and output bound, trusting and starting nothing. Only Cate's hooks in
that checkout's `.codex/hooks.json` count. It asks again every 15 seconds, or
every 3 seconds while a prompt waits, and never twice at once for one agent.

The activity also carries `contexts`: for each agent that got relation context, how
often and the fingerprint of the last one. A client compares it with
`relation_context_fingerprint` of its own document to say whether context goes with
the next prompt. `agent.previewContext` returns the text an agent would get, and on
request writes it to a draft in the panel's checkout for an Editor to show.

### Terminal prompt queue

A started agent opens its interactive session: no launch argument ever carries a
prompt. Its first prompt is the first item of its terminal's queue. Claude Code
and Pi report as they open and are waited for, since they may show a dialog until
then. Codex and OpenCode report nothing before their first prompt, so they count
as at their prompt once they have been up for 3 seconds with hooks that will
report the prompt, and showed the cursor after that. A prompt is one paste. Its
Enter goes once output after the paste has rested for 100 ms, or after 2 seconds:
a CLI may drop an Enter it reads with the paste, and the first output alone may
still be its start screen. An agent whose hooks are off or not approved refuses
new prompts; one that is not confirmed keeps them waiting. A prompt takes up to
127 KiB and a queue up to 256 KiB, so a snapshot fits one control message.

`cate agent start` picks an installed agent whose hooks are on, or set to Auto
with the agent's own folder in the checkout or the workspace root, before it
places anything. It opens a new terminal panel next to the caller or on a named
canvas, or with `--panel` runs in an idle terminal: the panel keeps its place
and title, its shell ends and its session starts over in the agent's checkout.
The caller's own terminal, one that is starting and one that runs a program are
refused. `--new-worktree` creates a worktree from HEAD first, and removes it
again if the agent cannot start. Agent commands that name a terminal without an
agent, or no terminal, say so and how to start one there.

Terminal prompt reads, polls and mutations bind the runtime epoch, panel session
and native terminal identity. The runtime checks that resource under the queue
owner's lock before reading or changing the revision, so replacing a terminal
invalidates requests for its predecessor even when slot and revision coincide.
The CLI, the agent API and the iOS composer use the same runtime queue, with
enqueue, editing, and withdrawing queued or failed items. A composer clears
only after the mutation receipt; a conflict or timeout keeps the draft. After a Pi submission times out, an
authenticated start consumes the failed head only if Pi reports the matching
prompt text; a different manual turn leaves the head and its successor in place.

Text attachments (Codex, Claude Code, Pi): one checkout-relative path per line.
A queued prompt owns up to four private snapshots of 32 KiB each, preserved
across edits. When the authenticated submit text matches the queued prompt,
Codex and Claude Code receive generated paths, and the runtime reads Pi's
snapshots through retained file descriptors for Pi to add as transient user
text parts. The active turn owns the files until it finishes; a failed head
keeps them until withdrawal or terminal teardown. Snapshots carry
an ownership receipt per stage and file. Startup recovery, after acquiring the
writer lease, reclaims receipt-backed files that still match their captured
identities; incomplete or changed stages stay for review.

### Claude Code resume

Resume requires an authenticated turn-start, turn-end or permission-wait event
with a transcript bound to the workspace and canonical session UUID.
SessionStart alone cannot publish a resume record. The runtime rechecks the
bounded transcript prefix and file identity before restoring or relaunching the
exact terminal session. If Claude Code reports the turn before its transcript or
first prompt record reaches the file, the runtime retries the same verified
source for 30 seconds, on each process tick and usage request.

### Claude Code interrupts

Claude Code sends no hook when Escape interrupts a turn. After partial output it
appends a user record starting with `[Request interrupted by user` (with
`interruptedMessageId`). From each authenticated turn start, the runtime reads
only complete records appended to the pinned transcript. A top-level record of
the same session with no prompt source and that marker ends the turn as
interrupted and advances the queue. A replaced or truncated file is never a
witness. Escape before any answer restores the draft and writes no marker; the
turn and queue stay held until the next authenticated event. Enter written to an
agent PTY resumes a turn waiting for approval.

### Agent hooks, activity and resume

- The agent model has the provider registry (Claude Code, Codex, OpenCode and
  Pi), direct launch and resume arguments, process-name hints and hook normalization. Hook data is event
  evidence only; ingress must establish provider, process and terminal scope
  independently before changing session or turn state. The pure activity model
  orders events for one verified process, separates confirmed approval waits from
  ambiguous checks, orders input responses with hooks, treats exit as terminal,
  fences the last replaced or ended turn when the provider gives its ID, and
  reports when a new conversation generation is needed.
- `api.agent.hook`: each report is checked against trust, the current terminal
  credential and the socket peer PID within the child's kernel-owned PTY session,
  so it works even with the general CLI API off. `cate agent-hook` relays one
  bounded JSON object from stdin and prints nothing on success. A running turn
  contributes to retention and power.
- The hook settings port takes an injected bridge path and explicit provider. It
  edits Cate entries in shared Claude Code and Codex workspace files and installs
  OpenCode and Pi workspace extensions relaying events through the CLI bridge. Publication is
  confined to the trusted workspace, user commands and unrelated settings are kept,
  and only owned dedicated files are removed. Durable preferences (epoch and
  revision): Auto (default, installs when a bridge exists), On (requires a bridge),
  Off (removes entries and disables reporting). Launch applies the policy on the
  serialized trust worker. Enabled Codex launches default its executor to the local
  process unless overridden.
- `agent.activity` / `agent.pollActivity` give a revisioned projection of
  hook-enabled providers on current terminal sessions, keeping an exited state
  while its screen is attached. No provider payloads or credentials.
- Clients can enumerate configured provider IDs and launch one in an existing
  terminal. `serve --agent-profiles` loads a host JSON catalog supplying
  executable, optional `environment` strings and `hook_bridge`, for example
  `{"codex":{"executable":"/opt/cate-tools/codex","hook_bridge":"/opt/cate/cate"}}`.
  Retries use the terminal's ordered launch receipt.
- Conversation snapshots may carry a provider title. Title-only updates keep
  generation, messages and cursor.
- An owner-only terminal caption operation lets a verified title observation update
  the terminal panel without a Conversation client, fenced on trust revision,
  terminal incarnation and generation. Explicit caption edits record
  `titleUserOverridden` durably; older custom captions without an author keep
  their text.
- Codex rollouts: a path-bearing hook can name a reverted rollout
  `rollout-<timestamp>-<thread_uuid>_<rollout_uuid>.jsonl`; the thread UUID must
  match the session and header and the rollout UUID must differ. History can
  extend into a unique, confined plain JSONL predecessor of the same thread and
  workspace with bounded lineage depth and discovery, verified ordinals, byte
  cutoffs and retained prefixes; the cursor is authenticated against the chain. An
  authenticated fork header can cross one explicit parent-thread edge when the
  parent and cutoff match. An unavailable predecessor leaves the current rollout
  readable and retires cursors into the unverified chain. When the active rollout
  disappears, the read may follow exactly one same-basename move into
  `archived_sessions` after checking pinned file identity, header digest and
  canonical workspace; other errors do not allow archive lookup. Resume and usage
  still need active paths. Pinned references:
  [rollout format](https://github.com/openai/codex/blob/rust-v0.155.0/codex-rs/rollout/src/recorder.rs),
  [fork metadata](https://github.com/openai/codex/blob/rust-v0.155.0/codex-rs/thread-store/src/local/create_thread.rs#L32-L58),
  [archive behavior](https://github.com/openai/codex/blob/rust-v0.155.0/codex-rs/thread-store/src/local/archive_thread.rs#L1107-L1150).
- Resume Agent uses the exited terminal's authenticated provider, transcript and
  current workspace and panel bindings. Codex reopens its verified session ID. Pi
  reopens the exact verified session file only if the last on-disk entry matches
  the authenticated active leaf. Each provider's evidence survives runtime restart.
- iOS refreshes the catalog when the screen settles at exit and offers Resume only
  for a trusted exact session. The command uses the displayed confirmed cursor and
  next continuation operation; mobile confirms the replacement terminal before
  switching the screen feed. Failed or uncertain attempts keep the last screen and
  never replay.

## Text editing

Provide open, edit, save, selection, undo, find and replace, wrapping, Markdown
preview, collaborative buffers and conflict handling. Keep view state separate
from buffer state so several panels can show one file.

Use [Automerge](https://github.com/automerge/automerge)'s Rust core for
collaborative text. The engine owns the durable buffer. Each editing
participant has a synchronized replica and its own undo history. Keep the
workspace structure outside the CRDT. Apply local edits immediately,
synchronize through the workspace engine and preserve operation identity across
reconnects. Persist Automerge changes with bounded recovery journals and
checkpoints. A checkpoint does not discard causal history needed by live
replicas or pending edits. Resynchronize before retiring an old history; retain
disconnected unsynchronized edits as recoverable drafts. Bound the journal and
loaded working set separately from Automerge's durable document history.

`api.editor.open` publishes a transient Editor reveal after resolving an
existing panel or creating one. Live document feeds carry the exact panel and
file with a monotonically increasing sequence and a one-based line and optional
UTF-16 column. Initial snapshots and catch-up replies retain each matching
panel's latest position in the current runtime epoch. Reveals do not enter
document mutations, undo or client recovery checkpoints.

### Replica adapter

- Pure text contracts belong to cate-model. The Automerge implementation is a
  private module of cate-foundation with narrow exports. Neither model nor
  client core links it. Native composition creates adapters with explicit
  buffer and participant identities; Automerge may obtain entropy internally.
- Holding a replica grants no file or network authority.
- A trusted seed creates the one shared text object once; joining does not
  recreate the schema. Active actor identity is explicit and restored before
  any edit.
- Local edits are UTF-8 byte splices bound to exact causal heads and UTF-8
  boundaries. Failed or over-limit edits and merges preserve the previous
  state. Actor sequence collisions and cross-buffer merges fail rather than
  silently losing edits.
- Visible bytes, edit bytes, historical operation/change/actor counts and raw
  uncompressed change bytes have separate injected limits under bounded hard
  ceilings. A candidate is checked before adoption. Merge admission counts only
  missing changes, so duplicate or ancestor delivery spends no quota. These
  are admission bounds, not shipping RSS/latency measurements.
- A checkpoint retains causal history; it is not text-only compaction or
  history retirement. Checkpoint contents have no Debug representation.
- Only adapter-generated checkpoints can be recovered. Unauthenticated
  serialized bytes are never admitted. General hostile Automerge decoding,
  append-journal admission and wire synchronization need implementation and
  verification before those inputs are accepted.

Dependency decisions:

- Automerge 0.12.0 is pinned with UTF-8 indexing and without its Wasm or
  slow-path features. Its SHA-2 requirement is unified with the workspace
  SHA-2 pin rather than adding duplicate versions.
- A manifest-only source patch selects flate2's MIT-compatible `rust_backend`
  in place of Zlib-licensed zlib-rs. CRDT implementation bytes are unchanged; a
  generated compressed reference from the original backend verifies decoding
  compatibility. The archive omits its declared MIT notice, so a separately
  pinned canonical upstream notice and its exact origin are retained with the
  source inventory.
- filedescriptor 0.8.3 is pinned unchanged except for aligning both manifests
  to thiserror 2.0.18 and spelling out two descriptor-borrow lifetimes for the
  pinned compiler. thiserror 2.0.18 keeps Syn 2 compatibility with the
  existing Serde derives; newer thiserror 2 releases require Syn 3. Runtime
  behavior and the original MIT notice are unchanged.
- Exact verified archive/patch replay and complete source inventories join the
  source checks. Duplicate-version, security and license policy is not relaxed.

### Native shared file buffer ownership

The file owner composes one bounded native text registry per runtime. Its
native handle grants only the already-authorized workspace root; no client core
or wire method links the adapter.

- Open resolves paths through the directory capability, captures regular-file
  UTF-8 bytes with stable identity, and unifies canonical aliases and hard
  links. Bounded metadata/link traversal avoids opening a FIFO during
  canonicalization; reads stay nonblocking and confined.
- A buffer resource ID keeps its original path. Retargeting an alias never
  redirects an existing participant. External replacement that would link two
  existing owners fails with conflict instead of combining histories.
- Participants branch the validated current CRDT with an explicit actor and
  merge back. Immutable merge proposals leave participant edits owned by the
  caller after rejection or cancellation.
- Disk refresh of a clean buffer edits the same CRDT, preserving identity and
  causal history. A dirty external change retains both current and captured
  external text.
- Resolution binds exact current heads and external content identity and
  chooses reload, keep, supplied merged text, or three-way merge. Three-way
  merge compares draft and fresh disk capture against the accepted disk text,
  combining nonoverlapping line changes and identical edits. A replacement of
  an unterminated final line can merge with a pure append starting at a line
  boundary. Overlap or an exceeded work limit leaves the conflict open. A new
  disk observation invalidates stale resolution.
- File writes require an explicit save.
- Per-buffer limits and aggregate visible/external/history bounds apply before
  adoption. Admission permits one blocking worker and no queued native work;
  cancellation keeps its permit and runtime endpoint until the worker ends.
- Open buffers retain the runtime through idle grace. Closing requires a clean,
  nonconflicting observed version. Owner shutdown closes admission and drains
  work; surviving handles cannot retain or revive the endpoint.

### Private durable buffer recovery

The native file owner publishes a bounded full registry checkpoint before
adopting an open, merge, refresh, resolution or close. Checkpoints retain
causal history, resource/actor identities, disk baselines and captured conflict
text. A baseline distinct from the draft has its own aggregate budget, equal to
the visible-text budget, and counts against the checkpoint limit. A digest-only
checkpoint can recover the base from a matching draft or disk observation;
otherwise explicit manual resolution stays available. Publication writes full
checkpoints, not an append journal.

Authentication:

- Recovery takes its key from owner-private injected runtime data, never from a
  checkpoint or peer.
- A domain/context-bound signature authenticates the whole registry payload
  before entries are interpreted. Each generated CRDT checkpoint has a bounded
  signed envelope; identity, causal heads and history usage are verified before
  decoding. This is authenticated private recovery, not a hostile-input
  Automerge decoder or wire admission contract.
- A first key is sized and signed in memory and written only after candidate
  admission, so quota refusal leaves no partial vault.
- State without its key, a key without its registry, invalid signatures,
  changed keys, malformed state and limit violations fail closed without
  replacing or quarantining recovery evidence into empty defaults.
- It does not defend against rollback by an actor who controls all private
  runtime files and keys.

Publication and startup:

- Publication uses the private atomic JSON store with file/directory sync and
  external-edit checks. An uncertain or conflicting publication blocks further
  writes until restart/reconciliation; the previous memory state and
  participant proposal stay available. Worker cancellation retains native
  publication ownership.
- Startup restores the registry without reloading over dirty text; a later
  explicit open/refresh reconciles disk. Discovery/join by buffer ID supports
  recovered or deleted-file drafts. Closed native handles release their
  checkpoint key with their retained buffers.

Pending: append journal and segmentation, shipping latency/memory
measurements, cross-runtime transfers, key rotation/retirement, disconnected
client draft persistence, selective per-participant undo, incremental
visible-line rendering.

### Connected text buffer commands

The workspace file protocol exposes open, head, immutable capture, splice,
refresh, conflict resolution, save preparation/commit/reconciliation, find and
replace, inverse (undo/redo), head watch, buffer catalog and explicit close.
Commands use the existing workspace device admission.

Splices:

- A splice is evaluated atomically by the engine on a branch for the admitted
  device. A splice against an earlier version the buffer still knows is
  applied at that version and merged with later changes, so concurrent typing
  from one frontier converges as in legacy collaborative editing.
- A splice against an unknown version, and stale replace or undo, are refused.
  Callers observe the latest head before deciding to resend. A lost reply never
  causes automatic replay.

Encoding and read-only buffers:

- New UTF-8 buffers separate one leading byte-order marker from logical text.
  Signed text-registry format 4 stores its presence. Save planning, staging,
  receipt recovery (including Save As), disk comparisons and external capture
  descriptors use encoded bytes. Reload and merge use logical text and adopt
  the observed marker when the external capture becomes the baseline. A legacy
  checkpoint keeps its literal representation and pending save evidence.
- An invalid UTF-8 file opens with a bounded replacement-character preview and
  a read-only head. Save and edit require a writable buffer. Signed registry
  format 5 records read-only mode; registries with only writable buffers stay
  at format 4. An explicit close and reopen admits editing once the file
  decodes as UTF-8.

Captures and close:

- A capture binds buffer ID, causal head and lengths to a connection-owned bulk
  descriptor. Bytes are the current UTF-8 text followed by optional captured
  external text. One recent capture is retained per file service; the release
  method retires it. Control bodies never inline whole snapshots.
- Close retires a buffer at the observed clean head. Other participants can
  reopen it; their old buffer IDs cannot retarget later edits.

Find and replace:

- Desktop finds nonoverlapping UTF-8 matches in a verified capture. Next and
  Previous wrap. Return and Shift-Return work from the Find field, which keeps
  the editor selection highlighted.
- Options: Match Case (on by default; off uses Unicode simple case folding) and
  Whole Word (desktop and runtime share Unicode word boundaries). Options
  combine. Matched ranges keep original UTF-8 offsets.
- Replace binds the capture's causal version and targets one match by byte
  offset or all matches. The runtime recomputes matches on the observed draft
  and publishes all splices as one participant change. Unmatched text keeps
  its CRDT identity. Stale or over-budget operations leave the draft intact.
  Up to 4,096 matches per operation within the edit budget. With Whole Word
  the runtime rejects an offset inside a word. Replacement skips occurrences
  that already equal the requested bytes, so a case-only edit changes only
  what needs it. Without options, replacement is a literal substring match.
- Replace buttons carry the displayed buffer, version, query, options,
  replacement and target. A click submits only from the current Find view
  while its intent still matches. A pre-admission capacity retry keeps the
  exact request and rechecks it against the current settled draft.
- The Find status exposes the match count or search status as an accessible
  label.
- Each view maps its own caret and selection between acknowledged captures,
  using unchanged lines as anchors and then comparing Unicode scalars within
  changed sections. A bounded comparison falls back to shared prefix/suffix for
  larger rewrites. Mapping uses captured text only.

Undo and redo:

- A revision-bound inverse command reverses a confirmed change authored by the
  admitted participant. It identifies surviving inserted characters by CRDT
  identity, so later peer insertions survive. Restoring deleted text requires
  unchanged surrounding anchors and affected range, and refuses a competing
  deletion in retained history. The accepted inverse records its target in the
  durable change; reversing an inverse is redo. Each inversion examines at most
  8,192 operations in its target and uses the edit and history budgets.
- The desktop session keeps bounded per-buffer undo and redo stacks of
  acknowledged changes for the current workspace and device, across
  reconnects in that scope. A target moves only on acknowledgement. An
  uncertain text mutation drops the affected history. A new edit clears redo.
- Pending: editor keyboard bindings for undo/redo and undo-stack presentation.

Session behavior:

- The desktop session drives one editor command at a time alongside document,
  terminal and file work on the same control connection. The pure controller
  correlates replies, validates capture metadata and UTF-8, and releases bulk
  resources after download.
- A disconnected queued command reports that it was not sent. A command handed
  to transport keeps its intent with unknown outcome and is never replayed.
  Callers can inspect the head or reconcile a durable save operation.
- Desktop retires prepared writes and retryable acknowledgments when the file
  control attachment changes, including a replacement in the same runtime
  epoch. Recapture exposes the retained save journal; an unverified save
  offers Save failed, Retry.

Head watch:

- One long poll per connection compares the full observed head, so conflict,
  save-state and persistence-health changes wake the observer without a
  splice. The owner keeps only current metadata per buffer. A waiting observer
  uses no text worker or bulk slot. A returned head is the latest observation,
  not an event history.
- The desktop watches one buffer alongside commands, coalesces observations and
  retires the watch on disconnect or close. On capacity exhaustion it holds the
  observed head and retries only the read-only poll with bounded exponential
  delay. It never downloads text or replays a write automatically.

Disk reconciliation:

- One runtime loop checks one open buffer per 500 ms, round robin, using the
  confined worker. No checks run without open buffers. A busy worker is
  skipped; a pending save keeps control of its file.
- Unchanged disk captures do not rewrite recovery state when the buffer still
  agrees with the last reconciliation. An unchanged peer reopen joins the
  retained draft without rewriting its checkpoint.
- When edits or undo return a conflicted buffer to its accepted baseline, the
  next check adopts the external content and clears the conflict. Divergent
  dirty content keeps its conflict evidence.
- Missing and unavailable observations are ephemeral head metadata and keep
  the last accepted buffer and baseline. The runtime verifies a path is absent
  before reporting it eligible for recreation. A dangling symlink at the path
  is unavailable.
- On reconnect Desktop captures the buffer previously admitted for the editor,
  keeping the draft and its Recreate action available if the file is missing.
  A newly opened editor resolves its supplied path.
- The runtime also watches canonical parents of open buffers with Notify, which
  catches atomic replacement. The owner coalesces relative paths and bounds
  overflow recovery with the same worker. A new or replaced parent watch
  schedules a confined recheck after registration. Nonrecursive watches stay on
  surviving ancestors; a structural change at an interested parent or a backend
  rescan triggers debounced re-registration and reconciliation, so a missing
  parent can reappear without waiting for the periodic retry. The rotating
  check covers lost events and failed registration.

Buffer catalog:

- A compact catalog lists retained buffers, including recovered drafts without
  a source file. One request returns one page ordered by buffer ID. A
  continuation binds the runtime epoch and last ID; pages are observations
  affected by concurrent opens and closes.
- Entries carry the retained path and disk, dirty, conflict and save
  indicators. No text, no file reads, no buffer opens. Clients capture or
  watch a discovered buffer by ID.

### File listing watches and entry mutations

These file-service operations serialize with the text owner where they touch
open buffers.

Each canvas Files panel is its own Files view with its own listing, workspace
search, editor watch and path watch. A connection holds at most
`MAX_FILE_VIEWS` (8) of each: listings and searches are keyed by ID and fenced
per ID on close, and listing, text and path watches each take one of eight
pending slots, refusing more as a conflict. The control connection allows 32
requests in flight, so the long polls of eight views leave room for ordinary
requests. Desktop's document session keeps one lane per view and never reuses a
view on a connection; a closed view's lane closes its listing and search,
cancels its watches and retires once all settle. Leaving a workspace gives
editors that are opening or confirming an action two seconds to finish.

- `files.watchListing` watches a connection-owned listing. Native
  nonrecursive hints are shared by directory identity and coalesced; bounded
  confined metadata checks reconcile missed hints. A changed response stays set
  until the caller opens a fresh cursor. Closing, replacing or disconnecting
  retires the poll. Native Files starts watching after the first page while
  visible. It observes membership; open buffers reconcile contents.
- Desktop refreshes other expanded folders through one serial advisory cursor
  for the workspace. Its results can update cached rows, but never replace the
  active listing or its mutation receipt. An action on a cached row must still
  obtain a live listing of that folder.
- A disappeared directory or an ancestor replaced by a regular file
  invalidates the listing. An exact page retry uses the cached page while the
  listing is current; after a confirmed change, cached-page retry and
  pagination return `Gone`. Fresh list, read and scoped search under a
  regular-file ancestor report the descendant gone and can be retried after
  the directory is recreated.
- `files.watchPaths` gives bounded file observations. A missing preview path
  keeps hints from an existing unaliased ancestor. Each recheck observes
  through the current workspace capability and registers the closest available
  parent within a bounded search. Replaced roots or aliased watch directories
  cannot register.
- `files.createDirectory` takes the displayed workspace-relative parent and one
  native name, creates an owner-private directory exclusively through the
  parent descriptor, syncs the parent and returns the joined path.
  `files.createFile` creates an empty regular file exclusively and syncs file
  and parent before acknowledging. Missing or aliased parents and occupied
  names are explicit errors. Files uses one inline name prompt for New File and
  New Folder, refreshes the parent, shows failures beside the directory
  controls and exposes loading/empty/failure status to Accessibility.
- `files.renameEntry` renames a regular file or directory within one displayed
  parent with an atomic no-overwrite rename through the parent descriptor. It
  serializes with text edits and saves, refuses affected drafts and pending
  saves, and retires affected clean buffers before publication. If publication
  is refused and the original still matches the prepared identity, those exact
  buffers return to the persisted catalog. An error after the native move
  leaves old IDs retired.
- Rename and Move can carry the exact connection-local source page; Desktop
  Files always does. The file owner accepts an observed Rename or Move only for
  a listed file or directory with native identity, and the text owner rechecks
  identity and directory observation before publication. Callers addressing a
  path explicitly can omit the observation.
- `files.removeEntry` (legacy Files Delete) permanently removes one regular
  file, directory with contents, or symlink. It never moves to the Trash. The
  runtime prepares the entry through its parent descriptor, unlinks symlinks
  inside a removed directory without following them, and syncs the parent. A
  symlink is removed by its own lstat identity, never its target. It
  serializes like Rename. An observed request binds the listed identity
  (listings carry a symlink's own identity) and directory observation. Desktop
  asks `Delete "name"? This cannot be undone.` from the row menu or
  Command-Backspace on the tree cursor row. Symlink rows offer Delete and the
  Copy Path items and are never opened or followed. Rename, Move and capture
  refuse symlinks.

Notify 8.2.2 (CC0-1.0) is used for watches. Its exact Linux dependencies
Inotify 0.11.5 and Inotify Sys 0.1.8 are ISC. Cargo.lock pins the registry
archives and upstream notices are retained under `docs/licenses/`. The two
macOS framework archives omit license files; the notice generator uses the
digest-pinned license from their published source revision.
[Notify](https://crates.io/crates/notify/8.2.2)
[Inotify](https://crates.io/crates/inotify/0.11.5)
[Inotify Sys](https://crates.io/crates/inotify-sys/0.1.8)
[Objective-C framework license](https://github.com/madsmtm/objc2/blob/7b1abfd750a2cacaea71d6a56ecfb83cb7de560b/LICENSE.md)

### Native existing-file save transactions

A separate confined writer, explicitly composed by the file owner, performs
saves. Read capabilities and CRDT replicas grant no write authority. There is
no ambient write fallback.

- A save binds exact current CRDT heads, the disk baseline and a persistent
  per-buffer operation counter. A reused counter requires the same original
  request/receipt; retired operations cannot execute again. A pending save
  freezes owned mutation; participant proposals stay independently owned.
- A signed durable intent precedes staging. A separate durable started flag
  precedes the first write attempt; a repeated started operation only observes
  and reconciles, never writes again.
- The writer creates an owner-private same-parent directory with a plan
  marker, writes and syncs a complete replacement, and atomically exchanges it
  with the target. It never truncates the target or follows a target/staging
  symlink. The preimage stays staged. Post-exchange checks verify the expected
  original and current replacement; directory sync precedes marking the new
  baseline committed. The committed record precedes removing the verified
  preimage; intent retirement follows cleanup.
- The local recovery registry format 2 carries save metadata and reads format 1
  records without it. Wire compatibility is unchanged.
- Exact retries observe journal/artifacts and never exchange twice. Explicit
  reconciliation can finish a verified publication or abandon verified
  uncommitted staging. Restart never replays file writes. Unexpected
  preimages, changed parents, partial staging and uncertain I/O keep the
  journal/artifacts and report that reconciliation is needed. No definitive
  no-write claim is made once staging begins. Filesystem checks are
  observations, not a global transaction with noncooperating writers.
- Replacement preserves ordinary permission bits, clears privilege bits and
  requires write access to the original. It affects the owner's canonical
  path; other hard-link names keep the old inode and become distinct files.
- Accepted unsaved CRDT history stays in private recovery throughout.

Recreate and Save As:

- Recreate saves to the buffer's original missing path with the same heads,
  baseline, counter and journal. A fully synced staged inode is linked into
  the original parent without overwrite. The staged link stays until the
  receipt is recorded, so restart reconciliation verifies inode identity
  rather than accepting an unrelated file with identical bytes. Recreated files
  use mode 0600. As in legacy ConflictBanner, the editor shows "Deleted on
  disk" with Dismiss and Save to restore when the source is observed missing;
  the action binds the shown text and its revision like Save, also while that
  text is still on its way to the runtime. Later typing stays unsaved. Another
  participant's edit or a file at the path retires it. Automatic recreation is
  unsupported.
- Save As is a create-only save to an explicit destination. Source buffer,
  baseline, conflict evidence and history stay bound to the original path. The
  receipt names the new file so the client opens a distinct buffer. Exact
  retries bind destination and operation. The target must be absent with an
  existing confined parent, unless `create_parents` is set: then the editor
  offers Create Copy and Folders, prepare changes no entries, and the
  transaction publishes a missing subtree under the verified existing ancestor
  without replacing a competing entry. Recovery checks the staged file
  identity before accepting publication.
- Overwrite requires explicit confirmation bound to the destination byte length
  and SHA-256 from an admitted preview. It reuses durable atomic exchange,
  rechecks destination content and identity before publication and keeps the
  preimage.
- A pending Save As reserves its canonical destination (including hard-link
  aliases) against open buffers and other Save As operations. A pending
  ordinary save reserves its observed preimage until retired. Disk
  reconciliation and save preparation enforce reservations against the
  currently observed inode.

Editor save behavior:

- On macOS the focused editor binds Command-S and Command-Shift-S to Save and
  Save As. As in legacy SavePathDialog, Save As is a dialog with a File name
  field, Cancel and Save; a taken name asks "Replace it?" with Cancel and
  Replace, and missing folders are created. Invoking Save As again focuses the
  open field and keeps its draft.
- Find and Replace are the editor's own panel (Command-F, Option-Command-F, as
  in legacy Monaco); Shift-Command-F stays Find in Files inside the editor.
- As in legacy ConflictBanner, a disk conflict offers Reload, Keep mine and
  Keep both. View diff is pending: Rust has no merge view.
- Save carries the displayed attachment, draft and baseline. It can be queued
  while the editor's own edit is in flight or awaiting a busy retry;
  acknowledgment of that edit can advance the Save's causal head. Later
  typing waits until the save has ended. A busy retry must still match causal
  head, baseline and next operation. Save As after a busy response resubmits only
  while the same attachment, source revision, baseline and next operation are
  current; later typing does not stop it. Save As opens its dialog also while
  typed text is on its way to the runtime, and gives the keyboard back to the
  editor when the copy is written.
- After Save As the Editor changes over to the new file with the same view, so
  the keyboard, the cursor and later typing stay. Undo starts empty there. The
  panel's title becomes the file name. The Editor keeps the source view for a
  Markdown file, where Electron changes to the preview, because typing that goes
  on would lose its keyboard. It stays on the source for a PDF or Office name.
  Save As to the Editor's own file is an ordinary save. A worktree's Editor takes
  the destination relative to its checkout. Pending: binding the panel to the
  worktree of a destination outside its own checkout.

Pending: full directory-sync fault injection, manual recovery of divergent or
partial artifacts, ownership/ACL/xattr preservation.

### Editor components and highlighting

Use GPUI Kit's basic editing components for input, selection and visible-line
layout, with Cate's buffer adapter as the text authority. Keep component-local
text synchronized with the shared buffer without a second save or undo
authority. Render visible lines and update layout incrementally.

Use [Syntect](https://github.com/trishume/syntect) for lexical highlighting in
source views, diffs and Markdown code blocks, with its pure Rust `regex-fancy`
backend and default features disabled. Bundle precompiled syntax definitions
and load them on demand. Cache line-start parse states, invalidate from the
edited region and highlight in cancellable background jobs with bounded work
per update. Long lines, files beyond the budget and unknown languages render as
plain text while editing stays responsive. GPUI Kit editing and Markdown use
this path without enabling their language-server or Tree-sitter facilities.

Highlighting supplies colors only. Do not run language servers, semantic
indexing, diagnostics, completion engines or background project parsing.

## Documents and previews

Support Markdown (`.md`), images and PDF inside Cate. Source views use the
syntax highlighting above. Word and other Office rendering are out of scope.

Open in Default App (Files list and search, for supported Office extensions and
PDF) is an explicit authorized export to a client-local temporary file, and
works for remote workspaces through the file service:

- An owned file read binds the selection to the current attachment. Desktop
  stages the verified bytes under its private device root and launches the
  system opener with that path. PDF exports also check the captured header.
  The workspace original is untouched.
- Exports use the 8 MiB read limit. The device keeps up to 16 copies per app
  run, removes them on exit and reclaims reserved files from an interrupted
  run under an exclusive lease before the next export.
- The device runs one staging/opener task at a time; workspace controls stay
  available. Device shutdown joins the task before removing the copy.

### Markdown

Render Markdown natively with GPUI Kit's Markdown components: headings,
paragraphs, lists, tables, task lists, block quotes, links, images and fenced
code (Syntect). Resolve local resources through workspace file authorization
and virtualize large documents. Source and preview share the buffer and update
incrementally.

- Opening saved Markdown starts with the split preview visible. A recovered
  draft or an open directed to a source line starts in source. Visibility is
  local to the editor attachment; switching files or reopening uses the new
  attachment's default.
- Document-relative file links open through Files. The click binds to the
  displayed text snapshot and current attachment. The worker resolves parent
  components within the workspace root and percent-decodes each component,
  preserving exact native Unix filename bytes. The runtime authorizes the open
  through the same confined path as a Files selection. A retired preview
  cannot switch files.
- HTTP and HTTPS links enter the workspace Browser through its normal panel and
  tab path. The worker checks the normalized address against the proposed
  Browser operation first. Loopback addresses use the Browser's workspace
  routing.
- Document-relative PNG, JPEG and static WebP images load through the
  authorized file service with watched paths. Limits per image: 512 KiB
  encoded, 1536-pixel side, 1,048,576 pixels total. WebP preflight checks the
  RIFF extent, single frame and declared dimensions before decoding
  ([RFC 9649](https://www.rfc-editor.org/rfc/rfc9649.html)). At most four images
  are retained. A replaced draft or path observation retires captures and
  decodes.

Standalone images: opening a listed PNG, JPEG or static WebP in Files uses the
same capture, path observation and bounded decoder, with no text buffer.
Replacing or closing an image releases it from the texture atlas. As in legacy
FilePreview, the image fits the panel with no toolbar.

#### Mermaid and math

Render Mermaid diagrams and math in on-demand Servo surfaces using bundled
[Mermaid](https://github.com/mermaid-js/mermaid) and
[MathJax](https://github.com/mathjax/MathJax), under the same visibility, input
and resource policies as other preview content.

- Generated diagram links route through the preview's navigation owner.
  Mermaid strict mode can still emit an SVG anchor, so links are made inert
  before attaching generated SVG. The offline candidate fixture verifies
  flowchart, sequence diagram and source fallback with local assets only.
- The opt-in browser host control pipe verifies the pinned stage, grants each
  diagram a fresh document origin and serves bounded ranges from its source
  and the renderer's local scripts. A close is bound to the exact origin and
  cannot release its replacement.
- Desktop admits the block through its trusted attachment and retires reads
  from an older attachment after reconnect. The selection compares the parsed
  fence and source snapshot before opening renderer resources; the decoded
  fence language selects the renderer and the original fence span is kept.
- As in legacy, each Mermaid fence in a visible trusted preview renders without
  a button, once per fence and attachment. Closing, replacing the draft or
  reattaching retires it. Source stays visible
  if the host or renderer is unavailable. The result shows on the selected
  fence.
- In an app bundle with `Contents/MacOS/cate-browser-host` and an admitted
  `Contents/Resources/diagrams` stage, a valid selection launches the private
  host on demand. The host verifies the stage before reporting readiness, and
  can verify `Contents/Resources/pdf` in the same process. A stale selection
  leaves an unopened host untouched.

Pending: native preview surface, release packaging.

### PDF

Render PDF with bundled [Mozilla PDF.js](https://github.com/mozilla/pdf.js)
inside Servo, reusing the browser host, page lifecycle, surfaces and input.
PDF.js interprets and draws; Servo runs the viewer. No separate PDF engine or
browser-native PDF plugin.

- Ship a Cate-styled viewer, worker, fonts, character maps and decoder assets.
  Load the viewer only when a PDF opens and load pages around the visible
  range. Support navigation, continuous scrolling, zoom, fit-to-width, text
  selection/copy, search, links and password-protected documents. Editing,
  form submission and annotation authoring are out of scope. Embedded document
  JavaScript is disabled.
- Serve the viewer from an isolated application origin with no website
  cookies or credentials. Deliver bytes through an authorized document-scoped
  endpoint with byte ranges, granting only that document. No CDN. External
  links use the normal navigation policy.
- Cancel obsolete renders after scroll, zoom or close. Bound page canvases,
  decoded images, worker memory and textures; release them when the view
  closes. Keep parsing and rendering off the GPUI event loop.

Resource route:

- The host's private launcher connection opts into PDF resource mode with the
  pinned offline asset stage. It captures an admitted document snapshot from
  the pipe and issues an opaque `cate-pdf` origin, serving bounded ranges from
  that document and verified viewer assets. External URLs and cross-origin
  access are rejected. The private route never uses the workspace network
  connector.
- The launcher exposes explicit open, range-read and close. Close must carry
  the exact origin (private browser bootstrap version 3); a stale close is
  rejected and the replacement stays readable. A cancelled partial transfer
  closes its pipe and releases the capture. Workspace close releases its
  snapshot.
- The rendering path uses a dedicated offscreen WebView with a
  document-scoped HTTPS origin, served from the private resource reader, with
  unrelated loads denied.
- Native PDF frame pulls reuse frame geometry and sequence records with a
  distinct opcode pair; the payload is the capture token. Browser and PDF
  pulls share one presentation generation lane and frame lease. A PDF view
  owns the lane until the next presentation or capture close. The host keeps a
  published surface alive until its sequence is released.

Files PDF preview (clicking a listed PDF):

- `files.pdf.capture` on the admitted control connection requires the current
  directory listing, an exact regular PDF entry and a valid header. The runtime
  keeps the capture in an unlinked file and publishes it over the backpressured
  bulk protocol. One capture of up to 32 MiB per control session, under a
  shared 64 MiB runtime limit and the resource-count limit. Other read, upload
  and bulk limits are unchanged.
- Desktop receives into an unlinked file-backed sink, verifies length and
  digest, validates the header and uploads the exact length to the host
  capture on the shared brokered host, then paints the copied surface in its
  preview. The viewport generation scopes wheel, click and keyboard input.
  Closing the PDF and attachment retirement close the capture. The development
  bundle enables the route after verifying the exact host and asset manifest.
- The capture is immutable across file replacement. Stale listings and
  cross-kind retries are rejected; the ticket is revoked after release and
  disconnect.

Large documents:

- The pinned interceptor buffers each complete response. The native adapter
  limits full responses to 8 MiB and ranges to 1 MiB. The Servo Net overlay
  provides response headers before demand, one outstanding byte credit,
  short-read errors and cancellation through FetchThread and the resource
  thread; a private native overlay connects that demand to JavaScript pulls.
  ([Servo Net fixture](../fixtures/servo-svg-alignment/pull-interceptor.md),
  [native PDF fixture](../fixtures/servo-svg-alignment/pull-native.md))
- The pinned PDF.js worker allocates a document-sized typed array even for
  range loading, lets a two-byte substream retain the whole backing array, and
  can request the full document for recovery, export, save and signature
  extraction. Measure host, renderer and worker memory, cumulative buffering
  and cancellation before raising either limit.
- A large read-only preview needs two separately testable pieces: viewer
  bootstrap of `PDFDataRangeTransport` from an exact initial `206` range (with
  observable immutable length, range lengths and cancellation), and a worker
  store shared by substreams and clones with finite resident and in-flight
  bytes and bounded contiguous reads. Full-document operations need explicit
  outcomes before enabling it.

Release acceptance: validate the bundled PDF.js build inside the pinned Servo
version with scanned and text PDFs, embedded and CJK fonts, transparency, large
documents, search, selection, encrypted files, worker startup, offline assets
and repeated open/close. Implement required web-platform integration in Servo.

Pending: remaining PDF controls and rendering acceptance (shipping gates),
large-document preview.

## Browser

Use [Servo](https://servo.org/) directly through its
[Rust embedding API](https://doc.servo.org/servo/struct.WebView.html) in a
separate browser host, for websites, PDF viewing and web-rendered previews.
Implement required embedding and web-platform features upstream in Servo. Keep
Cate's integration a narrow adapter to its pinned engine version.

### Ownership and process structure

- The workspace engine owns logical tabs, navigation intent, history, bookmarks,
  saved passwords and authorization of agent operations.
- The selected driving client owns live page execution. Its browser host owns
  Servo instances, page resources and the browser event loop. Run one host per
  workspace on each client, shared by that workspace's pages and previews.
- Cookies and website storage remain isolated per workspace on each client
  device. They are not automatically synchronized between devices. Downloads
  and uploads pass through the workspace's authorized file operations.
- GPUI owns panel placement, canvas transforms, chrome and input dispatch. A
  browser host can stall or crash without synchronously blocking the canvas.
- Saved passwords live in an injected vault, one item per login named by
  browser profile id, exact origin and username. On macOS the vault is the
  default keychain (generic passwords of service
  `com.cate.app.browser-passwords`); tests use a memory vault or a private
  keychain file. Logins match the exact origin. Workspace clients list,
  look up and delete origins and usernames. Only a client on the runtime's
  host may reveal a password, to fill a page it drives, or save one from a
  page it drives; the Passwords tab shows none. No caller method exists.

#### Logical tabs

- A browser panel starts at the new-tab page or a supplied initial URL. Typed
  document operations open, select, pin, close and navigate tabs. Tab IDs
  increase within the panel and survive runtime restart. Closing the last tab
  creates a fresh new-tab entry. Generic panel replacement preserves tab state.
- Navigation checks the exact tab ID and expected navigation generation.
  Navigation clears the title. A title is stored or cleared for one
  generation; older-generation updates are rejected.
- A title report is one document operation carrying the reporting
  connection's page lease, validated at the mutation's exact document head. It
  uses the ordinary journal; a retry of a committed operation is acknowledged.
  After a title operation advances the head, the driver needs a new lease;
  older queued reports still decode but need a current lease.
- The engine advertises these operations independently of renderer readiness.
- Each panel stores a viewport: Compact (default for existing documents),
  Mobile and Desktop (fixed dimensions) or Custom (both integer sides
  validated). The edit compares the displayed setting. Applying it to a live
  surface follows the renderer.

Desktop panel:

- Canvas and dock can create a Browser panel and edit tabs through the
  admitted document session. Selection is personal to the view. Each close
  control targets its tab and preserves other displayed tabs.
- Opening a tab selects the ID assigned by the exact workspace change for that
  view's request. Intervening projections or a peer opening the same address
  leave the selection alone. The intent survives reconnect to the same epoch.
  Explicit selection or a newer queued open retires pending automatic focus.
- The address editor binds workspace epoch, tab and displayed navigation
  generation, submits on Enter or Go, treats bare domains as HTTPS and
  `localhost`, `127.0.0.1` and `[::1]` as HTTP when no scheme is given.

#### Page driver lease and visits

- A connection declaring `pageDriver` can claim a lease for one exact tab and
  document revision. At most one live connection owns it. Release and reclaim
  issue a fresh generation; disconnect retires it; a different revision needs
  a fresh claim.
- The runtime uses the lease to authorize driven history visits and takes the
  URL from the matched logical tab. The desktop session exposes explicit
  claim, release and visit commands, admits them against its confirmed
  document and reports interrupted commands without replay. Manual history
  recording stays available.
- A history-capable host marks its frame receipt with a successful
  main-document load for the current exact URL. An automatic visit follows a
  confirmed local address submission or a confirmed navigation adopting a
  foreground top-level document; the admitted frame receipt is the load
  evidence. If viewport demand changes before submission, the replacement
  needs its own receipt. A visit submits once under the current lease;
  repaint, viewport change or frame retry cannot consume a navigation twice.
- A title-capable renderer includes the bounded UTF-8 title with its numbered
  successful main-document frame, including a new frame for a title-only
  change. The foreground view admits the title with the exact frame and gives
  an outstanding visit priority so its lease stays current. A visit can use the
  admitted title. Later changes use the leased title operation through the
  driver's explicit report command; the runtime checks the lease through the
  document actor and uses a reserved author for the feed event. A report is
  retired with unknown outcome on disconnect. An empty observation clears the
  title. Hosts without titles can still record load-confirmed visits.
- Native title acceptance requires a title-only page change without reload or a
  second visit. Page actions have separate acceptance gates.

#### Bookmarks and history

Bookmarks live in the runtime's private `browser/bookmarks.json`:

- Typed list, add and remove for admitted clients; newest first; idempotent
  mutations keyed by exact URL. One bounded native worker verifies the file and
  serializes atomic writes. A corrupt file stays in place and returns an error.
  The 512 KiB limit leaves room for the list in a control reply.
- One bookmark poll per connection returns the snapshot when its content cursor
  differs, or empty after 25 seconds. Mutations notify pending polls after
  publication. Polls share a disk recheck at most once per second to observe
  manual edits.
- The desktop session opts into the feed on its control connection and issues
  one add or remove at a time. Client core clears the snapshot on disconnect
  and resubscribes without a cursor. Unknown-outcome mutations are reported and
  never replayed. The Browser panel's Bookmarks submenu and star use this feed.

History lives in `browser/history.json`:

- Record a visit, query by URL or title, remove an exact URL, clear. Visits
  merge by exact URL, keep the latest nonempty title and increment a count.
  Queries return at most 32 newest matches. Retention keeps at most 2,000
  entries and a 512 KiB aggregate record budget, evicting oldest first. Same
  worker and durable publication as bookmarks.
- Each query carries a cursor for its snapshot. One history poll per
  connection waits for a different cursor; polls share a once-per-second disk
  recheck and see committed changes and manual edits.
- The desktop runs one short history operation alongside the change poll.
  Replacing or closing a search cancels pending reads. Edits and change
  notifications refresh the active search. Retry History resubmits after a
  read failure. Reconnect to the same workspace and device identity repeats the
  search, clearing old results until the new page arrives; a different
  endpoint or device discards it. Unresolved mutations are reported, never
  replayed.

Library UI:

- History confirms a workspace-wide clear, which applies to the whole store
  even when a search hides entries. Leaving History or a new search cancels the
  confirmation.
- Row removals, Add Bookmark from History and Open carry the displayed list and
  row index. The view checks the current section and visible bookmark page;
  the session checks section and exact list before deriving the URL (and title)
  and submitting. A new query, refresh or navigation retires the old rows.
- Open uses the workspace browser layout edit and accepts bounded HTTP/HTTPS
  URLs without embedded credentials. The Library closes after the projection
  confirms the edit; a rejected edit keeps it open with an error.

Pending: automatic history recording from the browser host.

#### Downloads

The runtime owns completed download packages under `browser/downloads`: up to
64 per workspace, 16 MiB each.

- Prepare: session-local upload number, source URL, display filename, byte
  count and SHA-256. A tab-attributed download needs the current page driver
  lease (workspace epoch and revision, tab ID, navigation generation); the
  revision stops a recreated panel inheriting an old origin. Attribution
  survives tab close; the record stores the origin, not the lease. Untagged
  uploads are valid. An exact retry returns the existing grant. A newer upload
  releases the previous reservation only after its own admission succeeds.
- Transfer and commit: bytes arrive in bounded bulk chunks into a private
  unlinked file. Only the preparing connection can commit after verification.
  Commit copies and verifies the snapshot, stages payload and metadata together
  privately and publishes the pair under an opaque ID. Retrying the latest
  commit returns its receipt. The next write recovers abandoned staging.
- Read: records list newest first, with a cursor poll (disk checks coalesced,
  fresh snapshot after mutations). A session-scoped bulk read ticket captures a
  private unlinked snapshot after checking length and digest, streamed from
  offset zero under ticket and worker quotas. One read publication per
  session; a native read running after cancellation keeps its lease until it
  exits.
- Remove by ID durably detaches before deleting; the next listing, retry or
  write finishes interrupted cleanup. Existing tickets keep their snapshot.

Desktop session (no operation with an unknown outcome is ever replayed):

- Upload of a caller payload or an open regular file. A file is hashed on a
  native worker with a bounded reader, its handle kept through grant
  validation, and transfer verifies prepared length and digest before commit,
  so a file modified mid-transfer cannot commit under its old manifest. The
  session checks the grant and the returned record. An interrupted transfer
  leaves no record; a lost commit reports unknown and needs an explicit
  refresh. Byte-buffer APIs are limited to 2 MiB; file paths and
  direct-to-file saves support the package limit.
- The list is refreshed once or followed by one poll, resumed on reconnect to
  the same endpoint and device. A local mutation acknowledgement retires the
  older poll. Disconnect clears the cached list, unclaimed bytes and selection.
- Read: the descriptor must match the record's size and digest; bytes are
  returned after bulk verification, then the ticket is released.
- Save to an explicit local destination: the private staging file is verified
  on the destination filesystem and published atomically. An existing
  destination stays. Disconnect before publication leaves it vacant; after
  native publication starts the outcome is reported unresolved.
- Cancel works before native publication or commit begins, releasing the
  ticket (draining a pending grant first). The connection and watch continue.
- Progress shows bytes flushed to the sink (reads, saves) or acknowledged by
  the runtime (uploads). Verification, publication and commit report
  separately. Cancellation and completion clear progress.

Pending: browser-host download delivery, progress and cancellation; downloads
desktop UI.

### Rendering and input

Integrate Servo's rendering context with GPUI through a Cate-owned surface
adapter. Render into owned offscreen targets and transfer completed frames
across the host boundary with platform GPU resource sharing and explicit
completion synchronization: IOSurface/Metal on macOS, shared Direct3D resources
on Windows, DMA-BUF with explicit synchronization on Linux. Copy on the GPU
into application-owned surfaces; no CPU readback in the display path.

Use a bounded surface pool with frame generations, completion synchronization
and explicit release after consumption. Present the newest completed frame and
keep the last valid frame during stalls. Neither a browser response nor
unfinished browser GPU work may block a canvas frame.

#### Renderer build

The renderer is product code in `cate-browser`: `src/servo/host.rs` serves the
private control protocol and `src/servo/frame.rs` with its `frame/` modules
drives Servo. Servo features compile only in a composed candidate, so the
repository workspace and the desktop never link Servo. A reviewed host build
reproduces the audited v4 composition from pinned archives and patches (lock,
patched Servo source evidence, first-party digests), repins the yanked
`pin-project-lite`, then replaces first-party crate sources with a repository
commit. Archive digests, the license review and the eight-target cargo-deny
audit of that lock stay mandatory. Changes to first-party manifests need a new
composition and audit. See the
[approved candidate](../fixtures/servo-svg-alignment/release-source-evidence.md#approved-servo-release-candidate).

The isolated renderer acceptance runs the host with
`--servo-frame-probe --profile <private-directory>`: it requires an HTTP
request to its private IPv4 endpoint and two exact RGBA samples from one 64 by
64 frame. The loopback server is tested with `rustc --edition 2024 --test`
against `servo/frame/loopback_page.rs`.

#### macOS surface transfer

- A CGL framebuffer blit fills a BGRA IOSurface with explicit producer
  completion, sent over a private Mach send right with kernel-authenticated
  child identity and imported into Metal. The launcher controls endpoint
  inheritance for a single producer
  ([native transfer fixture](../fixtures/browser-surface/launch/README.md)).
- An embedded application XPC broker launches the host through the normal
  profile and nonce bootstrap and reaps it after pipe EOF. Startup has a
  15-second aggregate deadline (signed-code validation plus two bounded XPC
  exchanges). The serialized profile slot keeps the exact owner of a pending
  startup when a caller cancels; a replacement consumes an unrelated failure
  and starts its own host.
- A frame number agrees across control pipe and Mach message; the host refuses
  another pull until the exact release. Keep launcher isolation, frame
  ownership and the GPUI consumer independently testable.

#### Page frames

- The page control record carries a host-local navigation generation, the
  physical viewport and the requested URL. The macOS workspace worker owns the
  broker and control pipes and passes the authenticated IOSurface and frame
  grant to GPUI, which copies into Desktop storage. Only the completed copy
  acknowledges the producer's frame. The canvas checks that the same
  attachment, panel, tab, navigation and viewport still want the result.
- Once a pull admits a generation, later pulls for it must keep its canonical
  URL; a new viewport may reuse it. An older generation, or a reused one with
  another URL, gets Stale without asking Servo.
- If the WebView commits a different top-level URL, the pull returns the
  bounded canonical URL without sequence or grant. Desktop checks attachment,
  tab, epoch and demand, submits the guarded navigation edit and adopts only
  after exact acceptance and confirmation of the URL and generation. Adoption
  keeps the current WebView. The worker holds the offer while the canvas
  retires its old request and measures the replacement, if the same panel stays
  visible on the same foreground attachment. If the host can no longer adopt,
  Desktop requests a fresh frame for the confirmed URL.
- Each new visible demand requests a complete snapshot; later pulls use the
  change-only operation and keep the last copied frame while the host reports
  no repaint (no sequence or surface in that reply). An unavailable snapshot
  can be requested once more with the exact original request. Each exchange has
  its own deadline. Busy grants no frame and leaves the pipe usable.
- Servo can request a paint before load completion. If completion arrives
  without a new frame notification, the host requests Servo's display-list
  readiness fence for the matching URL before exporting. A new load or
  viewport clears the remembered paint.
- One pull and copy outstanding per session. Hiding stops new pulls; stale
  imports can be released before reaching the GPU. The canvas shows a pending
  first frame; a terminal failure offers Retry for the exact visible demand,
  which attaches a new viewport demand to the same confirmed tab and
  navigation. Failures or Retry for a retired demand are ignored.

#### Page networking and profile

- Page mode uses a mandatory pre-TLS dialer for HTTP and WebSockets, supplied
  by the pinned Servo patch before the WebView starts. The private dial record
  carries the original scheme and canonical authority with explicit port. The
  client broker gives each child its own authenticated local listener. Desktop
  opens matching loopback connections through the current control session;
  dropping the control or listener retires the streams. Servo keeps the
  original URL for HTTP authority, TLS, cookies and WebSocket negotiation.
- The connector admits loopback only. Public address resolution and upstream
  proxy policy remain open.
- Routed pages store persistent cookies, localStorage and IndexedDB in the
  injected private workspace profile. Host replacement closes the control pipe and
  waits for orderly exit within the shutdown deadline; the profile lock stays
  held while Servo shuts down. The routed host enables Servo's IndexedDB
  preference and gives its client-storage service a persistent profile.

#### Input

- Canvas zoom scales presentation independently of the page's layout viewport.
  Desktop maps wheel input and an unmodified primary click into the viewport of
  the painted frame. Both ends of a click must belong to the same painted page
  generation. The worker waits for the outstanding frame release, rechecks the
  demand and sends a complete press and release. The host advertises click
  support before Desktop sends it.
- The focused page receives UTF-8 key text and named editing keys from a
  bounded press-order queue for the exact focused page; the host sends complete
  key down/up after any frame release. The macOS adapter uses AppKit characters
  for printable keys and the layout to identify shortcut keys. Platform
  shortcuts and IME composition keep their Desktop handling.
- A viewport size change for the same page keeps panel focus and retires queued
  input for the old viewport. New input needs a frame painted for the new
  demand.
- Explicitly implement and verify clipping, overlapping panels, menus, popups,
  cursor changes, keyboard focus, IME, text selection, clipboard, drag-and-drop
  and accessibility. Agent operations must not take keyboard focus; direct user
  input cancels conflicting agent work.

### Automation, networking and lifecycle

Implement page operations against Servo's embedding, accessibility and
automation facilities: its WebDriver implementation for actions, Cate's
embedding adapter for observations and lifecycle events. Keep observations,
locators, screenshots, actions, dialogs, uploads, console/network
observations, deadlines, cancellation and stale-document detection in Cate's
typed page contract, with engine hooks for all of it. Expose accessibility to
agents and native assistive technology.

Implement runtime-localhost routing before general browsing. Requests keep
their original URL and origin, including cookies, redirects, frames, fetches
and WebSockets. Use an engine-level routing/proxy hook covering all network
paths; script injection or URL rewriting is insufficient. Enforce client
private-network restrictions in Servo's networking integration, including
redirects, DNS resolution and connection reuse.

Use native OS bridges for passkeys, dialogs and file selection, with trusted
requesting origins, cancellation and explicit capabilities. Implement WebAuthn
provider integration under the password and passkey security requirements,
including platform entitlements.

File choosers and dialogs: the sandboxed host never reads the person's files.
It holds an open chooser; Desktop shows the native picker, reads the chosen
files (bounded size) and passes bytes through the broker. The host stores them
in its own folder and answers the chooser with those paths. `cate browser
upload` takes workspace files granted through `browserData.prepareFileUpload`
and answers the same way. Page dialogs (alert, confirm, prompt) wait in the
host until Desktop or `cate browser dialog` answers.

Start browser infrastructure only when needed. Separate display scheduling
from page lifetime: automation, unsaved input, media and active transfers can
keep a page alive offscreen. Bound retained resources and recover from
renderer and host crashes. Sandbox web content and broker OS access, enforced
on every shipping platform, including content-process creation, file access
and network routing.

#### `cate browser` commands

All resolve one Browser panel with the ordinary caller targeting rules
restricted to Browser panels.

- `api.browser.tabs`: `cate browser tabs [--target <panel>]`, needs Browser
  read. Returns stored tabs, navigation generations, titles and the active tab
  at the replied document sequence. These are logical tabs; page load state
  belongs to the driving client and is not reported.
- `api.browser.edit`: `goto <url>`, `new-tab [url]`, `select-tab <tab>`,
  `close-tab`, needs Browser control. `goto` accepts HTTP(S) or a bare host
  under the address field's scheme rules and refuses embedded credentials; it
  navigates the requested tab (default active) at the resolved generation. The
  edit is applied under the reserved `cate-browser-caller-owner` author only if
  the panel's tabs are unchanged since resolution; otherwise the reply is
  `changed` and nothing is written. A missing tab or full tab strip is refused.
  The reply carries the resulting tabs at the new sequence. It records intent
  and does not wait for the load.
- `api.browser.drive`: `back`, `forward`, `reload`, `click <x> <y>`,
  `type <text>`, `press <key>`, `scroll [--dy N] [--dx N] [--x X --y Y]`, needs
  Browser control, targets the active tab at the resolved generation.
  - A driving client declares the tabs it renders with each
    `browserData.nextPageOperation` long poll (one per panel, bounded by host
    page slots). The newest declaration holds the tab's operation lease.
  - The runtime hands the operation to that connection only and waits up to
    ten seconds for `browserData.reportPageOperation`. Replies: `done` (host
    accepted the input), `noDriver`, `stale` (declared or reported navigation
    differs), `leaseMoved`, `noRenderer`, `refused` (host busy or point outside
    the viewport) or `timeout`. Nothing is queued without a driver and an
    operation never moves to another connection.
  - Desktop routes it to the page slot showing the tab and reuses the host's
    history, reload, click, key and wheel opcodes; text goes in 64-byte pieces.
    Effects (loaded URL, title) arrive later through the workspace document.

Pending: screenshots, element targeting, snapshots, find and other page
operations, which need a Servo host rebuild.

### Browser acceptance checks

Validate the Servo/GPUI integration on macOS, Windows and Linux. Exercise live
pan/zoom and overlays during navigation, a busy script and a host crash. Test
representative localhost apps, GitHub, authentication, forms, uploads,
downloads, cross-origin frames, media, PDF viewing and agent operations.
Measure 1, 4 and 8 active pages, multiple workspaces, idle behavior and
repeated open/close cycles. Compare total CPU, memory, GPU resources, input
latency and presented frame age with today's app. Require correct output,
fresh page frames and responsive input throughout the measured workload.

## Networking, security and Cate Connect

Use [Quinn](https://github.com/quinn-rs/quinn) for direct QUIC connections and
[Tokio](https://github.com/tokio-rs/tokio) for local sockets and TCP relay
streams. Use [Rustls](https://github.com/rustls/rustls) with TLS 1.3 and the
AWS-LC provider for authenticated encryption. Authenticate paired devices by
pinned public keys, verify possession during the handshake and enforce
revocation before admitting workspace operations. Disable 0-RTT for workspace
commands.

Pairing uses an explicit, short-lived, single-use invitation that names the
workspace and runtime but no device. The runtime binds the device key that
authenticated the redeeming connection, then persists the approved key. Apply bounded
handshake timeouts, invitation expiry, replay prevention and admission limits.
The relay cannot grant workspace access.

Keep the workspace command and stream model identical over local, direct and
relayed connections. QUIC uses independent streams. The TLS/TCP path uses
bounded length-delimited frames with stream IDs, per-stream flow control and
cancellation. A slow stream must not create unbounded buffering. Reconnect using
runtime epochs, acknowledged operations and fresh subscription snapshots.

### Direct pairing registry and invitations

- The opt-in direct listener loads approved pins from `direct-devices.json` in
  the runtime-owned workspace directory. The strict record binds the workspace
  namespace and the runtime's TLS public key. A missing registry starts with no
  approved devices.
- Host administration publishes an approval or revocation durably before
  changing admission. Reapproval creates a new grant, and connections accepted
  under the former grant expire.
- An observed registry conflict suspends direct admission and disconnects
  direct clients. The local service stays available.
- The host issues one invitation at a time, without knowing the guest. It
  binds a temporary UDP endpoint on the configured interface for up to 120
  seconds. The runtime authenticates with the key pinned in the code. Any
  device key may complete the handshake, which proves its possession. The
  recipient proves possession of the invitation secret using the
  connection's TLS exporter, and the grant binds that connection's device
  key. A wrong proof consumes nothing. The runtime acknowledges pairing
  only after committing the grant to the registry.

Portable invitations:

- The payload carries an opaque workspace scope, the runtime's Ed25519 public
  key, one IP with separate pairing and workspace ports, and the invitation
  secret. The desktop wraps it in unpadded base64url with the
  `cate-direct-v2.` prefix. Earlier key-bound codes no longer parse.
- The proof covers the TLS exporter and all invitation metadata through a
  versioned HMAC message.
- The guest saves the scope, the runtime pin, its own device key and the
  Direct address after the host acknowledges a durable grant. The host can issue a fresh code to an approved
  device that missed that save. Each code is single-use.
- A Direct-only runtime keeps its opaque scope in a private workspace record so
  a fresh invitation can refresh the saved address after a restart. A
  configured rendezvous scope takes precedence.
- The code can be handed off directly or carried by a future link or QR view.
  The desktop Join flow and the Rust mobile bridge redeem it through the same
  pinned transport. The mobile bridge returns only the public binding after
  acknowledgement.

The Unix engine's manual serve command accepts an explicit Direct bind address
and, for an initial invitation, an existing owner-private output directory. It
loads a strict, durable host key under the workspace runtime directory,
publishes the code to a new owner-only file and reports the bound address in
the readiness record. The manual listener and invitation live with
the workspace runtime. Default options serve local clients only. Automatic
desktop relaunch and relay use separate configuration.

Direct access management:

- Admitted workspace clients receive the Direct access snapshot
  (`runtime.directAccess`). It lists pairings and public device keys, carries the
  per-session management capability, and never carries an invitation code.
  The desktop uses the capability for Share controls and keeps codes out of view
  snapshots.
- An opted-in host can bind first and issue invitations later. Issuance and
  revocation are epoch-bound methods for workspace clients admitted through the
  owner's local socket. Issuance carries `acknowledged`: the person sharing
  confirmed, that time, that whoever joins can use the machine as its user.
  The runtime refuses a request without it, as Electron's `createSecret` does.
- Each pending invitation has an identifier scoped to the runtime epoch. A
  host-local cancellation targets it, withdraws the pending invitation and
  preserves durable grants. The identifier carries no secret. Identifiers stay
  monotonic across listener restarts within an epoch, so an old cancellation
  cannot withdraw a new code.
- The engine's `direct-access` command uses the saved host identity and local
  endpoint to inspect state, export a fresh invitation, or revoke a device.

### Native Direct listener policy

`runtime.directNetwork` (admitted workspace sessions) and
`runtime.setDirectNetwork` (host-owner local sessions) expose a policy snapshot
separate from pairings: epoch and revision, configured mode, bound endpoint,
availability, and the caller's management capability.

Managed Direct bind rules:

- The default policy is Off.
- A managed listener requires an explicit unicast bind address, a fixed port,
  and one active local interface with a contiguous prefix for that address.
- Before TLS, both the workspace and invitation listeners admit only source
  addresses in that prefix.
- Managed QUIC sessions disable peer address migration.
- Periodic interface checks close the listener, invitations, peers and
  resources if the bound address, interface or prefix changes.
- Peer addresses are the source observed by the host, including any upstream
  translation.
- IPv6 link-local needs a zone representation the portable invitation format
  does not have yet.
- The runtime persists the setting in a strict private `direct-network.json`
  record under its endpoint lease. An ordinary launch restores it and reports a
  configured endpoint in readiness when it binds. A failed bind, unavailable
  host identity, or unreadable store leaves local access available and exposes
  the startup failure in the policy snapshot.
- An explicit manual `--direct-bind` is session-scoped and cannot be changed
  through the policy method. Its explicit advertisement controls remain. A
  managed invitation uses the listener's address.
- Turning managed Direct Off shuts down the listener, withdraws pending
  invitations, and drains peer control and resource tasks. The local workspace
  epoch, admitted local sessions, durable grants and host TLS key survive.
- Share reads the policy snapshot alongside the pairing snapshot. Like
  Electron's ShareDialog, an owner picks Host computer only (Direct Off) or
  Nearby (Direct On). The desktop chooses the Nearby listener: the
  private IPv4 address that routes outward and an ephemeral port, or
  `CATE_DESKTOP_SAME_NETWORK_BIND` in tests. Anywhere is not implemented and
  says so. The worker binds replies to its current workspace connection.
- The invite row makes a code at once, turning on Nearby first when access is
  off. The code closes with the row and whenever access changes. Its QR code
  holds the pairing link and is painted by the desktop with `qrcodegen 1.8.0`
  ([MIT notice](licenses/qrcodegen-1.8.0-LICENSE-MIT)), which has no dependencies.
- `DirectAccessSnapshot.devices` lists the workspace's devices. The dialog joins
  it with presence for "here now".

Unix interface discovery uses the existing `nix 0.29.0` pin with the `net`
feature. Its socket bindings enable `memoffset 0.9.1`, with the existing
`autocfg` build dependency. Cargo.lock pins both archives. The MIT notices for
[nix](licenses/nix-0.29.0-LICENSE) and
[memoffset](licenses/memoffset-0.9.1-LICENSE) are retained.

### Direct connection streams

An admitted direct connection carries one control stream and up to two
concurrent resource streams. A resource hello must match the negotiated control
declaration and present a ticket issued on that connection. This also fences
separate connections using the same approved device key. Streams have
independent credit windows. Revoking the grant closes control and active
resources, and a later grant cannot reuse its predecessor's tickets.

### Cate Connect rendezvous and relay

Cate Connect uses authenticated rendezvous to exchange reachable endpoints.
Attempt direct QUIC, then fall back to an outbound TCP relay connection. The
relay forwards an end-to-end TLS byte stream; only the client and workspace
engine terminate the inner TLS connection. Separate outer TLS connections
authenticate access to the relay service. Rendezvous and relay services run in
Rust on Tokio and [Hyper](https://github.com/hyperium/hyper), using HTTPS
requests and held polls for signaling. The service is `crates/cate-connect`, a
separate deployable that no application crate depends on.

Status: the service is built and tested on loopback. It is not deployed, has no
deployment files, and no app uses it. The contract below is what the service and
cate-transport implement. The runtime registers endpoints and device keys and
takes relay routes of granted devices when its embedder configures a service,
which only tests do. It does not yet offer a pairing ticket, accept a pairing route, withdraw a registration
or send a push.

The `cate-connect` binary needs `CATE_CONNECT_DATA_DIR`, an absolute path for its
private key, and refuses to start without it. It prints its addresses and its pin
as one JSON line. `cate-connect pin` prints the pin of an existing directory.
Without an APNs key it tells runtimes that it sends no pushes. The other
variables are in `crates/cate-connect/src/config.rs`.

Who may do what (no accounts):

| Party | Proof | May |
| --- | --- | --- |
| Any key | Outer TLS possession | Connect within the address and key limits. Nothing else |
| Runtime | Its own key | Register, refresh and withdraw scopes under that key, upload the device keys of each scope, offer one pairing ticket per scope, poll its relay offers, send pushes while registered |
| Granted device | Its key is in the newest registration | Look up that runtime and scope, request relay routes to it |
| Guest with an invitation | Ticket in the newest registration | Request a bounded number of pairing routes to that runtime and scope |

Scopes are filed under the registering key, so a scope chosen by two runtimes
names two registrations. A stranger's registration cannot reach a device that
asks for the pinned runtime key.

Rendezvous contract (pinned mutual TLS with raw Ed25519 keys, one bounded JSON
request per HTTP/1.1 connection):

- `POST /v1/runtime/register`: scope, up to eight QUIC endpoints, up to 128
  device keys and an optional pairing ticket. The service derives the runtime
  key from TLS. A registration expires after 60 seconds and replaces the former
  one of that key and scope whole, so a device key left out is withdrawn and its
  undelivered offers are dropped. The reply says whether the service sends
  pushes.
- `POST /v1/runtime/withdraw`: ends the registration at once.
- `POST /v1/workspace/lookup`: a device posts the pinned runtime key and scope.
  Endpoints are returned only to a granted device. Absent, expired and ungranted
  registrations all return the same HTTP 404. The device still pins the runtime
  during QUIC authentication.
- `POST /v1/workspace/relay`: after Direct reachability expires, a granted
  device requests one relay route with the same key and scope. The service
  creates one expiring route for the two authenticated keys. A newer request
  replaces the device's undelivered offer.
- `POST /v1/workspace/pair`: a guest without a grant posts key, scope and
  ticket and gets a pairing route. The same 404 answers a wrong ticket.
- `POST /v1/runtime/relay/next`: the runtime polls with its scope. The service
  holds the poll for up to 25 seconds, delivers each offer once and answers HTTP
  204 when none came. A newer poll ends an older one. An unregistered scope
  returns 404, which tells a runtime to register again after a service restart.
- Both offer replies identify the route, the requesting key and whether it is a
  pairing route.
- `POST /v1/runtime/push`: a registered runtime sends one device-sealed push.
- HTTP 429 and 503 mean a limit was reached. Retry later.
- Both peers use separately configured relay address and key pins. The runtime
  checks that the requesting device still has a live local grant before joining
  and uses the same grant to fence the inner connection. It joins a pairing
  route only while that invitation is pending.

Pairing through the relay: the ticket is HMAC-SHA256 under the invitation secret
over a label, the scope and the runtime key. The inner TLS uses its own ALPN,
pins the runtime key and accepts any guest key. The guest proves the invitation
secret over the TLS exporter exactly as on the Direct pairing endpoint, and the
runtime acknowledges after the durable grant. The runtime drops the ticket from
its next registration when the invitation ends. The ticket is not an admission:
a service that learned it can only reach the proof check.

Publication: an explicitly configured runtime publishes its bound Direct
endpoint when the listener starts serving. It refreshes every 30 seconds on
success and retries after five seconds on failure. The serving runtime owns
publication, so shutdown ends refresh and the lease expires at the service. A
wildcard listener needs an explicit reachable advertised IP.

Reconnect: the desktop reconnect owner tries the saved address before
discovery. It bounds the time to reach each candidate's TLS separately from the
workspace hello and remembers an address only after pinned negotiation
succeeds. A combined route tries Direct first. Only a reachability timeout
before authenticated TLS permits relay fallback. Trust, identity, pin and
workspace negotiation failures stop the attempt as connection errors. A failed
lookup or unavailable scope ends the attempt before relay admission.

Relay admission (`cate-relay-admission/1` over pinned outer TLS):

- Each peer sends the 32-byte route identifier supplied by rendezvous.
  Registration binds the route to two distinct peers and an expiry before either
  can join. The relay accepts one join per peer.
- Once both have joined it sends byte `1` to each and forwards opaque bytes
  until closure. A failed join closes the connection. Inner workspace TLS starts
  after this receipt and keeps its own key checks.
- The route table is bounded. A parked join retires its route on disconnect,
  cancellation, handshake deadline or route expiry. The service owns
  registration, listener concurrency, forwarding limits and route identifier
  issuance.
- The outer TLS of the relay accepts any key. Only the two keys of a live route
  can join it.

Relay transport:

- Forwarding takes two already-admitted bidirectional streams, copies opaque
  bytes with an 8 KiB buffer per direction, forwards half-closes, and drops the
  pair on cancellation or I/O failure.
- Endpoint adapters use a dedicated relay ALPN and one bounded TLS and
  workspace hello deadline. The runtime side binds the declaration to the
  authenticated device key before returning the control connection. A
  control-only adapter remains available.
- The multiplexed driver negotiates a distinct ALPN and carries one control
  stream and up to two resource streams. Each direction has a 32 KiB window and
  8 KiB maximum data frames. Stream IDs increase without reuse, and reset
  acknowledgements retire in-flight state. Exhausting one resource window must
  leave its sibling and control traffic responsive. The control stream opens
  before the workspace hello; resource streams reset independently.
- The engine accepts host-supplied multiplexed streams, binds bulk tickets to
  the issuing control connection, and applies the same declaration and live
  grant checks to every resource stream. Bulk requests stay on the control
  connection that issued their ticket.
- Once outer admission delivers a stream, the network-enabled runtime attaches
  it to the workspace control service, admits the device against the live grant,
  counts it for idle and update decisions, and closes it when the grant changes.
- The headless desktop reconnect owner accepts a pinned Direct endpoint or a
  caller-supplied multiplexed relay stream.

### Workspace loopback tunnel

- An admitted control requests a nonzero TCP port and receives a short-lived,
  one-use ticket. Local Unix and machine bridges claim it as the same admitted
  device. Direct and multiplexed relay streams bind it to the exact control
  session. All routes terminate when the issuing control retires.
- Pending and active tunnels share limits of two per control and 32 per
  workspace.
- The runtime dials only `::1` and `127.0.0.1` with one deadline. It tries IPv6
  first and opens IPv4 only on fallback, so a dual-stack service receives one
  connection. Readiness is confirmed after TCP connects.
- Data uses bounded 8 KiB frames. Each direction sends its own logical FIN
  before physical shutdown, so the stdio bridge can carry a reply after request
  EOF.
- The desktop session opens the channel through its existing resource route.
  It can return an owned opening after ticket issuance so the control keeps
  serving while the resource connects. Retiring the control cancels or refuses
  an outstanding opening and closes active desktop forwarding even before the
  runtime drops its stream.
- Browser destination classification follows normalized web URLs and one DNS
  resolution snapshot. The pinned Servo source has separate HTTP and WebSocket
  socket paths; both must use the selected route while preserving HTTP
  authority and TLS identity.

### Local discovery

Discover nearby runtimes through OS DNS-SD: Bonjour on Apple platforms, Windows
DNS-SD APIs, and Avahi on Linux (Linux packaging depends on the system Avahi
service). The Rust transport owns registration and the typed candidate
subscription. On macOS it starts an injected native helper that uses the system
DNS-SD APIs and ends when the owner closes its input. A `_cate-direct._udp`
advertisement uses a generic instance label, the system DNS-SD host and port,
and a TXT field containing only the SHA-256 digest of the runtime public key as
a selection hint. A candidate must complete pinned Direct authentication and
workspace admission before it enters an address cache. Manual endpoint entry and
Cate Connect work without local discovery.

### Pending

- Shipping iOS enrollment and relay invitation exchange.
- Native pairing, endpoint entry and relay service delivery in the desktop.
- Deployment of the Cate Connect service, which the user decides.
- Portable invitation support for IPv6 link-local zones.

## Repository and review

Use [gitoxide's gix libraries](https://github.com/GitoxideLabs/gitoxide) for
repository discovery, configuration, objects, refs, status, history and diffs.
Use a typed Git subprocess runner only for: push, merge, rebase, reset, branch
switching and deletion, stash save and pop, commit creation with hooks,
worktree creation and removal, the scoped public PR object fetch, and a typed
`update-index --index-info` operation in a private repository. All other
repository reads use gix. Preserve cancellation, output bounds, credential
handling and workspace path authorization.

### Branch and remote operations

Each operation binds the observation the Desktop displayed; the runtime
revalidates it before invoking Git, and the Desktop refreshes the branch
inventory afterward.

| Operation | Behavior |
| --- | --- |
| Create and Switch Branch | Binds the selected checkout, displayed symbolic branch or detached HEAD, and the full start commit when one exists |
| Switch, Track and Switch | Verifies the captured target ref and commit; tracking preserves the configured upstream mapping |
| Delete Branch (confirmed) | Revalidates the branch and uses Git's merged-branch deletion from the primary repository |
| Clean Up Merged Branches (confirmed) | Same merge rule for the displayed candidates; reports partial progress |
| Stash, Pop Stash | Binds HEAD and the shared stash tip; native Git handles apply and conflicts |
| Fetch | `git fetch --prune origin` with the user's Git: SSH, credential helpers, tags and fetch mappings as configured; an injected GitHub credential serves its own HTTPS repository |
| Pull | `git pull origin` in the displayed checkout and branch; merges, rebases or fast-forwards as configured; conflicts stay in the checkout, Stage records each resolution and Commit finishes the merge; a rebase continues in a terminal, where Commit adds its resolution first |
| Push | `git push origin` after rechecking the displayed branch and commit; follows `push.default`, runs the pre-push hook, never forces on its own |
| Merge (Fast-Forward) | Source ref and exact commit from the inventory into that checkout's attached HEAD, using local objects and the isolated fast-forward path |
| Merge into Primary (confirmed) | From a verified linked worktree; binds both branch observations, refuses a dirty primary; `git merge` with the user's Git, so their fast-forward setting, merge drivers, hooks and signing apply; a conflict or refused commit is aborted |
| Update from Primary | Confirms both tips and merges into the clean linked checkout with the user's Git; conflicts stay there for local resolution; Fetch is separate |

### Managed and adopted worktrees

- Adoption of a verified reciprocal Git worktree registration is recorded in
  private runtime state. It binds an observation of the reciprocal registration,
  checkout identities and canonical checkout path, rechecked before recording.
- Creation runs through the serialized trusted workspace worker and needs
  confinement of both the checkout and Git's administration path. Checkout and
  registration are staged under private storage with controlled Git
  configuration, copied into private staging on the final destinations'
  devices, verified, then published through retained directory capabilities
  with no replacement. Both publications are journaled so recovery can
  reconcile interrupted creation. Recovery compares recorded directory
  identities and resyncs an observed rename before advancing the journal.
  Staging supports SHA-1 and SHA-256 repositories and workspace and runtime
  storage on distinct filesystems.
- The creation form captures the full current HEAD commit and carries the same
  name and commit through an explicit retry. It can start from a finished
  commit or branch comparison (rechecked before opening; a branch comparison
  starts at the target tip) or from the Branches list (validated against the
  current inventory). Confirmation and retry keep the captured commit if the
  branch moves.
- Creation publishes a durable Ready document record using the generation from
  the verified creation journal. Archiving an unbound checkout retires the
  record, and restore republishes the same identity. Identical retries return
  the current receipt without a new document revision. Non-UTF-8 checkout paths
  stay available through the repository inventory. On trusted startup the
  runtime verifies ready checkouts and sealed archives from the journal and
  replays missing document publication under its binding reservation before
  serving clients.
- Worktree lifecycle operations can reserve the document owner's durable
  binding snapshot. The reservation blocks worktree metadata changes, and
  program starts and new or reassigned panel bindings in the worktree it was
  taken for. It allows unrelated document edits and launches, and retains the
  endpoint lease through native work so a new runtime cannot admit competing
  mutations. The owner refuses reservations while persistence is blocked or the
  original document is quarantined.
- `repository.verifyWorktreeArchive` checks one exact archive observation: the
  quarantined checkout against the recorded commit using the restoration stage,
  plus registration, index and sealed retention ref. It reopens Git and journal
  state before returning and preserves both archive trees and the ref.

- `repository.worktreeBases` lists the branches, newest commit first, and the
  repository's open pull requests, after a fetch when asked.
  `repository.startWorktree` creates a branch and worktree from one of them with
  the user's Git and `gh`, and publishes it under the typed name.
- `repository.openPullRequest` opens a pull request of the workspace's origin:
  it asks `gh` for the branch and base commit, fetches that commit, reuses the
  pull request's worktree or creates one as `startWorktree` does, and returns
  it with the comparison from the merge base to the checkout's commit.
- `repository.worktreeSummaries` and `repository.worktreePullRequests` report on
  every ready checkout by path. `repository.forgetMissingWorktrees` prunes Git's
  list and retires the records it no longer names, or one of them, and
  `repository.initialize` creates a repository. `repository.publishBranch` and
  `repository.createPullRequest` act on the displayed branch of one.
- `repository.worktreeSummary` reads what a checkout holds: branch, commit,
  ahead and behind counts, changed files, and commits that no other branch,
  remote branch or tag has.
- `repository.discardWorktree` deletes a checkout and its branch with the
  user's Git, then closes its panels, or moves them to the primary checkout
  when `closeWorktreePanelsOnDelete` is off. The request carries the summary
  the person saw and their answer for each panel with a running program or an
  unsaved edit, as `document.prepareClose` stamped it; anything more to lose
  refuses it before Git starts. `repository.forgetMissingWorktrees` takes the
  same answers. A panel that gained work while Git ran stays open with the
  worktree's record, and the receipt counts it. A folder Git no
  longer knows is kept and only its record goes. A branch Git keeps is
  reported. A moved terminal or editor starts again.

### Pull request checkouts

- `repository.inspectPullRequest`: Worktrees' Open Pull Request accepts a
  direct HTTPS GitHub PR URL and shows the observed commit before checkout. A
  retry uses the same commit and managed name.
- `repository.checkoutPullRequest`: the runtime verifies the configured origin,
  PR repository, number and head against the
  [GitHub pull request API](https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request).
  The verified PR number is bound to the managed generation and survives replay,
  archive and restore.
- A missing head is fetched into a private bare repository with isolated Git
  configuration. The selected ref must match before Cate imports the verified
  pack and index. Limits: 20-second subprocess deadline, 64 MiB total and 32 MiB
  per pack file; ordinary worktree staging limits still apply.
- New checkouts use a local writable branch starting with `cate-pr-<number>`.
  The journal reserves an available name and publishes the ref create-only. An
  exact retry reuses the owned generation. Archive keeps the branch and requires
  its original tip; restore also requires the branch to be free of other active
  checkouts. Existing detached PR generations keep their stored layout.

GitHub credentials:

- `serve --github-credential-file` (Unix engine) takes an absolute canonical
  path outside the workspace to an owner-only `0600` regular file. Its JSON has
  `repository` (`owner/repository`) and `token` (read access to that
  repository's pull requests and contents). Restart the runtime to rotate.
- HTTP and Git send it only for the matching trusted origin. Fetch and Pull
  reuse that scope and keep other remotes anonymous. HTTPS Push needs a matching
  credential with write access. Git receives the token over an anonymous
  subprocess pipe.
- Account status, the Pull Requests list and device-code sign-in run the
  host's `gh` in the workspace runtime, as Electron does. The engine finds it
  on the terminal `PATH`, only in a trusted workspace, and never reads its
  credential files. Each command has a deadline and bounded output.
- A sign-in belongs to the connection that started it and ends with it. Only
  the one-time code leaves the runtime.
- Git subprocesses use the engine's scoped credential helper, passing secrets
  through a private channel, never argv or logs.

Pull Requests list:

- `repository.pullRequests` returns the account's open authored and
  review-requested pull requests, up to 100 per group, and reuses a list for
  a minute unless asked to refresh. Desktop searches, sorts and filters it.
- `repository.remotes` names each remote and its GitHub `owner/name`, never
  its address, which can contain credentials. The list starts filtered to the
  origin's repository, or the first remote's without an origin.
- "Open in Cate" checks the observed head out, or shows the checkout the pull
  request already has. The pull request must belong to the origin.

### Review comparisons

- Linked checkouts: `repository.worktreeStatus`, `repository.worktreeDiff` and
  `repository.watchWorktree` select an observed managed or adopted registration
  from the trusted primary connection's inventory. They never accept a checkout
  path, and recheck the live registration and checkout identity before replying.
  Root status, diff and monitor keep using the workspace checkout.
- Watch cursors bind the runtime epoch, exact checkout and opaque status and
  content digests. Native events are shared among overlapping polls of one
  checkout; idle polls release watchers and a periodic check covers missed
  events.
- Desktop Repository's Worktrees list selects the Changes scope: the primary
  row returns to the root comparison and a linked row selects its managed or
  adopted checkout, adopting an unowned one first. Working Tree and Staged use
  that scope. Switching scope retires queued rows, diffs and cursors.
- History pages and commit file lists work in linked checkouts through the
  verified registration. The history cursor binds HEAD and the shallow
  boundary. Selection uses immutable commit IDs and rejects actions from a
  retired page or checkout; an unchanged refresh keeps page identity. Branches
  from a linked checkout read its branch and HEAD; branch comparison uses the
  captured tips to find the merge base.
- An immutable comparison can be addressed by one commit ID. The runtime takes
  the first parent from the commit object, or the empty tree for an initial
  commit. History excludes known shallow boundaries.
- `repository.applyCommand` returns the `git apply` shell command for a whole
  comparison, for **Display > Copy apply command**. It only reads. The runtime
  renders the patch from the compared sides, so no configured Git filter or text
  conversion runs, and refuses a file without a complete text patch.
- `repository.combinedDiff` backs Desktop **Changes**: staged and working rows
  from one status response grouped by index path. A partially staged file stays
  visible when its working bytes cancel the net change. Each area's paths and
  rename orientation bind its own index action. An expanded row captures HEAD,
  index and working sides together; both patches reuse the captured index. The
  runtime verifies checkout authority and rechecks the captured identities.
- `repository.combinedStatus` computes HEAD-to-working net counts within an
  8 MiB aggregate read budget, then rechecks observations. Unavailable counts
  leave rows visible. Optional Ignore Whitespace uses the same line matching as
  the split and unified views: zero-net content-only rows disappear; untracked,
  binary, structural and unverified rows stay. Exact Index and Working Tree
  descriptors are kept for patch reads, and mutations accept plans only from the
  unfiltered view.
- Exact renames: Working Tree pairs unique unaliased raw blob and
  executable-mode matches within an 8 MiB cumulative read budget; Staged pairs
  HEAD and index entries.
- The summary list shows the full returned inventory. Diffs load as files
  expand; up to 16 expansions and cached diffs are kept for the active
  comparison. Collapse All retires unfinished requests and keeps completed
  diffs for the same observation. Focus decides which expanded patch can
  prepare a mutation. Text patches start with three lines of context; Full File
  Context reveals bounded source already in the patch.
- `files.readRepositoryImages` captures exact old and new raster sides from Git
  or the confined working file, at most 512 KiB per side, through bulk capture.
  Desktop decodes PNG, JPEG and WebP off-thread and keeps thumbnails up to 384
  pixels per side. An absent side is shown distinctly from an oversized or
  undecodable one.
- Render review diffs natively with virtualized rows, lazy expansion and bounded
  caches. Use gix diff facilities for repository and in-memory buffer
  comparisons. Preserve recorded agent attribution, selections and review state
  independently of layout.

### Index edits and discard

- Prepared index edits bind the selected checkout and one-path diff. Review
  matches the prepared diff to the displayed comparison and retires the action
  when checkout, path, observation or connection changes. Stage and Unstage
  plans retire on observation change.
- The linked index owner retains verified native administration directories and
  rechecks durable checkout ownership during publication, leaving the primary
  index and working files intact.
- Rename Stage writes the destination blob and replaces both index entries under
  one lock; Unstage restores both paths from HEAD. All unrelated index entries
  are compared before publishing.
- `repository.prepareDiscard` / `repository.applyDiscard`: confirmation binds one
  displayed patch and checkout; Cancel or a changed observation retires the
  plan. Tracked changes of every kind come back as `git checkout` writes them,
  and untracked files go to the user's trash. Both serialize with the text owner
  and hold the index lock where there is an index. Without a login shell only
  tracked text with an identity conversion and a single link is restored.

### Opening files from Review

- In the primary checkout, a Working Tree or Changes row can open its file in
  a canvas Files panel before loading a diff, after revalidating the row and the
  trusted connection. Changes uses the current destination of a rename.
- `files.text.openWorktree` opens linked text files inside the workspace: the
  runtime verifies the registration, reads the same unaliased file under the
  checkout and workspace roots, compares file identity, and attaches through the
  existing text owner.
- `files.readWorktree` gives bounded image and document captures under the same
  checkout authority, sharing the connection's read sequence, bulk integrity
  checks and release flow. An exact replay rechecks trust and checkout.
- External worktree handoff: the trusted source resolves the adopted checkout
  and checks its unaliased regular file. Desktop carries native directory and
  file identities through normal destination workspace admission, and the
  destination checks both in its capture. Local paths keep native bytes. SSH
  uses the same machine and supported UTF-8 folder paths. Opening an external
  checkout from Direct requires separate access to its workspace.

### Commits

- `repository.prepareCommit` / `repository.createCommit`: the staged preview
  binds checkout generation, trust revision, Git administration identity, HEAD,
  branch and exact index. The runtime assembles the commit from staged entries
  and checks the preview under Git's index and reference locks. A commit
  advances only its selected branch or detached HEAD; index and working files
  keep their bytes. Desktop shows the staged count and keeps one draft per
  observed checkout in Changes and Staged.
- Author and committer come from repository-local Git config, with an optional
  fallback from `device/git-config`, read once at startup without includes.
  Repository values override host values per key.
- Symbolic HEAD reflog: the runtime checks the log path and identity under the
  HEAD lock and writes the entry after publishing the branch. The receipt
  distinguishes a committed reference from a failed log write. Desktop can retry
  the preview keeping the draft and previous status.
- Hooks: the runtime runs `git hook run` with the resolved identity, a bounded
  process group and a private index holding the reviewed bytes. pre-commit,
  prepare-commit-msg and commit-msg must finish before publishing. Message
  changes are kept; private index changes require a fresh review. post-commit
  gets a separate trust admission after publication and lock release; its
  failure is a warning on the successful receipt.
- Signing happens on final commit content after message hooks and before
  reference publication, using the repository hash's signature header (SHA-1 or
  SHA-256):
  - SSH: dedicated private `device/git-signing-key`, selected by `commit.gpgSign`
    and `gpg.format=ssh`.
  - OpenPGP: host-configured GnuPG executable and private `device/git-openpgp`
    keyring. Device Git config pins the full key fingerprint; a repository must
    repeat the approved key and signer settings. A signing subkey is allowed.
  - X.509: host-configured GpgSM, an approved certificate fingerprint and the
    private `device/git-x509` keyring; stores the detached CMS signature.

### Agent edit history

- `agent.editHistory` / `agent.editDiff` (trusted clients): authenticated Claude
  `Edit` and Codex `apply_patch` reports supply text fragments attributed to the
  exact terminal session, provider, conversation and turn. Captures are
  independent of the live checkout and terminal. The runtime keeps up to 128
  records under 1 MiB, lists up to eight summaries per page and returns one
  captured file on demand, marking tool-reported fragments and files whose
  evidence is insufficient for a diff.
- Both history and prompt requests take an optional checkout: the primary or one
  worktree identity. The record keeps the checkout its terminal was bound to when
  it captured the edit. A request without a checkout covers the workspace.
- `agent.reviewPrompt` renders every retained edit of one terminal session, or of
  all, as the prompt of "Review with…". The runtime builds it because a client
  holds only one history page. Scopes over 120,000 patch characters, or over the
  127 KiB a prompt takes, are refused whole.
- After the agent is picked, the review asks where it runs: a Review panel on a
  canvas offers new spots and the canvas's terminals in the placement picker, a
  docked one offers a new tab and the docked terminals. An open terminal keeps
  its panel and title; `ReplacePanel` ends its shell and moves it to the reviewed
  checkout. The runtime refuses one that runs a program.
- `agent.pollEditHistory` binds a page to an epoch and durable edit revision,
  wakes after persistence and rechecks trust before publishing. History and diff
  fetches run concurrently; a new page keeps the source filter and expanded
  capture.
- `matchingCommit`: for a complete Codex addition, the runtime captures a named
  HEAD baseline after checking live bytes in the primary checkout. It matches the
  current first-parent child when that commit introduces the same regular-file
  bytes and evidence is unambiguous. A match advances the observation revision
  without changing the record ID. Polls with candidates recheck once per second;
  others keep the ordinary heartbeat.
- `pullRequest`: at capture, an edit is associated with a unique Ready worktree
  that records a PR number, matches the hook's reported capture directory, and
  is verified as the linked checkout containing every edited path. The
  association survives checkout removal; older records keep their metadata.
  Review groups commits and conversations within the PR, with unassociated edits
  in their own section, preserving selected diff and row page.
- Native macOS Review adds and closes its panel through the ordinary layout
  mutation. It lists live terminal sources and closed sources from retained
  history, groups records by conversation, and fetches a file's fragment on
  expansion. Replacing source or selection cancels the exact outstanding request.
  Pagination applies to the exact displayed history, capture and diff page.

### Agent usage

- `agent.liveUsage`: a trusted client names the exact live agent terminal and
  reads token totals by model. The connection retains scan progress, so partial
  reads continue. Claude Code counts repeated content blocks once per assistant
  message and request identity and includes thinking tokens in output.
  History and live usage share token normalization.
- `agent.historicalUsage`: a trusted connection starts or continues a bounded
  scan for a selected provider. Requests carry explicit timestamp boundaries
  (exclusive civil end day and range length). Desktop derives seven- and
  thirty-day ranges in the device time zone, including DST days, falling back to
  UTC. Omitted boundaries mean UTC grouping; continuations carry the original
  range. Verified Ready worktrees are in scope. The picker retires progress and
  totals from the previous selection. Refresh also downloads the public model
  rates again, unless the table is less than a minute old.

| Provider | Store and admission |
| --- | --- |
| Codex | Configured store; optional USD microdollar cost estimates from the workspace price file snapshot taken at scan start, distinguishing zero rates, missing prices and partial totals |
| Claude Code | Configured store; deduplicates stable responses across sessions after applying the date range |
| Pi | Explicit `PI_CODING_AGENT_DIR`; checkout bucket and session header must agree; continuations recheck file identity and header and keep the original day and pricing scope; skips inherited fork entries, deduplicates responses |

- `skill.catalogInstallations` returns verified managed targets for one skill,
  with bundled and external ownership.

### Repository dependencies

- gix 0.90.0 with status and both object hash formats. Keep one Hashbrown 0.17
  and one Syn 3: use Gitoxide's existing standard-library tempfile registry,
  align its CLRU dependency with Hashbrown 0.17 and its proc macros with Syn 3.
  The pinned source patches and licenses are covered by the vendor verifier.
- The Gitoxide graph includes encoding_rs 0.8.44 (WHATWG BSD-3-Clause notice),
  foldhash 0.2.0 (Zlib) and zlib-rs 0.6.8 (Zlib). Retain their exact licenses
  and notices with the compiled engine. BSD terms require notices in source and
  binary distributions and prohibit endorsement; Zlib terms require keeping the
  notice and marking altered source. The allowances apply only to these exact
  versions.
- The curated skills refresh pins reqwest 0.13.5 with Rustls, AWS-LC and the
  platform certificate verifier. License exceptions are limited to
  rustls-webpki 0.103.17 (ISC), subtle 2.6.1 (BSD-3-Clause) and untrusted 0.9.0
  (ISC), with notices retained under `docs/licenses/`. The full lockfile keeps
  advisory and duplicate-version checks, and engine notice generation includes
  the resolved TLS dependencies.

### Pending

- Desktop GitHub account enrollment.
- Signed graphical acceptance for combined Changes and Discard.
- Provider limits views for usage.

## Other systems

| System | Implementation |
| --- | --- |
| Files and watches | Scoped filesystem service, symlink-aware validation, shared watches using [notify](https://github.com/notify-rs/notify), and reconciliation after missed events |
| Search | On-demand Rust search using ripgrep's [grep and ignore libraries](https://github.com/BurntSushi/ripgrep); bounded results and cancellation |
| Agents | Provider CLI adapters, hooks, explicit prompt state machines, incremental transcripts, resume and usage tracking |
| Skills | Declarative provider targets, manifests, atomic publication and protection of edited copies |
| Relations | Untyped connections, validation, prompt context and native curve drawing |
| Notifications and push | Engine events, encrypted push payloads and native client display |
| Native OS integration | Rust adapters for menus, dialogs, clipboard, capture, passkeys, power, discovery and lifecycle |
| CLI | [clap](https://github.com/clap-rs/clap) backed by shared API metadata; commands reach the same domain operations as the interface |
| Packaging | Native application bundles and engine binaries; signed update manifests and platform signing, atomic installation, installation locking and rollback |

Agent CLIs keep their own authentication and configuration. Port their workflow
semantics, including prompt queues, hooks, resume and cancellation.

Catalog skill mirrors reconcile at trusted startup and after Cate creates,
adopts or restores a linked checkout. While an open trusted workspace has
managed catalog work, a bounded loop checks registered checkout identities every
two seconds and reconciles structural changes through the same trust and
confined-writer checks. Idle workspaces wait for a trust or catalog mutation
signal. Removal records are bounded by provider and target. Remove a record
only after a complete inventory confirms no archived or unavailable checkout
needs it and every ready checkout acknowledges safe removal or verified absence;
recheck the inventory before compaction. When a reinstall replaces an
outstanding removal, record a fingerprint of its expected commit and managed
file digests before source publication, so trusted startup can settle a
matching reinstall after interruption. A conditional clear removes only the
exact observed record.

For iOS, use the same Rust client core through
[UniFFI](https://github.com/mozilla/uniffi-rs). Keep Swift in the native UI
shell and batch high-volume updates across the interface. Device features
determine which browser and document operations a client can serve. The desktop
rendering implementation is never a dependency of the mobile client core. The
Swift workspace controller reserves its Rust scene open before Direct
negotiation, so closing or forgetting the workspace in another scene can
withdraw the exact pending open. It adopts the negotiated transport only if that
receipt is still current.

## Code organization

One Cargo workspace. The layout below is the target repository layout; do not
build a second production application in the TypeScript tree. Workspace
dependencies, editions and lints are declared at the root. Commit Cargo.lock and
a pinned rust-toolchain.toml.

```text
Cargo.toml
Cargo.lock
rust-toolchain.toml
.cargo/config.toml                 xtask alias and target configuration
crates/
  cate-model/src/                  pure domain types and deterministic logic
    document/                     schema, operations, guards, inverses
    panels/                       definitions and session data types
    agents/                       provider registry and pure event types
    canvas/                       geometry and relation curves
    settings/                     slices, validation, defaults
    interaction/                  actions, shortcuts, themes
    files/                        file references and buffer merge rules
    relations/                    graph and context rules
  cate-protocol/src/               capability/API/session schemas and wire types
    rpc/                          envelopes, errors and stream declarations
    capabilities/                 runtime, file, vcs, process, agents, etc.
    api/                          one external method catalog and CLI metadata
    browser_host/                 host commands, frame metadata, releases
  cate-foundation/src/             reusable I/O without workspace business logic
    state/                        atomic JSON stores and recovery
    log/                          structured process diagnostics
    install/                      artifact verification and atomic publication
    platform/                     OS primitives, process control, permissions
  cate-transport/src/              protocol I/O and connection establishment
    rpc/                          dispatch, typed clients, streams, flow control
    local/                        Unix socket / Windows named pipe
    machine/                      SSH/WSL bootstrap and stdio bridge
    network/                      Quinn and TLS/TCP framing
    security/                     Rustls identity verification and pairing proofs
    connect/                      rendezvous, relay and liveness
  cate-engine/src/
    lib.rs                        engine factory for composition and tests
    main.rs                       cate-engine serve / bridge entry points
    compose/                      the only workspace composition root
    runtime/                      daemon, data, pairing, tunnel, power, push
    workspace/                    document, trust, files, repository, skills,
                                  relations, notifications
    services/                     terminal, browser data/page control, agents
    panels/                       framework and six panel session types
    api/                          handlers calling the same domain operations
  cate-connect/src/                Cate Connect service: rendezvous, relay, push
  cate-client/src/
    core/                         boot, injected ports, subscription lifetime
    connections/                  proxies, availability, reconnect, updates
    workspaces/                   open, history, trust, join, share
    document/                     projections, presence, document undo
    host/                         sessions, create/close, actions, surfaces
    features/                     shared file/repository/agent/browser models
  cate-desktop/src/
    lib.rs                        shared native application composition
    main.rs                       production GPUI entry point
    bin/e2e.rs                    instrumented test executable only
    app/                          sidebar, palette, settings, onboarding
    layout/                       dock, canvas, dragging, detached windows
    panels/                       terminal, editor, browser, review, canvas, surface
    platform/                     windows, device files, dialogs, capture, updater
    browser/                      browser-host launcher and GPU consumer adapter
  cate-browser/src/
    main.rs                       cate-browser-host entry point
    servo/                        engine embedding and page lifecycle
    automation/                   typed page-driver implementation
    routing/                      origin-preserving protected network integration
    surfaces/                     offscreen targets and GPU producer adapter
    native/                       IME, passkeys, chooser and clipboard requests
  cate-cli/src/                    cate binary; metadata-driven clap frontend
  cate-mobile/src/                 UniFFI library around the same client core
  cate-test-support/src/           fixtures/scenarios; dev-dependency only
    app_driver/                   test-process control and semantic selectors
    native_input/                 platform input, focus and capture drivers
xtask/src/                        repository checks, packaging, test orchestration
assets/
  browser/pdf/                    pinned PDF.js viewer, worker, fonts and codecs
  browser/diagrams/               Mermaid and MathJax production assets
  syntaxes/                       precompiled Syntect grammars
  themes/                        built-in theme data
  skills/                        bundled provider skills
  icons/                         platform/application and provider assets
fixtures/
  protocol/                      valid/invalid frames and expected results
  workspace/                     document, files, repositories and state cases
  terminal/                      byte recordings and expected screens
  agents/                        sanitized hooks, transcripts and fake providers
  browser/                       local sites, routing and automation scenarios
  documents/                     Markdown, PDF, fonts and expected output
  releases/                      signed test artifacts and interrupted installs
  coverage/workflows.json        behavioral inventory and test ownership
fuzz/                            framing, reducers, hook/transcript parsers
config/                          lint, dependency, release and tool definitions
scripts/                         signing, platform packaging and CI entry points
reports/                         ignored test/coverage/diagnostic output
ios/                             native Swift shell and XCTest suites
.github/workflows/               checks, native tests, provider tests, release
```

Keep services as modules inside these crates. Split a feature internally into
`contract`, `runtime`, `client` or `platform` modules only where those sides
exist; do not repeat all sides for every feature. Model and protocol own the
shared contract, and clients never import an engine feature's runtime module.

### Crate boundaries

Allowed direct production dependencies on Cate crates. External libraries are
governed by the technology policy. Test-support and xtask are not production
dependencies.

| Crate | Allowed Cate dependencies | Artifact and responsibility |
| --- | --- | --- |
| cate-model | None | Pure library: no sockets, filesystem, tasks or UI |
| cate-protocol | model | Pure wire/declaration library; no runtime dispatch or I/O |
| cate-foundation | model | Shared persistence, diagnostics, install and OS primitives |
| cate-transport | model, protocol, foundation | Secured transport and generic RPC library |
| cate-engine | model, protocol, foundation, transport | Engine library and headless executable |
| cate-client | model, protocol, transport | UI-free core; device/native work through injected ports |
| cate-desktop | model, protocol, foundation, transport, client | Native application; launches engine/browser executables |
| cate-browser | model, protocol, foundation, transport | Isolated browser-host executable |
| cate-cli | model, protocol, foundation, transport | Native CLI, including headless serve/bootstrap |
| cate-mobile | model, protocol, foundation, transport, client | UniFFI static/dynamic library for the native shell |
| cate-test-support | model, protocol, foundation, transport, client | Dev-only fixture factories, scenario runners and process cleanup |

- The desktop, browser, mobile and CLI never link cate-engine.
- The desktop never links Servo or cate-browser. It launches the browser host
  and exchanges local messages and surface handles. Browser-host IPC
  declarations live in cate-protocol, so sending commands does not require
  linking the host.
- The engine and CLI never acquire a UI dependency.
- Native socket and handle transfer belongs to transport and foundation. GPU API
  ownership stays in the two platform surface adapters.
- Test-support launches engine, browser and desktop fixtures as child
  executables rather than linking them, so headless engine tests never build a
  UI through a shared helper.
- xtask uses model/protocol metadata and foundation's artifact primitives.
  Application crates never depend on xtask.

Use private modules with narrow `pub` exports. Share deterministic reducers,
validation, IDs and declarations; never share mutable application singletons.
Declare capability and API metadata once and generate typed handler signatures,
client methods and clap arguments from it. Registries for providers, panels,
settings, actions and required client features are complete at build time.

### Process entry points and boot

#### Signed engine releases

- A Unix engine release is a format-1 JSON manifest (at most 16 KiB), signed as
  exact bytes with Ed25519 over `cate-engine-release-v1\0` followed by the
  manifest. The strict manifest names one build, version, compatibility, target,
  exact binary length (at most 512 MiB) and lowercase SHA-256 digest. Build
  identifiers are single safe path components.
- The caller injects the trusted release SPKI key and the selected build and
  target. Neither downloaded metadata nor a project chooses the trust anchor.
- `cargo xtask prepare-engine-release` copies a trusted local engine into a
  private directory on the native target, checks the probe's artifact, build,
  target, product and compatibility against the checkout, then atomically
  publishes the binary, exact manifest and domain-prefixed signing input
  together, refusing a duplicate build. A detached signer consumes those bytes.
  Verification and installation still require the independently pinned public
  key and raw signature.
- Foundation uses the pinned AWS-LC SHA-256 implementation for streamed release
  hashing.

#### Installation

- An injected, existing, durable owner-private installation root holds an
  exclusive installation lease.
- A new build is copied and hashed with bounded memory into private staging with
  its exact manifest and signature, checked against the signed length and
  digest, synced, then published with atomic no-replace and a parent sync.
- Existing builds are verified and reused, never repaired or replaced in place.
  No pruning happens here.
- Installed executables are reverified against the caller's signed release
  before launch. Invalid or unsafe evidence fails intact. A failed
  post-publication sync reports uncertain durability, not success.
- Ordinary failed source or copy operations remove their own staging; unproven
  crash artifacts are retained.
- These blocking operations run on a native worker, never the UI executor. Tests
  use injected roots and generated fixture signing keys, never release
  credentials.

#### Desktop boot

- Foundation exposes `VerifiedEngineRelease::verify` and `install`, then
  `InstalledEngine::verified_executable`. Release tooling and desktop boot share
  the pure protocol metadata verifier. The raw-path boot port stays an explicit
  caller-trust port for launcher contracts.
- `open_installed_local_workspace` probes the existing runtime first, without
  device admission. A ready runtime stays usable when the selected artifact is
  missing or invalid. When startup is needed, the port refuses project-owned
  installation roots and verifies bytes, engine identity and exact signed
  metadata before recovery creation or runtime start.
- `InstalledEngineVerifier` is an application-owned budget of four workers shared
  across workspace opens. Cancelled waiters cannot release an admitted worker's
  slot or its short-lived probe; the worker keeps ownership through exit or
  deadline cleanup.
- `LocalWorkspaceHost` composes one runtime job registry and one shared verifier.
  Unique startup leases bind workspace paths; returned document drivers stay
  caller-owned. The application drives the reaper step.
- Committed quit freezes startup and verification admission, cancels and drops
  startup leases, drains admitted verification workers, then hands remaining
  runtime children to the final process-exit or reaper owner. An active lease or
  undrained worker prevents synchronous handoff. Cancelled drain waits keep the
  closing state and do not claim cleanup success. Dropping the host freezes
  admission but does not kill live runtimes.
- The Unix `DesktopDevice` loads identity and pins from an injected data root and
  derives local recovery paths from the canonical workspace runtime identity.
  With no saved selection, it can verify and stage the desktop's bundled archive
  using the compiled build identity, native target, product version and
  compatibility. Archive probes and installation run under the device pin lock
  before publishing the selection. Startup retries short lock contention for up
  to 250 ms (also bounded by the bundled selection deadline), then revalidates
  the installation and reads pins under the lock. Maintenance calls report
  contention immediately.
- Existing workspace attachment and saved engine selection work without the
  original bundle or a release feed. The device shares one workspace host and an
  optional feed poller, which the shell can drive concurrently. Exit closes
  startup admission, drops the feed and drains pending pin publication before
  handing off runtime children.

#### Entry points

- `cate-desktop` loads device state, creates native ports, boots cate-client and
  opens the selected workspace. It installs engine artifacts before local dials.
- `cate-engine serve <root>` acquires the workspace endpoint, validates nesting,
  loads state, composes services and sessions and accepts clients.
  `bridge <root>` connects to or starts it and forwards protocol frames over
  stdio.
- `cate-browser-host` accepts only its launching client's private authenticated
  local channel and is created lazily per workspace. It brokers OS requests to
  the desktop with page identity; web code never sees application credentials.
  - The Unix bootstrap passes only inherited control pipes, an explicit working
    directory and a fresh launch challenge. The host takes an exclusive lock in
    the injected private profile before acknowledging the channel; a competing
    launch reports contention. The child holds the lock until its control loop
    exits, even if the launcher loses its handle to a stalled child. Closing the
    parent pipe releases the host. The bootstrap has no page operations, and
    physical isolation still requires the platform sandbox.
  - Unix desktop composition keeps one child per workspace, including machine
    runtime scope. Browser requests reuse an active host. Workspace close
    releases it and desktop exit joins the rest. Cancelling a close leaves the
    graceful shutdown deadline with the child; a resumed close reaps a stalled
    child once it expires.
  - Status uses the same channel and a per-workspace operation slot. A cancelled
    query leaves its reply for the next caller. Renderer availability is
    independent of the launch handshake; the current host reports unavailable.
- `cate` reads metadata to parse commands and connects with its per-PTY token.
  Its host-level `serve` command bootstraps the engine, trusts the workspace and
  prints the invitation. Stable per-panel launchers refresh executable paths and
  tokens before a restored PTY starts.
- cate-mobile boots cate-client through UniFFI, provides device and native ports
  and forwards foreground/background transitions. It has no hidden JS client
  core.

#### Pending

- Production signing keys, archive extraction and transfer, release-set
  publishing, platform signing and production root-key distribution.
- Installation pruning and in-use pins, abrupt-crash staging cleanup and full
  application-root wiring.
- Graphical event loop and window/browser state flush on desktop exit.

### Data and installation layout

```text
~/.cate/runtime/<build>/            immutable engine, CLI, skills and BUILD manifest
~/.cate/runtime/current             selected installed build
~/.cate/workspaces/registry.lock    short-lived Unix startup exclusion
~/.cate/workspaces/<runtime-id>/
  runtime.sock / runtime.json       local endpoint and runtime identity/status
  activity.lock / workspace-root.json  Unix lifetime lease and native-byte root
  document.json                    document, sequence and durable op metadata
  sessions/<panel-id>.json          panel session state
  sessions/removed/                 bounded removal-undo recovery
  buffers/                         Automerge recovery/checkpoints
  settings.json                    workspace settings
  secrets.json                     runtime identity and tokens
  devices.json / push.json          admissions and push registrations
  direct-network.json              managed Direct listener policy
  trust.json / grants.json          trust and authorized external paths
  browser/                         history, bookmarks and downloads
  skills/                          source registry/cache
  agents/                          hooks, changes, resume stamps, usage caches
  terminal-logs/ / terminal-cli/    bounded history and stable CLI launchers
  screenshots/ / logs/              artifacts and rotated diagnostics
<project>/.cate/                    skills.json, tmp/, worktrees/, .gitignore
<device-data>/                     settings, UI/boot state, workspace history,
                                   runtime pins, device key, website profiles,
                                   update recovery, diagnostics
```

- Windows uses a per-user ACL-protected named pipe in place of `runtime.sock`.
  Device files use OS application-data locations.
- Workspace secrets and device private keys are owner-only. Security state is
  durable before acknowledgement.
- Each module owns retention for removed sessions, artifacts, logs and caches.
  Limits are declared in one table and exercised in cleanup tests. Never retain
  disconnected CRDT edits by keeping unbounded live replicas.
- Detached Unix engines append lifecycle diagnostics (runtime epoch and outcome)
  to the private `runtime.log` after acquiring the runtime lease. At launch a log
  of 5 MiB or more rolls to `runtime.log.previous`, replacing one generation. The
  readiness stream format is unchanged.

#### Local endpoints

- Unix endpoints require an existing directory owned by the effective user with
  mode 0700. Bind prepares a mode-0600 socket under a private staging name and
  publishes it atomically without replacement, so dialers never see the
  bind/chmod window. Dial and accept both verify the peer's OS user.
- The final address is checked against the native socket path limit before
  staging. The 62 single-byte staging names stay within that limit; collisions
  are retained and exhausted staging fails explicitly. Rejection leaves no
  staging entries.
- Cleanup removes only the socket inode this listener owns. The transport never
  removes an existing endpoint to make a bind succeed; stale-owner recovery must
  first prove the previous owner exited.
- OS-user verification does not replace device registration or compatibility
  negotiation. The Unix accept path supplies the peer identity to the engine.
- Outbound local callers (launcher, desktop sessions, stdio bridge, Direct
  control, CLI) use the transport's `LocalClientStream`.
- Tests use short, injected private directories for socket path limits, never
  changing the process environment or account paths.

#### Runtime identity and epoch

- Runtime ID: 32 lowercase hex characters, the first 16 bytes of SHA-256 of
  `cate-runtime-v1\0` followed by the canonical workspace path. Unix hashes native
  path bytes; Windows hashes UTF-16 units little-endian. IDs are machine-local,
  not network identities or secrets.
- Path discovery resolves existing data-path ancestors without creating
  directories and rejects dangling symlinks or any runtime data location inside
  the workspace. The runtime directory is `<data-root>/workspaces/<runtime-id>`.
  Discovery and inspection never acquire an endpoint or create state.
- Endpoint acquisition draws one 128-bit OS-random epoch (32 lowercase hex)
  before creating directories or binding. Every service under that lease shares
  it, and document startup inherits it. Never derive it from paths, versions,
  clock or PIDs. Entropy failure aborts acquisition with no weak fallback. A
  declared epoch-source port allows deterministic tests. Epochs are public
  identifiers, not keys.

#### Startup exclusion and stale-owner recovery

- Unix endpoint acquisition is explicit, after configuration. It revalidates
  paths, prepares private data/workspaces/runtime directories and holds the bound
  socket in an owned lease until resource shutdown finishes. Unsafe ownership or
  mode, or symlink leaves, fail; startup does not repair permissions. Generated
  directories cannot alias outside their namespace. Failed setup may leave
  private directories and registration artifacts but never publishes a running
  status. Service composition, device admission and negotiation follow before a
  workspace is served.
- Within one injected data namespace, startup holds an exclusive nonblocking lock
  on `workspaces/registry.lock` across registry inspection, bind and
  registration. The endpoint lease holds a shared lock on `activity.lock` until
  after its listener drops. An exclusive probe proves a registration inactive. A
  missing activity file counts as inactive for nesting checks but is not proof
  for stale socket recovery. Lock inodes are never unlinked or replaced. The lease
  does not replace socket binding for same-root exclusion. Separate injected
  namespaces (tests, dev runs) stay isolated.
- `workspace-root.json` names the canonical root in native bytes. Format 2 also
  records the socket's device, inode and ctime; format 1 root-only records remain
  readable for nesting checks. Startup checks the recorded identity and runtime
  hash before comparing paths. Active ancestors or descendants reject startup;
  similarly named siblings are allowed. Missing, malformed or mismatched active
  records fail closed. Own corrupt metadata is quarantined explicitly and aborts
  that startup.
- Limits: 8,192 registry entries total, 4,096 directories with activity locks,
  records at most 256 KiB, root bytes at most 16 KiB. Startup accounts for any
  directory or lock it will create before binding; read-only inspection and reuse
  can reach the exact limits.
- Lock contention returns WouldBlock; launchers must retry within a bound.
- Offline maintenance can remove abandoned atomic-write staging for one
  registered workspace (both locks held, at most 4,096 entries), keeping the
  registration, lock inodes, committed and quarantined state and endpoints. An
  explicit command can reclaim an empty private workspace directory left before
  registration, under the registry lock with kernel-verified emptiness.
- After an occupied bind, recovery holds the registry lock, probes the activity
  lock exclusively and reads the root record without mutation. It removes only a
  mode-0600, single-link socket owned by the runtime directory's owner with
  matching root, device, inode and ctime, and keeps the registry lock through
  rebind and durable registration. Live leases, missing or invalid proof,
  root-only records, symlinks, regular files, unsafe sockets and replacement
  inodes are never removed. Failed connections and PIDs are not liveness
  evidence. A crash between bind and registration leaves an unproven endpoint for
  explicit inspection; nothing deletes it automatically.

#### Packaging

Engine archives contain the native engine, CLI and bundled skills. Browser assets
ship with the desktop. Engine-only hosts need neither a GPU nor browser
libraries.

Targets:

| Artifact | Targets |
| --- | --- |
| Desktop | macOS x86-64/ARM64, Windows x86-64, Linux x86-64 |
| Engine | desktop targets plus Linux ARM64 |
| iOS library | devices and simulators |

Pin deployment targets and toolchains in release configuration. Audit Linux
symbols and exercise the minimum supported host image every release. The portable
x86-64 engine baseline is x86-64-baseline ISA on Ubuntu 24.04 with glibc 2.39.
The native runner checks its OS and libc against the checked-in baseline, and
replay checks each executable's ELF ISA notes and glibc requirements against the
floor.

##### Release manifest and archives

- One signed release manifest holds version, compatibility version, build
  identity, artifact digests and signatures. Build engines first and bundle those
  exact artifacts into installers. Install through a staging directory and
  completion marker, never overwrite an active build, and retain builds held by
  live processes. Engine updates use the shared/busy guards and epoch checks in
  architecture 7.10.
- The Unix assembler takes a verified engine manifest and exact binary, a matching
  CLI, the dependency notices and the pinned skill inventory. It writes a gzip
  USTAR archive with fixed order, modes, timestamps and ownership. Archive digest,
  build, target and compatibility go into separate offline signing inputs.
- Archive format 3 embeds the skill-only catalog in the signed payload, so skills
  and licenses verify even after the checkout catalog changes. Formats 1 and 2 use
  their matching external catalog. Format 2 and newer require the dependency
  notice file and check its executable digests.
- The verifier authenticates the exact compressed bytes before decoding, checks
  members against the expected layout and catalog, and checks embedded engine and
  CLI metadata in private scratch space.
- The installer publishes the complete verified payload atomically into the
  managed build namespace under the installation lock, syncing first. It reuses an
  existing build only after matching full layout and bytes. Activation stays with
  device selection.

##### Build-use leases, retirement and pruning

- Managed Unix launches take a shared build-use lease before checking and probing
  the executable. A detached engine inherits the lock at spawn and marks it
  close-on-exec. The kernel releases it when the last descriptor closes. Its inode
  sits beside the immutable build directory and is never removed or replaced.
- Retirement takes a verified release and a private installation root whose launch
  paths all use leases. It holds the installation lock and an exclusive build-use
  lease, checks the exact signed files and atomically moves the directory out of
  the launch namespace. Cleanup removes only verified entries and is retryable.
  The retired name blocks reinstalling that build until cleanup completes.
  Archive retirement reauthenticates the whole package, protects the current
  build and validates the remaining subset on retry. Discovery includes
  interrupted retirements.
- Pruning discovers signed builds under the installation lock with the caller's
  trusted key, target, current build and pins. The current build must verify, and
  a private `current` file must agree if present. Live leases, unknown evidence
  and builds with missing or unverified references are retained. Partial failures
  are reported, never retried under another build or key. Archive-aware pruning
  uses the same retirement with caller-supplied local signed packages; legacy
  formats need their catalogs. `cargo xtask retire-engine-release` applies this to
  explicit signed metadata.

##### Device pins, selection and feed

- The Unix desktop pin owner stores a versioned, durable pin set bound to the
  installation root's path, directory identity and target. Creation is explicit;
  loads refuse missing or corrupt evidence. Pins, selection and pruning share one
  device lock. Older pin records stay readable before a selection exists.
- Selecting a build verifies the artifact and holds its build-use lease until the
  selection is durable. Archive selection stages the package in the managed root,
  checks engine and CLI identities and saves the selection under the device lock.
- An explicit local archive cache can be filled from caller-selected HTTPS assets:
  metadata is authenticated before streaming, signed bounds and the pinned catalog
  are checked, and the package is published atomically. Verified cache hits work
  offline.
- A device-level feed poller gets endpoints, release trust, cache, interval and
  deadline from desktop composition. It keeps one check across canceled waits,
  delays after success or failure, and shows the durable selected build to
  subscribed local workspaces even while the feed is unreachable. Workspaces keep
  their readiness and approval checks for replacement.

##### Signed engine exchange with a machine

- `cate-engine install-engine` (Unix, machine side) takes workspace, data root,
  private installation root, exact build and pinned release key as explicit
  arguments. Input: four-byte big-endian manifest length, manifest bytes, 64-byte
  detached signature. The target is the host's native build. After verifying the
  header it emits a JSON `upload` status if it needs the binary; the sender then
  streams raw bytes and closes stdin. Reads are bounded by the signed length and a
  deadline. JSON `ready` with verified metadata comes only after durable install
  and a native probe. A verified existing build skips upload.
- The desktop sender owns the machine command and its pipes under a deadline. It
  opens and verifies the local file only after an upload request, hashes sent
  bytes, and accepts readiness only for the signed build, product and target
  followed by EOF and exit success. Cancellation kills the command.
- Installation is separate from startup. The desktop opens a bridge first and
  uploads only after the explicit missing-build exit signal. An invalid install
  fails without another upload. Success opens a new bridge within the same
  startup deadline.
- The machine bridge accepts `--install-root`, `--build` and `--release-key` (hex
  DER public key, same on both commands). It probes for an existing runtime before
  loading the install. Cold startup verifies signature, executable digest and
  build metadata and passes the build-use lease to the detached child. The bridge
  stream is transparent from its first byte.
- The Unix startup owner opens the device store only when a readiness probe finds a
  launch is needed, then authenticates the selected manifest with the trusted key
  before creating client recovery or spawning.
- First-time setup on a Unix host without a runtime: the shell reports home, OS,
  CPU and GNU libc so the desktop can pick a release. The desktop checks it against
  the pinned key, the host stages the exact length, checks the digest and runs the
  version command, and after validation the staged engine publishes itself through
  the installation store. The result gives the installed path to the folder picker
  and bridge.
- Release downloads: the caller supplies build, asset URLs, pinned key, native
  `curl` path and private staging path. The host target selects assets. Manifest
  and signature are fetched over HTTPS (redirects allowed) with bounded responses.
  The binary is downloaded only on an upload request, checked for signed size and
  digest, and the staging file is removed afterwards.
- `CATE_DESKTOP_SSH_RELEASE_CATALOG` (optional, device-injected) supplies one exact
  build per other host target: an absolute `curl` path and a `targets` object keyed
  by triple, each entry with `build`, `manifestUrl`, `signatureUrl`, `binaryUrl`.
  Same-target setup uses the selected verified device engine.

#### Machine commands and picker

- The command builder validates SSH destination, port, identity file and jump
  chain and passes one quoted remote command to system SSH with no PTY. Host
  configuration and verification stay with SSH. WSL commands pass distribution,
  exec and each Linux argument separately. The shell launches only builder output.
- Manual SSH input accepts an alias, `user@host`, or supported fields from an SSH
  command. Port, identity, jump and login options become typed fields; other
  options and extra words are rejected. Editing preserves quoted identity paths.
- Discovery reads SSH config under an injected home: concrete aliases in file
  order, then includes (absolute, home-relative or SSH-dir-relative, wildcards
  sorted, cycles stopped by file identity). Hostname, user and port are display
  hints only; commands pass the alias. Match includes are skipped and no
  directives execute. WSL discovery runs the injected executable with
  `--list --quiet`, bounded, accepting UTF-16LE or UTF-8.
- Folder listing and creation run before any runtime starts and create no
  workspace state. The host returns canonical Unix paths; listings hold directory
  names (including links to directories), stably ordered with hidden entries last,
  and flag omitted or excess entries.
- The picker backend carries bootstrap path, SSH prompt scope and selected release
  together. Choosing a folder passes the canonical path and a caller-owned recovery
  session into connect-first startup. The machine opens with its own declaration
  and a private recovery checkpoint scoped to target, folder and remote data root,
  using the same release trust as local engines.
- Responding SSH targets persist in private device state (locked atomic JSON,
  malformed state preserved). Browsing starts at a saved folder or falls back to
  home. A synchronized workspace can record its folder as the next start. Forget
  removes the exact target. WSL distributions are excluded from this store.
- SSH askpass: the desktop prompt owner binds a private socket and checks a
  per-owner capability and peer OS user. SSH runs the desktop executable as a
  helper that forwards prompt text and kind and returns the answer only to SSH via
  stdout. The helper exits with its parent SSH; the shell withdraws the prompt when
  the socket closes. Commands in one scope share a private OpenSSH control socket
  (60 s idle persistence); closing the scope sends `ssh -O exit` to that socket
  only. If a safe control path does not fit, ordinary askpass applies. The macOS
  picker shows confirmation and masked input; cancel withdraws the open and closes
  the scope, and later selections get a fresh scope.
- The macOS Open Workspace picker lists saved SSH machines and takes a typed
  SSH command. Either opens the machine folder dialog over Welcome or the shown
  workspace, which keeps running while the worker reaches the machine. The
  dialog binds the open to the listed canonical folder, discards actions from
  an earlier dialog generation, and the trust decision is made in the
  initiating window before content shows.

#### Workspace history and window scopes

- One device-owned history holds local folders (native path bytes) and machine
  workspaces (validated SSH target or WSL distribution plus host-reported
  canonical folder). Client core keeps recent-first navigation separate from the
  manually ordered sidebar.
- An open is recorded after document and trust synchronize. Path aliases count as
  one workspace. Closed workspaces stay in recents and restore without a new visit.
  Forget removes the record. Reorder checks membership so stale entries do not
  return. At 64 entries a new visit can replace the oldest closed record.
  Local-only records upgrade on next change; malformed records stay intact.
- History errors surface separately from connections. If history is unreadable,
  Welcome reports it and still allows a fresh open; saved entries and
  sidebar-membership actions need readable history. The history worker retries a
  busy lock for up to 250 ms and reads only after locking.
- Restoring checks the entry is still listed, resolves to the same folder and, on a
  machine, matches the prepared target. Failure keeps the entry. Local and machine
  startup share one admission gate.
- Navigation reconciles each injected window ID on sidebar changes: a listed
  selection stays, otherwise the first listed workspace or Welcome. Request scopes
  expire with their selection, window or membership; restoring creates a new
  membership that cannot revive old prompts. A pending-open scope belongs to the
  initiating window. The first trust prompt is admitted after the initial document
  and is bound to the open, connection attempt and trust snapshot; closing,
  switching, superseding or exiting withdraws it. As in Electron, declining
  is not remembered: it withdraws the open. Start for a stopped workspace
  uses the same flow, bound to window, membership and displayed epoch.

#### Runtime lifetime, settings and power

- `runtime.lifetimePolicy` / `runtime.setAlwaysAvailable`: writes compare epoch and
  revision and publish private `settings.json` durably before updating idle
  policy. Default allows configured idle shutdown. Always Available keeps an idle
  runtime across launches; disabling starts a full grace period once the last
  client and retaining work are gone. Stop and update stay explicit.
- The runtime rechecks the lifetime file at most once per second and once before
  idle shutdown. Valid external changes advance the revision; equivalent rewrites
  refresh the write baseline only; missing or invalid observations keep the
  accepted policy. External edits conflict with writes until observed. Loading
  keeps each valid key (unknown keys ignored, invalid values default); unreadable
  JSON or an unknown format fails startup with the file intact.
- `runtime.pollLifetimePolicy`, `runtime.pollPowerStatus` and other polls wait up to
  a 25-second heartbeat; a stale epoch or revision returns current state at once.
  The desktop cancels dropped polls through the normal control-channel path.
- Generic workspace settings: `runtime.workspaceSettings`,
  `runtime.setWorkspaceSetting`, `runtime.pollWorkspaceSettings` cover every
  workspace key of `cate_model::settings::CATALOG` without a dedicated owner
  (`SettingsTable::workspace_service`). Writes validate against the catalog and are
  stored by name in `workspace-settings.json`. Loading and outside edits are per
  key; unreadable JSON is moved aside and defaults apply. Each accepted change
  moves the revision by one. A subscriber one revision behind gets only moved keys,
  others get a full snapshot. Typed-owner keys (Cate API permissions, lifetime,
  direct network, agent hooks and prices, terminal scrollback) keep their own
  endpoints for now.
- `runtime.powerStatus` / `runtime.setKeepAwake`: clients request an idle-sleep
  assertion for up to five hours or until stopped. It retains the runtime and ends
  with its epoch. On macOS the owner runs `caffeinate` fenced to the engine PID,
  with an OS timeout for timed requests, and reaps expired, replaced and canceled
  helpers. Timed requests publish their expiry as runtime-machine Unix
  milliseconds (also tracked by a monotonic timer). Writes carry epoch and revision.
- Automatic assertions (macOS) are reported separately from the manual mode and do
  not move its revision. Triggers: running one-shot terminal commands; admitted
  clients reporting active attention with an interaction in the last ten minutes
  (expiry observed without a new report; away or disconnect removes it at once);
  running agent turns; and Always Available for the current epoch. Desktop
  publishes attention from window activation. `runtime.setLifetimeActivity`
  durably selects the agent, command and attentive-client triggers (only
  attentive clients by default and when absent, so a workspace its clients left
  stops after two seconds). The desktop starts runtimes with Electron's
  five-minute grace for dropped connections. A connection being admitted holds
  off an idle stop, and opening a workspace whose runtime stops meanwhile starts
  a new one. Disabling agents or commands lets idle shutdown
  proceed with that work running; explicit stop and update still check busy
  work. Disabling attention stops power requests while connected clients still
  retain the runtime. The desktop Availability page offers these as Electron's
  After closing choice: Stop it (clients), Finish running work (agents, clients
  and commands unless Include terminal commands is off) and Keep available
  (Always Available); any other combination shows as Custom.
- Shells contribute command activity while the kernel reports a foreground PTY
  process group distinct from the shell's. The process owner samples during its
  reap loop and again before freezing idle shutdown. An idle shell permits
  shutdown. Built-ins and jobs without a distinct group are not detected.
- `terminal.list` entries carry an optional `foreground` program from the same
  sample, read once per group off the process worker (`/proc` on Linux, one `ps`
  elsewhere). The desktop titles default-named tabs with it and asks before
  closing. The removal guard admits a shell at its prompt and requires explicit
  discard for a foreground program or other live process.
- `terminal.resolveLink` resolves a path from terminal output against the shell's
  cwd and answers only a regular file inside the workspace, as a relative path.

#### Update, stop and repair

- `runtime.updateReadiness` reports the epoch and whether other admitted
  connections or retaining work exist (live trusted processes and open text
  buffers count; pending connections and saved pairings do not).
- `runtime.commitIdleUpdate` checks the epoch, flushes the document and fences
  text work, process starts and admissions; it requires a sole client and idle
  workspace. Shutdown runs once the reply flushes or is discarded.
  `runtime.commitConfirmedUpdate` follows explicit approval, rechecks sole
  admission while fencing, joins children and keeps published drafts. Shared
  runtimes refuse both. The caller owns verified replacement launch and must see
  the requested build in a new epoch before reporting success.
- The Unix desktop drives idle replacement from the live connection: readiness,
  artifact probe, local recovery checkpoint, commit, wait for endpoint retirement,
  fresh startup job, reconnect with recovery state and saved trust. Progress:
  checking, verifying, stopping, launching, synchronizing. Client predicates refuse
  known downgrades and need exact metadata and a fresh epoch. Same-version rebuilds
  are allowed on request.
- Automatic checks run once per live connection for an older compatible runtime;
  the device selection loads only for cold launch or an older release, and must be
  compatible and strictly newer (SemVer prerelease ordering, build metadata
  ignored). Feed-backed local workspaces also recheck when the selection changes;
  unchanged offers do not retrigger. Busy yields a one-use prompt bound to
  connection, epoch, exact signed build, window and sidebar membership; a new
  selection or closed scope invalidates it. Decline leaves the runtime running;
  approval reruns readiness and artifact checks. Canceled steps retain the job.
- Machine workspaces: an attach-only bridge runs first and its dedicated
  runtime-absent exit status permits cold launch. Idle and busy updates follow the
  same rules over the admitted bridge; the signed install completes before commit,
  the desktop session and recovery journal are kept, and the launcher retries while
  the old engine releases its endpoint.
- Stop: `runtime.stopReadiness`, `runtime.commitIdleStop`,
  `runtime.commitConfirmedStop`. Readiness carries client count, membership
  revision and busy state; shared or busy stop needs approval, and any membership
  change invalidates it. The runtime fences admission under the membership lock,
  pauses mutations, flushes admitted edits and durably writes a private stop record
  (workspace identity and epoch) before a committed reply. Definite storage failure
  restores admission; an uncertain directory sync errors and shuts down without
  acknowledging. A terminal Stop notice follows the reply on control connections
  with a bounded write deadline. The desktop enters Stopped on the reply or when a
  reconnect finds the record. Reopen surfaces the stopped epoch; explicit Start
  supplies it and the new runtime clears the record before readiness. Machine
  bridges check the stopped epoch before provisioning for Start.
- Repair: `runtime.repairReadiness`, `runtime.commitIdleRepair`,
  `runtime.commitConfirmedRepair`. Repair connections admit no device; commit
  requires zero compatible workspace connections, and idle repair also no
  retaining work. The desktop keeps the incompatible session blocked and tries
  repair once per episode when its wire version is newer and the selected signed
  replacement is at least the peer's product release. Busy offers a one-use
  approval bound to attempt, epoch and exact build; approval joins children and
  keeps drafts. Workspace RPCs stay blocked through repair. A newer incompatible
  runtime needs an application upgrade. An older engine without repair can be
  stopped from a compatible client and reopened through signed cold start. The
  replacement must answer at the signed build and a fresh epoch, and trust still
  applies. Machine repair uses a separate attach-only bridge to the observed engine
  on its private endpoint.

#### Build identity and release agreement

- Version metadata includes the actual Cargo target and an optional build ID.
  `--build-id` takes an explicit safe ID; `--derive-build-id` hashes the committed
  Git revision and tree, lockfile and bundled asset manifest, checking a clean tree
  before and after compilation. Unidentified builds report no ID.
- Build metadata is diagnostic, not a signature or compatibility decision.
  Compatibility depends only on protocol name and integer version. The optional
  fields stay compatible with peers that lack them. Negotiation bounds and
  validates untrusted identity fields. Desktop transports expose the peer's
  negotiated version and clear it on disconnect.
- The signed engine manifest records compatibility so release tooling can compare
  it with the built engine.
- The release agreement gate verifies signed inputs, installs into an injected
  private root and runs path-free `version --json` (4 KiB cap, five-second
  deadline, exact-child kill and reap). Only an identified engine whose product,
  protocol, compatibility, build ID and target match passes; the engine artifact
  marker keeps the CLI from satisfying it. It never runs an unverified download,
  cross-target probes need their native host, and it does not publish or certify
  missing assets.

#### Pending

- Windows endpoint acquisition (ACL-protected pipe lifecycle).
- Native Linux and Windows verification of startup exclusion.
- Retention for populated runtime directories.
- First passing native run on the portable x86-64 baseline.
- Production release feed configuration, graphical application wiring and native
  remote credential prompts.
- Native Windows WSL process integration and execution, real Windows discovery,
  native UI prompts, native picker wiring for folders and discovery.
- Release ID allocation and complete release-set publication.
- Automatic power assertions on other platforms and rendered power controls.
- Hook installation for provider-driven power, standalone shell discovery,
  validation against installed providers, extension prompt context and tool-detail
  forwarding.
- Codex compressed predecessors, indirect parent jumps, selected-rollout proof for
  Resume, and usage across the lineage.
- Native rendering of update prompts and the Stop notice; native repair view
  wiring; live SSH and Windows WSL repair verification.

### Diagnostics

Use [tracing](https://github.com/tokio-rs/tracing) for structured logs and
performance spans and the [official Sentry Rust SDK](https://github.com/getsentry/sentry-rust)
for bounded shell crash/error reports. Allowlisted usage events go through the
native HTTP client. Scrub user paths and browsing URLs, exclude workspace content
and secrets, and cap event queues and shutdown flushing.

Runtime warnings use the workspace notification stream and stay available to later
clients. The desktop reads it with a cursor on the admitted document connection,
independently of agent activity polling. New warnings use the agent notification
focus and device settings, keep their own dismissal identities, and are not
duplicated when the document status already shows them.

## System coverage

Implementation mapping for every current logical module family. Paths identify
existing requirements, not code to translate mechanically. Each row has an owning
crate/module and a behavioral acceptance suite. The only intentional product
reductions are the editor/IDE exclusions and Office preview scope stated above;
browser/protocol implementation technologies are replaced.

| Existing system | Rust owner | Acceptance coverage |
| --- | --- | --- |
| kernel/rpc | protocol + transport/rpc | Typed dispatch, errors, cancellation, stream limits, reconnect/epochs |
| kernel/api | protocol/api + engine/api + cli | Catalog-derived parsing/help/permissions/targeting and caller-only admission |
| kernel/settings | model/settings + foundation/state + engine/client stores | Scope, validation, external edits and shared propagation |
| kernel/lifecycle, kernel/state, kernel/log | foundation + engine/runtime + client/core | Flush order, atomic writes, quarantine, shutdown, diagnostic redaction |
| kernel/interaction | model/interaction + client/host + desktop/app | Themes, actions, shortcuts, menu generation, keyboard ownership, UI port |
| runtime/daemon | engine/runtime + transport/machine + foundation/install | Single runtime, nesting, serve/bridge, SSH/WSL, busy/idle stop, install/update |
| runtime/data | foundation/state + engine/runtime/data | Root/network identities, private paths, single writers, recovery |
| runtime/transports, runtime/security | transport | Local/bridge/QUIC/relay equivalence, identity pins, TLS, bounded admission |
| runtime/pairing, runtime/connect | transport + engine/runtime/pairing + client/workspaces | Invitations, registration, endpoint changes, join/revoke and hostile relay |
| runtime/tunnel, runtime/power | engine/runtime + transport + native ports | Loopback-only dialing, IPv4/IPv6, timed awake and lifetime triggers |
| runtime/push | engine/runtime/push + mobile/native notification extension | Sealed payloads, invalid-target cleanup, revoke and collapse |
| workspace/document | model/document + engine/workspace/document + client/document | Shared placement, atomic guards, optimistic convergence, durable ack, undo |
| workspace/lifecycle | engine/workspace/trust + client/workspaces | Open/trust sequencing, revoke, close/history/forget |
| workspace/canvas | model/canvas + desktop/layout | Placement, mini docks, pan/zoom, minimap, detachment and culling |
| workspace/files | engine/workspace/files + client/features/files | Path grants, symlinks, CRUD/search/watch, imports, scoped serving and conflicts |
| workspace/repository | engine/workspace/repository + client/features/repository | Git operations, PRs/auth, worktree reconcile, bounded status/diff caches |
| workspace/skills | engine/workspace/skills + client/features/skills | Sources/registry, install/mirrors, trust, atomic publish, edited-copy protection |
| workspace/relations | model/relations + engine/workspace/relations + client/features | Duplicate-pair guards, context modes, connected drafts/autosave/prompt flush |
| workspace/notifications | engine/workspace/notifications + client/features | Retained warnings, focus/settings gate, cancellation and banners |
| services/terminal | engine/services/terminal + desktop/panels/terminal | Real PTY, screen protocol, shell/env, cwd, continuation |
| services/browser | engine/services/browser + browser + desktop/browser | Data/passwords, page operations, focus, routing, uploads/downloads, passkeys |
| services/agents | engine/services/agents + client/features/agents | All seven provider adapters, setup/auth/hooks, queue, reset, resume, usage, edits |
| client/core, client/connections | client/core + client/connections | Injected boot, feature declarations, subscribe/release, liveness and updates |
| client/workspaces | client/workspaces + desktop/app | Machine picker, join/share, ordering, recents, trust and inert reconnect views |
| client/document, client/host | client/document + client/host | Optimism/presence/undo, panel flows, close guards, links and UI requests |
| panels/framework | model/panels + engine/panels/framework + client/host | Complete definitions, snapshots/ops, surface brokerage and removal recovery |
| panels/terminal, panels/editor, panels/browser | engine/panels + desktop/panels + mobile shell | Type lifecycle, shared resources, native text/terminal/web input |
| panels/review | engine/panels/review + desktop/panels/review + mobile shell | Recorded edits, commit/conversation/PR sources, lazy pages and reviewer launch |
| panels/canvas, panels/surface | model/panels + engine/panels + desktop/panels | Canvas ownership, no nested canvas and placement-preserving replacement |
| shells/desktop | desktop + foundation/platform + browser | Native windows/menu/dialogs/drag/capture, device state, crash recovery, updater |
| shells/mobile, ios | mobile + ios | Same core/protocol, every supported panel, chat anchors, pairing and push |
| cli | cli + protocol/api + engine/api | Token refresh/revoke, stable launchers, full catalog and serve refusal in PTY |
| Markdown, syntax, image and PDF previews | desktop/editor + browser + bundled assets | Native Markdown, on-demand coloring, images, offline PDF.js and cleanup |
| Release, telemetry and existing test infrastructure | xtask + foundation + desktop + test-support | Cross-platform packages, reproducible manifests, telemetry policy and all suites |

The API catalog covers version, panel, canvas, terminal, browser, editor, agent and
UI notification methods. Do not reintroduce a Review API or editor-content API
removed from the current model. Review remains recorded agent changes; repository
comparisons and mutations remain separate repository views.

The Cate Connect service lives in `crates/cate-connect` as its own deployable.
Define the rendezvous, relay and push contracts in cate-protocol, put the
encryption both sides need in cate-transport and start the real service in
tests. Coordinate its release with the native clients. The Electron service in
its own repository keeps running unchanged; workspace communication must never
rely on its WebRTC/Noise protocol.

## Test system

Use Rust's [built-in test harness](https://doc.rust-lang.org/cargo/commands/cargo-test.html),
Tokio async tests and [GPUI's test contexts](https://docs.rs/gpui/latest/gpui/attr.test.html).
Keep unit tests next to their modules and crate integration tests in each
crate's `tests/`. cate-test-support is a dev-only library, never linked into a
shipping application. Fixtures contain sanitized data and expected behavior,
not captured credentials or user workspaces.

### Suites and ownership

| Suite | Location and execution | Required evidence |
| --- | --- | --- |
| Pure/domain | model/protocol unit tests | Reducer invariants, conditional inverses, complete registries, validation, frame schema |
| Runtime integration | engine/tests | Real temporary state/files/repos/PTYs; single-runtime races, dirty guards, trust and crash recovery |
| Shared client scenarios | client/tests using test-support | Same scenario through local, machine-stdio, QUIC and TCP relay; two clients converge after reconnect |
| Transport/security | transport/tests | Wrong/revoked pins, invitation reuse/expiry, hostile relay, slow readers, fragmentation, deadlines and cancellation |
| Browser integration | browser/tests | Local HTTP/HTTPS/WebSocket sites, cross-origin frames, page actions, focus, IME, sandbox, routing and host failure |
| Native desktop | desktop/tests | GPUI view/state tests plus real-window input, drag/dock/canvas/detach and OS integration tests |
| Documents | browser/desktop tests with fixtures/documents | Markdown/code blocks, images, PDF.js pixels/search/selection/passwords, offline assets and memory release |
| Provider contracts | engine/tests/agents + fixtures/agents | Deterministic fake-CLI hooks/transcripts/setup/queue/reset/resume/usage/change attribution for every provider |
| Installed provider CLIs | engine/tests/agents/installed | Real pinned CLI binaries against local fake provider/auth services; hooks, prompt input, switching and setup without paid accounts |
| Live providers | engine/tests/agents/live | Dedicated test accounts against real provider services: real hooks, interrupt, approvals, resume and authenticated operations |
| Mobile | mobile integration tests + ios XCTest/XCUITest | FFI cancellation/lifetimes, multi-client use, native input, chat anchors, QR and push extension |
| Package/update | xtask-driven release fixtures | Signed/checksummed assets, headless install, SSH/WSL bootstrap, busy/shared guards, interrupted app/engine install and rollback |
| Performance/soak | release builds launched by xtask | Correct fresh output, frame/input latency, total process/GPU memory, idle wakeups, reopen/teardown and leak detection |

Do not use a browser DOM automation tool to stand in for native GPUI UI tests.
Test-only control ports can arrange state and inspect models, but native
pointer/keyboard/IME/focus/accessibility checks use actual platform input.
Compile those ports only into test binaries; production executables expose no
testing endpoint. Page-driver tests exercise web content separately.

Transport scenarios assert semantic equivalence, not identical packet timing.
Use deterministic seeds and controlled clocks for randomized operation
sequences, reordering/disconnect schedules and convergence checks. Always record
the seed on failure. Set up independent temporary repositories and branches;
tests must not depend on this checkout being clean or on its branch name.

Every process fixture owns a unique data directory, local endpoint and child
process group/job. Cleanup has a deadline, verifies all children/handles exited
and reports forced termination as a failed graceful-shutdown check. No fixture
kills unrelated developer processes. Tests cannot write provider-global
settings; live suites run in explicitly provisioned accounts and test homes.

Keep public-network website and live-provider checks separate from hermetic PR
checks. Run them on scheduled and release jobs with explicit availability
results; an outage or missing credential never becomes a passing test. Physical
passkey, security-key, camera and mobile push scenarios have named release
acceptance records rather than simulated-success claims.

### Writing unit and integration tests

- Pure modules use `#[cfg(test)] mod tests` and ordinary `#[test]` functions.
  Assert observable behavior and invariants (a rejected document operation
  leaves state untouched, conditional undo preserves another client's edits, a
  stale file hash rejects a save). Exercise boundary cases and real failure
  paths rather than restating branches.
- Async services use `#[tokio::test]` with controlled clocks and bounded waits.
- Integration tests in `crates/<crate>/tests/` exercise public interfaces and
  real temporary resources.
- GPUI tests use `#[gpui::test]` with deterministic contexts for view state,
  focus policy and component interaction. They do not substitute for real
  native windows. Swift unit/UI tests remain XCTest/XCUITest.

cate-test-support exposes typed `WorkspaceFixture`, `ClientPair`,
`FakeProvider`, `LocalWebSite`, `ReleaseFixture` and `AppDriver` helpers. Each
test creates its own initial state or owns a complete multi-step scenario; no
test depends on another having run. Resource constructors return ownership
guards, and completion verifies teardown as well as assertions. Golden files
record protocol results, terminal cells, document output and rendered reference
regions. Update them only through `cargo xtask update-goldens` and review the
diff; ordinary test runs never rewrite references.

```sh
cargo test -p cate-model document::tests::undo_preserves_remote_edit
cargo test -p cate-engine --test files stale_save_is_rejected
cargo test -p cate-client --test shared_workspace
cargo xtask test-e2e --filter editor_save
```

The named test IDs and fixture helpers are the authoring contract for the
harness. Implement them with the owning suites, not as production APIs.

### Native end-to-end harness

Native E2E scenarios are Rust under `crates/cate-desktop/tests/e2e/`, with one
Cargo integration-test entry point at `tests/e2e/main.rs`. `cargo xtask test-e2e`
builds and launches `cate-desktop-e2e`, the real engine and the real browser
host against isolated device/workspace directories. The test executable shares
the production composition code and adds only instrumentation; it does not
replace the runtime, renderer or input pipeline.

The runner resolves the harness, engine and browser host from Cargo's artifact
output. On Unix the fixture starts an engine and synchronizes the desktop
through the regular device and workspace owners. The desktop sends a typed
readiness report through a Unix socket in the private fixture directory. The
runner checks a per-launch nonce, bounds report size and wait time, and compares
epoch and peer version with the owned engine's readiness message. It reaps the
desktop, verifies the engine survived desktop exit, then shuts the engine down
and checks its endpoint is gone. The desktop launches the resolved browser
executable, checks its private control reply and verifies concurrent reuse; it
reaps a browser on explicit workspace close and another on device exit. A named
filter must match a compiled scenario. The runner relays harness stdout/stderr
live and, on failure, keeps the last 64 KiB of each stream in a private
`reports/native-e2e/run-*` directory with a status file (selected scenario,
process outcome, discarded bytes).

`AppDriver` responsibilities:

- Launch the process set, open a fixture workspace, connect its private test
  channel and report which native windows are ready.
- Expose stable semantic selectors (action IDs, panel/resource IDs, accessible
  roles and labels). Never depend on DOM/CSS, bare display coordinates,
  localized titles or private GPUI internals.
- Use typed queries for document/session state, presented-frame generations,
  focus, bounds and resource lifetime. Setup may seed through ordinary
  operations; assertions about clicking or typing use the real UI path.
- Deliver clicks, drags, scrolling and keys inside the app as events of the
  platform's own toolkit, at the point where the toolkit receives real ones. On
  macOS the app builds an `NSEvent` and passes it to `NSApplication sendEvent:`,
  so window hit testing, the first responder, menu key equivalents, GPUI key
  bindings and `NSTextInputContext` run as for a real event. Never call a
  feature's handler, and never post to the global event stream, move the
  pointer, activate the app or make its window key. Assert the expected focus
  first. Windows and Linux need an equivalent before their gates can pass.
- On failure capture the application window, semantic tree, process tree, logs
  and frame timeline. A state change alone does not prove visible pixels.
- Wait for specific state/revision/frame outcomes with deadlines. No fixed
  sleeps as synchronization and no automatic retries of failing functional
  tests.
- Close the app, verify engine/browser/PTY lifecycle against the scenario's
  policy, and remove only fixture-owned resources.

Example: an editor-save scenario opens a fixture file through the file tree,
finds its editor by panel ID, focuses it with a click event, types with key
events, presses the Save shortcut, and waits for matching file
contents and the presented clean state. A two-client version checks the other
window's text and dirty state before and after. The test never calls the save
handler directly.

Build the instrumented entry point only with the explicit `e2e` Cargo feature
and a distinct binary name. Declare `required-features = ["e2e"]` on the test
binary and its integration-test target so headless tests do not launch it. The
private channel uses a fixture-owned local endpoint and launch nonce and exposes
no shell evaluation or unrestricted file API. The app connects to the fixture's
endpoint and opens none of its own. Release packaging rejects that
binary and feature. Physical permission prompts, IME, clipboard, passkeys and
accessibility run on configured graphical runners with the required OS
permissions. Missing runner support fails the gate; it is never a passed
physical test.

GPUI context tests run headlessly; native E2E needs a live graphical session.
On macOS the native probe and E2E runner share an exclusive lock in the
OS-selected per-user temporary directory, across checkouts. An occupied console
fails explicitly before the fixture starts. Run Linux X11 and Wayland in
separate jobs, Windows in an interactive desktop session and macOS in a
logged-in GUI session. Containers alone do not prove native focus or IME.

#### Focus emulation and what it cannot prove

Driver tests run while a person keeps using the Mac. `cate-desktop-e2e` runs the
same `native_ui` and session code as `cate-desktop`; only its entry point, the
driver and the AppKit emulation differ. The emulation lives beside the driver
and patches no vendored source. Inside that process only:

- The app is an accessory app and activation requests do nothing.
- Windows open behind all others and ignore the real pointer.
- `isKeyWindow`, `isMainWindow`, `keyWindow`, `mainWindow`, `isActive` and
  `occlusionState` answer as for a visible window the person is using.
  AppKit routes key events by its private `_keyWindow`, which is answered too;
  without it `sendEvent:` offers a key only as a key equivalent and beeps.
- The first responder's `NSTextInputContext` is activated before each key. In an
  inactive app it does not stay current, and AppKit then drops typed text.
- While the main display sleeps, a thread has every window draw at about 60
  frames a second. The compositor then never returns a presented drawable, so
  the display link would stop after three frames. Capture fails and names the
  reason, as the compositor answers with an empty image.
- Window levels stay normal, and the general pasteboard is a private one, so a
  test neither covers the person's windows nor replaces what they copied.

Queries read the app's own accessibility tree, so they see what an assistive
tool sees. Capture reads the app's own window, also while it is covered.

The driver therefore proves nothing about the following. They stay with the
signed native probes, which need an unlocked console and send real input:

- real window activation, key window changes, window ordering and the
  first click into an inactive window;
- occlusion, frame pacing while hidden, Spaces and full screen;
- system input methods, dead keys and keyboard layouts;
- the shared clipboard, its privacy prompt and other permission prompts;
- drags to or from another app, the pointer image and real hover;
- VoiceOver and other assistive tools as separate processes;
- signing, sandboxing and the packaged app's entry point.

Pending: Servo presentation in the E2E harness, the process tree and frame
timeline in failure evidence, and the drivers for Windows and Linux.

### Coverage of existing tests

Port behavior, fixtures and assertions from the current tests into these
suites; do not keep the old implementation to run them. The behavioral
inventory lives in `fixtures/coverage/workflows.json` with ID, owner, suite,
scenario/test names and supported targets. Every existing test file and its
scenarios map to replacement coverage or to an explicit product-scope
exclusion. No scenario silently disappears when a framework is removed. CI
checks completeness and that referenced tests exist.

The inventory records static registrations from the digest-matched legacy
sources with file, line and column. Repeated registrations and computed titles
still need review against the source before replacements are assigned. Each
entry in `scenarios` links a source location to a test or a documented
exclusion. Lower-level tests stay in `foundation_tests` until their equivalence
to specific scenarios is established. `cargo xtask inventory` (also part of the
regular check) validates the inventory and its references; evidence must come
from declared tests or registered native fixtures. Scenario-level extraction is
unfinished.

| Current tests/tooling | Rust replacement |
| --- | --- |
| Vitest `.test.ts` | Pure Rust tests, async service tests and public-interface crate integration tests |
| Vitest/jsdom `.test.tsx` | GPUI component/view tests; native E2E for actual input, focus and rendering |
| Opt-in `.itest.ts` | Separate installed-CLI/local-server and real-provider suites, selected explicitly |
| `src/test/shared/` and `e2e/shared/` | Reusable Rust scenarios across two clients and every transport |
| Playwright functional specs | AppDriver native E2E, preserving dock/canvas/drag/detach/files/search/CLI workflows |
| Browser action/network/session/background specs | Real Servo/browser-host fixtures plus desktop input and composition scenarios |
| Public browser-site specs | Explicit scheduled public-network checks, separate from local-site correctness gates |
| Browser soaks and memory/performance profiles | Repeatable release-build workloads with process/GPU accounting and freshness checks |
| Script `.test.mjs` and smoke scripts | xtask/foundation integration tests for build IDs, archives, signing, manifests and installation |
| Agent hook/setup/change tests | Fake CLI fixtures, real installed CLIs with fake services, and isolated real-provider runs |
| iOS unit and UI tests | XCTest/XCUITest over the UniFFI core, with existing scrolling/math behavior retained |
| Dependency-cruiser and preload guards | Cargo graph/module checks, executable isolation, complete registries and test-feature exclusion |

Collect source-based Rust coverage with the pinned toolchain's instrumentation
and LLVM `llvm-profdata`/`llvm-cov` through `cargo xtask coverage`. Report
uncovered core/protocol branches with test results. Coverage numbers do not
replace required scenario coverage. Keep native screenshots and golden pixel
checks scoped to stable fixture regions, fonts, scale and color settings.

### Repository commands and CI

`cargo xtask` is an alias for `cargo run -p xtask --`. xtask orchestrates
tools rather than duplicating Cargo.

| Command | Behavior |
| --- | --- |
| `cargo xtask check` | fmt check, clippy with warnings denied, compilation, architecture and dependency checks |
| `cargo xtask test` | Unit, crate integration, hermetic provider fixtures and shared transport scenarios |
| `cargo xtask test-native` | Browser-host integration and native OS component checks |
| `cargo xtask test-native --gpui-probe <app>` | Verify the signed GPUI prototype's on-screen window capture on macOS |
| `cargo xtask test-native --gpui-input <app>` | Accessibility press and counter check on the signed GPUI prototype (unlocked macOS) |
| `cargo xtask test-e2e [--filter <id>]` | Real application scenarios through AppDriver in a serialized graphical session |
| `cargo xtask test-installed-agents --agent codex --release <version> --executable <path>` | Pinned arm64 macOS Codex launch and resume against a local fixture service |
| `cargo xtask test-installed-agents --agent pi --release <version> --node <path> --package-root <path>` | Pinned arm64 macOS Pi startup, loopback model turn and authenticated lifecycle hooks in an owned PTY |
| `cargo xtask test-live-agents [--agent <id>]` | Explicit real-provider suite with dedicated credentials |
| `cargo xtask test-public-sites` | Public-network browser checks, separate from hermetic tests |
| `cargo xtask coverage` | Instrumented core/protocol/service tests and LLVM coverage reports |
| `cargo xtask test-mobile` | UniFFI integration, simulator build and native mobile tests |
| `cargo xtask perf` | Release-build correctness/resource workloads and retained artifacts |
| `cargo xtask package --target <target>` | Native engine/desktop staging, assets, integrity metadata and package smoke checks |

Other signed native modes (`--desktop-terminal-keyboard`, `--desktop-terminal-mouse`,
`--desktop-terminal-fit`, `--desktop-terminal-ime`, `--desktop-file-drop`,
`--bonjour` and the Files, Editor, Repository, Browser and PDF probes) follow the
same pattern: a signed app, real native input and a private fixture.

`cargo xtask test` first builds the headless engine and CLI with the explicit
`cate-test-fixture` ID (also used by the workspace tests), resolves their
executables from Cargo's JSON artifact output and injects `CATE_TEST_ENGINE`
and `CATE_TEST_CLI`. It never guesses a target/profile path or searches release
installations. The desktop process-recovery test fails without that engine. Its
ignored child test is only a subprocess dispatch entry point; the mandatory
parent runs it for each phase. Test-support owns child handles and bounded
status pipes and kills/reaps them on teardown. No engine implementation is
linked into the desktop. Running that integration binary directly requires
injecting the current Cargo-built engine explicitly.

Enforce the crate dependency allowlist with
[`cargo metadata --format-version 1`](https://doc.rust-lang.org/cargo/commands/cargo-metadata.html).
Inspect resolved normal/build dependencies and enabled features per shipping
target, not just direct manifests. Fail if UI/browser/engine dependencies cross
the boundaries above, if test-support becomes a production dependency, or if
language-server/highlighting backends outside the selected design are enabled.
Check capability/API/settings/action/provider/panel completeness through typed
registries and contract tests. Rust module privacy enforces internal entry
points.

CI rules:

- PR CI runs formatting, clippy, compile, unit/integration and architecture
  checks on macOS, Windows and Linux.
- The native/browser suite runs on graphical runners with one serialized UI
  slot per runner; test-e2e runs separately from headless tests.
- The macOS job builds the mobile bridge and runs simulator tests.
- An installed-provider matrix runs real CLIs against local fake endpoints
  without production credentials, including on untrusted PRs.
- Real-provider jobs run only in trusted scheduled/manual/release contexts with
  dedicated accounts; their secrets are never exposed to forked PR code.
- Release CI covers every advertised artifact and minimum supported OS image,
  runs provider contracts and native suites, verifies all bundled
  viewer/worker/font assets offline, and publishes only a complete signed
  release set. Keep symbol files and failure artifacts.
- [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) runs in a separate
  nightly job (targets in `fuzz/`) for framed input, terminal screen packets,
  document operations, path normalization and provider parsers. Minimized
  reproducers become regression fixtures. The fuzz crate stays out of the
  shipping Cargo graph.
- Performance jobs use release builds on controlled hardware and do not
  replace correctness tests.

## Development infrastructure

Local commands and CI use the same xtask implementations, with target/feature
overrides passed explicitly.

### Setup, build and iteration

`cargo xtask doctor` checks the pinned Rust toolchain, rustfmt, clippy, native
compiler/linker, platform SDKs, Git, browser build dependencies and graphical
runner permissions, plus Xcode, XcodeGen and iOS targets on macOS, and reports
exact missing prerequisites. `cargo xtask setup` fetches locked Cargo sources
and verified bundled assets and prepares local build directories. Native
development and the application runtime do not need Node. Provider CLIs keep
their own dependencies; deliberate viewer/diagram asset refresh may use
upstream JavaScript build tools in the isolated asset-maintenance job.

| Command | Development contract |
| --- | --- |
| `cargo xtask doctor` | Diagnose toolchain, platform, browser and test prerequisites |
| `cargo xtask setup` | Prepare locked sources, verified assets and development state |
| `cargo xtask build [--target <target>]` | Compile native desktop, engine, browser host and CLI for the selected target |
| `cargo xtask build-engine --target <target>` | Compile/package a headless engine and CLI without UI/browser libraries |
| `cargo xtask dev [--watch]` | Launch an isolated development application and its owned process set |
| `cargo xtask dev --fresh` | Launch with a new device/workspace fixture directory, retaining existing development data |
| `cargo xtask stop-dev --run <id>` | Stop only the verified processes owned by that development run |
| `cargo xtask build-mobile` | Build the UniFFI library/XCFramework and generated Swift bindings for devices/simulators |
| `cargo xtask test-update --scenario <id>` | Exercise a local signed test feed and controlled app/engine update fixtures |
| `cargo xtask assets --check` | Verify bundled assets, licenses, digests, generated bindings and icons |
| `cargo xtask update-goldens --filter <id>` | Deliberately regenerate selected reviewed reference outputs |
| `cargo xtask skills-index` | Rebuild the curated skill index from pinned source declarations |
| `cargo xtask clean --run <id>` | Remove one stopped run's disposable data; preserve user/release installations |

#### Dependency inventory and notices

`build` and `build-engine` accept `--dependency-inventory` (host target unless
`--target` is given). On success it emits JSON with the profile, build
identity, Cargo.lock digest and exact package IDs from Cargo's compiler
artifact messages, joined to their declared license metadata. It includes
build-tool packages and cached units reported by Cargo, and feeds dependency
notice review.

`--dependency-notices` writes a text file to stdout from the same observed
graph, lock digest and build identity. It collects notices from each observed
Cargo package, the Cate workspace license, and the pinned Fiat Crypto and
SQLite notices. Hexane's published archive omits its license file, so the
collector uses the upstream notice pinned in
`reports/text-replica-dependency-inventory.json`. The build fails if an
observed package lacks notice text or a retained notice fails its digest. Each
flag selects one output format. The engine notice report includes the hashes of
both Cargo-built executables and is a required input to release archive
assembly. GPUI source distribution and desktop release packaging are pending.

`cargo xtask assemble-desktop` accepts an optional `--pdf-stage` from the
pinned PDF.js asset builder. It verifies and embeds the stage under
`Contents/Resources/pdf` (provenance manifest and notices included) before
publishing the unsigned bundle. The stage carries the original Liberation
source archive and the Debian source archive and copyright notice for the
packaged fonts; those files are outside the viewer's servable resources. The
receipt records asset count and overlay digest. `cargo xtask assets --check-pdf`
verifies the embedded stage.

#### Development runs

- `dev --headless --fresh` (Unix) launches the real local engine in a new
  disposable workspace. The foreground supervisor owns the child handle,
  publishes a private run manifest (executable, paths, PID, verified readiness)
  and listens on a private stop socket scoped to that run. Stop signals the
  supervisor's unreaped child for ordered shutdown and confirms exit. Cleanup
  requires the exclusive run lock and a recorded clean exit.
- `dev --native --fresh` (macOS) builds and ad-hoc signs a desktop in the run
  directory. The desktop opens the disposable workspace and confirms readiness
  through an owned pipe, which also requests an ordered desktop quit before
  engine shutdown. Closing the desktop retires the owned engine.
- `--watch` (macOS) watches desktop sources with the selected notify library,
  coalesces changes, and builds and signs a replacement before requesting a
  restart. Pending editor operations and unsaved drafts defer the request. A
  build error leaves the current desktop running. If the replacement fails
  readiness, the supervisor relaunches the previous signed app. Restart and
  rollback reuse the running workspace engine and the same isolated data
  roots. `scripts/test-native-watch-draft.py` exercises this on an unlocked Mac
  with an isolated Cargo cache and a private checkout.

Rust changes use rebuild/restart after flushing client state, not a web
hot-reload layer. Engine/browser restarts are explicit operations; surface
running work and dirty state before a destructive restart. Each dev run
manifest records executable paths, build IDs, data roots and owned process
handles. Cleanup never scans for or kills unrelated Cate installations.

Development device/runtime data lives under a checkout-specific ignored
`target/dev/` root, separate from release user data. Test runs get unique roots
and local endpoints. All roots come from injected data-path configuration; no
test changes the parent process's HOME or uses a developer's accounts. SSH/WSL
tests use disposable host accounts/containers and their own install roots.

Use LLDB on macOS/Linux and the native Windows debugger with symbol-bearing dev
builds. Preserve stack traces and structured tracing spans with
process/resource IDs. Dev profiling uses the performance suite's counters; do
not infer page freshness from canvas FPS. Browser inspection is an explicitly
enabled local developer facility, separate from the external page API and
disabled in shipping builds. No GPUI automation depends on CDP.

### Assets, generated files and repository hygiene

Pin versions, source URLs, integrity digests and license notices for PDF.js,
Mermaid, MathJax, syntax definitions, icons, fonts and bundled skills. Check all
viewer workers, decoders and fonts offline. Asset refresh is a deliberate
reviewed change; neither setup nor a normal build downloads an unpinned latest
asset. Generated files go to target/staging, never into source during ordinary
builds. Platform icons and UniFFI bindings are generated through xtask and
checked for reproducibility in CI.

The asset manifest uses schema 2: every retained asset records a
checkout-relative path, HTTPS source, SHA-256, license expression, license-file
path and license-file SHA-256. Verification checks both contents and confines
both paths to the checkout. Partial source inventories keep explicit pending
groups and cannot satisfy the release-completeness gate. Source SVGs and
notices are retained inputs; rasterizations, generated bindings and platform
icon outputs belong under target.

Keep root workspace dependency definitions, Cargo.lock, tool versions, target
configuration and enabled feature sets under version control. `cargo xtask check`
runs rustfmt, clippy, architecture checks and
[cargo-deny](https://github.com/EmbarkStudios/cargo-deny) for advisories,
licenses, banned packages and source policy. Advisory and source checks cover
the whole lock graph; license and duplicate-version checks run per target in
`config/release.json`, plus the host and any selected build target, so
mutually exclusive platform branches stay separate. Use a dated advisory
database snapshot and record its revision. An unavailable advisory fetch is a
visible failure, not a clean report. Review lockfile updates per target and
include native and bundled asset licenses in the distribution inventory.

Ignore target/, reports/, package staging, local signing configuration and
fixture/dev state. Keep source fixtures, golden references and minimized fuzz
cases in Git. Secrets live in developer-local protected configuration or CI
secret stores. Logs, reports and archives must not contain real tokens or
account files.

Keep README, contributor instructions and AGENTS.md aligned with the Cargo
workspace, canonical architecture, development commands and test gates.
Platform setup/debugging runbooks and a failure-artifact guide belong with the
scaffold. Architecture stays independent of tool invocation details; these
commands and generated CLI/API references are the developer reference. Changes
to schemas or behavior update their owner, tests and docs together.

### CI and release automation

Required workflows cover core checks, installed-agent contracts, native/browser
E2E, mobile, packaging, skills-index maintenance and release publication. Pin
workflow action revisions and tool versions. Cache Cargo sources and build
output by OS, architecture, toolchain, lockfile and feature set; never cache
signing identities, test homes or credentials. Cancel superseded PR jobs, use
explicit concurrency groups for graphical/signing work and bound every job.

Keep console output, per-suite machine-readable summaries/JUnit results,
crash/process logs and native failure screenshots under reports/. Publish
failure artifacts even after assertions fail, with bounded retention. A failure
stays failed; repeat/soak jobs record each attempt instead of hiding flakes.

The installed-agent matrix comes from the provider registry and a versioned CLI
installation manifest. Scheduled jobs test new upstream CLI versions against
the same contracts and propose a manifest update. Ordinary CI keeps native CLI
inspection/auth/hook coverage without paid-provider traffic.

The skills-index schedule rebuilds the index and opens a reviewable update PR;
it never writes to protected release branches. First-party sources with commit
pins are read from the declared Git tree and blob objects in the supplied
checkout; local working tree changes are outside that snapshot. Failed
discovery preserves the published index. The offline builder output uses the
runtime catalog schema. Feed discovery and publication have separate
credentials and CI gates.

`cargo xtask test-update` serves a loopback-only feed signed with fixture keys.
It exercises check/download/stage/restart, corrupt artifacts, wrong build IDs,
busy/shared refusals and failed reconnects. Fixture key trust and feed
overrides exist only in test executables; the release updater uses production
trust and rejects fixture keys. Bundle replacement is tested with two packaged
builds; a dummy download is not an installation test.

Root Cargo workspace metadata owns the product version; the protocol crate owns
the compatibility integer. Build identity comes from source revision/content,
Cargo.lock and bundled asset manifests, and generates executable metadata,
engine BUILD files and update manifests. Update CHANGELOG.md (version, date,
user-facing changes) before version bumps or release tags.

Packaging per platform:

- macOS: codesign, notarization and stapling, with provisioning and
  browser-passkey entitlements verified on the final app and helpers.
- Windows: signed WiX MSI, executable signatures verified.
- Linux: native packages and a portable archive; check linked library/ABI
  requirements and run the headless payload on the advertised minimum image.
- Native packaging/signing tools are pinned build prerequisites.

Release CI builds and verifies every engine artifact first, then bundles the
same bytes in desktop packages. Publish signed manifests, artifacts, checksums,
license/dependency inventories and symbol files as one completed release set.
Development, beta and stable feeds are separate. A desktop feed entry binds
channel and target to the build, product version, wire compatibility, archive
URLs and the SHA-256 of the exact detached archive manifest. The desktop
verifies the feed with configured release trust before fetching archive assets
and checks the same binding when reusing a cached archive. Automatic selection
checks version ordering against the durable device selection under its lock.
Release tooling prepares the feed for offline signing after validating archive
layout, pinned contents and native executable identities; a post-signing
command checks the channel and binds it to the signed archive before
publication.

#### macOS app update

`desktop-app-update` commands (used by packaging and by the update port):

| Command | Behavior |
| --- | --- |
| `archive <signed-app> <new.tar.gz>` | Build the archive from the signed bundle after native bundle and extraction checks; publish without replacing an existing file |
| `prepare-feed` | Verify both native app signatures, targets and the archive; print channel, target, exact code directory hashes, archive HTTPS URL, byte length and SHA-256 for offline signing |
| `fetch-feed <channel> <manifest-url> <signature-url> <feed-key> <new-directory>` | Retrieve bounded signed records over HTTPS, check channel and target, atomically publish `feed.json` and `feed.sig` without replacing a directory |
| `stage-feed` | Download the archive via native curl (HTTPS-only redirects), verify exact bytes, extract, verify the app's signature, code hash and target, then same-volume no-replace publish to `Cate-next.app` |
| `discover-and-stage <root> <channel> <manifest-url> <signature-url> <feed-key> <new-directory>` | Discovery and staging in one invocation; verified records are published before the archive fetch, so an archive failure keeps them for an explicit `stage-feed` retry |
| `activate-feed` | Take channel, manifest, signature and pinned feed key; run the normal journal, readiness and rollback path under the installation lock |

Rules:

- The detached Ed25519 signature covers the ASCII domain
  `cate-desktop-app-feed-v1`, a zero byte, then the exact manifest bytes.
  Engine release trust is supplied separately.
- The archive is gzip tar of regular files and directories under `Cate.app`,
  directories before children.
- Staging may run while Cate holds its running lease; activation uses the saved
  records after the running app exits.
- New signed entries bind the installed and candidate
  `CFBundleShortVersionString` values and code hashes. Automated staging
  requires a strictly increasing SemVer transition, checking the installed
  version before download and the candidate's before publication; activation
  rechecks against the verified pair. Older hash-only entries remain available
  to explicit staging and activation commands.
- For a later release, the updater verifies the new archive and current bundle,
  then preserves the completed transaction's inactive bundle under a name
  derived from the previous and candidate code hashes. The move requires the
  recorded directory identity and a vacant destination. A separate staged-slot
  lease protects an app running there while the installed app holds the
  installation-wide lease. The completed journal still resolves the same pair
  after the move, so a retry can publish the candidate if staging stopped
  between the two no-replace renames. A foreign staged bundle or occupied
  retention path is preserved.
- The update fixture serves records over loopback TLS with a private
  certificate and release key.

The macOS update port in `cate-foundation` takes a release channel, pinned feed
key, explicit URLs and injected paths. Only the signature-verification path can
construct a verified feed, and staging consumes that object. The desktop owns
update scheduling and presentation:

- An owner-managed installation reads optional private `app-update.json` under
  the injected desktop data root, with `channel`, `manifestUrl`, `signatureUrl`
  (HTTPS) and `feedKey` (pinned release public key). Verified records are kept
  per installed product version.
- When staging finishes, the sidebar's update button reads Restart to update
  and opens the update dialog; Restart now quits the
  window, drains the workspace worker, releases its bundle lease and activates
  the exact staged feed through the readiness and rollback transaction.
- If the staged pair fails the restart recheck, the update button reads
  Update failed. Click to retry.
  The updater repairs the stage from the retained signed receipt while the app
  stays open; an occupied unverified stage is preserved. A successful retry
  restores Restart to update for that receipt.
- After a rollback, discovery uses a new record slot keyed by the failed
  candidate's code hash and keeps the original records. A fresh pair is
  published only after checking the signed transition applies to the installed
  app and has not already completed. An old feed or mismatched signature leaves
  the slot available. A verified feed survives an interrupted archive transfer
  and can be retried after restart.
- Welcome reads the completed rollback journal under the running lease and, if
  the installed bundle has the restored directory identity, shows the rollback
  outcome while discovery continues, even while the relaunching updater owns
  the transaction lock. The new desktop's first discovery waits for a briefly
  busy lock inside its check deadline.
- Candidate and rollback launches clear the environment and restore the
  explicit desktop paths for bundles, legacy assets and SSH configuration
  alongside the device, engine and release key paths.

Preserve immutable installs, in-use build protection, failed-update recovery
and shared/busy guards. Build the mobile core/XCFramework before generating the
Xcode project and running Xcode tests; the mobile app and notification
extension share only their declared Keychain entitlement and generated core
interface.

Pending: automatic delivery and production release-trust configuration,
distribution signing, notarization and publication, a hosted scheduled
skills-index run and its publication credentials.

### Existing infrastructure replacement

| Current infrastructure | Native implementation |
| --- | --- |
| npm setup/dev/build, electron-vite, esbuild | cargo xtask setup/dev/build; Cargo incremental compilation and controlled restarts |
| TypeScript, ESLint, dependency-cruiser | Rust type checking, rustfmt, clippy, Cargo graph/module and registry checks |
| Vitest/Playwright configs and global setup | Cargo test targets, AppDriver, typed isolated fixtures and the suite inventory |
| Runtime bundle/tarball/install scripts | Native engine build, signed archives, immutable install and headless smoke tasks |
| Passkey addon build/entitlement/signing tests | Rust OS adapter plus final packaged provisioning/entitlement and hardware checks |
| Dev updater feed and packaged updater tests | Signed fixture feed, test-only trust and two-build native install/recovery scenarios |
| Agent installation matrix and hook CI | Registry-derived installed-CLI/fake-service matrix plus trusted real-provider jobs |
| Skills-index crawler and scheduled PR | Rust xtask index builder using reqwest and the same reviewed source/index format |
| Icon generation and application-name patches | Generated native icons/metadata; no framework binary-name patching |
| Mobile JS bundle and Xcode prebuild | UniFFI library/XCFramework, generated Swift bindings and native Xcode build |
| Profiling/soak/smoke/Sentry scripts | Native xtask workloads, tracing, package smoke and sanitized diagnostic fixtures |
| Release workflow and platform helpers | Native staged artifacts, platform signing/installers and atomic signed release set |

## Performance requirements

The rewrite must reduce total resource use while preserving throughput and
responsiveness. Rust alone does not establish that.

- Set explicit limits for queues, scrollback, conversations, diffs, images and textures.
- Avoid periodic work when no subscriber or active resource needs it.
- Load optional engines, renderers and parsers when used.
- Measure the desktop, workspace engines and browser children together.
- Track frame presentation, input latency, terminal backlog, memory, GPU resources and idle wakeups.
- Verify that repeated open and close cycles release resources.

Compare release builds on identical workloads: empty and multiple workspaces,
24 and 48 mixed panels, busy terminals, large text files, long conversations,
large reviews, cold browser navigation, idle, wake and reconnect.

At 120 Hz, rendering work must fit an 8.3 ms frame budget. Lower CPU caused by
delayed terminal output or stale browser frames is not a win. Set memory
budgets from measurements, not promises.

| Workload | Behavior |
| --- | --- |
| `cargo xtask perf --terminal-screen` | Release-profile screen projection; verifies frame equality and acknowledgement for redraw, echo and scroll with both screen encodings. Reports elapsed time and payload bytes for parser, frame conversion, publisher, codec and client projection |
| `cargo xtask perf --terminal-pty` | Release-profile eight-view fixture over a private native PTY and local socket: time to open all eight views with a file read, observe a resize, close, and reconnect after discarding pending view work |
| `cargo xtask perf --resources --desktop` | Release desktop, runtime and browser host on seeded workloads, including a multi-workspace idle workload |

Native transport, rendering and total process memory have separate workloads.

## Implementation order

1. Bootstrap the Cargo workspace, crate boundaries, xtask setup/build/check/test,
   isolated data paths, CI and engine/CLI startup smoke tests.
2. Inventory existing behavioral tests and performance baselines. Establish GPUI
   component tests and AppDriver against a minimal real native window before
   adding product UI.
3. Implement the GPUI canvas and isolated Servo host, including PDF.js viewing,
   native E2E scenarios and platform surface composition.
4. Prove native terminal correctness, throughput, cleanup and remote bandwidth.
5. Implement basic editing, Syntect highlighting, Automerge collaboration and
   Markdown preview; validate input, conflicts and multi-client convergence.
6. Complete engine/client services with Quinn, Rustls, relay connectivity and
   native discovery, exercising the shared transport/security scenarios.
7. Complete agents, review, repository flows, skills and native integrations,
   including installed-CLI and real-provider contract suites.
8. Complete mobile, packaging, signing, update simulation and two-build recovery
   checks on every advertised target.
9. Pass the behavioral inventory, release gates and controlled performance/soak
   workloads before making the production cut.

Use isolated prototypes and shared behavioral fixtures, then make a clean cut
to the new application. Do not build migration layers or keep two production
implementations behind feature flags.

### Parallel implementation and native acceptance queue

The implementation order governs integration and release. Workstreams below
can implement and verify their components concurrently. [Setup
status](setup-status.md) records what has passed.

Rules for parallel lanes:

- Give each lane its own modules, fixtures, data roots, endpoints and test
  result. First verification uses the lane's own fixtures and can run before
  shared client or application wiring lands.
- Keep one integration owner for shared RPC dispatch and protocol IDs,
  compatibility versions, Cargo pins and dependency policy, composition roots
  (including `native_ui/{mod,worker,canvas}.rs` and `reconnect.rs`), asset
  registration, fixture roots, and native fixture/test entry-point
  registration. When a lane reaches one of these boundaries, agree on the
  interface with the integration owner while the rest of the lane proceeds
  against isolated fixtures. Coordinate changes to a shared integration
  fixture with that owner even when its tests exercise different domains.
- On the shared Mac, run source work and lightweight checks concurrently.
  Queue heavy Cargo and Xcode builds with bounded job counts, reuse one private
  build cache, and remove intermediates once verification finishes. If two
  lanes touch the same crate, coordinate when each change enters the shared
  build (or use separate checkouts from a verified base).
- There is no probe queue. Any lane runs signed or graphical native probes
  directly, one graphical run at a time. Graphical gates need an unlocked
  console; a locked console fails the run.
- The full `cargo xtask test` and `setup` use checkout-local scratch and
  advisory paths. Serialize full test invocations within a checkout and finish
  setup before running checks, or give each runner its own checkout.
- Windows, Linux and Servo builds use separate runners when available and run
  concurrently with Mac work. Send the exact source to the Windows and Linux
  runners and replay their retained evidence against the same checkout with
  the checked-in verifiers.
- One inventory owner updates `fixtures/coverage/workflows.json`. Domain
  owners supply exact passing tests or registered native fixtures; scenarios
  without replacement evidence stay pending.
- Change a shared queue or runtime contract only after a fixture can verify
  the authoritative event it depends on (for example a provider completion
  witness).

The in-process multi-window integration needs window-keyed navigation and
editor view generations. A workspace owner sequences buffer commands and
publishes confirmed updates to each view. A closed window retires its view
while the other view continues through the same buffer.

Remaining workstreams and their pending acceptance gates:

| Workstream | Owned scope | Pending acceptance |
| --- | --- | --- |
| Windows private IPC | `fixtures/windows-local-pipe/` and its workflow; replay with `python -B fixtures/windows-local-pipe/run.test.py -v` | Run `python fixtures/windows-local-pipe/run.py` on native x86-64 Windows: private ACLs, exclusive ownership, abandoned-client recovery, cancellation, reacquisition after owner exit. Then wire the adapter into local transport and runtime startup |
| Linux engine archive | `fixtures/releases/linux-engine-archive.*` and its workflow ([baseline](../config/linux-engine-archive.json)); replay with `python3 -B fixtures/releases/linux-engine-archive.test.py -v` | On native x86-64 Ubuntu 24.04 / glibc 2.39 (schema 8): signed install, tamper rejection, endpoint ownership, forced-exit recovery, clean stop. Required before publication |
| iOS | `ios/App`, `ios/fixtures/uniffi`, `crates/cate-mobile` | Shipping binding graph policy (`run.sh --candidate-policy`), device signing, physical-device acceptance (input, network transitions, Direct reconnect), notification extension with a real push fixture |
| Cate Connect pairing | Service contract and native pairing controls | Pair from the signed desktop, persist pins and scope, reconnect through Direct or a service-issued relay; needs the deployed service and native runners. No Cate Connect sender is composed yet |
| LAN discovery | Platform discovery adapters | Windows DNS-SD and Linux Avahi on their own runners |
| Installed and live providers | Provider files in `crates/cate-engine/tests/provider_contracts/` | Additional providers and CLI versions with a pinned binary, private PTY and loopback model (turn start, interruption, transcript recovery, attachments). Live-account gates with dedicated credentials |
| Desktop editing | Desktop editor and document sessions | In-process multi-window editing (see above). Desktop conflict resolution follows the engine reconciliation contract |
| Worktree lifecycle | Engine `repository/worktrees/publication/removal/` | Agree on archive retention expiry before implementing deletion |
| Workspace file moves | File service and engine tests | Same-workspace move contract (confined cross-directory moves, collision preservation, dirty buffers) agreed before RPC or desktop wiring. Cross-workspace copies and OS drops follow the destination write contract |
| Engine cache pruning | Desktop scheduler over existing pin and pruning APIs | Controlled-clock fixture proves the selected build, pinned builds and live leases stay protected, then startup wiring |
| Runtime registry | `cate-foundation/src/workspace_registry.rs` | A policy for populated runtime directories that preserves lock identity and user data |
| Repository monitor | `cate-engine/src/repository/monitor*` | Native backends beyond macOS |
| Notifications and usage | Client notification policy, desktop views, engine usage aggregation | OS notification presentation and other alert types; more usage providers, price and limit views, on-screen verification |
| Skills | Skill catalog, skills-index xtask and workflow | External source service fixtures and a real external download; hosted scheduled run and publication credentials |
| Browser and documents | `cate-browser`, desktop browser views, viewer assets under `fixtures/{pdf-viewer,mermaid-viewer,mathjax-viewer}/` | Team-signed release acceptance; native diagram rendering; document workflows beyond the PDF fixture; Mermaid/MathJax ELK and STIX2 source review; byte-for-byte FontForge rebuild |
| Terminal input | Desktop terminal modules and signed probes | Full IME acceptance with an installed input method and a live PTY; native focus and IME on Linux and Windows |
| Updates and packaging | `xtask/src/desktop_bundle/update/` and release fixtures | Automatic delivery, production trust, distribution signing, notarization, publication, GPUI source distribution and packaging on every advertised target |
| Runtime launch failure | `crates/cate-engine/tests/local_boot.rs` | The legacy macOS adapter reported a missing executable as a child exit; keep that scenario pending until the behavior difference is resolved in the inventory |
| Legacy coverage | `fixtures/coverage/workflows.json` and the extractor | Scenario-level extraction one source family at a time; map exact passing tests and run `cargo xtask inventory`; keep unproven scenarios pending |
