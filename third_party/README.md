# Reviewed source patches

`portable-pty` is the pinned upstream 0.9.0 registry source with the exact
`cate-explicit-command.patch` applied. The patch adds an explicit Unix command
constructor and conversion path that uses only caller-supplied program, cwd and
environment. Upstream default-shell behavior remains unchanged and unused by Cate.
Both manifests pin `nix` 0.29.0 so the PTY and Quinn builds use the same
`cfg_aliases` release.

`vte` pins upstream 0.15.0 with `cate-osc-limit.patch`, bounding std OSC storage
to 64 KiB, suppressing overflowed OSC dispatch and exposing sticky overflow to
the screen owner. Its exact source/patch/license inventory uses the same checks;
`reports/vte-source-replay.json` records the verified upstream replay.

These packages are excluded from workspace membership; dependency resolution, lints
for Cate code, the toolchain and Cargo.lock remain at the repository root. The
vendored packages preserve their upstream licenses and manifests. Their upstream
locks and Cargo registry bookkeeping files are omitted.

`portable-pty/provenance.json` pins the source URL, upstream archive SHA-256 and
every retained source, example, manifest, license and patch file. `cargo xtask
setup` and `check` reject changed, missing, additional or symlinked source files.
For a source update, inspect the actual graph and platform code, replay the patch
against the verified upstream archive under `target/`, compare every retained
byte, update provenance and notices, then run the root security and native tests.
The current exact replay and dependency review are recorded under
`reports/pty-source-replay.json` and `reports/pty-dependency-review.json`.

`alacritty_terminal` pins upstream 0.26.0 with
`cate-terminal-grid.patch`: one-column grids retain a wide scalar in their sole
cell without an out-of-bounds spacer; narrowing collapses existing wide footprints
before reflow and remaps the cursor. The patch also provides an exact visible
viewport copy with concealed cells masked. The original Apache-2.0 manifest/notice and
complete retained archive files are inventoried by the same strict source checks.
Its upstream lock and registry bookkeeping are omitted. The exact verified replay
is recorded in `reports/rewrite-terminal-copy-parser-replay.log`.

`filedescriptor` retains reviewed upstream 0.8.3 native code and MIT notice.
`cate-error-derive.patch` aligns its manifest to thiserror 2.0.18 so the CRDT and
PTY graph share one error-derive/Syn major. Both original/normalized manifests,
source, notice and patch are hashed. Two elided descriptor-borrow lifetimes are
spelled out for the pinned compiler; native runtime behavior is unchanged.

`automerge` pins upstream 0.12.0 with `cate-rust-compression.patch`, selecting
flate2's `rust_backend` instead of the Zlib-licensed zlib-rs backend in both
manifests. CRDT implementation files are unchanged. The archive omits its declared
MIT notice; `LICENSE` and `license-origin.json` retain the canonical upstream
project notice at a separately pinned commit and record that distinction. Source,
manifest patch, notice and origin metadata are inventoried by the same checks.

`cef-dll-sys` is the binding of the Chromium Embedded Framework.
`cate-no-build-download.patch` removes its build script, which would fetch the
framework by itself and needs CMake and Ninja. `cargo xtask browser-engine`
fetches the pinned archive instead, and the browser host compiles the loader
from it. Only the generated binding for macOS on Apple silicon is kept. The
archive names Apache-2.0 or MIT without a text; `LICENSE-APACHE` is the
standard one.

For Gitoxide 0.90.0, `gix-tempfile` 26.0.1 selects its existing standard-library
registry by default. `clru` 0.6.3 aligns with Hashbrown 0.17 and `gix-macros`
0.2.1 aligns with Syn 3. The pinned patches and retained upstream files are
verified alongside the other vendored dependencies.

`gpui-sources/` contains the 39 patched packages used by the macOS desktop
graph, including shared alignment patches required by Gitoxide. Its provenance
records each pinned registry archive, license, retained notice and source
digest. It also covers the replay patches and generated Syntect codec assets.
`gpui-macos-file-drop-formats.patch` registers local file URLs and legacy
filename lists for native drops and decodes the first advertised file format
once when AppKit exposes both.
`gpui-markdown-code-scroll.patch` adds opt-in horizontal scrolling for fenced
code while keeping block actions fixed and vertical wheel input available to
the Markdown view.
`gpui-command-selected-colors.patch` adds `Command::selected_colors`, which
highlights the selected palette row with a background and an inset ring
(drawn over the row, so it takes no layout space) instead of the theme
accent, keeping the row's text color.
`gpui-command-framed-search.patch` adds `Command::framed_search`, a boxed
search field over denser rows and headings, as the palette has them.
`gpui-find-options.patch` adds whole words and regular expressions to the
editor's Find, with their captures in Replace, and names the switches for
accessibility. A regular expression stays on its line, as in Monaco.
`gpui-editor-edits.patch` lets the application read every selection of an
editor and apply its own edits as one undo step, which Cate uses to toggle
comments.
`gpui-input-context-menu.patch` removes the native menu a right click opened in
every input. An input opens a menu only when the application gives it one.
`gpui-diff-outer-scroll.patch` lets a diff stand at its full height in a list of
the application, which scrolls it. Cate lists changed files this way. Upstream
always scrolls a diff in a box of its own.
`gpui-incremental-syntect.patch` colors an editor's text in the background and
resumes at the edited lines. Upstream parses up to 64 KB again on the thread
that draws, for every key. It also colors the keys of JSON apart from its
strings.
`gpui-rendered-scene.patch` lets the desktop's test driver read the frame GPUI
hands to the GPU (`Window::rendered_scene`) without the benchmark feature.
`gpui-scaled-element.patch` adds `scaled(scale, child)`, which draws, clips and
hit-tests its child as a whole at another scale, like a CSS transform. The
child is laid out as at 100%, its glyphs are drawn at their final size, and its
listeners get positions in its own pixels. The canvas world is drawn with it.
`gpui-cached-moving-content.patch` keeps views cached in scaled content while it
only moves: the content starts at its own origin, and the frame's primitives,
hitboxes and listeners are placed and clipped through a shared transform. A cached
view takes a revision, is drawn anew while assistive technology reads the window,
and spinners turn at 30 frames a second instead of at every one.
While the scale changes (`Scaled::resizing`), cached views show what they drew last
at the new size, letters included, and are drawn anew once it rests or has gone too
far from theirs; the sprite shaders keep within a sprite's own tile for that.
Its content starts at the view's exact place, so that it is rounded only once.
While the focus stays, the accessibility tree is built at most every 200 ms,
because the frame that builds it draws every view anew; a last frame always
builds the tree of what is shown. A test driver can have every tree
(`build_every_accessibility_tree`). The Metal renderer makes its window-sized
texture for paths only once a frame has paths.
`gpui-macos-should-quit.patch` adds `App::on_should_quit` and a defaulted
`Platform::on_should_quit` hook. The macOS delegate answers
`applicationShouldTerminate:` with it, so `App::quit`, Dock Quit and Apple
Event quit requests can be cancelled. `reports/rewrite-shell-quit-vendor-replay.log`
records the archive replay.
`gpui-macos-accessibility-focus.patch` lets macOS find the focused element. AppKit
asks the first responder, GPUI's own view, while the accessibility adapter answers
on the content view above it, so the view passes the question on. A new adapter
also learns whether its window is already key: the window can become key while it
opens, before the adapter exists.
`gpui-macos-key-characters.patch` sets `Keystroke::key_char` for ordinary
printable key events (no Control, Command, Function or Option) from AppKit's
`NSEvent.characters` instead of re-translating the key code with only
Shift, so typed text keeps Caps Lock and other text AppKit delivers, and an
empty result (a pending dead key) becomes `None`. Option text and shortcut key identity
still come from layout translation.
`reports/rewrite-gpui-events-patch-replay.log` records the archive replay.
`gpui-file-drop-pointer-modality.patch` makes external file-drag enter, move
and drop events restore mouse input modality in `Window::dispatch_event`, as
the mouse moves they stand in for already do. Without it a key press left the
window in keyboard modality, every hitbox failed its hover test and OS file
drops were ignored until the pointer really moved. It adds a unit test for a
drop after a key press. `reports/rewrite-canvas-file-drop-modality-replay.log`
records the archive replay.
`cargo xtask setup` and `check` verify the full inventory and match it to the
workspace Cargo patch paths. `licenses/gpui-package-notices.json` records
the provenance and digests of supplemental desktop notices.
