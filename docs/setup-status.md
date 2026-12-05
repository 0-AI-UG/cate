# Rust rewrite status

The Rust rewrite includes the workspace runtime and an initial native macOS
desktop shell. The source base is origin/main at 4ccb5120. The legacy source is
available in Git history and the sibling checkout.

## Implemented

- Lane F round 3 (2026-12-05, protocol compatibility 238). `cate terminal
  read [--panel ID] [--lines N] [--json]` reads the terminal's active buffer
  and `cate editor open PATH[:LINE[:COLUMN]]` opens a workspace file in a
  Files panel (3280668e); revealing the line is still pending. CLI policy
  refusals carry the legacy Settings text. `cate serve [PATH] [--connect]
  [--json]` reaches or starts the runtime through the `cate-engine` beside
  it but does not share yet, because native invitations need a guest device
  key. `cate panel create editor --file` opens the file, and an unreachable
  socket or unknown token exits 3 (6ffd184b). `cate-desktop` accepts
  repeated `--workspace`, and `cargo xtask perf --resources --desktop` adds
  the four-workspace idle workload (5a840149, queued as signed probe 55).
- Lane D round 4 (2026-12-05, protocol compatibility 239). `cate browser
  hover|check|select|drag|upload|dialog|console|network|viewport`, the
  `browser tab list|new|select|close tN` group, `--panel` and snapshot spill
  to a file (917f566f). The runtime grants workspace files for uploads
  (`browserData.prepareFileUpload`). The host holds page dialogs, file
  choosers and console messages and moves the pointer (opcodes 33 to 36,
  a63515dc, aa4ff5ee, 3d7e3935; compiled in the Servo host build, not yet
  staged). Desktop hover, drag, check, select, dialog, console and network
  run through them. Pending: upload bytes in the desktop, the native file
  picker, human-facing dialogs, saved-password fill, and signed acceptance.
- Lane D round 3 (2026-12-05, protocol compatibility 237). `cate browser
  snapshot [ID] [--observation-id] [--screenshot]`, `find`, `click ID|[X,Y]|
  --role/--name [--exact]`, `fill`, `attr`, `wait`, `select-text` and
  `screenshot` route through the workspace page operation (d52d05a0). The
  desktop runs them in the page through host script evaluation and host
  input, and screenshots use the new CAPTURE_PAGE opcode (daea4fc5). The
  current-source stage (host 1bfcc491) is restaged; signed acceptance is
  queued.
- Lane F round 2 (2026-12-04, protocol compatibility 235). Direct pairing
  invites warn when the network keeps devices apart or the machine has no
  local address, and an unreachable pairing explains "Anywhere" (e22ad25f).
  CLI help wraps to the terminal width (ef8f2ac5) and a missing CATE_SOCKET or
  CATE_TOKEN exits 3 as in legacy (6f7a1fe3). A runtime stuck in shutdown is
  taken over, and over-long socket paths connect through a private /tmp link
  (b7081179). An unwritable runtime log no longer blocks readiness (9bf6d94e).
  SSH open/reconnect failures show the ssh stderr in legacy wording (407521e4).
  The skill mirror tolerates a vanished source, the self checkout and a
  concurrent publish (8864565c).
- Performance comparison (lane F, 2026-12-04). `cargo xtask perf --resources
  --desktop` measures the release desktop, runtime and browser host on
  seeded workloads (dcd23a64, 56f5bb93, 92a0bbbe). Legacy Electron was
  measured in an isolated profile. Idle native footprint is about 47 MiB vs
  270 to 345 MiB for Electron. The panel workloads are not valid yet: the
  console was locked, so no panel drew and no shell or browser host started.
  The rerun is queued; see reports/perf/native-vs-electron-2026-12-04.md.
- Lane E round 3 (2026-12-05). `cargo xtask test` preserves its fixture
  engine and CLI so shared-target rebuilds cannot strip the build identity,
  and runs binary unit tests via `--bin` and `--features` (32ad985c). Delete
  and canvas close ask Save / Don't Save / Cancel for the live unsaved
  Editor (26e408a1). Reopening Source Control shows the last review while it
  refreshes (ac0e0b2b). Agent edit records keep the source panel title
  (dbfc947d).
- Lane E round 2 (2026-12-04). Closing the last Editor of an unsaved file
  needs explicit discard in the runtime (34ab01f0), and tab close, middle
  click, Command-W and Close Tabs ask Save / Don't Save / Cancel for the live
  Editor (38354d3c). Edits typed while disconnected replay after the file
  reopens (7b6fe85e). SVG files and SVG bytes preview through resvg
  (bda60b71). Terminals inherit the editor font size by default (f7edbd5a).
  History stays on the repository root and the composer stays while
  inspecting a commit (aa08835f); a stale save refreshes instead of failing
  (208d6f1e). Content search supports regular expressions, whole words and
  include globs, with Files toggles (f18e77fa).

- Lane D Browser host (2026-12-04). The Servo renderer lives in
  `cate-browser` and hosts build and stage from current sources with the
  repinned lock (9ea7a8fe). The host zooms pages with Servo page zoom
  instead of upscaled frames (b0b03087, 55bcf26a). Force Reload
  (Shift-Cmd-R, Panel menu) drops the HTTP cache first, and a focused
  Browser claims Cmd-=/-/0 (340a20ca). The host evaluates page scripts
  with JSON results over a private opcode (b0b03087); CLI find, snapshot
  and eval on top of it are pending.
- Lane E files and editor (2026-12-04). Files content results group per
  file with a match count, collapse, and hover Dismiss file/Dismiss match
  (01a987f7); snippets trim indentation and highlight the match, and a match
  opens at its column (9c15ef4b); the last root search returns when Files
  reopens (bc75b897); blank content queries match nothing (db326837). Text
  splices from an earlier known version merge instead of failing (c56273e1).
  Editor images pick the decoder from bytes; a failed first read shows
  Unavailable (7e269c77). Signed dismissal probes not rerun (display asleep).

- Canvas and layout lane B (2026-12-04). Choosing a connected relation
  pair again edits it in place and undo restores it; custom labels are
  trimmed and a blank one refused; terminals store a relation context mode
  (e30da00c). Edits naming a vanished target fail with
  `DocumentError::Gone` (106bcfb3). Reveal shows dock tabs and raises
  detached windows (29c8b190); an unviewed canvas starts at 100%
  (ae051c94); a canvas tab closes after the legacy Move/Delete question
  (9f0a429e, `canvas_close` and `tab_menu` tests).
- Canvas and layout lane B round 2 (2026-12-04, no protocol change).
  - Reveal gives a revealed terminal in the main window the keyboard
    (41dbd0b5, `canvas::reveal` tests).
  - Move to Another Canvas closes the canvas in one batch (e73a564e) and
    undoes and redoes as one step (72f36552).
  - Close Others, Close to the Right and Close All include canvas tabs; each
    asks in turn and Cancel keeps every tab (e73a564e).
  - Uncovered multi-operation batches undo one operation at a time in
    reverse order (982367a3, `legacy_workspace_document_inverses`).
  - Rendering keeps nodes within a quarter screen, selected nodes and
    Browser nodes mounted off screen (`mounted_node_rects`, 2d61918c,
    d9b82a00); `projected_node_rects` stays the on-screen set.
  - The native Canvas fixture runtime gets an interactive `/bin/sh`
    profile: without one every terminal launch failed with ShellUnavailable,
    which is why the signed app shell close guard never saw a live terminal.
    Signed rerun blocked by other lanes' build breaks.
- Canvas and layout lane B round 3 (2026-12-05, no protocol change).
  - A node leaving the mount margin during a pan or zoom stays mounted until
    the camera has been still for 120 ms (`MountLinger`, 6a09883c).
  - Undo restores a panel's worktree binding, and keeps panel fields a peer
    changed while reverting the rest (b71a80d8).
  - A shown workspace missing from the committed sidebar returns the window
    to Welcome (f6fc53b7).
- Canvas lane B round 4, app shell lane A round 5, Review lane E round 4
  (2026-12-05, protocol compatibility 241).
  - Canvas nodes carry a creation index; placement, Auto Layout, cycling and
    drawing read creation order (4adb626d). A relation grip dropped on blank
    canvas opens the relatable panel picker and creates panel plus relation
    in one batch (same commit, `related_panel_tests`).
  - Device Settings open from Welcome; a nested refusal offers Open
    <parent>, Retry and Close Workspace and stays listed; keep-awake
    duration flyout; collapsible canvas rows in the sidebar (d7afc4c6).
  - Closed Review sources show "<recorded title> (closed)" (455d7663).
- Browser lane D round 6 (2026-12-04, protocol compatibility 232). The
  yanked `pin-project-lite` 0.2.17 is repinned to 0.2.19 in the workspace
  lock (015413fd) and, as a declared step after the v4 composition matches,
  in the Servo host rebuild (27a6cb1c). The eight-target audit passed, the
  host compiled in about 6 minutes and rendered the frame probe. Release
  hosts no longer accept `--servo-frame-probe` or `--surface-probe` unless
  built with `servo-test-probes` (93f8fe25, `host_process` test).
  [Audit](../reports/browser-lane-r6/repinned-audit.json)
  [Frame probe](../reports/browser-lane-r6/repinned-frame-probe.log)
- Browser page zoom is shared panel state, `SetZoom` from 25% to 500%
  (424c7b60, compatibility 232). The Browser menu has a live Zoom row
  (Zoom out, Reset zoom showing the percentage, Zoom in) and the panel
  lays the page out at `1 / zoom` of its viewport (ffeac7b1). Zoom-in is
  upscaled, not re-rasterized; Servo `set_page_zoom` needs a host build
  from current sources. The signed menu probe has not been rerun.
- The page-operation router fails a new operation within 500 ms when its
  driver let the last delivered one time out and does not take the new one,
  and a dropped caller withdraws its queued operation (00894e87).

- App shell lane A (2026-12-04). Release builds (compiled release key)
  ignore every desktop path override except the data root and never enable
  dev control, dev trust, the terminal startup probe or the frame trace
  (dc39377f). `cargo xtask dev --native --profile` keeps a persistent
  isolated run; CHANGELOG has a 2.1.0 draft (de60d01b). Check for Updates…,
  What's New under Help (e89220e2), Window › Move Panel into Dock
  (ba6a92d8), `cate` URL scheme and opened folders/pairing links
  (a13d5937, ed39e7cb). Tests: desktop settings, app_menu, app_updates,
  whats_new, open_requests; xtask dev and desktop_bundle.

- App shell lane A round 2 (2026-12-04). The palette lists every menu bar
  command, canvas actions and the open panel types' commands (8bb45169);
  Option-Command-W/G and Reconnect Workspace (842f95df); Settings ›
  Shortcuts records, disables and resets 20 shell shortcuts stored as
  `customShortcuts` (65147b50); web URLs open in a Browser panel, the Dock
  bounces for system alerts, sidebar multi-select, Close N and drag reorder
  (2d98b2e3, 68c0d445); Rename Workspace and system alert clicks (6d7960fe). Tests: palette,
  app_menu, shortcuts, shortcut_preferences, open_requests,
  sidebar_selection, sidebar_menu, workspace_history.
- App shell lane A round 3 (2026-12-05). Check for Updates says "You’re up
  to date" (typed `macos_app_update::UpToDate`) or shows the failure, and
  Later/reopen of a staged update applies to every window (ebb4548e);
  Option-Command-K toggles keep-awake with the popover closed (c4fafb78);
  renamed workspace names in palette, header, window title and Welcome
  lists, palette "New Terminal in <checkout>" rows (9177be48); the main
  window frame is clamped onto a display (ba3d6b7f). Tests: macos_updates,
  app_updates, workspace_power, palette, window_geometry.
- App shell lane A round 4 (2026-12-05). What's New follows legacy launch
  rules and keeps `####` groups; "Folder Not Found" and "Already Open"
  connection cards; malformed history rows are skipped; device state keeps
  `sidebarTreeCollapsed` (617babe9). Sidebar keep-awake button with
  countdown, Delete/Backspace closes selected sidebar rows, detached
  windows open whole on their display (2c09696d). Tests: whats_new,
  connection_problem, workspace_history, ui_state, workspace_power, detached.

- Settings lane B round 6 (2026-12-04, protocol compatibility 231). A
  corrupt or unreadable `workspace-settings.json` fails closed: it moves
  aside as quarantine evidence, the new `SettingsQuarantined` workspace
  warning shows (desktop banner, mobile bridge, iOS text) and every `cli*`
  API permission area is refused until a valid file is read or written
  again. A missing file beside retained evidence stays closed across
  restarts, and an unrelated settings write persists the closed areas;
  other keys keep per-key recovery or defaults (b93eaca1). Each terminal
  shell launch reads the workspace `defaultShellPath`: a usable path
  replaces the runtime shell and `SHELL`, an unusable one keeps it and
  reports the rejection (66fa733b, real PTY test
  `workspace_default_shell::each_terminal_launch_reads_the_workspace_default_shell`).
  The UI scale now also sizes the terminal font and cells, Files, the
  command palette and the canvas toolbar (af48a90e); node tab bars and
  minimap geometry stay in pixels. Panel definitions declare the remaining
  legacy metadata (icon, switchesWorktree, navigable, opens, creation
  title, toolbar, inWorktree, onPullRequest) and the palette lists only
  navigable panels, main window first (b907e353). Recovery conflicts show
  their own connection problem with both durable watermarks and the
  quarantine indication, or the count of unconfirmed changes, and say the
  window kept its edits (b8b35aa5). Tests: engine `workspace::settings` 9,
  `terminal_s` 62, model `panels` 2 plus 4, desktop palette 15, `ui_scale`
  4, connection problem and reconnect mapping pass; `cargo xtask test
  --package cate-engine --test bridge` saved-machines picker test passes.
  An ad-hoc-signed `cargo xtask dev --native --fresh --trust` run at
  uiScale 1.25 on its isolated data root shows the scaled palette
  ([capture](../reports/rewrite-round/ui-scale-1.25-palette.png)); the
  terminal and canvas toolbar were not in view, so their scaling is
  covered by unit tests only.
  Remaining: Settings > Terminal still edits the device default shell
  that the desktop passes as the runtime's resolved shell (the workspace
  setting overrides it per launch); the desktop does not yet consume
  `toolbar`, `inWorktree`, `opens` or `onPullRequest` from the
  definitions; the recovery conflict has no discard action.

- Agents lane C round 6 (2026-12-05, no protocol change). A chat opened
  before the catalog shows a resumed agent keeps its composer (36c95ad6).
  Turn ends wait up to 1.5 s for their reply (4ae4919e); Cursor generic
  patches and reused Claude tool IDs record separate edits (08be7818,
  62e01580); Providers rows, failed sign-ins and Cancel match legacy
  (e8530c83); the no-detail permission body is legacy (40cff16c).

- Agents lane C round 5 (2026-12-05, protocol 233 and 236). Settings ›
  Providers reads Codex approvals for the workspace and refreshes them
  (ac7565ed). Permission alerts name what the agent asks, and a denied turn
  raises no second alert (e0b75ed2). Patch steps name the files they touch
  (ea09f4fc). Codex and Cursor transcripts are found by session ID, and
  Cursor chat titles are read (cebf3db2, 1b5c7191). Git patches, Codex
  diffs, Claude writes with no before image (8ad238c9, 1880e6eb), Kiro and
  Cursor prompt context (63617a9f) and Pi compaction usage (c3da83c1) are
  recorded or printed like legacy.

- Agents lane C round 4 (2026-12-04, no protocol change). A queue head
  whose agent stops being ready before any byte is pasted waits again in
  its place instead of failing (4234725a, legacy prompts). The chat lets a
  prompt the agent did not take be edited back into the composer or
  dismissed, with the legacy hint to clear the terminal too (f7421d30).
  The tab's changes button shows "Could not open agent changes" when a
  Review cannot be created, its read fails, or it does not list the
  session within 10 s (05f7f3bc). Settings › Providers shows a read-only
  "Approvals: <label>" line per agent with the legacy detail as tooltip
  (b48d7e5d); Codex reads Unknown because its approval config is read only
  for a running Codex terminal. Tests: engine `processes::prompts` 2 pass,
  desktop `agent_settings`, `terminal_prompt_queue`, `terminal_conversation`
  and `agent_status` 12 pass. Signed `--desktop-agent-resume` (acb2ed4e
  adds a queued prompt step) now gets past Usage › Limits and Resume, then
  fails: the running fixture's chat opens without a composer
  ([capture](../reports/native-window/run-8464ec45faba9291/chat-open.png)),
  so the queued prompt UI is not verified natively. Remaining: that
  composer failure, a workspace-level Codex approval read with Refresh
  detection, and a probe that forces the Review open failure.

- iOS lane G rounds 1 and 2 (2026-12-03, protocol compatibility 230).
  Pushes are sealed per device with ChaCha20-Poly1305 in the CryptoKit
  layout (c74b42e8), and the CateNotifications extension opens sealed agent
  and notice pushes in the installed Simulator app with an isolated Keychain
  item, fed by a local push stand-in (926df90e). Paired devices register
  for pushes with `runtime.pushStatus`, `runtime.registerPush` and
  `runtime.unregisterPush`; revoking a device's Direct grant removes its
  registration, and cate-protocol mirrors the Cate Connect push messages
  (bf711180). No Cate Connect sender is composed, so the status reports
  Cate Connect off and nothing is sent. The mobile bridge reads and changes
  the registration; the app does not yet request an APNs token or show it.
  The installed Simulator fixture failed at the Kiro interrupt because the
  runtime now types the next queued prompt after the Ctrl-C it writes
  (7b9ff45d, legacy parity) while the fixture expected the prompt to stay
  queued. It was not a deadline: the fixed fixture (12ffe1ca) passed the
  whole app probe with the conversation section using 11 of 34 seconds at
  load average 127. `ios/fixtures/uniffi/direct_engine.sh` builds the
  fixture runtime and the app probe refuses a checkout that changed the
  shared crates in between.

- iOS lane G round 3 (2026-12-04, no protocol change). The mobile control
  follows `agent.activity` for agents awaiting approval or input, reads an
  Editor panel's file read only through `files.read` (1 MiB, released
  after the fetch), and pages recorded agent edits with on-demand
  `agent.editDiff` (bf82894c, 65 cate-mobile tests). The app requests an
  APNs token, registers it with each open workspace and shows Apple,
  runtime and Cate Connect state; waiting agents mark their panel rows,
  which open the terminal where legacy answered permissions; Editor and
  Review panels open over the workspace (Review only when trusted, as the
  runtime reads edits only then); Browser panels stay listed with a note;
  a dropped connection retries up to five times while the network path is
  up; the shown terminal reports visibility for idle suspend (2bbee768).
  The installed Simulator fixture passed end to end with a synthetic
  sandbox target registered through the real runtime, an exact Editor file
  and an empty Review (1e9a730f, reports/mobile-app-target.W742BxaJ).
  Workspace switching and the machine list stay on Welcome (saved
  pairings with folder and endpoint). Needs the user: real APNs delivery
  (signed build with `aps-environment`, Cate Connect credentials). Still
  open: shared-buffer Editor editing, a WebKit Browser with loopback
  streams, attention notices while backgrounded, Editor files in linked
  checkouts.

- Agents lane C round 3 (2026-12-03, no protocol change). Live Usage no
  longer answers busy under load: the usage plan took the single trust
  worker with try_acquire, so a read during hook or reaper work answered
  ResourceExhausted (4 of 8 pinned Grok resume runs). It now queues behind
  that work like historical Usage and waits for a transcript reader slot;
  the desktop also asks again up to three times on a busy answer
  (`live_usage_asks_again_after_a_busy_answer_and_then_shows_it`). Grok
  writes `turn_completed` after its Stop hook, so the installed tests now
  wait until live Usage reports the turn before `/quit`. The full Grok
  1.0.83 chain passed 30 of 30 probe runs over 10 rounds and one complete
  `cargo xtask test-installed-agents --agent grok` run (a second run hit
  another lane's mid-edit compile error). Review fragment totals count only
  changed rows, per the integration decision
  (`fragment_totals_count_only_changed_rows`). Desktop parity with
  4ccb5120: a started agent's first prompt shows without the generated
  "Complete this coding task" prefix (client feed; legacy `agentTaskText`),
  and a terminal titled with a fallback (empty, `Terminal`, `Terminal N` or
  an agent's name) shows the open agent's display name from activity, or a
  foreground agent CLI's name, and returns to the fallback on exit (legacy
  `isAgentFallbackTitle`; tabs and sidebar rows). Not yet verified natively:
  the signed `--desktop-agent-resume` run on an ad hoc bundle with these
  changes could not start because the Swift probe sources held another
  lane's uncommitted edits that did not compile (`macos_probe_app_shell.swift`
  generic inference error), and the Codex fixture runs as `/bin/sh`, so its
  foreground name is `sh`; the placed Codex row is expected to read "Codex"
  from activity. Remaining: Cursor and Kiro installed gates (live account),
  Escape before a streamed answer, conversation presentation of queued and
  sending prompts, Review source error and the Providers detection row.

- Terminal and editor lane E round 3 (2026-12-04, compatibility 228 and
  229). Editor Find has Use Regular Expression (4fdf280c): the query
  compiles as a regex with the word and case options, empty matches are
  skipped, an invalid pattern says so, and Replace expands `$1`, `${name}`,
  `$0` and `$$` per match as one buffer change (`TextReplace.regex`).
  Idle suspend (28eb9466) follows legacy `terminalService`: every screen
  poll reports `hidden`; a terminal with no visible viewer and no output
  for 2 minutes gets SIGSTOP on its process group, and a visible viewer,
  input or `autoSuspendIdleTerminals` off sends SIGCONT. The desktop opens
  screens only for rendered (not culled) canvas terminals, so a culled or
  offscreen terminal has no viewer. Mobile reports its selected terminal
  through the bridge (`set_terminal_visible`); the iOS app reports it on
  selection, backgrounding and covering panels (2bbee768). Real PTY test
  `hidden_idle_terminals_stop_and_continue_on_view_input_or_setting_off`
  checks `ps` state T and back. Off a Mac, Ctrl+V pastes (522066d2). A
  grid larger than its panel scales down to fit instead of clipping
  (bbd48bb6). The Markdown preview probe gained a `link` fixture that
  clicks a relative link and expects the target in the same pane
  (1f52197a); it has not run yet (no console run left this round).
  Two Editor views of one file: legacy allowed it (one shared Y.Doc per
  file per client, `acquireBufferText`); the native desktop mounts one
  live Files session per window, so it is not supported yet.
  `--desktop-terminal-keyboard` still fails. Diagnostic runs
  (run-fd73c16afc3add69, run-b3a86d19ede78a38, temporary stderr traces,
  removed) show the desktop side works: the AX press focuses the terminal,
  Control-C reaches the canvas key handler with Kitty flags 31 active,
  and the worker queues the press and release as terminal intents 2 and
  3 against the current frame (revision 1). A real PTY engine test
  writing the same 18 bytes to the same fixture script prints
  CATEPTYKEYPAIR. So the bytes are lost between the client terminal
  intent queue and the engine control reply; not yet found.
- Terminal and editor lane E round 2 (2026-12-03, no protocol change).
  A document shell panel reopens in its last working directory after a
  runtime restart, like the legacy `sessions/<panelId>.json` cwd (commit
  2a73e31d). The port scan also reads each shell's cwd. The runtime saves
  it relative to the launch root in `terminal-directories.json` and
  reopens it through a confined, unaliased directory descriptor for the
  same panel and worktree binding. Tests: engine `directories` 2 and
  `ports` 4 pass, and `trusted_processes`
  `a_restarted_runtime_reopens_a_panel_shell_in_its_last_directory` passes
  with real `/bin/sh` PTYs across two runtimes. Idle suspend of hidden
  terminals is out of scope: see "Idle suspend of hidden terminals" in
  rust-rewrite.md. The AppKit IME probe now also covers the workspace
  editor (commit d80483aa). `cargo xtask test-native --desktop-terminal-ime`
  passes for both: editor marked text sends no draft, a commit sends one
  exact draft and a canceled composition sends nothing
  ([log](../reports/terminal-lane/2026-12-03-r2-ime.log)). The fixture also
  needed the new `TerminalPane` fields before it would build. A real input
  method on a live PTY is still unverified.
  Signed probes on a debug bundle rebuilt right before each run:
  `--desktop-terminal-mouse`
  ([run](../reports/native-window/run-d4fdc42b2d6de7e3/desktop-terminal-mouse.json))
  and `--desktop-terminal-fit`
  ([run](../reports/native-window/run-0017ef899a488df8/desktop-terminal-fit.json),
  PTY 24x80 kept until Fit, then 9x64) pass.
  `--desktop-terminal-keyboard` fails
  ([run](../reports/native-window/run-6ac2cab74fb3aa1d/desktop-terminal-keyboard.err)).
  The fixture shell printed CATEPTYREADY. AXPress on Focus terminal
  returned, and the probe posted Control-C to the app's PID. The PTY never
  received a byte: CATEPTYKEYMISMATCH would print for any wrong byte, and
  the run timed out. The cause is not yet diagnosed. It may be the key
  arriving before the accessibility focus action is applied, or a canvas
  key-routing regression since the 2026-12-02 pass (run-15cfb4bcad5c5643).
  One more attempt was blocked by another lane's Swift probe compile error.
  The earlier failures in this round ("did not show the started terminal")
  came from stale bundles: one desktop built without `native-ui`, and one
  at compatibility 219 against a 221 engine (Update Cate screen).
  Desktop probes must rebuild the bundle executable just before the run.
  Not done: editor multi-view (the desktop shows one editor pane per
  window), regex find/replace (needs a dependency and protocol change),
  and signed pointer acceptance for Markdown links. Codex added no
  terminal, editor, files or Markdown entries to gaps.md.

- Agents lane C round 2 (2026-12-03, protocol compatibility 221 for Kiro
  credits). Review edits: Claude Code MultiEdit and Pi edit calls keep each
  reported replacement as a fragment; a Pi write records Added with its
  text, or Modified with no fragment when the file existed (Cate's Pi
  extension forwards the arguments, call ID and directory). Cursor's
  afterFileEdit is captured, its generic Write ignored, and an edit without
  an operation ID is never deduplicated. Grok search_replace and write are
  read from Grok's own post_tool_use result. A sub-agent's edit (Claude Code
  and Codex `agent_id`, Grok `subagentType`) is recorded for the parent
  conversation without touching the parent's activity. A completed OpenCode
  whole-file write keeps its path and kind without a fragment, and a reused
  tool ID in a later turn is a new edit. Pinned loopback runs prove it:
  `installed_claude_records_its_sub_agent_edit` (2.1.311, all seven Claude
  tests pass), `installed_grok_records_its_native_edits` (1.0.83),
  `installed_pi_records_its_native_edits` (1.6.0, three Pi tests pass) and
  `installed_codex_records_its_native_edit` (0.155.0). Cursor capture has
  only unit tests. Codex approval mode is read through `codex app-server`
  `config/read` (cached 30 seconds per terminal, reporting the deciding
  file, profile and field); a permission check shows AwaitingApproval only
  for a manual reviewer (`installed_codex_resolves_its_approval_configuration`;
  the Codex suite now has four tests, all passing). Cursor resumes with
  `--resume <id>` once its transcript holds the first prompt, Kiro with
  `chat --v3 --resume-id <id>` once a turn is saved, both across a runtime
  restart (`cursor_kiro_resume`). Compatibility 221 adds Kiro credits from
  its turn summaries to historical Usage. Enter resuming an approval wait
  is tested with a Claude Code fixture (`approval_input`); Kiro reports no
  permission wait, so it has no such path. An empty `hooks` array in Codex
  or Cursor hook files is replaced with the event map. Escape before any
  streamed Claude answer writes nothing to the pinned transcript (the
  records before and after are identical) and fires no hook, so no
  authoritative witness exists and the queue stays held until the next
  authenticated turn. Cursor and Kiro installed suites remain failing
  opt-in gates (no loopback model).

- State lane B (2026-12-03, protocol compatibility 219). Legacy read
  `document.json` only at startup, so a valid offline hand edit is adopted at
  the next start and a live edit is still quarantined
  (`offline_hand_edit_is_adopted_at_startup`). Unknown fields and malformed
  optional metadata are dropped on load rather than quarantining the document
  (`hand_edited_state_preserves_valid_entries_while_dropping_malformed_fields`).
  The JSON store fault tests kill the writer after staging, staged sync, the
  revision check, rename and directory sync, and recover torn, empty and
  lost-rename disk images; they model power-loss outcomes, not a real power
  cut. `killed_runtime_restarts_with_consistent_document_text_and_registration`
  kills a runtime process mid-loop of document batches and text appends and
  verifies every acknowledged change, receipt replay and the registration
  handover after restart. Startup retires the counters of clients unseen for
  seven days with no retained receipt into `retiredCounters`; clients check
  missing counters against that sum and stop with `IdentityRetired` when an
  own edit's outcome cannot be proven
  (`startup_retires_week_idle_clients_without_retained_receipts`, client
  `retired_*` tests).

- Settings and undo lane B round 4 (2026-12-03, compatibility 222 and 224).
  One generic workspace settings service (`runtime.workspaceSettings`,
  `runtime.setWorkspaceSetting`, `runtime.pollWorkspaceSettings`) gets, sets
  and subscribes by catalog key for every workspace key without a typed owner,
  including the browser homepage, search engine and new tab choice. The
  runtime validates writes against the catalog, stores them by catalog name
  and adopts outside edits per key. The desktop shows the browser keys in
  Settings > Browser through the optimistic client owner. Typed owners (Cate
  API permissions, lifetime, direct network, agent hooks and prices, terminal
  scrollback) keep their own endpoints, and their stores now use catalog key
  names (clean cut, no migration); direct network and the desktop default
  shell keep their own shape. Device UI scale is stored as `uiScale` and
  scales the GPUI Kit base text. Fixed pixel chrome in the shell, sidebar,
  settings, dialogs, Browser tabs and Usage follows it through
  `design::ui_px` (723d9cda); canvas toolbar, terminal cells, Files and the
  palette followed in round 6 (af48a90e). A new window applies the stored appearance
  (b6586857); before, a launch kept the default theme and scale
  ([1.25 Welcome screenshot](../reports/rewrite-round/ui-scale-1.25-welcome.png),
  manual run on an isolated data root; no xtask probe seeds `uiScale`). Undo of panel replacement and worktree color or label edits uses
  the conditional `ComparePanelRecord` and `CompareWorktree` operations and
  never involves a Terminal or Editor record or a worktree's lifecycle.

- Settings lane B round 5 (2026-12-03, compatibility 227). Cate API
  permissions, terminal scrollback and usage price overrides are plain
  workspace settings of the generic service; `cli.snapshot`, `cli.change`,
  `terminal.scrollback`, `terminal.setScrollback`, `agent.usagePriceSettings`
  and `agent.setUsagePrice` are gone with their client code (clean cut, no
  migration). Caller admission reads the `cli*` keys with the catalog
  defaults, so a fresh workspace admits the `cate` CLI where legacy did and
  refuses browser passwords and terminal input
  (`a_fresh_workspace_allows_the_cli_where_legacy_did`,
  `a_fresh_workspace_admits_callers_under_the_catalog_policy`). Workspace
  terminals always keep `terminalScrollback` lines and adopt a change live;
  usage price rates use the catalog field names. Settings > Terminal and the
  Usage model prices edit them through the workspace settings owner. Saved
  SSH machines and the direct network file are stored in the catalog shapes
  (`sshMachines` records with `id`, `target`, `lastPath`; `runtimeNetwork`
  with `directBind`). Lifetime, network binding and agent hooks keep their
  owners. The default shell, panel definition metadata and recovery-conflict
  UI followed in round 6.

- Settings and logging lane B round 3 (2026-12-03, no protocol change).
  `cate-model::settings` declares the complete legacy settings catalog with
  scope, defaults and per-key validation (`crates/cate-model/tests/settings.rs`).
  Hand-edited runtime lifetime settings and device settings files keep each
  valid key beside unknown or invalid ones; unreadable JSON or a repeated key
  still fails with the file intact. The desktop worker publishes outside edits
  of the device settings it shows once per change. `cate-client` has a
  sans-I/O optimistic workspace settings owner; the runtime does not serve a
  generic workspace settings subscription yet, so it is exercised with events
  in tests only, and the browser homepage has no runtime store. Device UI scale
  is declared but not stored or applied. The runtime log writes single-line
  records with severity and scope, filters below its threshold and rotates the
  open log before a write would pass its cap. Undo of creating only stateless
  panels closes them conditionally; panel replacement and worktree metadata
  changes still have no inverse.

- Agents lane C (2026-12-03, no protocol change). Claude Code queue
  advancement after Escape: Claude Code sends no hook for a user
  interrupt. After a streamed answer, pinned 2.1.311 appends a
  `[Request interrupted by user]` record with `interruptedMessageId`. The
  runtime reads records appended to the pinned transcript after each
  authenticated turn start and ends the turn on that marker, so the queue
  advances (`installed_claude_advances_its_queue_after_escape_during_a_streamed_answer`
  checks the marker, no hook, the exact queued follow-up and a later Stop).
  Escape before any answer writes no marker and restores the draft; the
  queue stays held (`installed_claude_interrupts_an_interactive_turn`).
  Print-mode Claude Code reported Stop before writing its transcript, so
  live usage and resume failed intermittently; the verified source now
  retries its proof for 30 seconds (turn and resume fixtures passed five
  runs each). Claude `Write` creations and replacements are recorded in
  Review (the pinned edit fixture now also writes a file). Kiro Ctrl-C ends
  its hook-proven turn and advances the queue
  (`kiro_ctrl_c_ends_its_hook_proven_turn_and_advances_the_queue`). Enter on
  an agent PTY resumes a turn waiting for approval. A non-empty
  `CURSOR_API_KEY` in Cursor's launch environment reports an API key
  sign-in. The pinned OpenCode 1.19.3 suite (seven tests, including queued
  text attachments) passes unchanged. All six pinned Claude Code tests
  pass. Remaining against legacy: Cursor, Pi and Grok edit capture,
  subagent edits, Claude MultiEdit, Codex approval-mode reads, Cursor and
  Kiro resume, Kiro credit usage, and installed Kiro/Cursor contract suites
  (their CLIs cannot use a loopback model, so they need live-account
  gates).

- macOS release candidates (lane F, 2026-12-03, no protocol change).
  `cargo xtask package --output-root <dir> --derive-build-id` builds the
  engine, CLI and desktop with their notices, signs the engine and its
  archive with a candidate key whose private half is discarded, verifies
  the archive, assembles the app with the same archive bytes under
  `Contents/Resources/engine`, ad-hoc signs it with the hardened runtime,
  and writes the update archive, `release-candidate.json` and
  `SHA256SUMS`. Release builds pin macOS 12.0 (`config/macos-release.json`);
  the assembler rejects other minimums and the package checks every
  Mach-O file. The app icon is generated from the pinned logo with resvg
  and checked against a pinned digest. Desktop notices now include the 70
  syntax and theme acknowledgements embedded by two-face, and the GitHub
  mark is confirmed absent from the executable, so the Syntect and icon
  groups left the asset manifest's pending list. `cargo xtask release-gate
  <candidate>` rechecks the checksums and fails, with instructions, until
  the build ID is derived, assets are complete, the app has a Developer ID
  signature, a stapled notarization ticket and Gatekeeper approval, the
  engine uses the pinned production key, and the release is published.
  The `macOS release candidate` workflow runs both commands on arm64 and
  x86_64 runners for tags and manual dispatch. A local arm64 candidate
  built, verified, and installed its bundled engine archive into a private
  root; its gate failed on all seven requirements as expected.
  Round 2: the packaged desktop starts on its own. `package` compiles the
  candidate's engine release key into the desktop; a bundle launch without
  injected paths uses that key, `Contents/Resources/engine` and the data
  root `~/.cate/native` (short enough for workspace sockets, separate from
  the legacy `~/.cate` data). Development builds still require every path.
  rc-local-3, launched with `open` and only a temporary data root, reached
  Welcome and installed its bundled engine into that root when opening a
  workspace. Candidates sign with the versioned
  `config/entitlements/desktop.plist`; the gate gained passing
  `entitlements` and failing `passkeyProvisioning` checks (nine in all).
  PDF.js is pinned in the asset manifest with its component notices;
  Mermaid and MathJax stay pending on the ELK corresponding-source and
  STIX2 glyph source reviews. Update simulation: `test-update --scenario
  packaged-app-recovery` (two minimal signed apps, 2.1.0 to 2.2.0, private
  roots) and `--scenario welcome-restart` from rc-local-3 to an ad-hoc
  re-signed copy declaring 2.1.1 both passed. The second bundle has the
  same binaries because the product version stays 2.1.0 this round; a run
  between two independently built versions remains open.
  [Candidate evidence](../reports/release-candidate/README.md)
  [Update simulation](../reports/release-candidate/update-simulation-round2.log)
  [Release candidate docs](development.md#macos-release-candidates)

- Terminal listening ports (lane E, 2026-12-03, compatibility 218). The
  runtime scans each live terminal's process tree for listening TCP ports
  at most every five seconds off the process worker (one `ps` and `lsof`
  on macOS, `/proc` on Linux), as legacy `procScan.listeningPorts` did.
  `TerminalInfo.ports` carries them ascending (at most 32, empty once the
  terminal exits). The sidebar marks a listening terminal row with a faint
  dot. Tests: engine `processes::ports` unit tests (including a real
  listener in the test process) and `trusted_processes`
  `a_listening_program_in_the_shell_shows_its_port_in_the_catalog`, which
  runs `nc -l` in a real shell and sees the port arrive and leave after
  Control-C; protocol `terminal_rpc` validation and omission cases. The
  sidebar dot has no graphical probe yet. Terminal cwd tracking for
  respawn in the last directory and idle suspend of hidden terminals
  remain pending: the runtime has no viewer-visibility signal to suspend on.

- Terminal lane round 7 (2026-12-02, no protocol change, compatibility 217).
  Each session action (a launch, stop, continue or resume) cleared the
  client's session catalog until the next discovery (`session_connection.rs`
  `begin`/`recover` set it to `None` so a stale operation head cannot admit
  the next action). The desktop builds its terminal screens and panes from
  that catalog, so every launch closed every terminal's screen view and
  dropped every pane. Evidence: the new unit test, run against the old code,
  saw the running first terminal lose its frame for 15-17 steps (about
  120 ms) and its view close and reopen while a second terminal launched.
  For 10-12 steps, a close would not have asked about its `sleep`. The new
  `--desktop-terminal` step opened a second terminal from the canvas picker
  and caught the running Fixture Terminal showing "Waiting for terminal"
  ([run-1f0996ead8039d6c](../reports/native-window/run-1f0996ead8039d6c/second-launch-dropped.png)).
  Fix: `SessionConnection` keeps the last catalog and records the acted-on
  session as pending. `catalog()` (and therefore action admission) still
  returns nothing until fresh discovery. The new `last_catalog()` serves
  views, and the regression check runs only against a non-pending catalog,
  as before. `TerminalViews::reconcile` reads `last_catalog`. Screens stay
  mounted, and the acted-on session's pane is marked `pending`. A pending
  pane is never auto-started, and it is not closed recoverably
  (`terminal_close.rs` `closes_recoverably`): a continued shell is not
  known to have finished. Its last known program still asks first. The
  round 5/6 close rules (`close_asks`, `close_quietly`) and the failed-launch
  memory are unchanged. Tests: `an_action_keeps_the_last_catalog_pending_until_discovery`
  (cate-client) and, with `CATE_TEST_ENGINE`,
  `desktop_launch_keeps_other_terminals_mounted`, which fails on the old
  behaviour. `every_close_path_shares_one_rule` now covers pending panes.
  cate-client passes. Desktop `terminal` 112 pass. The full desktop bin
  passes 489, apart from `runtime_update_test`, which needs the
  `cargo xtask test` engines. `cargo xtask check` passes. Native, on
  target/lanes/terminal-lane rebuilt from the final tree: `--desktop-terminal`
  (with the new second-launch step, 157 samples with both terminals mounted,
  [run](../reports/native-window/run-a6851dad620310d5/desktop-terminal.json)),
  `--desktop-shell`
  ([run](../reports/native-window/run-97db7ab77424614b/desktop-shell.json)),
  `--desktop-dock`
  ([run](../reports/native-window/run-e9e2eb42239627da/desktop-dock.json))
  and `--desktop-terminal-mouse`
  ([run](../reports/native-window/run-c8fe885fd0766666/desktop-terminal-mouse.json))
  pass. Gap: a terminal created after the last discovery still has no pane
  until the next refresh, so it closes as unstarted (round 5 rule).

- Terminal lane round 6 (2026-12-02, no protocol change, compatibility 217).
  A terminal whose launch failed was started again each time it scrolled out
  of view and back. `auto_start` forgot starts whose panel left the visible
  set, and with them the failed launch. A launch result that arrived after
  the terminal left the view was not recognised either. Fix
  (`terminal_session.rs` `auto_start`): a start, and its failure, is kept
  while the panel stays in the confirmed document with that session, also
  out of view. Retry or removing the panel forgets it, and at most 256 are
  kept (oldest first). Legacy also keeps a failed launch failed until Retry.
  Test (with `CATE_TEST_ENGINE`):
  `desktop_failed_launch_out_of_view_is_not_started_again`. It fails on the
  old retention. Close paths: tab close, Command-W, Close Panel, the tab menu
  (Close, Close Others, To the Right, All), node Close and Delete, and the
  sidebar row Close all went through `close_panel` for a terminal the
  catalog does not list, so they already removed it without discard. Every
  session action clears the catalog until the next refresh, though. A close
  answered with "Close" while that happened (or after the catalog dropped
  the pane) went to `close_panel` without the discard, so the runtime
  refused it and the panel stayed open. Now one rule decides every path
  (`canvas/terminal_close.rs` `terminal_close`, `close_asks`), and the
  person's answer stays with the removal (`tab_menu.rs` `close_quietly`,
  also used by the single-tab question). Tests:
  `every_close_path_shares_one_rule`, `an_answered_close_keeps_its_discard`.
  Desktop `terminal` 111 pass. The full desktop bin passes, apart from
  `runtime_update_test` (it needs `cargo xtask test` engines) and one
  lifecycle flake that passes alone. `cargo xtask check` passes. Native, on
  target/lanes/terminal-lane
  rebuilt from the final tree: `--desktop-shell`
  ([run](../reports/native-window/run-8a2f39b32e50e4ff/desktop-shell.json)),
  `--desktop-terminal`
  ([run](../reports/native-window/run-b32b6f952ff3d1fc/desktop-terminal.json))
  and `--desktop-dock`
  ([run](../reports/native-window/run-4532c8687e44754f/desktop-dock.json))
  pass. Gap: no native probe scrolls a failed terminal out of view. While
  the catalog is cleared, a running program's close question cannot be
  asked (its pane is gone), so that close is refused once and must be
  repeated (fixed in round 7).

- Terminal lane round 5 (2026-12-02, no protocol change, compatibility 217).
  `--desktop-shell` failed at "Command-W left 5 rows, expected 4"
  (run-37e7339264ebe1e1). Cause: Close Panel, Command-W and a tab close
  chose the close from the canvas's terminal panes. A terminal missing from
  them closed recoverably (`CloseRecoverableTerminal`). The session catalog
  is polled once a second and is dropped while a launch retires it, so a
  just-created terminal, or one whose launch just failed, often has no pane.
  The runtime retains only a finished process, so it refused that close
  ("retained terminal unavailable") and the panel stayed open. Diagnostic
  runs show the refused edit for a Command-W
  ([run-2cbaa96458016564](../reports/native-window/run-2cbaa96458016564/probe.log))
  and a Close Panel of the Command-T terminal with no pane
  ([run-9137b95f89ec6f50](../reports/native-window/run-9137b95f89ec6f50/probe.log)).
  "Failed to start terminal" itself is not new: the Canvas fixture runtime
  has no `--shell` profile (only Terminal*, Files and RuntimeLifecycle
  fixtures pass one), so every shell launch there answers Gone
  (`ShellUnavailable`). The shell probe now also covers closing a failed
  terminal. Fix (`canvas/terminal_close.rs` `closes_recoverably`,
  `canvas/node_dock.rs` `close_panel`): only a terminal known to have
  finished closes recoverably. Any other terminal is removed without
  discard, so it closes without a question as in legacy, and the runtime
  still refuses to remove a running program. Test (with `CATE_TEST_ENGINE`):
  `desktop_closes_a_terminal_whose_launch_failed_without_discard`. It checks
  that the runtime refuses the recoverable close and accepts the removal.
  Desktop `terminal` 112 pass. Native, on target/lanes/terminal-lane:
  `--desktop-shell` passed 3 of 3
  ([run](../reports/native-window/run-05dd4bc9f76d0ebf/desktop-shell.json),
  run-17f4e1df82bc4912, run-3e3c835cdddbe61f). `--desktop-terminal` passed
  ([run](../reports/native-window/run-6b1650b66e5a478b/desktop-terminal.json)).
  `--desktop-agent-resume` passed through the placement picker, the
  "Open /hooks in Codex…" hint and CATEAGENTPLACED
  ([run](../reports/native-window/run-29a51f825809ee19/desktop-agent-resume.json)).
  Its sweep failures were stale bundles, not this cause. The probe is
  compiled from the tree, and bundle D's binary (19:30:39) predates the
  desktop hook-trust read (`agent_spawn.rs` changed 19:47). Open (fixed in round 6): a
  failed terminal that scrolls out of view and back is auto-started again,
  because `auto_start` forgets terminals that leave `wanted`. Each retry
  shows "The terminal could not start." again.

- Worktree colors, forgetting and the primary row (Canvas lane, round 6,
  2026-12-02, no protocol change, compatibility 217). (1) Legacy
  `pickWorktreeColor` is ported as `cate_model::Document::pick_worktree_color`
  (`document/worktree_colors.rs`, the legacy 12-key palette). The document
  owner chooses a record's color when it publishes the record
  (`PublishedWorktree::into_document_record`). A recorded identity keeps its
  color. A new identity takes the first palette key that no record uses.
  `green` is reserved for the primary checkout, so worktrees start at
  `cyan`. Startup replay ignores the color when it compares records.
  (2) Forgetting a stale adoption now retires its `adopted-<generation>`
  record (`worktrees::forget_retirement`, `trust.rs` `forget_worktree`). The
  record is retired before the adoption is forgotten, so a failed forget
  can be retried. Legacy closed or rebound bound panels. Here, as for
  removal, a panel still bound to the record refuses the forget with
  Conflict. (3) The primary checkout has no document record. A record for
  the root would be refused as a terminal binding, because only linked
  checkouts verify. The canvas derives the primary row from the workspace
  root it opened (`worktree_tint.rs` `worktree_choices`): first, named
  "<folder> (primary)", in green. Picking it binds no worktree, as legacy
  `boundWorktreeId` did (`spawn_worktree` is now `Option<Option<_>>`). Tint
  and the menu count the primary as a ready checkout, so one ready worktree
  is enough to show them. A direct workspace still has no primary row.
  Tests: `local_runtime::tests::adopting_a_worktree_publishes_one_ready_document_record`
  (`cyan`, then `magenta`; a bound panel blocks forget; after unbinding,
  forget retires the record), model `worktree_colors` tests, and desktop
  `worktree_tint` tests. Engine lib: 313 pass. `files` worktree tests: 12 pass.
  `--desktop-canvas-worktrees` now requires the primary row. On the rebuilt
  canvas-lane bundle these pass: `--desktop-canvas-worktrees`, with rows
  "Canvas Fixture (primary)", fixture-integrate and fixture-conflict
  ([run](../reports/native-window/run-7139cc07da68e9a2/desktop-canvas-worktrees.json)),
  `--desktop-worktree-integration`
  ([run](../reports/native-window/run-0804c9f54c2c6ded/desktop-worktree-integration.json))
  and `--desktop-dock`
  ([run](../reports/native-window/run-c8a3771db96ddd07/desktop-dock.json)).
  The screenshot shows the picked worktree's terminal tab tinted cyan.
  Gaps: restoring an archived managed worktree may pick a different color.
  Existing documents keep their green records.
- Adopted worktrees join the document (Canvas lane, round 5, 2026-12-02).
  Legacy `reconcileWorktrees` puts every live checkout into the document,
  so an existing worktree appears in the worktree menu and tints right away.
  Adoption is the explicit Rust equivalent. `adopt_worktree` now runs through
  the same document reservation as create and restore. After it records the
  adoption, `repository/worktrees.rs` `adoption_record` publishes a Ready
  `adopted-<generation>` record. It publishes nothing when the document already
  records that path, and nothing for an adoption that predates its stored
  generation. Adopting again is idempotent. The client still only reads the
  record, and no protocol change was needed (compatibility stays 217). Gap:
  adopted records use the same fixed `green` as managed ones (legacy
  `pickWorktreeColor` is not ported). Forgetting a stale adoption does not
  remove its record yet. Test:
  `local_runtime::tests::adopting_a_worktree_publishes_one_ready_document_record`.
  On the canvas-lane ad-hoc bundle, these pass:
  `--desktop-canvas-worktrees`
  ([run](../reports/native-window/run-87ef6973af5fdd86/desktop-canvas-worktrees.json);
  both rows are listed and the pick adds a terminal tab), `--desktop-worktree-integration`
  ([run](../reports/native-window/run-25d96261ca4ff4dc/desktop-worktree-integration.json)),
  `--desktop-dock`
  ([run](../reports/native-window/run-2ffafb6c16e39bf8/desktop-dock.json))
  and `--desktop-repository-history`
  ([run](../reports/native-window/run-0b200551f9d121ef/desktop-repository-history.json)).
  The primary checkout row is still absent because no document record names
  the workspace root.
- Native acceptance sweep, round 2 (2026-12-02 17:50-19:57). Four ad-hoc
  bundles were built because compatibility moved twice during the sweep
  (215, then 216 at 18:36 and 217 at 19:24). A probe counts only on a bundle
  whose compatibility matches the fixture engine. Bundle A (17:50:08, 215):
  `--desktop-repository` (run-e0757fc557b9af3a), `-canvas-drop`,
  `-terminal-keyboard`, `-skill-sources`, `-relations` and `-file-drop` pass.
  Bundle C (18:42:18, 216): these pass: `--desktop`,
  `-engine-recovery`
  ([run](../reports/native-window/run-a720bc3e75f0861b/desktop-engine-recovery.json)),
  `-repository`
  ([run](../reports/native-window/run-86945f75f0d63734/desktop-repository.json)),
  `-repository-history`, `-worktree-integration`
  ([run](../reports/native-window/run-17c0c0c4659fc089/desktop-worktree-integration.json)),
  `-dock`, `-canvas-drop`
  ([run](../reports/native-window/run-6e857ea5e443ad0b/desktop-canvas-drop.json)),
  `-terminal-keyboard` (the 17-byte read,
  [run](../reports/native-window/run-15cfb4bcad5c5643/desktop-terminal-keyboard.json)),
  `-skill-sources`, `-relations`, `-file-drop`, `-pdf`
  ([run](../reports/native-window/run-8089e88ede48a93f/desktop-pdf.json)),
  `-editor-conflict`, `-editor-clients`, all six Browser dev probes
  (`-browser-panel-dev`, `-wheel-routing`, `-title-drag`, `-address-drag`,
  `-tab-close`, `-concurrent`; run-06458fccd713c4d4 is concurrent) and
  `-agent-resume-restart`. Bundle D (19:30:19, 217): these pass:
  `-workspace`, `-workspace-history`, `-runtime-lifecycle`,
  `-remote-picker`, `-warnings`, `-power`, `-review`, `-files`,
  `-runtime-mismatch`, all five terminal probes there (`-terminal`, `-mouse`,
  `-fit`, `-continue`, `-link`), `-browser-library`
  ([run](../reports/native-window/run-169ab7783ea886c6/desktop-browser-library.json))
  and `-markdown-preview`
  ([run](../reports/native-window/run-f7d6496d5f9d0af4/desktop-markdown-preview.json)).
  `--desktop-terminal-ime` passes
  ([log](../reports/terminal-ime-probe-2026-12-02.log)) after its fixture
  `TerminalPane` gained the new `exit: None` field.
  Fixes: (1) `--desktop-engine-recovery`'s seeder failed with
  `EngineMetadata(UnidentifiedBuild)`. The recovery fixture ran the shared
  Cargo `cate-engine` and `local_workspace` harness in place. Every other
  probe's fixture rebuilds that path without `CATE_BUILD_ID`, so the
  "current" engine lost its build ID before the seeder ran
  `failing-engine version`. `native_window/workspace.rs` now builds the
  recovery engine last and copies it and the harness into the fixture root.
  (2) `--desktop-canvas-worktrees` stayed on the Repository view after
  adopting, so the canvas toolbar was never shown. It now presses Show Canvas
  first. Its picker label also had the wrong case ("Terminal" instead of
  "terminal"). (3) `--desktop-markdown-preview` read the zoom field once
  right after Apply. Applied zoom eases to its target, so it showed an
  in-between value. It now rereads until the value settles, like the shell
  probe. (4) `--desktop-shell` saves `shell-command-w-failed.png` when
  Command-W fails.
  Failing: `--desktop-shell` passes through Find in Files, New Terminal and
  Command-T (the picker shows again). It then fails at "Command-W left 5
  rows, expected 4". The screenshot
  ([run-37e7339264ebe1e1](../reports/native-window/run-37e7339264ebe1e1/shell-command-w-failed.png))
  shows the revealed new terminal as "Failed to start terminal" with Retry,
  and the header notice says "The terminal could not start." So the second
  quick New Terminal or Command-T terminal fails to launch, and a terminal
  whose launch failed does not close on Command-W. This needs the App
  shell or Terminal lane. `--desktop-canvas-worktrees` (run-2c06428b46888265,
  after fix 2) shows the canvas toolbar without the worktree button. The
  button needs two `Ready` worktrees in the document
  (`worktree_tint.rs` `worktree_choices`). Adopting only records the checkout
  in repository storage (`repository/worktrees.rs` `adopt`). Document
  `SetWorktree` records come only from created worktrees
  (`local_runtime.rs`) and terminal sessions. Either adoption has to record
  a document worktree or the probe has to create its worktrees (Canvas lane;
  resolved by adoption publishing its record, see the round 5 entry above).
  `--desktop-agent-resume` fails in the Agents lane's newly extended steps:
  "Fixture Terminal, Working, shell: cargo test" on 216 (run-9366bd53e13fb578),
  then "Open /hooks in Codex to review and trust Cate's hooks." on 217
  (run-b513c041631c4a95). `--desktop-pi-resume-restart` needs the pinned Pi
  inputs (`CATE_TEST_PI_RELEASE` unset; driver panics at `installed_pi.rs:378`,
  run-3dcd7309a7fc2c42). `--desktop-browser-panel` needs a release-signed
  `com.cate.app` bundle and cannot run on an ad-hoc bundle (codesign
  requirement check). `--desktop-input` still has no cancel action on the open
  panel (run-4bdc4d7011ada72f). Two other failures were not product failures.
  `-repository-history` on bundle A failed to compile: another lane's
  `AgentLimitsProbe` was half landed. `-terminal-link` on bundle C failed
  once, when the first external link's Browser was missing from the saved
  document within 5 s (run-a5b5e674ab03ffb2). It passed on D
  (run-3f6943399b2e1d0a). The Files lane reports `--desktop-repository` passing on
  their bundle too (run-23b8e08aa9af8ce5). The Unstage All failure was a
  dropped click, fixed by `RepositorySnapshot::index_all_available`.

- Agents lane round 3 (2026-12-02), **compatibility 217**. Landed:
  (1) Agent start with the spot chosen first: the canvas agent pick already
  went through the new terminal's placement picker (legacy `placeOnCanvas`);
  now verified natively, and a confirmed agent launch keeps its terminal out
  of shell auto-start until the session catalog shows the launch (before,
  the placed agent ran but the header read "The terminal could not start.").
  (2) "Hooks need approval": compatibility 217 adds `agent.hookTrust`
  (TerminalResource → trusted / approvalRequired / unknown). For a Codex
  agent launched with Cate's hooks the runtime runs `codex app-server`
  `hooks/list` for the agent's checkout with its launch environment minus
  `CATE_*`, legacy `codexHookTrust` rules (only Cate's hooks in
  `.codex/hooks.json` count; untrusted or modified → approval). The desktop
  reads it for current silent Codex agents (status Unknown, hooks not off),
  one at a time, every 15 s; the thread reads "Hooks need approval" with
  legacy's hint "Open /hooks in Codex to review and trust Cate’s hooks."
  (legacy has no button; the row reveals the agent's terminal). Fixtures
  only; no real `~/.codex`. (3) Limits hover details: the bar's tooltip
  shows the account, Plan, Left, Resets (local `Tue, Dec 2, 3:00 PM · in 2h
  13m`) and banked credits; the spent share is hatched. (4) The
  `resume::codex_resume_uses_the_verified_exited_terminal_and_a_shared_receipt`
  failure was test timing, not a product race: the trust worker answers
  ResourceExhausted before running a request while hook or reaper work holds
  it (the engine's own poll retries it the same way), and the provider
  contract `Peer::call` treated that as fatal. Before: 4 of 16 grouped
  `resume::` runs failed, in three different tests
  ([log](../reports/agents-lane/2026-12-02-resume-busy-before.log)); after
  `Peer::call` and `reject` retry ResourceExhausted within 5 s: 0 of 24
  ([log](../reports/agents-lane/2026-12-02-resume-busy-after.log)).
  Native: `--desktop-agent-resume` now also rests the pointer on Add
  Terminal, presses New Codex, sees "Create new terminal at position 1"
  with no CATEAGENTPLACED yet, picks it, waits for the approval hint on the
  new Codex thread and CATEAGENTPLACED; xtask checks the placed Codex
  started once in the fixture workspace. Passed on target/lanes/agents-lane
  ([picker](../reports/native-window/run-06efc959964e4566/agent-placement.png),
  [placed](../reports/native-window/run-06efc959964e4566/agent-placed.png);
  the earlier run-edc48398b4c75787 showed the auto-start notice).
  Tests: protocol `agent_hook_trust_names_its_terminal_and_three_answers`;
  engine lib `agent_hook_trust` 3; provider contracts
  `resume::codex_hook_trust_reads_hooks_list_for_the_agent_checkout` (fake
  Codex: approval, then trusted, Gone for another terminal) and all 12
  non-ignored pass; desktop `hook_trust_reads_one_terminal_at_a_time_and_reports_it`,
  `hook_trust_is_read_only_for_current_silent_codex_agents_with_hooks_on`,
  `agents_read_hooks_off_and_plain_terminals_read_their_program` (approval
  label), `hover_details_list_plan_left_reset_and_banked_credits`. Desktop
  tests that need an injected engine, run with a `cate-test-fixture` engine
  and CLI built from this tree: 50 pass; `runtime_update_test` needs
  `CATE_TEST_UPDATE_SOURCE_ENGINE` (an older fixture only `cargo xtask test`
  builds) and was not run
  ([log](../reports/agents-lane/2026-12-02-desktop-engine-injected-tests.log)).
  Open: the Limits tooltip is not checked natively (unit test only); one
  native run each before and after the auto-start fix, so that fix rests on
  the code path and one clean run; threads from every open workspace, hover
  peek and completion age; snooze "Custom…"; hover-only row actions.

- Agents lane round 2 (2026-12-02). Landed: (1) sidebar activity line under
  running agent threads (legacy `threadActivityText`: latest hook step
  "tool: subject" when newer than the last prompt and reply, else the first
  line of the reply, never the prompt). The desktop asks the worker for one
  conversation watch per visible running thread (`AgentThreadWatches` in
  cate-client, at most 4, none while the sidebar is hidden, retired when the
  thread stops running); the line is part of the row's accessible name. The
  runtime now keeps 6 conversation feeds per connection instead of 1
  (per-feed revision ranges so `after` names its feed); no wire change and no
  compatibility bump (still 216): a 216 runtime without this change refuses
  the extra polls with Conflict and the sidebar just shows no line.
  (2) Plain terminals as threads: "Running <program>", "Command finished"
  (ready, settleable) after a program ran, "Terminal idle", "Exited with code
  N" / "Finished", "Stopped"; `TerminalPane` gained the catalog `exit`.
  (4) Snooze: legacy choices (In 1 hour, This/Tomorrow evening 18:00, In 3
  hours, Tomorrow 09:00) in a row menu, a folded "Snoozed" section with
  Unsnooze, a wake timer at the soonest end; Settled now folds like legacy
  (closed by default). Snoozes and the Settled fold persist in
  `ui-state.json` (`sidebarThreadSnoozes` by panel, max 64, store bound 16
  KiB; `sidebarSettledOpen`). (7) Native coverage: with
  `CATE_TEST_DESKTOP_FIXTURE_REPORT`, the resume fixture's resumed Codex
  reports SessionStart/UserPromptSubmit/PostToolUse, then Stop once the
  probe signals; `--desktop-agent-resume` waits for "Fixture Terminal,
  Working, shell: cargo test", presses Settle, shows Settled, Reopens and
  sees Settle again. Passed on target/lanes/agents-lane
  ([activity](../reports/native-window/run-345370bc2e5a1833/thread-activity.png),
  [reopened](../reports/native-window/run-345370bc2e5a1833/thread-reopened.png)).
  Tests: client `thread_watches_poll_each_selected_agent_and_cancel_retired_ones`;
  engine `claude_conversation_follows_active_branch_and_invalidates_cursors_on_clear`
  now also polls a second watch beside a waiting one (all 14 conversation
  tests pass); desktop `agent_threads` 6 (activity text, plain terminals,
  snooze choices/expiry, snoozed grouping); `ui_state` snooze bound. Not run:
  the desktop worker tests that need an injected fixture engine (29 fail
  under plain `cargo test` with "inject ... fixture engine"; run them through
  `cargo xtask test`). `resume::codex_resume_uses_the_verified_exited_terminal_and_a_shared_receipt`
  failed once in 4 grouped runs with ResourceExhausted "agent prompt queue
  request rejected" (passes alone); not shown to be caused or pre-existing.
  Open: (3) threads from every open workspace, hover peek and completion age
  (the desktop holds one workspace connection); (5) agent start with the
  placement spot chosen first; (6) "Hooks need approval" needs a runtime
  Codex `hooks/list` trust probe (not added: no source for the label),
  Limits hover details; snooze "Custom…" date picker; hover-only row actions.

- Agents lane round 1 (2026-12-02). Gap inventory against legacy (origin/main
  4ccb5120), highest value first. Landed: (1) Usage Limits, (2) sidebar
  thread sections and Settle. Open, in order: (3) a sidebar activity line
  under running threads (latest tool step "tool: subject" or the last reply
  line; needs a per-thread conversation watch); (4) threads from every open
  workspace, not just the shown one, with hover peek and completion age;
  (5) Snooze for threads; (6) plain terminals as threads (Running <program>,
  Command finished, Exited with code N); (7) the agent spawn placement flow
  (legacy `placeOnCanvas` picks a spot before starting); (8) "Hooks need
  approval" (Codex /hooks trust) as a thread label; (9) Limits hover details
  (reset date, hatched spent share). Verified present, not redone: chat front
  door with per-tool step blocks, prompt queue (Queued/Sending/failed, edit,
  withdraw), interrupt, tab-bar logo/pulse/awaiting dot/Hooks off/changes
  pill, Review handoff filtered to the agent's session, agents in the
  selected node's checkout, Settings › Providers, usage history and sessions.
  Compatibility 216 adds `agent.limits`: the runtime asks Claude Code
  (stream-json `initialize` + `get_usage`) and `codex app-server`
  (`account/read` + `account/rateLimits/read`) for subscription windows,
  without a prompt, with the launch environment, a 15 s deadline and 1 MiB
  output bound; only the plan, windows (used %, reset, length) and Codex
  reset credits cross the wire, never the account email. Usage gains
  Cost/Tokens/Limits like legacy (period disabled under Limits): per account
  a card per window with % left, pace (ahead/on/under within 5 points),
  "↻ +N% in 2h 13m", a remaining bar with the plan, banked credits, and
  one-line notices for failed probes. The sidebar threads now use the legacy
  sections with counts (Needs your response, Ready for review, Check status,
  Working, Settled); a click reveals without settling, ready threads have
  Settle and settled ones Reopen, a new turn reopens a settled thread, and a
  silent agent with hooks off reads "Hooks off" with Enable status tracking
  (Settings › Providers). Tests: protocol `agent_limits` 1, engine lib
  `agent_limits` 3 (legacy Claude/Codex mapping cases, fake CLIs over both
  protocols), `trusted_processes`
  `limits_rpc_reads_the_discovered_cli_over_its_own_protocol`, desktop
  `agent_launch_requests` limits 1, `workspace_usage` limits 4,
  `agent_threads` 4. Native: `--desktop-agent-resume` now also opens Usage ›
  Limits and waits for the fixture Codex windows ("Codex, Session: 75%
  left", "Codex, Weekly: 40% left"; the fixture script answers
  `app-server`); passed twice on target/lanes/agents-lane
  ([limits](../reports/native-window/run-9d1d5082092ea1fe/usage-limits.png),
  [sidebar sections](../reports/native-window/run-5082887c40045955/agent-resumed.png)).
  Settle/Reopen is unit-tested only (the fixture has no ready thread). The
  legacy `claude.test.ts`/`codex.test.ts` inventory files stay pending (only
  their limits scenarios are ported).

- Native probe fix (2026-12-02 17:50). From about 16:55, desktop probes
  showed "Workspace Runtime Unavailable: no current engine build selected".
  Cause: the runtime-mismatch branch in `xtask/src/native_window.rs` ran
  `engine.take()` for every mode. The fixture engine child (kill_on_drop) was
  dropped right after the desktop launched. The desktop then found a stale
  socket and fell back to the device engine selection, which is empty in
  fixtures. The engine is now taken only for the mismatch probe. Passing on
  one bundle (target/lanes/integration-fix): `--desktop-workspace`,
  `--desktop`, `--desktop-terminal` and `--desktop-runtime-mismatch`
  ([workspace](../reports/native-window/run-f42de2176dcd8365/desktop-workspace.json),
  [desktop](../reports/native-window/run-01b9d3964b4239b3/desktop-capture.json),
  [terminal](../reports/native-window/run-14f01261028cfad2/desktop-terminal.json),
  [mismatch](../reports/native-window/run-79c017ffdc06a1cb/desktop-runtime-mismatch.json)).
  The test app was frontmost in these runs. Failures recorded after 16:55 as
  "another app holds activation" need a rerun.

- Native acceptance sweep (2026-12-02). One ad-hoc bundle was built from the
  uncommitted tree as of 16:27:36 (compatibility 215). These pass on it:
  `--desktop`, `--desktop-workspace`, `--desktop-workspace-history`,
  `--desktop-runtime-lifecycle`, `--desktop-remote-picker`,
  `--desktop-warnings`, `--desktop-power`, `--desktop-dock`, `--desktop-review`,
  `--desktop-files`, `--desktop-browser-panel-dev`, and all six terminal
  probes (runs below in their entries;
  [power](../reports/native-window/run-c7ad2fa238aa7b89/desktop-power.json),
  [warnings](../reports/native-window/run-246df0971d92faf1/desktop-warnings.json),
  [runtime lifecycle](../reports/native-window/run-c834d357547b8b06/desktop-runtime-lifecycle.json),
  [remote picker](../reports/native-window/run-cef82721cf132e61/desktop-remote-picker.json)).
  Failing: `--desktop-shell` fails at Cmd-W after a sidebar select (see App
  shell). `--desktop-input` still fails because the open panel exposes no
  cancel action (a known gap, run-226ca59cb2eb2915).
  `--desktop-engine-recovery` fails in its seeder: the current fixture engine
  reports no build ID (`EngineMetadata(UnidentifiedBuild)`,
  run-7cee5b80a4751166). Its last pass was on Nov 22.
  `--desktop-repository` failed Unstage All once more (linked index not
  restored, run-ef5fc9c04aff6df8), which has happened before.
  Invalid: every failure recorded from about 16:54 to 17:30 (the probe
  fix entry above has the cause: xtask killed the fixture engine in every
  mode, and console activation was not the problem). Round 2 above reran
  these probes. Original note: after about 16:55, every lane's probe failed
  at its first control. The test window opens but never becomes the active
  app, because another app holds activation on the console. This hit
  skill-sources, relations, file-drop and power re-runs, and also a fresh
  17:10 bundle. Two runs failed because another lane was rebuilding the
  shared target (missing `base64` and `rustls-webpki` outputs). PDF, editor
  conflict and clients, Markdown preview, Browser library, the five Browser
  dev probes, canvas-drop, repository history, worktree integration and agent
  resume still need a run on a free console. An earlier `--desktop-power`
  failure ("Connecting to the workspace runtime…") was version skew: a
  compatibility 214 bundle ran against the 215 fixture engine. Rebuild
  bundles after any protocol or client change.

- Terminal: all six terminal probes pass on one bundle: `--desktop-terminal`
  (typing, Fit from the tab menu, scrollback without Back to Live, Find),
  `-keyboard`, `-mouse`, `-fit` (tab-menu Rename), `-link`, `-continue`.
  Terminals paint ANSI 0-15, foreground, background, cursor and selection from
  the app theme (live on theme change, like legacy; program OSC 4/10/11
  overrides of those slots are not shown). Without Kitty modes a modified
  Enter/Tab/Backspace/Escape sends legacy CSI u (Shift-Return `ESC[13;2u`,
  Shift-Tab stays `ESC[Z`; shared `cate-client` encoder, so iOS too); the
  keyboard probe now checks Shift-Return. Tests: client `terminal_input` 7,
  desktop `terminal` 96 (with `CATE_TEST_ENGINE`).
  [terminal](../reports/native-window/run-14c3dd34bf3ac47e/desktop-terminal.json)
  [keyboard](../reports/native-window/run-6d06e75aeeefd31d/desktop-terminal-keyboard.json)
  [mouse](../reports/native-window/run-f3f26621bb8a1922/desktop-terminal-mouse.json)
  [fit](../reports/native-window/run-1b2688ff5916df79/desktop-terminal-fit.json)
  [link](../reports/native-window/run-16565a47469029c8/desktop-terminal-link.json)
  [continue](../reports/native-window/run-1acf4854182e73c7/desktop-terminal-continue.json)
  Round 2: new shells and agent CLIs launch with the app theme's terminal
  palette (existing `ShellLaunchRequest.palette`, no protocol change), so
  OSC 4/10/11/12 queries answer theme colors (fixture test reads
  `]11;rgb:1212/3434/5656`; fails with the old palette). Option-click on a
  live, untracked screen sends xterm `altClickMovesCursor` arrows (normal
  screen walks the line across rows, alternate screen rows then columns,
  SS3 under DECCKM, 500 ms click); the mouse probe now checks it
  ([mouse](../reports/native-window/run-09e6882ba60c617d/desktop-terminal-mouse.json),
  `option-click.png`). Shift-Command-click opens a web link in the system
  browser; plain Command-click on a non-loopback link follows the device
  `linkOpenTarget` (Settings → Browser → Open links; default asks "In Cate /
  In System Browser / Cancel" and remembers; loopback always opens in Cate).
  `--desktop-terminal-ime` runs again (its fixture was stale: missing
  TerminalPane fields and theme install) and passes
  ([log](../reports/terminal-ime-probe-2026-12-01.log)). Re-run:
  [terminal](../reports/native-window/run-1063b244235d5aa1/desktop-terminal.json)
  [link](../reports/native-window/run-e75bf2123104ad6b/desktop-terminal-link.json).
  Tests: desktop `terminal` 98, `terminal_preferences` 1.
  Round 3: compatibility 214 adds `terminal.control` `setPalette` (outcome
  `paletteSet`; refused for external callers). Desktop views send the theme
  palette to each writable screen they show when it changes, so running
  shells answer OSC color queries with the new theme (desktop real-shell test
  `theme_change_updates_color_query_answers_in_a_running_shell` reads
  `]11;rgb:6565/4343/2121`; fails with the engine change removed; engine
  `a_new_palette_answers_later_queries_but_keeps_program_overrides`).
  Alternate-screen Option-click now counts soft-wrapped rows like xterm.js
  (`option_click_on_the_alternate_screen_counts_wrapped_rows_like_xterm`).
  The link probe gained an "Open links" step: a Command-click on
  `http://[100::1]/external` (RFC 6666 discard-only; never the system
  browser) asks; Cancel opens nothing and is not remembered; In Cate opens a
  Browser and is remembered (the next click opens without asking).
  Tests: desktop `terminal` 100 (with `CATE_TEST_ENGINE`), engine
  `terminal_screen` 20.
  Native (acceptance bundle of the 2026-12-02 16:27 tree, compatibility
  215): all six pass:
  [keyboard](../reports/native-window/run-94a0339748142a41/desktop-terminal-keyboard.json)
  [fit](../reports/native-window/run-61bb51b407ae16c8/desktop-terminal-fit.json)
  [continue](../reports/native-window/run-31ca0230d85c003f/desktop-terminal-continue.json)
  [link](../reports/native-window/run-bb6987f082a8be4a/desktop-terminal-link.json)
  (with the Open links step)
  [mouse](../reports/native-window/run-05da12639ceb7e15/desktop-terminal-mouse.json)
  [terminal](../reports/native-window/run-6c5e2d5782eb7a7b/desktop-terminal.json).
  The keyboard fixture read its Kitty pair with `min 0 time 50`, so a key
  posted more than 5 s after `CATEPTYREADY` read nothing; it now blocks for
  the first byte and gives the rest of the pair 5 s. The link probe reveals
  the terminal from the sidebar before its last click: the second Browser's
  framed spot had left the terminal out of view (run-f7e945aa7dd5405b).
  Round 4: closing a terminal matches legacy (`confirmClose.ts`: only a
  running program asks). The runtime close guard now lets a session that is
  still starting close without discard (retirement fences its late adoption;
  the native process is reaped), as it already did for an idle session or a
  shell at its prompt; a running program still needs discard, which the
  desktop's existing "… is still running. Close this terminal?" answer sends.
  No protocol change. Tests: engine
  `a_starting_session_closes_without_discard_and_its_late_process_is_reaped`
  (fails with the old guard), real-shell
  `shell_links_resolve_in_its_directory_and_only_a_running_program_guards_close`
  (now also: `/bin/sleep` refuses a plain close and closes with discard);
  desktop (with `CATE_TEST_ENGINE`)
  `desktop_closes_a_just_created_terminal_without_discard` (Close right after
  auto start; the old engine refused it in 1 of 9 runs, the fixed one in 0 of
  8) and `desktop_closes_a_busy_terminal_only_with_discard`; desktop
  `terminal` 106. The keyboard fixture read 18 more bytes after the first of
  an 18-byte pair, so every pass waited out the 5 s `time 50` before printing
  `CATEPTYKEYPAIR` (probe trace: key at 16:51:26.67, Shift-Return posted
  5.5 s later, run-aa77d165083fc8aa); it now reads 17. One keyboard pass on
  the round 4 bundle before that fix (run-aa77d165083fc8aa); the earlier
  timeouts were not reproduced, so their cause stays unconfirmed.
  Not run: `--desktop-shell` past Command-W. From about 16:56 every probe
  (all lanes) fails at its first control; a screenshot taken during a probe
  (`reports/terminal-lane-2026-12-02-runtime-unavailable.png`) shows the
  test app frontmost on "Workspace Runtime Unavailable … document transport:
  no current engine build selected" (`engine_pins.rs` `selected_installation`),
  so it is a desktop/runtime selection regression in the shared tree, not
  console activation. A bundle built about 16:45 still passed.
  Open: `linkOpenTarget` stays in terminal-settings.json (its row moved to
  Settings › Browser, like legacy). A Files row dragged onto a terminal pastes
  its path (Files round 4: native `--desktop-files` covers it).

- Files/Repository: `--desktop-repository` passes again. Repository images accept
  the uncompressed PNG `eXIf` chunk macOS writes; the trust prompt names its folder
  for Accessibility; the probe seeds a selected engine for the external checkout.
  A Files panel picked in a split pane's chooser now mounts the tree (the mount
  waits for the runtime to confirm the panel edit); evidence `reports/acceptance/09-split-files*.png`.
- Files/Repository: `--desktop-files` passes again (`run-c0f561bfbca8bc09`); the
  Page N / Next Page control moved to the Files bottom bar (the in-tree row was
  unreachable). Repository diffs expose "Focus <file>"; a Files panel picked in a
  surface chooser mounts the Files tree; the sidebar Files row stays and takes
  Files back; the Files search field no longer clips in narrow panels.
- Canvas & Dock (round 4): vendored GPUI fix
  `third_party/gpui-sources/patches/gpui-file-drop-pointer-modality.patch`:
  external file-drag enter, move and drop events now restore mouse input
  modality in `Window::dispatch_event`, so a drop right after a key press
  reaches its target (new GPUI unit test; replay from the pinned archive
  matches all 163 retained `gpui-pre` files, `cargo xtask setup` passes:
  `reports/rewrite-canvas-file-drop-modality-replay.log`). The canvas-drop
  probe's pointer-move workaround is removed; with it gone
  `--desktop-canvas-drop` passed
  ([run-d76e03ea80b8d680](../reports/native-window/run-d76e03ea80b8d680/desktop-canvas-drop.json))
  and `--desktop-file-drop` passed
  ([run-99a4b0f68caaee80](../reports/native-window/run-99a4b0f68caaee80/desktop-file-drop.json)).
  File panels opened from a drop, Open on Canvas, the palette or a terminal
  link are titled with their file name (legacy `pathDisplayName`); the
  canvas-drop probe now also checks the "canvas-drop.txt" tab. New narrow API
  for the Files lane: `WorkspaceCanvas::open_files_side_by_side(files,
  worktree, window, cx)` in `canvas/dropped_files.rs` opens the files side by
  side from the centre of the view without the placement picker (marked
  `#[expect(dead_code)]` until Files wires "Open N Files on Canvas").
  Worktrees: with two or more ready worktrees the canvas toolbar shows a
  worktree button ("New Terminal in Worktree"; primary first, colour dots)
  whose pick opens a terminal bound to that checkout (also through the
  placement picker); the tab bar menu's New Tab › Terminal gains the same
  worktree submenu (and the New Tab rows now show their labels). Files,
  Terminal and Review panels without a worktree take the primary
  checkout's tint, and a remote workspace's folder marks its primary
  worktree. New `cargo xtask test-native --desktop-canvas-worktrees`
  (worktree-integration fixture). Tests: desktop `canvas` 117 (with
  `CATE_TEST_ENGINE`), GPUI `gpui-pre` lib 421.
  Not verified natively: after the shared change at about 16:56 every
  canvas-fixture probe (this lane's `--desktop-canvas-drop` title check
  and `--desktop-canvas-worktrees`, and other lanes' shell/power probes)
  shows "Workspace Runtime Unavailable: no current engine build selected"
  at startup (`reports/native-window/run-8c488dc5d6109760/native-canvas-drop-start.png`).
  Before that, the first `--desktop-canvas-worktrees` run
  (`run-acb25d9f3cc6a975`) adopted both worktrees but did not find the
  toolbar button. That run took no screenshot (the probe takes one now), so
  the cause is unknown. Open: the rest of the legacy `WorktreeToolbarMenu`
  (canvas lens, git/PR status, rename, recolour and the row menu), a
  worktree choice for new Files/Review panels (a bound Files panel does not
  browse its checkout yet), the primary of a direct workspace (its folder
  is unknown to the client).
- Canvas & Dock (round 3): files dropped from the OS onto the canvas open
  in Files panels at the drop point (legacy `useDockFileDrop`): the
  workspace's own files as they are, other files after their `.cate/tmp`
  copy (`FilesAction::ImportDropped` gained an `opened` reply carrying the
  confirmed workspace paths). Each new node's top-left is the drop point,
  nudged free of other nodes and of the files before it; the camera centres
  it at the current zoom (legacy `focusAndCenter`). A drop on the window dock
  outside the canvas opens tabs. Settings › Canvas gains "Recommend where new
  panels go" (legacy `placementPicker`, default on, device
  `canvas-settings.json`); off places new panels at the next free spot.
  Camera motion: the zoom keys and buttons ease like legacy `animateZoomTo`
  (15% per 60 Hz frame), arrow-key panning and node navigation glide (18%
  per frame, stacking from the glide target), and a right-drag pan coasts on
  release (legacy inertia: last 3 moves within 100 ms, speed > 2, 0.95 decay
  per frame, at most 500 ms). Any other camera change or press ends a
  motion. Nodes fade in over 150 ms; a closed node leaves a frame that fades
  over 150 ms and shrinks to 90% with legacy's overshoot curve over 200 ms (a
  node whose panels moved leaves at once). Legacy's 85% scale-in is not
  ported: scaling live content would resize terminal grids and browser
  surfaces. With two or more ready worktrees, tab titles take their
  worktree's color (60% mix, legacy `PanelTitle`) and minimap nodes are
  outlined in it; the canvas menu's "New Terminal" opens a worktree list
  (primary first) and creates the terminal in the picked checkout. Close
  Panel after a sidebar or palette reveal targets the revealed panel (a
  focused terminal no longer wins; the reveal drops terminal focus).
  `--desktop-shell` still fails at "Command-W left 5 rows, expected 4"
  (run-93be95ecb3423135): the app log showed Close Panel targeting the
  revealed new terminal, but the runtime's close guard
  (`terminal_sessions.rs`, no discard) refuses a terminal still `Starting`
  or busy, and the probe presses Command-W right after creating it. Tests: desktop `canvas::camera` 6,
  `canvas::node_motion` 3, `canvas::dropped_files` 3,
  `canvas::worktree_tint` 3, `canvas::menu_commands` 2, worker
  `canvas_drop_test` 1, `file_drop` 4 (with `CATE_TEST_ENGINE`), app
  `canvas_preferences` 2, design `worktree_colors` 1; canvas suite 116.
  New `cargo xtask test-native --desktop-canvas-drop`: a real AppKit drag
  onto empty canvas; checks the `.cate/tmp` bytes, a "Canvas Files" view and
  the dropped text on screen. Passes:
  [canvas drop](../reports/native-window/run-e814869773f31ae0/desktop-canvas-drop.json)
  (`native-canvas-drop.png`; the new node is titled "Untitled", the
  default Editor title, where legacy shows the file name).
  Found: GPUI (vendored `window.rs`, input modality) keeps keyboard modality
  through an external file drag, because `FileDrop` events are not counted
  as mouse input; every hover test then fails and no `on_drop` target
  receives the drop. A drop right after typing (for example Command-1) is
  ignored until the pointer really moves over the window. Fixed in round 4
  (`gpui-file-drop-pointer-modality.patch`); the probe workaround is gone.
  Open: no worktree submenu on the toolbar buttons or "+" menus, the
  primary worktree of a remote workspace is not marked, panels without a
  worktree id get no tint (legacy falls back to the primary checkout), no
  Settings › Appearance worktree wash (legacy `worktreeTint`, default off),
  no node scale-in. Relation context toggle: not ported; legacy keeps the
  mode (auto/next/always/off) in a terminal panel field and the runtime
  compiles, previews and sends connected-panel context. The Rust model
  rejects unknown terminal fields and the runtime has no context transport,
  so it needs a model field (compatibility bump) and an agent-context RPC.
- Canvas & Dock (round 2): the legacy placement picker. A new panel on a
  canvas with nodes (toolbar, menu bar, Command-T, terminal links, file
  opens) waits while numbered ghosts show the recommended spots
  (`cate_model::canvas::plan_placement`, a port of legacy `placement.ts`):
  a click, its number key or Enter (best) creates it there, F arms "click
  anywhere" (`nudge_to_free`), Escape cancels and restores the camera; an
  empty canvas places it centred in view. Ghosts are buttons named "Create
  new <type> at position N". Always on (legacy default); the Settings
  toggle is not ported. Node Lock (client-only, like legacy `isPinned`: no
  drag or resize here; no document or protocol change) with a Lock/Unlock
  button in each node's controls; client-only stacking order (a selected
  node comes to the front); a split node's grab strip right-click menu
  (Move into Dock, Lock/Unlock, Connect to…, Move to Front/Back, Close); a
  relation grip in node controls (click: choose the destination; drag onto
  another node: opens the relation draft). New `--desktop-dock` probe
  (empty-fixture seed `CATE_TEST_DESKTOP_EMPTY_FIXTURE`): EmptyDockChooser,
  Split Right with the picker's "C" key, the placement picker (empty canvas,
  Escape, "1"), Lock/Unlock and "+" with a picked Terminal.
  `--desktop-dock` passes
  ([run](../reports/native-window/run-f853c11afb580e7e/desktop-dock.json)).
  Lock failed by pointer and Accessibility press alike: a node's top-right
  resize corner (13 pt square) covered the centre of the Lock button, the
  rightmost tab-bar control. The top corners are now border-high strips, like
  legacy's tab bar, which no resize band overlaps. The probe's last step looks for the
  new Terminal tab beside the Files tab (the canvas nodes hold Terminal tabs
  too).
  The shell, terminal-link and browser-panel probes now press "Create new …
  at position 1" after creating a panel on a canvas with nodes; the Review
  probe uses free placement (F, then a click) because the best spot mirrors
  the small fixture nodes and hid its diffs (`run-7a2eafaf71e996af`). A
  picked or planned spot is framed like before. Re-run on the acceptance
  bundle: Review and terminal-link pass (link after revealing the
  terminal, see Terminal), Browser
  ([panel](../reports/native-window/run-92bb9dac0274aabe/desktop-browser-panel-dev.json))
  passes; shell fails at Cmd-W after a sidebar select (below). Tests: model `canvas::placement` 6,
  desktop `node_menu` 3, `placement_picker` 1, canvas suite 93.
  Still open vs legacy: the relation context toggle (no context mode in the
  model or runtime), the grip's drop on empty canvas, file drops opening
  editors at the drop point (drops still only import into `.cate/tmp`),
  the placement-picker setting, pan inertia, camera animation.
- Canvas & Dock: legacy canvas keys and pointer gestures. Registry (cate-model
  `interaction`): Shift-Command-M minimap, Control-Space toggle tool, Option-
  Command-1/2 Select/Hand, Option-Command-B toolbar. Raw keys while the canvas
  itself has the keyboard (legacy `handleCanvasKey`): Space toggles the tool,
  Escape clears the selection and returns to Select, Command-A selects all,
  Delete/Backspace closes the selected nodes' panels after one question, Enter
  activates the one selected terminal/surface. Right or middle drag pans; a
  right click released in place opens the canvas menu, which now starts with
  New Files Panel / Terminal / Browser / Review placed at the click (no worktree
  submenu yet). Middle click closes a tab; a double press on a split node's grab
  strip moves it into the dock. `--desktop-relations` now also toggles the
  minimap by shortcut and creates a terminal from the right-click menu:
  [relations](../reports/native-window/run-1d5f3f58ffcbf14a/desktop-relations.json)
  [markdown preview](../reports/native-window/run-d3708e15036f6006/desktop-markdown-preview.json).
  Tests: model `interaction`, desktop `canvas::shortcuts`.
  Open vs legacy: the new-panel placement picker, node Lock and grab-strip menu
  (Move to Front/Back, Connect to…), relation link grip and context toggle,
  file drops onto the canvas, pan inertia, zoom/camera animation, worktree
  node tints, sidebar peek, Keep Awake/Worktrees/screenshot toolbar items,
  grid style and wallpaper settings, and a native probe for Split Right/"+" and
  EmptyDockChooser.
- Canvas & Dock: `--desktop-relations` passes in the real app (evidence
  `reports/native-window/run-0b5ebd78b8aecbe7`). The probe posted key code 6,
  which types Y on a QWERTZ layout. It now resolves the Z key from the current
  layout. The app's Command-Z relation undo/redo was already correct.
- Terminal: a terminal opened from the empty-window/split chooser or a
  new-panel button takes the keyboard once the layout shows it, like legacy.
  Retry pressed while another terminal action holds the runtime, on a launch
  the runtime rejected, waits for the action slot instead of reporting busy.
- Files: an expandable legacy tree. The runtime lists one folder live; other
  expanded folders show their last page and a row's context menu (Rename…,
  Move…, Copy, Review Changes, Preview PDF) lists its folder first. Search
  reveals a folder by expanding its ancestors. New File/Folder and Refresh are
  icon buttons below the tree; a non-live folder misses external changes.
- Editor: no Undo/Redo/Save buttons; Cmd-Z, Shift-Cmd-Z and Cmd-S, and a dirty
  dot beside the title whose accessible value names the shortcuts in effect.
- Review: legacy toolbar (sources, summary, Refresh icon) and a tree of PR,
  commit/conversation and file rows; expanded files stack their diffs (one diff
  request in flight). Review layout edits go through `LayoutEdits`.
- Repository: one column; an expanded file's diff opens inline under its row,
  clicking a diff focuses it; Open is an icon action.
- Canvas & dock: a runtime-rejected split, move, resize, arrangement, tab close
  or dock edit is withdrawn (`layout_session::LayoutEdits`), rolling the view
  back and unblocking later edits, with a short notice. A trackpad pinch zooms
  at the pinch point. Node frames use legacy shadows, the active-node glow, the
  multi-selection accent ring and the inactive dim overlay; the toolbar card
  drops its resting shadow.
- Terminal: a fresh `cargo xtask dev --native` terminal starts (the dev engine
  now gets the system shell with a private empty home in the run). A failed
  start shows "Failed to start terminal" + Retry instead of looping "Starting
  terminal…" with a "Capacity" header (the failed launch no longer holds the
  action slot); terminal connection issues read as sentences. Probe clicks
  now warp the pointer and post through the HID tap (process-directed clicks
  never reached GPUI): `--desktop-terminal`, `-mouse`, `-fit`, `-link` pass
  ([mouse](../reports/native-window/run-0fffec88c204c128/desktop-terminal-mouse.json)).
- App shell: a macOS menu bar in legacy order (`app_menu`: Cate, File, Edit,
  View, Go, Window, Help) with Quit/Hide (Cmd-Q, Cmd-H), Minimize (Cmd-M), Zoom,
  Open Workspace… (Cmd-O, back to the picker), Open Folder… (Shift-Cmd-O),
  Next/Previous Workspace (Alt-Cmd-Right/Left), Repository (Shift-Cmd-G), Usage
  (Alt-Cmd-U), Skills (Alt-Cmd-S). Palette command rows show their shortcut.
  Escape closes What's New and Settings (clearing a settings search first);
  in-app toasts leave after legacy's 8 s. A Cate Dev run drove the menu bar
  and keys through Accessibility: all steps pass
  ([check](../reports/shell-design/39-shell-check.txt),
  [menu bar](../reports/shell-design/38-menu-bar.txt)); `--desktop-shell`
  below now gates it. Tests: desktop `app_menu` 2, `palette` command actions 1.
- App shell: the SSH prompt is legacy's 400 pt dialog below a clear title bar
  (no longer under the traffic lights); modals sit at 12vh on a black/60
  backdrop at legacy size (What's New 640x680, styled like legacy); the palette
  lists Recent Files and searches file names (worker `PaletteFiles`); settings
  navigation uses legacy group rows; a trusted workspace shows no header status.
  `--desktop-remote-picker` passed
  ([evidence](../reports/native-window/run-8babdbebbf74f9b8/desktop-remote-picker.json));
  fresh input-free captures of the workspace, five settings pages, the palette
  and What's New are `reports/shell-design/30-*.png` to `37-*.png`.
  With the fixture engine now copied into the run's private root, both
  `--desktop-remote-picker`
  ([evidence](../reports/native-window/run-ec54b9201978acfe/desktop-remote-picker.json))
  and `--desktop-runtime-lifecycle`
  ([evidence](../reports/native-window/run-b43f04478ed773c7/desktop-runtime-lifecycle.json))
  pass again.
- App shell: the menu bar gains legacy File > New Files Panel (Cmd-N), New
  Terminal (Cmd-T), New Browser (Shift-Cmd-B), Save (Cmd-S, editor), Close Panel
  (Cmd-W: the focused terminal or surface, else the one selected node's tab);
  Edit > Undo/Redo (a focused text field or editor undoes its text, otherwise
  the canvas layout history) and Find in Files (Shift-Cmd-F: Files with its
  search focused); View > Zoom In/Out, Reset Zoom, Zoom to Fit, Toggle Minimap;
  Go > Next/Previous Panel. Canvas keys stay the canvas's own (the menu only
  labels them, legacy `registerShortcut: false`); AppKit's own View > Enter
  Full Screen (Ctrl-Cmd-F) stays. The palette lists the three New commands and
  Find in Files; "Browse Files" now opens Files from the canvas. A closed
  view's focused field no longer leaves the window without a keyboard target
  (the menu bar and shell keys went dead): focus returns to the nearest
  ancestor or the canvas. Sidebar rows get legacy right-click menus: a
  workspace's Select Workspace, Invite to Workspace…, Workspace Settings…
  (Availability), Skills…, Copy Working Directory, Close All Panels, Close
  Workspace; a panel's Rename (in place), Move into New Window, Close.
  Settings › General has "Warn before quit" (device `general-settings.json`);
  when on, Cmd-Q and Quit Cate ask "Quit Cate?" (Quit/Cancel).
  `cargo xtask test-native --desktop-shell` is the gate (menu order and keys,
  sidebar toggle, Settings/palette/What's New with Escape, General and the quit
  question, menu zoom, Find in Files, New Terminal by menu and Cmd-T, Cmd-W and
  File > Close Panel, Cmd-N, panel-row Rename/Close, workspace-row Copy Working
  Directory). Not yet passing end to end: runs pass every step through Find
  in Files, File > New Terminal, Cmd-T and Cmd-W
  ([log](../reports/native-window/run-e7a6e4904f076c2d/desktop-shell.err)),
  but a later run's Cmd-W found no focused panel (new terminals now wait in the
  canvas placement picker). The probe now selects the new terminal first; the
  re-run could not start (console locked, display asleep). On the acceptance
  bundle (2026-12-02 16:27 tree) it still fails: Cmd-W after a sidebar
  "Reveal Terminal" select leaves the terminal open
  ([log](../reports/native-window/run-d4c7f006d9d0bd74/desktop-shell.err)).
  The Canvas lane owns it. File > Close Panel, Cmd-N, the panel-row and
  workspace-row menus are natively unverified. Tests: desktop `app_menu` 2, `palette` 6,
  `menu_commands` 1, `sidebar_menu` 2, `shell` 3, app `general_preferences` 1.
  Open: Rename Workspace (no workspace names in the rewrite), New Canvas
  (a canvas cannot live on a canvas; the window-dock placement is undecided).
  Round 3 below closes or explains the rest.
- App shell (round 3): Settings gains legacy's device pages Editor (font size
  8-32, default 12, and family; device `editor-settings.json` with legacy keys
  `editorFontSize`/`editorFontFamily`; file editors draw with it at once),
  Browser ("Open links" moved here from Terminal, as legacy; still stored as
  `linkOpenTarget` in terminal-settings.json), Shortcuts (read-only: each menu
  command's key from the live keymap, folded behind legacy "Show all N
  shortcuts") and Updates (version, What's New, this copy's update status and
  Restart to Update when staged). Settings navigation follows legacy: only the
  shown page's group lists its pages (a search lists every match); group rows
  are "<Group> settings" for the workspace and "Device <Group> settings" for
  this device (both have Tools), and the power, input and skill-sources probes
  press the group row first. Sidebar terminal rows show the terminal's tab
  title (its caption, else the program in its foreground), so a rename shows
  there; the row Rename starts from it. Toasts stack up to legacy's four (a
  fifth drops the oldest; a newer one about the same terminal replaces its
  older one); an agent toast's text is a "Show <title>" button that reveals its
  terminal and dismisses it. Window > Main Window brings the main window to the
  front from a detached panel window. Tests: desktop `shell` 4,
  `settings_pages` 1, `editor_settings` 1, `notifications` 7, `sidebar` 4, app
  `editor_preferences` 1. `--desktop-shell` gained a step for the navigation and
  the four pages and checks Window > Main Window; not yet run (the acceptance
  lane owns its re-run). Input-free captures of the new pages with only the
  shown group open: `reports/shell-design/40-settings-editor.png` to
  `44-settings-terminal.png` (Terminal no longer shows Open links).
  Round 4 closes the Dock's Quit (below). New Window and the Sidebar page
  landed in round 7 (below). Help > Show Tutorial and the palette command replay the
  first-run tour (`native_ui/onboarding.rs`, legacy `onboardingCompleted`).
  Not ported: Browser proxy and the workspace Browser page
  (homepage, search engine, new tab; history clearing is in the Browser
  Library), Editor's tree-only Files panel options, shortcut recording, beta
  updates (the channel is fixed by the installation's app-update.json) and
  GPU rasterization (Electron only).
- App shell (round 4): every quit path asks "Quit Cate?" while Warn before
  quit is on: Quit Cate, Cmd-Q, Dock Quit and the system quit Apple Event.
  The reviewed GPUI patch `gpui-macos-should-quit.patch` (see
  `third_party/README.md`, replay in
  `reports/rewrite-shell-quit-vendor-replay.log`) adds `App::on_should_quit`.
  It is answered from the macOS delegate's `applicationShouldTerminate:`.
  Desktop installs one hook with the main window. It asks once, holds
  repeated requests while the question is open, and quits after Quit. Cate's
  own shutdowns skip the question (development control). Without the main
  window, the app quits at once. Updates' "Automatic updates" row is now an
  accessible group. Tests: desktop `app_menu` 3, gpui-pre-macos delegate
  encoding 1 (all 15 crate tests pass in a fixture workspace).
  `--desktop-shell` (run-2edd4c618467360e) passes through the Settings
  navigation, the Cmd-Q question, the new quit Apple Event step
  (`NSRunningApplication.terminate`, the event Dock Quit sends; Cancel keeps
  Cate), palette, What's New, menu zoom (the probe now waits for the eased
  zoom to settle) and Find in Files. It counts every sidebar panel row because
  terminal rows now show tab titles. File > New Terminal, Cmd-T and Cmd-W pass.
  File > Close Panel after a sidebar reveal leaves the terminal: Close Panel
  prefers `terminal_focus` over the selection, and a sidebar reveal selects the
  node without moving terminal focus (Canvas). The later steps (Cmd-N, panel
  and workspace row menus) are still natively unverified.
  `--desktop-skill-sources` passes (run-6ab550386d55ecb2). `--desktop-power`
  fails before its first step in 3 runs: the window stays on "Connecting to
  the workspace runtime…" past the 6 s control wait
  (`reports/native-window/run-c53e7827408ba61d`, diagnostic capture). It passed
  on Dec 1 (run-546da9c7bd7ddebf), so this looks like a runtime connection
  regression in power mode, not the Settings change.
  Open: when Warn before quit is on, a logout or shutdown is cancelled while
  the question is open, the same as legacy `before-quit`.
- App shell (round 5): a workspace connection that stops retrying no longer
  leaves the window on "Connecting to the workspace runtime…". Before, an
  adopted recovery-only connection was blocked with no pending dial, and a
  newer runtime's `NewerRuntime` check produced no notice, so the open waited
  forever. `cate_desktop::ConnectionProblem` maps terminal reconnect states
  (blocked, exhausted) and connection-class open errors (incompatible,
  unreachable, timeout). The selected-workspace owners report one only when no
  automatic repair, busy decision or pending repair check is handling it. The
  open then ends on `Screen::OpeningFailed` in legacy wording: "Update Cate" for a newer
  runtime, "Workspace Runtime Update Needed" for an older one, with both
  versions ("Workspace runtime: Cate X, compatibility N" / "This app: …").
  Unavailable, not responding, refused and other failures each get a short
  cause and technical details. Retry reopens the same workspace through the
  normal startup, so a local runtime that exited is relaunched. Back returns
  to Welcome. A failed attempt during open ends the open with that problem,
  not a generic "connection failed". In an open workspace, a stopped
  connection shows a danger notice with Retry (`LocalReconnectSession::retry`).
  Other open errors keep their Welcome notice. No protocol or updater changes.
  Tests: desktop `reconnect::problem_tests` 3, `native_ui::connection_problem`
  3; the 37 `native_ui::worker` tests pass with fixture engines, except
  `busy_runtime_update_worker…`, which needs the older-engine fixture (not
  injected), and `workspace_worker_cancels_stop_and_restarts…`. That one flakes
  about 1 run in 6 with or without this change; the second stop sees "The
  runtime changed. Check its stop status again."
  `cargo xtask test-native --desktop-runtime-mismatch <app>` is new. It builds
  a fixture engine from the same sources at product 0.0.0, declaring
  compatibility+1 (`newer_wire_fixture_engine`, a test-only fixture workspace).
  The fixture serves the canvas from that engine. The probe checks the message,
  both version lines, Retry and Back, then writes a marker. The fixture stops
  the runtime and serves the workspace from the current engine. Retry opens
  the canvas. Passed in run-c90feaf754f731b1
  ([mismatch](../reports/native-window/run-c90feaf754f731b1/runtime-mismatch.png),
  [after Retry](../reports/native-window/run-c90feaf754f731b1/runtime-retried.png)).
  Open: in-workspace Retry only redials. A local runtime that exited without a
  stop record still needs the workspace reopened (Back, then open), because
  reconnect never launches engines. That path and the older-runtime wording
  are unit-tested only.
- App shell (round 7): File > New Window (Shift-Cmd-N, first in File, legacy
  `newMainWindow`) opens another main window on Welcome. The device worker
  opens the device once and drives one window per driver
  (`native_ui/worker/windows.rs`), each with its own navigation, screen and
  runtime connection; closing a window ends only its driver. Settings ›
  Layout › Sidebar matches legacy `SidebarPage`: "Show skills in workspace
  overview" and "Sidebar background opacity" (30-100% in 5% steps, the percent
  as its description), saved as legacy `showSkillsInWorkspaceOverview` and
  `sidebarTintOpacity` in device `sidebar-settings.json` (0600, corrupt files
  kept). Below 100% the window blurs behind a translucent sidebar (no
  native check of the blur). The
  first-run tour (round 6, `native_ui/onboarding.rs`) now has native evidence.
  `cargo xtask test-native --desktop-app-shell` passed every step: Help >
  Show Tutorial (five legacy cards, Get started and a Previous/Skip tour replay
  both persist `onboardingCompleted`), the Sidebar page (toggle, one slider
  step, both saved), File > New Window and Shift-Cmd-N each opening a Welcome
  window that closes without touching the first
  ([steps](../reports/native-window/run-ed652217c773efa1/desktop-app-shell.json),
  [Sidebar page](../reports/native-window/run-ed652217c773efa1/sidebar-settings.png),
  [tour](../reports/native-window/run-ed652217c773efa1/tutorial.png)).
  Tests: desktop `worker::windows` 1, `sidebar_settings` 1, app
  `sidebar_preferences` 1, `onboarding` 4, `app_menu` 4. Not parity yet (see
  Pending): a second window cannot open the workspace another window shows; it
  stays on Welcome with "This workspace is open in another Cate window.".
  The sidebar lists no skills, so "Show skills" is saved but changes nothing
  shown.
- App shell (round 8, lane A): the signed `--desktop-app-shell` probe passed
  with two windows on one workspace: File > New Window, the same workspace in
  both, closing the new window keeps the first one's workspace, and
  Shift-Cmd-N ([steps](../reports/native-window/run-fd5d4c86f6126c17/desktop-app-shell.json);
  rerun after window geometry, [steps](../reports/native-window/run-c890a29160a9d15d/desktop-app-shell.json)).
  Windows showing one workspace share its Browser page host instead of
  replacing it (7addae54): page slots belong to the window connector that
  opened them, so another window cannot select, adopt, reclaim or retire them,
  a PDF waits while another window shows a page, and closing a window that did
  not launch the host retires only its own slots. The engine page driver lease
  already refuses a second client (`Conflict`) and ignores its release
  (`document_session::a_second_window_cannot_take_or_release_the_page_another_window_drives`).
  The menu bar gains legacy Panel > Browser (Reload, Back, Forward) for the
  focused Browser (55177ec2). Partial custom themes inherit the Dark Warm or
  Light Subtle app palette and drop malformed app colors (a972def8). The
  first main window reopens at its last saved frame when that frame still
  shows on a display (9b224a9f, `mainWindowBounds` in `ui-state.json`).
  `cargo xtask test --package <name> --test <target>` runs one target with the
  full run's fixture engines (f3b11742); local_workspace passes 19 of 20 that
  way. Tests: browser `macos_page` 2 new, `document_session` 1 new,
  `app_menu` legacy Panel, theme `legacy_contract` 4 un-ignored,
  `window_geometry` 1, `ui_state` extended.
- App shell (round 9, lane A): each browser profile has one page connector,
  owned by the device's browser hosts and leased by every window (b994bd8e).
  Page network routing no longer belongs to the window that launched the
  host. Closing that window retires only its own page slots while other
  windows show the profile, a live window takes over the exclusive PDF or
  slotless page, and the host stops with the last window. File > New Window
  cascades from the frontmost main window (1def244d). Quitting while dropped
  files are still copying names that work before the generic warning, and the
  Panel menu is generated from panel command definitions (82115b3e). The
  palette projects all skill schema app keys; Canvas nodes use node-bg-active
  and node-dim-overlay (a657428c). Tests: `page_connector` 1 new,
  `macos_page` 1 new and 2 updated, `window_geometry` 1, `quit_blockers` 2,
  `panel_commands` 1, `legacy_contract` 1 un-ignored. Not verified natively
  this round: the signed `--desktop-app-shell` probe was not rerun (console
  held by another probe), and no probe yet shows one window's page surviving
  another window's close. Open: agent-rgb on the palette's selected row,
  Browser Force Reload, an unresponsive-window prompt, and a Cancel-then-Quit
  probe.
- App shell (round 10, lane A): the command palette's selected row uses
  agent-rgb at 25% with a 40% inset ring, as legacy did (58b873c7; vendored
  `Command::selected_colors`, `gpui-command-selected-colors.patch`). Closing
  the shown workspace shows its nearest listed neighbour instead of Welcome;
  File > Close Window (Shift-Cmd-W) and Cate > About Cate were added
  (f8d1c8d9). The `--desktop-app-shell` probe now also checks, with
  `CATE_NATIVE_APP_SHELL_BROWSER=1` on a bundle with the routed host, that a
  Browser page in window B survives closing window A without a new document
  request and still repaints; that a terminal running `sleep` asks before it
  closes (Cancel keeps it); and Cancel, then Quit with Warn before quit,
  expecting a clean exit while the fixture runtime keeps running (b8576859).
  Tests: `sidebar_menu` 1, `app_menu` 1 new; document_session
  `browser_connector_relays_an_authenticated_page_dial_through_the_workspace`
  and `a_second_window_cannot_take_or_release_the_page_another_window_drives`
  pass with fixture engines. Not verified natively: the signed run
  (run-a438a5db3e5f4e98) failed before its first step because the first
  window never exposed Hide Sidebar, the same failure another lane's
  `--desktop-shell` run hit on this tree (run-402ee3670212a064). Browser
  Force Reload is not implemented: Servo 0.8 reload cannot bypass its cache.
  Remaining differences: [app-shell parity](../reports/rewrite-round/app-shell-parity.md).
- App shell (round 11, lane A): signed probes start again. The tree-wide
  startup failure (no Hide Sidebar in the first window) occurred only between
  92ecaa0f and its repair 2afa2987 and no longer reproduces:
  `--desktop-shell` passed every step
  ([steps](../reports/native-window/run-904a24ed7532da9c/desktop-shell.json)) and
  `--desktop-app-shell` passed through Shift-Command-N, then failed at its
  terminal close guard step ("Add Terminal did not show a new terminal",
  [log](../reports/native-window/run-b8f3cecd0304552d/desktop-app-shell.err)).
  The native harness keeps desktop stderr, runtime logs under the run's data
  roots and the AX window state of a missing control (5541bb4b). The launch
  window reopens the last listed workspace (4f2ca127), closing a detached
  window with panels asks first (fd53b640) and File › Rename Focused Panel
  (Command-R) renames the focused tab (b001efda). Tests: `workspace_history`
  1 new, `worker::windows` 1 extended, `detached` 1 new, `app_menu` 1 updated.
  Not verified natively: launch reopen, the detached close question and
  Command-R.
- Canvas & Dock: Split Right and "+" work again (surface IDs were built from
  "Open a surface" with spaces and silently failed). Command-Z during a still
  confirming edit (e.g. right after Remove Relation) now waits and applies. The
  wheel follows legacy: Cmd/Ctrl zooms, focused panel content scrolls, elsewhere a
  mouse wheel zooms at the pointer (Select tool) and a trackpad pans; unfocused
  panels no longer scroll. Node tabs use legacy 11px unpadded titles. Tests:
  layout_session, canvas::wheel, surface_picker. Native: relations and Markdown
  preview pass with these wheel rules (below); Split Right/"+" have no probe yet.
- Files/Repository/Review: Review panels and the agents' changed-lines totals
  share one edit-history watch per connection (the runtime admits one), so live
  edits reach a source-filtered Review panel again. The changes list gives file
  names the row (legacy badge and +/- counts). Actual Size shows one image pixel
  per point; the Files probe measures it scale-aware. Native runs pass:
  [Files](../reports/native-window/run-3695950e30b136e7/desktop-files.err),
  [Review](../reports/native-window/run-7ad96ae2b14dca9c/desktop-review.err),
  [Repository](../reports/native-window/run-dde48b293a751f24/desktop-repository.err),
  [History](../reports/native-window/run-03547e5a883fa21e/desktop-repository-history.err),
  [Editor conflict](../reports/native-window/run-347430735543c189/desktop-editor-conflict.err),
  [Editor clients](../reports/native-window/run-ab6ef719e2132b7d/desktop-editor-clients.err).
- Files/Editor/Review legacy parity: the Files tree has legacy keyboard
  navigation (arrows move a cursor, Right/Left expand/collapse or step in/out,
  Return opens or toggles) and row menus add Copy Relative Path and Copy Name.
  The editor gets Control-G Go to Line (`line` or `line:column`, Escape
  cancels). Review adds Collapse All. The Files and Review probes drive each
  (same runs as above).
- Files/Repository/Review round 2 (compatibility 213): Files Delete follows
  legacy (permanent removal, never the Trash; `Delete "name"? This cannot be
  undone.`) from the row menu or Command-Backspace on the cursor row, through
  the new `files.removeEntry` (confined, observed identity, refuses drafts and
  pending saves, retires clean buffers). Row menus add Copy Path; right-clicking
  the tree background opens legacy's root menu (New File…, New Folder…, Open in
  Integrated Terminal, Find in Folder…, Copy Path, Copy Relative Path). Copy
  Path is offered where the client knows the folder (local and SSH, not paired
  workspaces). Repository Changes gets Stage All / Unstage All: the desktop
  prepares and applies each row's index edit in turn (legacy's loop; no batch
  RPC) and stops at the first refusal. Review gets legacy's "More review
  options" menu: Side-by-side diff, Word differences, Wrap lines with legacy
  defaults (unified, word differences on, no wrap); not persisted yet. Tests:
  foundation `confined_removal…`, engine `admitted_remove…`, desktop worker
  `workspace_worker_creates_entries…`, `index_all_queues…`, review
  `diff_blocks…`/`word_differences…`/`review_display…`, files
  `copy_path_items…`. Native: Delete passed in `--desktop-files`
  (run-f8dded98a13940a3); Stage All/Unstage All passed in
  `--desktop-repository` (run-7401045a79d03257; one earlier run failed its
  Unstage All check once and another failed earlier at the unrelated
  whitespace Stage step). Copy Path, the tree menu's Copy Relative Path and
  Find in Folder passed in run-b9a4151ddcaea405; that run then failed because
  the tree menu had moved the live folder to the root (the probe now ends with
  the row menu). The re-runs failed before these steps (pagination OCR, a
  startup "Show Files" miss, then a locked console), so the reordered Files
  probe and its Open in Integrated Terminal step have not passed yet.
  Now both pass on the acceptance bundle (2026-12-02 16:27 tree):
  [Files](../reports/native-window/run-dd3fd89f30ef7042/desktop-files.err)
  (multi-selection Delete 3 Items, Open in Integrated Terminal, Open on
  Canvas, row drop on a terminal) and
  [Review](../reports/native-window/run-c42c4bea04aeb2a1/desktop-review.err)
  (free placement). Still missing: multi-selection, Open on Canvas and
  in-tree drag moves in Files; Review search and "Review with…"; persisted
  review options.
- Files/Repository/Review round 3 (no protocol change): Review display options
  (Side-by-side, Word differences, Wrap lines) are this device's settings, like
  legacy's client settings `reviewSplitDiff`/`reviewWordDiff`/`reviewWrapLines`:
  saved in the device's `review-settings.json` (legacy key names and defaults)
  and shared by every Review panel. The Files tree gets legacy multi-selection:
  Command-click toggles a row, Shift-click adds the visible range from the
  last picked row, a plain click selects one row and opens it. The row menu of
  a selected row acts on the selection ("Delete N Items", `Delete N items? This
  cannot be undone.`), and Command-Backspace deletes the selection; nested rows
  inside a selected folder are dropped. Rows drag (the selection, when the
  dragged row is in it): dropped on a folder row, a file row (its folder) or the
  tree background (the root) they move through the existing `files.moveEntry`;
  never into their own folder or below themselves. Deletes and moves of several
  entries run one at a time, each bound to its folder's refreshed live listing.
  A Files row dropped on a writable terminal pastes its shell-escaped absolute
  path (local and SSH workspaces; paired workspaces have no folder text). File
  rows offer "Open on Canvas" (a Files panel on the canvas, in the worktree of
  the Files panel the row came from). Review gets "Search files and terminals"
  (filters file rows by path, previous path or source terminal name; Close
  review search clears it) and a "Go to <terminal>" button on each group whose
  source terminal is a panel. Tests: desktop lib `review_preferences` 1; bin
  `files::` (`shift_click…`, `moves_and_deletes…`, `queued_entries…`,
  `dragged_rows…`), `review::review_search…`, `review_display…`. Native:
  `--desktop-files` passes with the new steps (Command-click three rows,
  Delete 3 Items, drag a row onto a folder, then Open in Integrated Terminal
  with the placement spot and Open on Canvas)
  ([run](../reports/native-window/run-e530d3bdd963855d/desktop-files.err)).
  `--desktop-review` passes with the new steps: the options menu opens from a
  real click, search keeps only `one.txt`, Close review search restores
  `new.txt`, and a re-added Review panel keeps Side-by-side
  ([run](../reports/native-window/run-aa4022c52ce7665a/desktop-review.err),
  `review-new-panel-split.png`, which also shows the "Go to" buttons). The
  probe looked for "Go to" with the closed source's name, so no button was
  pressed.
  Not done: legacy's multi-item "Copy N Items" and "Open N Files on Canvas"
  (Open on Canvas offers one file; several would contend for the placement
  picker); Option-drag copy; drag between workspaces; no native probe for the
  terminal drop or the Review "Go to" result; Shift-click has unit tests only.
  Legacy has no Shift-arrow selection (it passes Shift-arrows to the canvas)
  and copies only the clicked row's path, so neither is added. Symlink Delete is
  not offered: `ConfinedRemoval` rechecks entries through `rename_source`,
  which admits only files and folders, and the engine's observed-page
  `relocation_source` does the same; unlinking a symlink (lstat identity,
  `unlinkat` without following) fits the design but needs a compatibility bump
  so older runtimes are never asked, plus interactive symlink rows.
- Files/Repository/Review round 4 (**compatibility 215**): Files Delete
  unlinks a symlink itself, never its target. `ConfinedRemoval` admits a
  symlink by its own lstat identity (`unlinkat` without `AT_REMOVEDIR`),
  directory listings now carry a symlink row's own identity, and the engine's
  observed-page check admits a listed symlink for `files.removeEntry` only
  (Rename, Move and capture still refuse it). Symlink rows are buttons with a
  menu (Copy Path items and Delete); they are never opened or followed.
  Legacy "Copy N Items": when every selected row is a file in the clicked
  row's folder, the row menu offers "Copy N Items" (at most 16, the drop
  limit); the desktop captures them all from that live listing or copies
  nothing. Another workspace's Files bar then offers "Paste N Files", which
  imports them in order, stops at the first refusal and keeps the rest on the
  clipboard. Legacy also copies folders; Copy here stays files only, as
  before. "Open N Files on Canvas" is not added. In legacy each file restarts
  the placement picker and cancels the previous one, so with the picker on
  only the last file opens. The simplest consistent behaviour is to place
  several files like a multi-file canvas drop: no picker, next to each other
  from one anchor. That placement (`open_dropped_files`/`drop_spots`) is
  private to the Canvas lane's in-progress `canvas/dropped_files.rs`, so it
  waits for that module to settle and be exposed. Single-file Open on Canvas
  still uses the picker. Repository: legacy has no commit amend, and branch
  create/switch and confirmed discard already exist, so this round adds
  nothing there. The visible remaining Repository gap is legacy's comparison
  "Display" menu (Ignore whitespace, Full file context, Copy apply command).
  Tests: foundation `confined_removal…` (a symlink to an outside folder and a
  replaced dangling link), `directory_pages…` and `listed_capture…` (a link
  row's identity never reads its target); engine `admitted_remove…` (an
  observed symlink is unlinked, a replaced link is a Conflict); desktop
  `files_session::delete_unlinks_a_listed_symlink…` and worker
  `file_copy_test` (Copy 2 Items: an occupied destination keeps both files on
  the clipboard, then both paste). Native: `--desktop-review` passes and now
  presses "Go to Review Empty Terminal". The probe used the closed source's
  name; both live groups come from the open terminal, so it takes the first
  match and checks that the terminal's tab replaced the canvas
  ([run](../reports/native-window/run-718d518fa73af24a/desktop-review.err),
  `review-go-to-source.png`). `--desktop-files` passes with the new steps
  ([run](../reports/native-window/run-837e16bc4838a417/desktop-files.err)).
  Command-click then Shift-click picks the range in the runtime's listing
  order, with Command-click toggling off rows that sit between the picks.
  Copy 3 Items shows `3 files copied…`, Delete 3 Items removes exactly those
  rows, and Delete on a `link-out` symlink unlinks it and keeps its target.
  For the terminal drop, the canvas Files panel is resized, Browse Files is
  pressed and `fixture-note.txt` is dragged onto the Open in Integrated
  Terminal panel. The Files fixture runtime now launches `/bin/sh` with a
  script that records its first input, and the probe checks for the exact
  `'<workspace>/fixture-folder/fixture-note.txt'`. Earlier runs failed on the
  probe's order assumption (run-5e833909ef0a1195) and the panel's default
  size (run-0367a61ad27c57fa). The Files deadline is now 140 s in the probe
  and 210 s in xtask. Still open: Open N Files on Canvas (above). A canvas
  Files panel opened with Open on Canvas is titled "Untitled", and at its
  default size it leaves no room for tree rows under the search header.
- Files/Repository/Review round 5 (no protocol change). Repository: the
  `--desktop-repository` Unstage All failure (run-ef5fc9c04aff6df8, `M
  working-notes.txt` left staged) was a dropped press. After Stage All the
  session reloads the Changes inventory, and that enables Unstage All before
  the checkout watch reports again. The session still required that watch
  observation, so a press in this window did nothing. Stage All and Unstage All
  now share one predicate, `RepositorySnapshot::index_all_available`, which
  needs a fresh, raw (whitespace not ignored) inventory. The view enables the
  button on it and the session accepts on it. Every row is still prepared
  against the live index when the run applies it. Test
  `index_all_accepts_a_press_on_the_inventory_reloaded_before_the_watch`
  fails with the old guard. Native `--desktop-repository` passes twice
  ([run](../reports/native-window/run-72332df389359d4d/desktop-repository.err),
  [final bundle](../reports/native-window/run-23b8e08aa9af8ce5/desktop-repository.err),
  both including Stage All / Unstage All). Files: legacy "Open N Files on Canvas"
  covers a selection of up to 16 files from any folders. 16 is the drop limit
  shared with Copy N Items and OS drops, since each file becomes an editor
  node. It uses the Canvas lane's `open_files_side_by_side`: no placement
  picker, side by side from the view centre, and files already shown are
  revealed. Legacy has no cap. The Files panel size: Editor's default was
  already legacy's 600×500. The picker's first spot copied the small fixture
  neighbours or the compact size (280×180), which is below the Editor minimum
  (300×250). Picker spots smaller than the panel's minimum size are now
  dropped (`placement_picker::usable_spots`). When none is left, the picker
  offers the free default-size spot alone. Legacy does not filter them. On
  one final bundle these pass: `--desktop-files`
  ([run](../reports/native-window/run-f98cd9bec6e384bf/desktop-files.err),
  `files-open-two-on-canvas.png`) and `--desktop-review`
  ([run](../reports/native-window/run-a791265ed5edb0fa/desktop-review.err)).
  Not re-run on it: the Canvas lane's picker probes. The probe Command-clicks two new files,
  picks "Open 2 Files on Canvas" and checks for two panels titled with the
  file names. Probe changes: the terminal drop no longer resizes the panel. It
  zooms out twice, drops low on the terminal and drags `fixture-copy.txt`,
  because the opened `fixture-note.txt` now also names its panel tab. Engine
  `--test files` flakes: every failure seen was "text owner busy". With 12 CPU
  hogs, 7 failures in 3 runs (`admitted_remove…`, `admitted_move…`,
  `save_as_copies…`, `desktop_three_way_merge…`, `desktop_text_inverse…`,
  `admitted_peers…`, `admitted_desktop_catalog…`). This is a test timing
  assumption, not a runtime race. A disk watcher can hold the single text
  worker between calls. The owner refuses with that Conflict before admitting
  work, and the desktop editor session already retries it. The test `Peer::call`
  and the session helpers (`editor_result`) now retry it with a 10 s deadline.
  Afterwards: 10/10 runs with 12 hogs and 5/5 with 30 hogs passed. "directory
  listing cursor does not match" did not reproduce in those 18 runs, so it is
  still open. Repository "Display": Ignore Whitespace and Full File Context
  already exist as buttons. Copy apply command needs a complete patch for
  every file, including collapsed, binary and mode-only changes, plus the
  repository root, as legacy `vcs.applyCommand` builds it in the runtime.
  That is a new runtime RPC (a protocol change), so it is not added here.
- App shell: the sidebar's Canvas and Files rows are named "Show Canvas" and
  "Show Files" for Accessibility (surface pickers and Settings also offer
  "Canvas"/"Files"); the probes target those names. The sidebar takes legacy
  density (wordmark in the header bar, 36px workspace rows, 28px panel rows, no
  "Panels" heading). `cargo xtask dev` now forwards `CATE_DESKTOP_DEV_SHOW`,
  which reopens the view until it stays shown. With the renamed rows
  `--desktop`, `--desktop-workspace`, `--desktop-workspace-history`,
  `--desktop-power` and `--desktop-skill-sources` pass
  ([history](../reports/native-window/run-6e1cb96cc437fd9b/desktop-workspace-history.json),
  [power](../reports/native-window/run-546da9c7bd7ddebf/desktop-power.json)).
- Native PDF and Browser Library probes passed with the renamed sidebar rows.
  PDF uses “Show Files” to enter and “Browse Files” to leave the preview.
  Browser Library returns through “Show Canvas” and checks the exact
  Accessibility address for each opened bookmark or History result.
  [PDF](../reports/native-window/run-653bf03e42bb3d3e/desktop-pdf.err)
  [Browser Library](../reports/native-window/run-a58978223e511a49/desktop-browser-library.err)
- Terminal: terminal tabs drop their visible Rename button; the tab menu's
  in-place Rename saves a canvas terminal's session-bound caption (other panels
  keep the layout title), and an unconfirmed caption shows a "Terminal not
  renamed" notice. The terminal probes rename via the tab menu and press
  "Continue in a shell". Passed natively (`-fit`, `-continue` below).
- Canvas & Dock: the relation editor's guidance ("Choose a source panel."),
  direction and error lines are Accessibility status text, and a wheel over the
  focused Canvas Files panel scrolls its content instead of also panning the
  Canvas (legacy rule: inside focus scrolls, outside focus pans). Both probes
  pass (see the Canvas & Dock keys entry above).
- Canvas & Dock: a fresh workspace keeps legacy's empty main window (no implicit
  panels) and now shows legacy EmptyDockChooser: the logo over the "Open a surface"
  rows (with one-letter keys; disabled while the layout is read-only). The fallback
  Undo/Redo Layout and Add … Panel buttons are gone. Window edge strips (left and
  bottom, outer 20 pt) split the whole dock. Tests: cate-model `canvas::drop`.
- Agents: `cate agent start [--agent ID] [--title] [--worktree ID] [--canvas PANEL] -- PROMPT`
  and `cate agent types` (compatibility 212). The runtime places a terminal beside
  the caller (or on the named canvas), reserves its session against a viewer's
  shell start and launches the CLI with the prompt as argv in the caller's checkout.
  Test: trusted_processes `cli_agent_start_launches_beside_the_caller_with_the_prompt_as_argv`.
- Agents: Settings › Providers rows get Cancel, Download and "setup failed" (non-zero
  exit); setup terminals are titled "Install Codex"/"Sign in to Codex"; a setup
  stopped before it was seen running no longer sticks. Usage: "Custom model prices"
  table dialog (rows, reset, add, save in turn); session counts and an hourly
  Past 24h chart from 25 hourly cutoffs. Tests: agent_spawn/agent_settings/usage.

- Canvas & dock: new tabs ("+" in every tab bar) and splits (tab bar Split
  Right, tab menu Split Right/Down) open the legacy "Open a surface" picker,
  which becomes the picked type in place (one-letter keys work). The empty
  tab bar has New Tab ▸, Split Right and Close All; splits are dimmed without
  room. Closing several tabs asks once for all running terminals. Tests:
  model `can_split_stack`/`creatable`, desktop surface_picker/tab_menu/layout_session.
- App shell: `OpenSettingsPage(SettingsPage::…)` opens a settings page from
  any view; the sidebar remembers its width and What's New tracks the last
  version read (`ui-state.json`, unread notes tint the button); a legacy
  "Cate update ready" dialog; the Cmd+K palette also on the welcome screen;
  the panel tree groups worktrees and lists detached windows under "Other windows".
- `cargo xtask dev --native --fresh --trust` pre-trusts only the run's
  disposable project; `CATE_DESKTOP_DEV_SHOW` opens a settings page, the
  palette or What's New for input-free window captures (reports/shell-design).
- The ad-hoc-signed macOS app launched with `cargo xtask dev --native --fresh --trust`.
  The native probes verified a local page and 638 pixels of wheel scrolling,
  independent Canvas and detached Browser surfaces, Command-R with a second
  History visit, and PDF rendering, scrolling and return to Files.
  [Browser scroll](../reports/native-window/run-1b60bc00467ec4c2/desktop-browser-panel-dev.json)
  [Concurrent browsers](../reports/native-window/run-6bfa2754591f8151/desktop-browser-concurrent.err)
  [Reload](../reports/native-window/run-b3aad7a6aa506ea9/desktop-browser-panel-dev.json)
  [PDF](../reports/native-window/run-5da1e7726aa274c2/desktop-pdf.json)
- A fresh trusted macOS run verified concurrent Canvas and detached Browsers,
  Command-R with a second History visit, and Command-click from Terminal.
  The Terminal link probe checks the rendered terminal content and the
  owned cell independently of tab-title OCR. It rejects a stale press and
  verifies the accepted URL through the Browser address's Accessibility value.
  [Concurrent browsers](../reports/native-window/run-f2bd53f69adaf1f3/desktop-browser-concurrent.err)
  [Reload](../reports/native-window/run-5e34f4f87faf6d68/desktop-browser-panel-dev.json)
  [Terminal link](../reports/native-window/run-d6faf1c2819bce4d/desktop-terminal-link.json)
- Browser viewport presets moved from the footer to the toolbar menu. The
  native Library probe selects Mobile, applies a custom size, and returns to
  Fit panel through the menu. It opens the trigger with a pointer click
  because direct AXPress did not open the shared popover in the probe.
  The updated Browser probe samples the accessibility bounds of the live
  page, observes three pixel states, and scrolls 678 pixels. The two-window
  probe verifies an independent repaint with the same surface selector.
  [Menu](../reports/native-window/run-0cca29eaa7eae635/browser-tabs.json)
  [Scroll](../reports/native-window/run-8839b381c38e263e/desktop-browser-panel-dev.json)
  [Concurrent browsers](../reports/native-window/run-c9f35813303f56e5/desktop-browser-concurrent.err)
- A failed PDF viewport offers **Try Again** when its exact document
  capture is still live. The focused tests verify that retry creates a fresh
  viewport generation and a stale click cannot retry a newer demand.
  The updated native app rendered and scrolled the PDF and returned to Files.
  [Retry tests](../reports/rewrite-browser-parity-pdf-tests.log)
  [Native PDF](../reports/native-window/run-84c0be438ca5c7b7/desktop-pdf.json)
- Native Browser and PDF probes passed with Canvas wheel capture enabled.
  The Browser routing probe selects the Editor, wheels over the inactive
  Browser to pan the Canvas by 40 points on both axes, then reselects the
  Browser and scrolls the page without moving the Canvas. The drag probes
  use the Browser tab bar and distinguish inactive and selected page colors.
  The PDF probe opens Preview PDF from the Files row context menu.
  The native harness compiles private copies of the Swift sources so edits
  in other lanes cannot interrupt compilation.
  [Browser render and scroll](../reports/native-window/run-c1af799adcf75e35/desktop-browser-panel-dev.json)
  [Live drag](../reports/native-window/run-141ae8f133cf5277/desktop-browser-title-drag.json)
  [Blank-address drag](../reports/native-window/run-e2708f300a55f445/desktop-browser-address-drag.json)
  [Wheel routing](../reports/native-window/run-45c857edf9b07313/desktop-browser-wheel-routing.json)
  [PDF](../reports/native-window/run-da63a127b42b9df0/desktop-pdf.json)
- A fresh trusted ad-hoc macOS build passed the Browser render and scroll,
  Canvas wheel routing, both drag variants, tab close, concurrent Canvas and
  detached Browser, reload, PDF, and Terminal link probes. The tab-close
  probe now scopes its controls to the Browser tab group. The concurrent
  probe checks the inactive Canvas node's dimmed colors while the detached
  window has focus.
  [Sweep results](../reports/rewrite-browser-night-results.log)
  [Browser render and scroll](../reports/native-window/run-69259c05f4c940f4/desktop-browser-panel-dev.json)
  [Concurrent browsers](../reports/native-window/run-07208432b92b31fd/desktop-browser-concurrent.json)
  [PDF](../reports/native-window/run-9eb1c15b581ea466/desktop-pdf.json)
- A fresh ad-hoc-signed compatibility 215 bundle opened the Browser through
  the numbered placement picker. Its routed loopback page painted, repainted,
  and changed after 240 pixels of wheel input. The first attempt outside the
  sandbox reached the console gate while another native probe held it.
  [Native Browser result](../reports/native-window/run-462d4ae55dc78b15/desktop-browser-panel-dev.json)
  [Frame trace](../reports/native-window/run-462d4ae55dc78b15/probe.log)
- With the fixture engine retained, native title drag moved the Browser
  180 by 120 points and saved the live form without a second page request.
  Blank-address drag, physical tab close, and concurrent Canvas and
  detached Browsers also passed.
  The Editor wheel-routing fixture rendered and then shrank below the
  sampling bounds after two extra Zoom Out actions. The probe now accepts
  direct or numbered placement and keeps both panels at Zoom to Fit.
  The rerun verified a 40-point diagonal Canvas pan after Editor focus,
  then a 40-pixel page scroll with the Canvas stationary.
  [Native title drag](../reports/native-window/run-2d33da25d727dc15/desktop-browser-title-drag.json)
  [Blank-address drag](../reports/native-window/run-96ef1884eb1f69b0/desktop-browser-address-drag.json)
  [Physical tab close and Command-L](../reports/native-window/run-59c16616c36dacb1/desktop-browser-tab-close.json)
  [Concurrent Browsers](../reports/native-window/run-055061dbb851b355/desktop-browser-concurrent.json)
  [Reload and History](../reports/native-window/run-2b0492abc5776970/desktop-browser-panel-dev.json)
  [Terminal link placement and remembered choice](../reports/native-window/run-01a3c57c1a1aa017/desktop-terminal-link.json)
  [Editor wheel routing](../reports/native-window/run-c995c99cf5866e59/desktop-browser-wheel-routing.json)
  [Wheel routing failure](../reports/native-window/run-72a9a07a4b5a6755/desktop-browser-wheel-routing.err)
- The Browser toolbar menu now opens **New Tab** and **Browser Library**.
  The native Library probe exercises both entries, history, viewport presets,
  and the download save dialog. Its randomly named export folder now uses
  letters to avoid OCR confusing zero with O while keeping the exact
  destination check.
  [Browser Library](../reports/native-window/run-26bcc667aa07710f/desktop-browser-library.err)
- The compatibility 215 Browser toolbar menu opens **Browser settings…**
  in the workspace window. The native Library probe reached the Browser
  Settings page, found Open links, and returned to the canvas. The same
  run opened a bookmark directly, then cancelled a History entry's picker
  without changing the document. Position 1 on retry opened the exact
  saved URL. The Library retains that row to authorize the selected edit
  while the picker temporarily shows the canvas.
  The test uses a shorter private folder name so the native Save panel can
  show its exact name. The complete rerun passed download cancellation,
  save, and removal, and verified the exported bytes.
  [Native Library result](../reports/native-window/run-658cb090457e0383/desktop-browser-library.json)
  [Native Settings and placement actions](../reports/native-window/run-658cb090457e0383/desktop-browser-library.err)
  [Truncated Save panel](../reports/native-window/run-7b44a20ab01b172a/save-panel.png)
  [Earlier placement failure](../reports/native-window/run-ea57056e984fedc3/desktop-browser-library.err)
- The Browser toolbar also opens **History** directly. It starts the
  existing unfiltered query and shows the two seeded rows with an empty
  search field. The next signed bundle passed the complete Library probe
  again, including numbered placement, Browser Settings, and native saves.
  [Direct History and Library result](../reports/native-window/run-e93e5a4efe6f012d/desktop-browser-library.err)
  [Native Library evidence](../reports/native-window/run-e93e5a4efe6f012d/desktop-browser-library.json)
- **Bookmark This Page** saves the exact tab shown by the Browser. The
  session checks the confirmed attachment, tab, navigation, and URL before
  submitting the change through the workspace bookmark connection. The
  signed native probe removed the fixture bookmark, invoked the menu action,
  and verified that the private store contained the exact displayed URL.
  The same run passed the rest of the Library workflow.
  [Native bookmark and Library result](../reports/native-window/run-4d46f972544858e1/desktop-browser-library.err)
- The Browser address editor offers up to eight workspace History and
  Bookmark matches. It merges normalized web URLs, discards stale results,
  and opens the selected row on Enter or click. The signed compatibility
  217 Library probe observed a Bookmark suggestion, replaced its query,
  selected a History result with the arrow key, and opened its exact URL.
  [Native suggestions and Library evidence](../reports/native-window/run-83121641c1b6164e/desktop-browser-library.err)
  [Focused suggestion tests](../reports/browser-pdf-lane/2026-12-02-address-suggestions-focused.log)
  A pending query without a visible list lets Escape close the address
  draft. The signed tab-close regression verified that path.
  [Native Escape and tab-close regression](../reports/native-window/run-5352d8017f35fd71/desktop-browser-tab-close.json)
- Browser Back and Forward traverse confirmed addresses in the displayed
  tab. The workspace must accept each generation before its bounded
  cursor moves. A new confirmed address branches from that cursor.
  The signed compatibility 217 probe visited two private loopback URLs,
  then verified both toolbar buttons and both Command-bracket shortcuts
  using the active German keyboard layout. Each transition checked
  the exact persisted tab and generation and sampled the rendered page.
  [Native traversal result](../reports/native-window/run-0cdaeb7a2494c988/desktop-browser-panel-dev.json)
  [Toolbar and keyboard observations](../reports/native-window/run-0cdaeb7a2494c988/desktop-browser-panel-dev.err)
  [Focused traversal tests](../reports/browser-pdf-lane/2026-12-02-traversal-focused-final.log)
  [Compatibility 217 Browser focused tests](../reports/browser-pdf-lane/2026-12-02-browser-parity-focused-217.log)
  [Editor wheel-routing regression](../reports/native-window/run-08bfd0442d8ce6f8/desktop-browser-wheel-routing.json)
- A horizontal drag between Browser tab controls scrolls an overflowing
  strip. The compatibility 216 probe held and moved the pointer 44 points,
  released outside the strip, and verified the strip and workspace document
  stayed fixed. The same run exercised ordinary close, middle-click close,
  pinning and the address shortcut.
  [Native overflow and tab controls](../reports/native-window/run-843ec02be53b13df/desktop-browser-tab-close.json)
- The Browser toolbar's **Downloads** command opens the existing Library
  Downloads view and starts its watcher. The signed probe selected Downloads
  from the Browser menu and found the seeded download, then passed the full
  Library save, cancellation, and removal workflow with exact exported bytes.
  [Native Downloads and Library result](../reports/native-window/run-ea4c5091cf31b091/desktop-browser-library.err)
  [Direct Downloads view](../reports/native-window/run-ea4c5091cf31b091/downloads-menu.png)
- After a successful local save the Downloads view offers **Open** and
  **Show in Finder** for that saved path only (089db6d7). Unit tests cover
  the saved-path lifecycle; no signed probe has observed the OS actions yet.
- `cate browser goto <url>`, `new-tab`, `select-tab` and `close-tab`
  (compatibility 223, 491c8b1e) edit the stored tabs of a resolved Browser
  panel under Browser control, with the reserved `cate-browser-caller-owner`
  author. They record navigation intent only. The trusted-process test
  covers permission, goto, open, select, refusal and close.
  The CLI read undeclared arguments for `new-tab`, `select-tab` and
  `close-tab` and panicked before authorization; b78cdda4 fixes that and
  accepts negative scroll deltas (`--dx -40`). Test:
  `crates/cate-cli/tests/browser_cli_arguments.rs` parses every browser
  subcommand.
- `cate browser back`, `forward`, `reload`, `click <x> <y>`, `type`,
  `press` and `scroll` (compatibility 226, e07ee0a8) reach only the
  connection that declared the tab with its latest
  `browserData.nextPageOperation` poll; the Desktop declares the web pages
  it shows and runs each operation on that page slot with the existing host
  opcodes. Replies: done, or noDriver, stale, leaseMoved, noRenderer,
  refused, timeout (10 s). Tests: the router unit tests in
  `browser_data_rpc::page_operations`, the trusted-process test
  `browser_drive::page_operations_need_browser_control_and_reach_only_the_declaring_driver`,
  `PageOperationConnection` client tests and the Desktop `driven` tests.
  Pending: a signed probe driving a local page through a Cate terminal
  (needs a terminal fixture with the CLI and Browser control policy; the
  probe harness files were mid-edit by another lane this round), and
  screenshots, element targeting, snapshots, dialogs, uploads and
  credential capture/fill, which need the Servo host rebuild described in
  [page-driver.md](../reports/browser-lane-r3/page-driver.md).
- Saved Browser passwords (compatibility 225, 5feb8b3e, 6b8cbae5,
  c919bc7e). Each login is one vault item named by browser profile id,
  exact origin and username: in production a Keychain generic password of
  service `com.cate.app.browser-passwords`, in tests the memory vault or a
  private keychain file (never the login keychain). Matching is by exact
  origin. The runtime serves `browserPasswords.list`, `lookup` and `delete`
  (origins and usernames) to workspace clients, `reveal` to host clients
  only, and `save` to host clients that drive pages. No caller method
  exists, so agents and `cate` never see saved logins. The client core
  models the Settings page (`SavedPasswords`: reveal only after
  confirmation). The engine integration test covers admission, exact-origin
  lookup, save, reveal and delete with the memory vault. The desktop
  Settings > Passwords page (f3f1f2d6, e7233712) lists origins and
  usernames, asks before Reveal, shows the password only after
  confirmation, deletes and relists, and shows "unavailable" when the
  runtime has no vault. Tests: document_session
  `saved_passwords_page_lists_through_the_session_and_shows_unavailable_without_a_vault`
  (real runtime, no vault) and native_ui `saved_passwords::tests`
  (`the_page_shows_a_password_only_after_the_reveal_is_confirmed`,
  `delete_relists_and_a_refused_delete_says_so`,
  `a_runtime_without_a_vault_shows_unavailable_not_an_empty_list`). No
  graphical probe covers the page yet. Pending:
  - The engine uses the Keychain only with
    `serve --browser-passwords-default-keychain`. A packaged desktop on its
    default data root passes it when it starts an installed runtime
    (7c25393f); development builds (no compiled release key) and test runs
    (injected `CATE_DESKTOP_DATA_ROOT`) never do, so there saved passwords
    answer unavailable. No packaged launch has been observed reaching the
    Keychain yet. The profile id is
    `local-<runtime id>`, the desktop's local Browser profile; SSH machine
    and Direct profiles have no vault.
  - Saving from pages and filling need form observation and fill in the
    Servo host, which waits for the Servo rebuild.
- The repinned Servo host builds and passes the eight-target audit
  (015413fd, 27a6cb1c). Force Reload, screenshots, script evaluation, file
  picker routing, credential capture and sharp page zoom need the live
  renderer moved into cate-browser and reviewed hosts built from current
  sources; the release staging scripts still accept only the v4 lock.
- A detached Browser opens its workspace's Browser Settings in the
  existing main window. The signed two-window probe verified concurrent
  repaint, opened the detached menu, found Open links in the original main
  window, and confirmed both Browsers kept their exact URLs after Settings
  closed.
  [Detached settings and concurrent paint](../reports/native-window/run-f00efeb456c5ad18/desktop-browser-concurrent.json)
  [Native focus and menu observations](../reports/native-window/run-f00efeb456c5ad18/desktop-browser-concurrent.err)
- All ten development sweep cases passed with signed compatibility 216
  bundles. The matching fixture build resumed after the engine's terminal
  RPC dispatcher added AgentLimitsProbe. The Terminal link probe reveals
  the terminal after the picker reframes the canvas. It then verifies the
  remembered In Cate choice created a second Browser with the exact URL
  in the persisted workspace document.
  [Compatibility 216 build](../reports/browser-pdf-lane/2026-12-02-build-resume-216.log)
  [Development sweep and retries](../reports/browser-pdf-lane/2026-12-02-compatibility-216-results.log)
  [PDF keyboard](../reports/native-window/run-82725365ba8c5b47/desktop-pdf.json)
  [Browser Library](../reports/native-window/run-83c3c61f6707d9f6/desktop-browser-library.err)
  [Terminal link and remembered choice](../reports/native-window/run-de05aa0e01aaf00d/desktop-terminal-link.json)
  [Earlier fixture build failure](../reports/browser-pdf-lane/2026-12-02-history-slice-panel-3.log)
- Browser/PDF parity inventory against the legacy desktop Browser panel and
  browser services:
  - Tabs and toolbar: site favicons, live renderer session history and
    same-document traversal, hard reload, download badge and popover,
    and screenshot capture with drag preview.
  - Menu: direct Passwords, bookmarks list, and independent page zoom.
    Browser Library provides history, bookmark, and download management.
  - Settings: per-workspace homepage, new-tab behavior, default search
    engine and address-bar search, and client proxy configuration. The
    current Browser settings page exposes the device's Open links setting.
  - Browser host: page dialogs, related tabs from page-created windows,
    agent pointer and takeover workflows, credential autofill and passkeys,
    public-page downloads and uploads, and native clipboard, IME,
    accessibility, and drag interactions.
  - PDF: native acceptance for selection and copy and external link handoff.
    The legacy Files viewer offered continuous scroll, previous and next
    page, page count, zoom, and retry. The packaged PDF.js toolbar includes
    these controls.
- The compatibility 215 PDF preview focuses its anchor on the first GPUI
  render, before the Files listing retires, and gives the document a separate
  tab stop. The trace confirmed the mounted anchor held focus even while
  app-level Accessibility reported the Cate window. The native probe checked
  the exact document element after Tab and sampled the last page after End.
  Native wheel input returned to the first page, and Browse Files closed the
  preview with the source bytes intact.
  The 25 MiB embedded-font fixture rendered the distinct glyphs and followed
  two PDF.js Find queries to the first and last pages. The compressed-image
  and attachment-bearing fixtures also passed preview, scrolling, and close.
  [Native PDF result](../reports/native-window/run-10ebe5c561152d58/desktop-pdf.json)
  [Embedded-font and Find result](../reports/native-window/run-c0bbf3deda10baba/desktop-pdf.json)
  [Compressed-image result](../reports/native-window/run-ecc405e2b748a0ed/desktop-pdf.json)
  [Attachment fixture preview](../reports/native-window/run-8b8bee227099e785/desktop-pdf.json)
  The compatibility 216 reruns also passed these three variants. The Find
  probe resolves the exact current PDF surface before posting keys and
  requires End to show the last-page pixels.
  [Compatibility 216 Find](../reports/native-window/run-8892b73302c71079/desktop-pdf.json)
  [Compatibility 216 compressed images](../reports/native-window/run-1801d107b3ac5a76/desktop-pdf.json)
  [Compatibility 216 attachment preview](../reports/native-window/run-31faf0b54cce4535/desktop-pdf.json)
  [Accessibility observations](../reports/native-window/run-10ebe5c561152d58/desktop-pdf.err)
  [GPUI focus trace](../reports/native-window/run-10ebe5c561152d58/probe.log)
  [Prior reproduction](../reports/native-window/run-fff7dc6d4e712b24/desktop-pdf.err)
- On the compatibility 216 bundle, native pointer clicks on the PDF.js
  toolbar moved from page 4 to the distinct page 3 and back. Zoom In
  widened the first page from 764 to 852 pixels. Zoom Out reduced its
  width to 732 pixels. Keyboard entry, native wheel, and returning to
  Files also passed in the toolbar run.
  [Native PDF toolbar result](../reports/native-window/run-d1b914dc6c1c1596/desktop-pdf.json)
  [Native page and zoom observations](../reports/native-window/run-d1b914dc6c1c1596/desktop-pdf.err)
- A private encrypted PDF verified the pinned viewer's password flow.
  The native probe checked the locked prompt, submitted a synthetic wrong
  password, and observed the rejection while the pages remained locked.
  The fixture password displayed the first and last pages. Browse Files
  closed the preview with the original bytes intact.
  [Native password result](../reports/native-window/run-58fc6336ed0ad25d/desktop-pdf.json)
  [Locked PDF.js prompt](../reports/native-window/run-58fc6336ed0ad25d/pdf-password-prompt.png)
  [Wrong-password rejection](../reports/native-window/run-58fc6336ed0ad25d/pdf-password-rejected.png)
- The signed PDF probe clicked an internal GoTo annotation on page 1.
  The pinned viewer showed page 4 in the same preview. The run also
  verified Tab and End, wheel input, and closing with unchanged source bytes.
  [Compatibility 216 internal link](../reports/native-window/run-cabfffe33c184a7c/desktop-pdf.json)
  [Compatibility 217 internal link](../reports/native-window/run-813570e8f7873b02/desktop-pdf.json)
  [Native link observations](../reports/native-window/run-813570e8f7873b02/desktop-pdf.err)
  [Compatibility 217 regression after favicon wiring](../reports/native-window/run-df770f04a35e14be/desktop-pdf.json)
- Desktop now has an attachment-scoped, 64-entry favicon cache for Browser
  tabs and exact page URLs in History and Bookmarks. It admits a 32 × 32
  thumbnail only with an accepted loaded frame, the exact page URL, and
  matching request and response origins. The retained host supplies no
  observation, so tabs render the globe and Library rows render their
  existing text and actions. Two focused tests and the signed compatibility
  217 Browser Library, tab-close, and loopback page probes passed with this
  wiring. The signed PDF keyboard and scroll regression also passed.
  [Focused tests](../reports/browser-pdf-lane/2026-12-02-favicon-desktop-focused-final.log)
  [Desktop build](../reports/browser-pdf-lane/2026-12-02-build-favicon-desktop-217.log)
  [Bundle signature](../reports/browser-pdf-lane/2026-12-02-favicon-desktop-217-signature.log)
  [Native Browser Library](../reports/native-window/run-18266bb6d705ad46/desktop-browser-library.err)
  [Native tab close](../reports/native-window/run-ca8ed37cd96daf7d/desktop-browser-tab-close.json)
  [Native loopback page](../reports/native-window/run-1c6e8063be8ae579/desktop-browser-panel-dev.json)
  [Native PDF regression](../reports/native-window/run-202dfb785cef73e2/desktop-pdf.json)
- The signed version 4 Browser bundle displayed a delayed, same-origin
  static PNG favicon after its page frame. The test followed a same-origin
  redirect and observed zero connections to the second origin for both the
  direct and redirected cross-origin requests. A second native probe used
  the same cached thumbnail on the exact History and Bookmark rows.
  [Native favicon result](../reports/native-window/run-af171600a9301dc5/desktop-browser-panel-dev.json)
  [Native Library favicon result](../reports/native-window/run-de7f41371a77e5e8/desktop-browser-panel-dev.json)
- The audited v4 development host now displays ICO, JPEG, single-frame GIF,
  and standalone geometry SVG favicons alongside PNG. It keeps the initial
  request and every redirect on the page origin and emits the same bounded
  32 × 32 bitmap. Raster input is limited to 256 KiB and 128 × 128 pixels.
  SVG input is limited to 32 KiB and 128 XML nodes. The SVG decoder admits
  geometry without resource references, fonts, scripts, or styles.
  Five decoder tests passed. The signed compatibility 217 probe sampled
  each format's distinct tab pixels after the page frame and saw zero
  connections to the second origin. The first combined probe reached PNG and
  stopped at its second address because the Go button serves the first
  address only. The passing probe uses Return for subsequent addresses.
  The verified host is staged at `target/servo-dev-stage-v4` and the PNG
  source replay base is preserved at `target/servo-dev-stage-v4-png`.
  The build, staging and probe commands stayed above 30 GiB free. The
  dedicated candidate and private Cargo home were removed after verification.
  [Native format and origin result](../reports/native-window/run-f20c8644785609a1/desktop-browser-panel-dev.json)
  [Initial probe failure](../reports/native-window/run-a8486544bbd5b36c/desktop-browser-panel-dev.err)
  [Source replay, audit and decoder tests](../reports/browser-pdf-lane/2026-12-03-servo-expanded-favicon-build.md)
  [Browser frame proof](../reports/browser-pdf-lane/2026-12-03-servo-followup-OexNCh-expanded-frame-proof.json)
  [Paired PDF frame](../reports/browser-pdf-lane/2026-12-03-servo-followup-OexNCh-expanded-pdf-frame.log)
  [Signing and staging](../reports/browser-pdf-lane/2026-12-03-servo-followup-OexNCh-expanded-stage.log)
  [Cleanup](../reports/browser-pdf-lane/2026-12-03-servo-followup-OexNCh-cleanup.log)
- The signed version 4 PDF bundle selected fixture text by dragging across
  the document and copied the exact text with Command-C. A separate native
  run clicked an external annotation, chose In Cate at the Open link prompt,
  and verified the exact loopback URL in the new Browser panel.
  [Native PDF copy](../reports/native-window/run-bd0fa086c1db5795/desktop-pdf.json)
  [Native PDF link handoff](../reports/native-window/run-be9889f8c94c9f6b/desktop-pdf.json)
  [Native internal PDF link regression](../reports/native-window/run-2b4bbf33485c1067/desktop-pdf.json)
- Whole-document PDF Command-A and Command-C remains pending. The v4
  page-key bridge has no Command modifier and the copy preflight excludes
  PDF.js's whole-document selection sentinel. The pinned viewer reads each
  page asynchronously before writing the clipboard, after the v4 input
  acknowledgment. The host needs a request-scoped selection and extraction
  reply with cancellation and the existing 64 KiB clipboard bound so a late
  PDF.js write cannot satisfy a different copy request.
  [Desktop page-key translation](../crates/cate-desktop/src/native_ui/canvas/browser_panel.rs#L390)
  [v4 copy preflight](../crates/cate-browser/src/servo/frame/pdf_interaction.rs)
  [Pinned PDF.js copy callback](../target/pdf-dev-stage/assets/browser/pdf/web/viewer.mjs#L15077)
- The version 4 live-history probe rendered a second address, then restored
  the first WebView's JavaScript state. It exercised `pushState`, Back, and
  Forward without refetching either document. Desktop retains an admitted
  navigation edit through the old surface's retirement while the same
  Browser is viewed in the active attachment. The accepted edit and exact
  replacement demand are required before the new surface adopts the page.
  [Native live history](../reports/native-window/run-13c8fb6f67f3bfa9/desktop-browser-panel-dev.json)
  [Native live-history repeat](../reports/native-window/run-cb8e402c596bf0e1/desktop-browser-panel-dev.json)
  [Native toolbar and QWERTZ shortcuts](../reports/native-window/run-002432ce719846d7/desktop-browser-panel-dev.json)
  [Navigation handoff tests](../reports/browser-pdf-lane/2026-12-03-servo-v4-navigation-adoption-tests.log)
  [Original failure and diagnosis](../reports/browser-pdf-lane/2026-12-03-live-history-witness.md)
- The December 3 isolated Servo rebuild verified all 16 downloaded source
  archives and both pinned tool wheels before extraction. It replayed the
  reviewed corresponding source, resolved locked metadata offline, and
  passed all eight dependency-audit targets. The feature host built with
  private control version 4 and paired PDF assets. The signed development
  stage passed the routed XPC frame receipt checks for both numbered frames.
  Native development resolves the matching host at `target/servo-dev-stage-v4`,
  or uses an explicit `CATE_DEV_SERVO_STAGE`. Workspace compatibility is 217.
  [Isolated host rebuild plan and cache verification](../reports/browser-pdf-lane/2026-12-02-servo-rebuild-plan.md)
  [Rebuild and audit evidence](../reports/browser-pdf-lane/2026-12-03-servo-host-build.md)
  [Final eight-target audit](../reports/browser-pdf-lane/2026-12-03-servo-feature-audit-r2-WRQTpv/audit.json)
  [Routed frame receipt checks](../reports/browser-pdf-lane/2026-12-03-feature-host-v4-frame.log)
  [Signed development bundle](../reports/browser-pdf-lane/2026-12-03-feature-desktop-v4-stage.log)
  [Default stage and signed bundle](../reports/browser-pdf-lane/2026-12-03-servo-v4-default-desktop-stage.log)
  [Private build cleanup](../reports/browser-pdf-lane/2026-12-03-servo-candidate-cleanup.log)
  [Favicon constraints and verification design](../reports/browser-pdf-lane/2026-12-02-favicon-handoff.md)
- Compatibility 211: a Command-clicked terminal path inside a managed or
  adopted Git worktree resolves to that checkout (`terminal.resolveLink`
  returns its selection); the new Files panel is bound to the document
  worktree and reads the file from the checkout, also on remount.
- Settings › Terminal shows this device's terminal settings above the
  workspace scrollback: font family/size, scroll speed, text contrast,
  cursor blink, Option as Meta and default shell path (local runtimes started
  afterwards). Unfocused terminals draw a steady outline caret. Cmd-C falls
  back to the terminal holding the selection when the focused one has none.

- Compatibility 210: Settings › Providers rows offer Install / Sign in /
  Switch account. Each opens a canvas terminal (`agent.launch` with
  `setup`) that runs the official installer or the CLI's login in the
  login-shell environment. The row shows progress and an Open setup terminal
  button, and probes again when the terminal ends and every 15 s while the
  page is open. Edit history pages carry per-session changed lines, and the
  changes pill shows +N −M. Chat steps mark failed calls (all 7 CLIs) and
  show paths relative to the checkout. Hooks off opens Providers. Tests:
  model `steps` 6, client `agent_review` 5, engine `agent_edits` 1,
  `agent_discovery` setup 1, desktop agents lane 26. Usage adds Past 24h
  (one bucket) and 90 days (history requests take up to 90 days, 1536
  buckets). Limits landed in compatibility 216 (Agents lane entry above).

- Canvas & dock: same-direction splits make every sibling equal like legacy
  (three panes take a third each). The tab menu has Rename (in place), Close,
  Close Others, Close to the Right, Close All, Split Right/Down, Move into
  Dock, Move into New Window and the terminal's Fit; Escape closes it. New
  terminals start in the selected node's ready checkout. The agents pop-over
  ends with Set up agents (Settings › Providers). Hover-to-switch ignores tabs
  on another display. Tests: cate-model 84, desktop menu/dock/hover unit tests.
- Terminal chrome follows legacy homes: a terminal the runtime never launched
  starts its shell by itself (failed launch: "Failed to start terminal" with
  Retry; stopped: Restart Terminal). Fit moved to the new tab context menu
  ("Fit Terminal to Panel", Close). Back to Live is gone: typing or pasting
  returns to the live screen (Shift-End too) and an overlay scrollbar shows the
  scrollback position. Passed natively (`--desktop-terminal` below). Tests: desktop
  `terminal` 82 (with `CATE_TEST_ENGINE`).
- Terminal Copy takes the selection from the terminal holding it when no
  terminal is focused; canvas clicks and node or tab drags keep the selection
  (legacy terminal-focus-copy). A file link reuses the Files panel already
  showing the file and reveals it.
- Terminal sessions drop their document handle on shutdown, so a runtime
  dropped without serving releases its endpoint lock (fixes the hanging engine
  test `cli_policy_is_durable…`). Tests: engine `terminal_sessions` 15,
  `trusted_processes` cli policy 1.

- App shell: Settings gains Providers (agent hooks), Canvas (Snap to grid) and
  a search field; Appearance lists all 19 legacy themes with System light/dark
  mapping, saved per device. Cmd+K palette (commands, workspaces, panels;
  Escape closes), Cmd+, and Cmd+B. The sidebar resizes (220-400), lists the
  open workspaces with the shown one's views, panel tree and agent threads, and
  has What's New and an update entry. Tests: desktop shell lane 17, app 1.
  Native captures: `reports/shell-design/30-*.png` to `37-*.png`.

- Usage dialog content follows the legacy overview: all agents read in
  turn (paused scans continue on their own), Cost/Tokens and 7/30 days,
  headline and per-agent shares, a smooth per-agent daily chart with hover,
  Totals, Model/Day breakdown and Model prices. Limits: see compatibility 216. Tests: desktop `workspace_usage` 9.
- Compatibility 209 adds `agent.setup`: the runtime runs each found CLI's
  `--version` and status command (8 s, bounded) and returns version, Pi's
  minimum and signed in/out with plan or method, never identities.
  Providers settings shows it. Tests:
  engine `agent_setup` 4, protocol 1, desktop lane 1.
- Chat steps for every CLI: Cursor, Kiro, Grok, OpenCode and Pi tool hooks
  (the OpenCode plugin and Pi extension now forward completed tools with a
  trimmed input). Tab bars show "Hooks off" for a silent agent whose hooks
  are off. Provider Busy retries wake the worker. Tests: model `steps` 4,
  engine `agent_steps` 3 (fake CLIs).

- Several live Review panels, each with its own client query/watch (max 8),
  session and screen. Toolbar New terminal opens the agents pop-over on rest.
  Dock rules: drops into an empty main window, lone-node detach, per-display
  drag hit tests. Same-axis splits stay weighted (legacy: equal siblings).
  Tests: client `agent_review` 4, model `canvas::drop` 5, desktop 76.

- Canvas tools and windows: Select/Hand tools (marquee selection, hand
  pan), a compact toolbar on narrow canvases, new-panel buttons that drag
  onto the canvas, and a minimap card dragged to any corner. Several selected
  nodes move as one conditional arrangement. Tabs drag between detached
  windows and the main window, and detached windows take terminal keys and
  IME. Tests: `native_ui::canvas` (65).

- Terminal file links: Command-click on `src/main.rs:12:5`-style paths (and
  OSC 8 `file://` links) asks the runtime's new `terminal.resolveLink`
  (compatibility 207) to resolve them against the shell's working directory
  inside the workspace, then opens a Files panel at that line. The real-shell
  `trusted_processes` test covers resolution and the close guard below.
- Live terminals close by removing the panel: a shell at its prompt closes at
  once, while a running program needs the confirmed discard, enforced by the
  runtime guard. Off-screen terminal tabs show their program, and drops on a
  remote workspace's terminal copy into `.cate/tmp` before pasting paths.
- Compatibility 208 adds chat steps: Claude Code and Codex `PostToolUse`
  hooks become runtime-kept steps (tool, one-line subject, runtime time) on
  conversation snapshots and patches. The desktop chat groups them between
  the replies they came between (legacy `agentStepGroups`) as collapsible
  rows, with a ghost for older turns. The composer's button stops a running
  turn through `agent.interrupt`. `native_ui/agent_threads.rs` gives the App
  Shell the legacy thread groups. Tests: model `steps`, client
  `agent_conversation`, engine `agent_steps`, desktop `agent_steps`.
- The canvas uses the legacy floating chrome: a bottom toolbar (Connect
  Panels, new Files/Review/Browser panels, agents), a zoom card with a
  minimap, and a right-click menu (Zoom to Fit, arrange, Snap to Grid). The
  header button rows are gone; Fit and layout Undo/Redo are shortcuts and the
  probes now press them. Each canvas keeps this client's camera. A tab
  dropped outside the app window opens a detached window; closing it closes
  its panels recoverably.

- Agent discovery reads the captured login PATH: with a startup login
  program, `agent.providers` answers Busy until capture settles (starting it
  once trusted) and the desktop retries; launches wait for the capture. A
  capture that failed for good falls back to the shell environment. Test:
  `trusted_processes discovery_uses_the_login_path_captured_after_trust`.
- Settings › Providers agent body (`native_ui/agent_settings.rs`): each
  agent's logo, whether its CLI is on the workspace PATH, and Auto/On/Off
  hook modes saved through `agent.setHookMode`. Version and sign-in come
  from `agent.setup` (above); the App Shell mounts the view.
- Agent terminals open as a chat (header bot button): typed transcript with
  user bubbles, queued/failed prompts inline, a "Thinking" last slot from
  runtime activity, and the composer at the bottom (Enter sends, Shift+Enter
  breaks a line, attachments via picker). Resume/Continue are header icon
  buttons; the old debug rows are gone. Tab bar gains the agent changes
  button, which opens Review filtered to that agent's session. Tool-step
  blocks need a protocol step model (pending). Tests: `terminal_conversation`.
- The main window dock draws its split stacks with tab bars and dividers;
  the canvas renders inside the stack that shows its tab, sized from its
  measured bounds. Tabs drag between window stacks, canvas nodes and empty
  canvas; hovering a tab mid-drag shows it (canvas tabs sooner), so a panel
  can reach another canvas. Stacks and nodes maximize per client; nodes
  offer Move into Dock; a joining tab shows a "+ new tab" slot.

- Desktop-started local runtimes get the account shell and login environment
  by default: `RuntimeShell::discover` ports the legacy resolver (SHELL, then
  platform fallbacks, HOME) and passes `--shell`, `--shell-home` and the
  `/usr/bin/env` login dumper to `serve`. `cargo test -p cate-desktop --lib
  runtime_shell` passed 3 fixture tests; the engine side is `local_boot`'s.
- The desktop has Cate's legacy shell: Graphite/Light Subtle theme tokens from
  pinned `assets/themes`, a sidebar (workspace views, Share, Usage, Settings),
  a header with runtime status, notices and toasts, a settings overlay
  (Skills, Skill Sources, Terminal, Availability, Appearance, Notifications) and
  a welcome screen. Tests: desktop `design::` and `shell::` (7).
- Agent terminal tabs carry the agent's logo, a pulsing dot while a turn runs
  and the awaiting-input dot during approval waits, from runtime activity
  that the desktop now observes even with alerts off. Entries for replaced
  terminals are ignored. Test: desktop `agent_status`.
- Canvas nodes draw their mini dock as in legacy Cate: split stacks with
  compact tab bars, the shown tab's content, dividers that resize splits,
  tab close, a lines grid and a grab strip on split nodes. Tabs drag to
  another stack's tab bar or edge, or onto empty canvas as a new node; a lone
  tab's node merges into another stack. `cate_model::canvas` holds the
  geometry and drop rules (10 tests); the native-ui canvas suite passed 49.
- Canvas keyboard actions come from the `cate_model::interaction` registry
  with legacy defaults: Command =/-/0/1/2 zoom, Command-arrows navigate,
  Shift-arrows pan, Control-Tab cycles, Command-Shift-L and Command-G
  arrange, Command-Backspace closes. Bare arrows no longer navigate.

- Terminal catalog entries name the shell's foreground program (compatibility
  206). Default-named terminal tabs show it, and closing a terminal that runs
  one asks first with the legacy wording. The real `/bin/sh` foreground-job
  test in `trusted_processes` passed, with 3 engine and 4 desktop unit tests.
- Start an agent from the canvas toolbar: a row of the legacy agent logos
  (pinned in `assets/agents`) lists the CLIs the runtime can launch; a pick
  creates a terminal and starts that agent instead of a shell. Without
  `--agent-profiles` the engine discovers provider CLIs on the terminal
  shell's PATH, with the bundled `cate` CLI as hook bridge. Tests:
  `agent_discovery` (engine lib + `trusted_processes`), desktop
  `agent_launch_requests` and `agent_spawn`. Production shell discovery is
  still pending, so a desktop-launched engine offers no agents yet.
- Terminal panels open plain-text `http(s)` URLs on Command-click (soft wraps
  join; edge-cut, `…` and credential links stay closed) and underline any link
  under Command with a hand pointer. Find is a one-row legacy bar; Find/Copy
  buttons gave way to Command-F/C; no-screen states are centered. The
  native-ui `terminal` filter passed 65 tests (continuation needs an engine).
- Files now refuses exact cached-page retries after a directory watch
  invalidates the listing. The admitted socket fixture verified the same
  retry succeeds before invalidation, then checked that a fresh listing can
  read the replacement directory. The Files suite passed 63 tests, with two
  existing gated fixtures ignored.
  [Directory watch tests](../reports/rewrite-413-directory-tests.log)
  [Full Files suite](../reports/rewrite-413-files-full.log)

- Curated Skills installation revalidates the selected source even when the
  bundle download fails. A removed source returns `Gone`, a rebound source
  returns `Conflict`, and an unchanged source reports the original error.
  The fixture verifies failed downloads publish no project files. All 23
  catalog tests passed.
  [Skill catalog tests](../reports/rewrite-413-skill-tests.log)

- macOS Editor Save remains available while the visible local draft
  awaits acknowledgment. The regression queues Save from the busy snapshot
  and checks the exact causal head and disk baseline used after the edit
  is acknowledged. The focused Browser also retains its wheel event when
  the rounded delta is zero or the input queue is full. All 271 Desktop
  tests passed with isolated current and older engine fixtures.
  [Desktop tests](../reports/rewrite-418-desktop-fixtures.log)
  [Workspace checks and pinned audit](../reports/rewrite-418-workspace-check.log)
  [Signed two-client result](../reports/native-window/run-5a8ca2b19668b8ee/desktop-editor-clients.json)

- `cate terminal launch` validates the program, argument and environment
  counts, and combined command-data budget before caller setup. The CLI
  and runtime share validation. All five CLI startup tests and four
  caller-terminal protocol tests passed.
  [CLI startup tests](../reports/rewrite-419-cli-startup.log)
  [Caller-terminal protocol tests](../reports/rewrite-419-caller-terminal.log)
  [Workspace checks and pinned audit](../reports/rewrite-419-workspace-check.log)

- `cate terminal launch` and `cate terminal shell` apply the protocol's
  grid and combined scrollback limits before caller setup. The CLI
  subprocess tests cover oversized grids, excessive combined history, and
  the accepted 65,536-cell boundary. All four CLI startup and eleven
  protocol tests passed.
  [CLI startup tests](../reports/rewrite-418-cli-startup.log)
  [Protocol tests](../reports/rewrite-418-protocol-tests.log)

- Desktop Editor Save binds to the displayed attachment and draft. The
  session can wait for its pending local edit to be acknowledged. It
  retires the Save after a peer draft change, a newer local draft, or an
  attachment change. A busy prepare retry rechecks the bound head and
  operation. All 33 EditorSession tests passed. Two signed app clients
  converged on a shared draft, kept a stale draft local, and verified
  the surviving client's exact saved bytes after the guest closed.
  [EditorSession tests](../reports/rewrite-417-editor-session-tests.log)
  [Signed two-client result](../reports/native-window/run-871065307c126cd6/desktop-editor-clients.json)
  [Workspace checks and pinned audit](../reports/rewrite-417-workspace-check.log)

- The default `cargo xtask dev --native --fresh` macOS app used ad-hoc
  signing and rendered a private loopback page in the Browser panel. The
  native probe observed distinct pixel states after a page repaint and
  after 860 pixels of wheel input. History kept one visit and recorded
  zero for a truncated response. The standard probe passed again at
  workspace compatibility 183.
  [Browser panel result](../reports/native-window/run-84c9ef4cd696a32b/desktop-browser-panel-dev.json)
  [Earlier signed result](../reports/native-window/run-526fa121336dcd06/desktop-browser-panel-dev.json)

- A fresh ad-hoc app with the attachment-restricted Servo stage rendered
  and repainted a local Browser page and scrolled it with 860 pixels of
  native wheel input. History kept one visit and recorded zero for a
  truncated response. A separate click followed a redirect and recorded
  its final destination once. The Browser capture probe waits for its
  original PID-owned window before sampling. The opt-in wheel-routing
  check passed in the default ad-hoc app. Over the unfocused Browser,
  24 wheel pixels moved both Canvas nodes by 24 points. After refocus,
  the same input scrolled the page within stationary Canvas geometry.
  The probe recognizes the unique peer title prefix at the tested zoom.
  A separate replay captured the expected page colors in a wide window.
  The sampler now caps both dimensions with one scale to avoid padding
  under the page. Its wide-window and uncapped size checks passed.
  [Packaged Browser result](../reports/native-window/run-f766aaf302ec0ef7/desktop-browser-panel-dev.json)
  [Packaged History and scroll result](../reports/native-window/run-1535bc52482bef9a/desktop-browser-panel-dev.json)
  [Packaged redirect result](../reports/native-window/run-0df44e92347789d4/desktop-browser-panel-dev.json)
  [Native wheel-routing result](../reports/native-window/run-2348460d8d989dc3/desktop-browser-panel-dev.json)
  [Focused wheel screenshot](../reports/native-window/run-2348460d8d989dc3/browser-canvas-focused-wheel.png)
  [Wide-window frame](../reports/native-window/run-a00b3a9f8d239c58/browser-canvas-initial.png)
  [Sampler self-check](../reports/rewrite-417-swift-sampler.json)

- Native compatibility 183 admits the Editor panel in a dock or Canvas
  node. Its optional file reference uses the existing confined file path
  encoding. The runtime test rejects unconfined paths and verifies that
  removing the panel leaves the exact draft and causal version available
  after restart. The desktop mounts the existing Files or Editor view in
  the panel. One attachment is active at a time, and browse selections
  belong to that local attachment. The desktop worker opened a configured
  Markdown file in a Canvas node, rejected a stale close action, and
  saved the exact draft bytes through the admitted file connection.
  [Runtime test](../reports/rewrite-420-document-owner-socket.log)
  [Desktop worker test](../reports/rewrite-420-canvas-editor-replay.log)
  [Startup tests](../reports/rewrite-420-local-boot-final.log)
  [Workspace checks and pinned audit](../reports/rewrite-420-workspace-check-final.log)

- Canvas Markdown preview keeps long fenced lines unwrapped and provides a
  draggable horizontal scrollbar. Copy stays fixed above the code. The Canvas
  toolbar sets an exact zoom percentage. In the default ad-hoc app, the native
  fixture copied all 677 expected bytes from plain, list and quote fences. It
  dragged each thumb at 100%, 65% and 180%, observed the code move within the
  stationary Canvas node, and mapped the repeated legacy registration.
  [Plain fence](../reports/native-window/run-bafd0f51b01c7382/desktop-markdown-preview.json)
  [List fence](../reports/native-window/run-6442cdb45ec9c5a5/desktop-markdown-preview.json)
  [Quote fence](../reports/native-window/run-064c74aa7141aca4/desktop-markdown-preview.json)
  [Markdown tests](../reports/rewrite-421-markdown-tests.log)
  [Workspace checks and pinned audit](../reports/rewrite-421-workspace-check.log)

- `cargo xtask test-native --desktop-browser-wheel-routing <app>` drives
  the legacy diagonal wheel scenario with a real Canvas Editor node. The
  signed default app passed after the fixture scheduled its repaint request
  from the page load event. After a click inside the Editor body, 40 wheel
  pixels on each axis panned the Canvas. Clicking the
  Browser again restored live input, and the next wheel scrolled the page
  in place. The inventory maps the exact diagonal scenario.
  [Signed Editor wheel result](../reports/native-window/run-cc15a3fe74ef0c1f/desktop-browser-wheel-routing.json)
  [Earlier first-frame timeout](../reports/native-window/run-90045834aeada881/desktop-browser-wheel-routing.err)
  [Signed Surface wheel result](../reports/native-window/run-2348460d8d989dc3/desktop-browser-panel-dev.json)

- A physical title-bar drag moved a loaded Browser 180 Canvas points
  horizontally and 120 vertically. Its geometry remained provisional until
  release, and the same page accepted and saved form input after the move.
  The blank Browser showed the held preview with its empty address unfocused.
  Two physical
  close clicks removed one active tab and one inactive tab while preserving
  the surviving tab's identity and empty address. The start page stays blank
  until navigation. All four legacy Browser Canvas scenarios are mapped.
  [Loaded title-bar drag](../reports/native-window/run-18cfe2bae63e5601/desktop-browser-title-drag.json)
  [Blank address drag](../reports/native-window/run-592a58056728c849/desktop-browser-address-drag.json)
  [Active and inactive tab close](../reports/native-window/run-27c0dc80b1601385/desktop-browser-tab-close.json)

- The Canvas toolbar scrolls its actions at the default window width. In
  the signed development app, physical horizontal input revealed Add
  Browser Panel. One click opened the Browser, which rendered and scrolled
  a loopback page and recorded the successful navigation in History.
  [Toolbar, Browser, and History result](../reports/native-window/run-bf6dd590b34bd4ff/desktop-browser-panel-dev.json)
  [Browser Library result](../reports/native-window/run-ff689c68df56bc4d/desktop-browser-library.json)
  [Workspace checks and pinned audit](../reports/rewrite-422-workspace-check.log)

- The attachment-restricted outline candidate passed the pinned audit on
  eight targets and rendered its first loopback frame. Its native WebView
  rendered the first and last pages of a 25 MiB PDF, listed `sample.txt`,
  refused its payload in the viewer and the worker, and retired the route
  on close. The probe observed no reads of the attachment range and at
  most 64 KiB in flight. The separate glyph, large-document, and scanned
  PDF probes also passed. This host refused the older outline manifest.
  The private XPC probe verified routed frames, page titles, and a clean
  exit. The retained host receipt binds its notices and asset manifest to
  the tested executable, and all 26 covered source trees match the reviewed
  native-pull stage.
  The unsigned Apple Silicon release bundles this host with its exact PDF.js
  assets, all 11 referenced PDF license files, and the corresponding source
  and notices. Its broker retains Apple-team authentication. Signed Files
  rendered the first page of the attachment fixture, scrolled with native
  wheel input to the last page, and closed the preview with the source
  PDF byte-for-byte intact. The probe reacquires its own app while it
  waits for the PDF surface. Distribution signing and notarization remain
  separate release gates.
  [Pinned audit](../reports/rewrite-414-servo-audit/audit.json)
  [First loopback frame](../reports/rewrite-414-first-frame.log)
  [Private XPC frame](../reports/rewrite-414-routed-frame-receipt.json)
  [Native attachment probe](../reports/rewrite-414-servo-attachment.log)
  [PDF tests](../reports/rewrite-414-pdf-tests.log)
  [Manifest refusal](../reports/rewrite-414-servo-old-assets-refusal.log)
  [Host candidate receipt](../reports/rewrite-414-host-candidate.json)
  [Covered source verification](../reports/rewrite-414-source-tree-proof.log)
  [Release bundle verification](../reports/rewrite-415-release-bundle-proof.log)
  [Signed Files result](../reports/native-window/run-35a17d96248705fc/desktop-pdf.json)
  [Scrolled page](../reports/native-window/run-35a17d96248705fc/pdf-scrolled.png)
  [Broker authentication](../reports/rewrite-415-production-broker.log)
  [Workspace and pinned dependency checks](../reports/rewrite-415-workspace-check.log)

- The audited Servo outline host rendered the distinct `ABA` and `BAB`
  glyphs on pages 1 and 4 of the 25 MiB PDF in a native offscreen WebView.
  Its dedicated worker retained 524,738 PDF bytes at peak and kept at most
  64 KiB in flight. Closing revoked the route. The same host passed the
  large-document range, scanned-image, and private XPC loopback frame
  probes. Dev and release assembly select the exact manifest from each
  reviewed host receipt. The original pair records compatibility 181 and
  the outline pair records the newly compiled value 182. Copy tests refused
  both cross-pairings before creating a destination.
  [Host audit](../reports/rewrite-412-servo-audit/audit.json)
  [Native glyph probe](../reports/rewrite-412-servo-font.log)
  [Routed frame probe](../reports/rewrite-412-routed-frame.log)
  [Outline stage receipt](../reports/rewrite-412-outline-stage-receipt.json)
  [Exact asset copy tests](../reports/rewrite-412-bounded-copy.log)

- The unsigned Apple Silicon outline release contains all 407 PDF assets,
  94 upstream archives, 26 patched Servo trees, and eight standalone
  notices. Assembly refused missing assets and an original bounded manifest
  before publishing an app. The release broker retains Apple-team
  authentication. The signed development package verified the same outline
  manifest and covered source. Its graphical Files probe rendered the `ABA`
  and `BAB` glyphs on pages 1 and 4, scrolled with native wheel input, and
  closed the preview with the original file byte-for-byte intact.
  Distribution signing and notarization remain separate gates.
  [Release assembly](../reports/rewrite-412-release-assembly.json)
  [Release bundle verification](../reports/rewrite-412-release-bundle-proof.log)
  [Signed development package verification](../reports/rewrite-412-dev-bundle-proof.log)
  [Retained signed app](../target/pdf-outline-candidate-411/dev/Cate%20Dev.app)
  [Signed Files result](../reports/native-window/run-ca5088f1b92ac02d/desktop-pdf.json)
  [First page](../reports/native-window/run-ca5088f1b92ac02d/pdf-first.png)
  [Last page](../reports/native-window/run-ca5088f1b92ac02d/pdf-scrolled.png)
  [Production broker authentication](../reports/rewrite-412-production-broker.log)
  [Workspace check](../reports/rewrite-412-workspace-check.log)

- Registered Skills previews revalidate their source after a failed fetch.
  The injected rate-limit fixture now verifies removal returns `Gone`, a
  changed ref returns `Conflict`, and the original rate-limit error reaches
  a still-current selection. Each case retains shared backoff. All 23
  skill catalog tests passed.
  [Skill catalog tests](../reports/rewrite-411-skill-tests.log)

- The signed macOS Editor probe kept a dirty draft visible when its watched
  parent moved. After a replacement directory arrived with a disjoint edit,
  the native Merge Changes control combined both edits. The probe verified
  the visible merge and preserved the exact bytes in both directories.
  [Native editor result](../reports/native-window/run-64528d0b657e12ce/desktop-editor-conflict.json)
  [Merged draft](../reports/native-window/run-64528d0b657e12ce/file-parent-merged.png)

- Browser Library binds each download removal control to its exact rendered
  prompt. A stale confirmation or cancellation leaves a newer prompt active,
  including when it refers to the same download. A current confirmation
  dispatches once. All five focused Browser Library tests passed. The
  signed native probe cancelled one prompt, confirmed a fresh prompt, and
  verified removal of the workspace copy and preservation of the export.
  [Browser Library tests](../reports/rewrite-410-browser-library-final.log)
  [Native Browser Library result](../reports/native-window/run-805a7528ab078753/desktop-browser-library.json)

- The bounded PDF.js worker repaired an embedded TrueType font and decoded
  its custom ToUnicode map in a 25 MiB PDF. A Node fixture verified the exact
  text and reconstructed font digest. The worker retained 459,062 raw PDF
  bytes at peak, with the font and map ranges fetched on demand. All 31
  focused PDF tests passed. The native fixture reproduced missing-glyph
  boxes. Its stricter window probe now requires three distinct letter
  bands and rejected that frame. An isolated PDF asset candidate enables
  outline painting for the large-document route. The staged worker verified
  both exact outlines. Headless Chrome drew the three distinct glyphs on
  each page through the exact candidate viewer, using 524,738 bytes in nine
  ranges. The signed app's compressed-image fixture still passed.
  [PDF worker tests](../reports/rewrite-410-pdf-final.log)
  [Native glyph refusal](../reports/rewrite-411-native-glyph-gate.log)
  [Outline candidate receipt](../reports/rewrite-411-outline-asset-receipt.json)
  [Outline worker tests](../reports/rewrite-411-pdf-final-replay.log)
  [Chrome Canvas result](../reports/rewrite-411-outline-chrome-canvas.json)
  [Signed image replay](../reports/native-window/run-c817a66086e84fc1/desktop-pdf.json)

- The signed development app previewed a 25 MiB PDF whose first and last
  pages contain Flate-compressed RGB images with PNG predictors and grayscale
  soft masks. The native probe verified the first page and toolbar, scrolled
  to the last page with the mouse wheel, and returned to Files with the
  original PDF bytes intact.
  [Native result](../reports/native-window/run-92b831b1e9ef1d35/desktop-pdf.json)
  [First page](../reports/native-window/run-92b831b1e9ef1d35/pdf-first.png)
  [Last page](../reports/native-window/run-92b831b1e9ef1d35/pdf-scrolled.png)
  [Fixture](../fixtures/pdf-viewer/native-compressed-pages.py)

- The bounded PDF.js worker decodes a Flate cross-reference stream and a
  compressed object stream across a range boundary in a 25 MiB PDF. It
  verified the page bounds, rotation, user unit, and extracted text. The
  page content range stayed unread until text extraction requested it. The
  worker retained 327,878 raw PDF bytes at peak across six reads including
  the bootstrap prefix. All 30 focused PDF tests passed.
  [PDF fixture tests](../reports/rewrite-409-pdf-tests.log)

- Two admitted editor clients saw the same missing-file state when the
  watched parent moved and the same conflict when it returned with external
  edits. Both retained the local draft and converged after explicit merge.
  The restart fixture verifies that reopening the exact missing path
  recovers the retained draft without recreating the file. All 25 text-buffer
  tests passed. The subprocess helper runs through the crash-recovery test.
  [Text-buffer suite](../reports/rewrite-409-text-buffers-final.log)
  [Repeated parent-recovery test](../reports/rewrite-409-editor-replay.log)

- The macOS release assembler accepts the exact bounded PDF host and the
  paired 407-asset manifest. The unsigned Apple Silicon bundle contains the
  release executable, 94 upstream archives, 26 patched Servo trees, 8
  standalone notices, and the PDF.js package files. Missing and mismatched
  PDF stages both fail before they publish an app. The release identity
  uses the Apple-team broker policy. Distribution signing and notarization
  remain separate gates.
  [Assembly receipt](../reports/rewrite-408-release-assembly.json)
  [Bundle verification](../reports/rewrite-408-release-bundle-proof.log)
  [Missing-stage refusal](../reports/rewrite-408-release-unpaired.log)
  [Asset mismatch refusal](../reports/rewrite-408-release-wrong-assets.log)
  [Assembler receipt tests](../reports/rewrite-408-servo-release-tests.log)
  [Desktop receipt test](../reports/rewrite-408-desktop-release-bin-test.log)
  [Production broker authentication](../reports/rewrite-408-production-broker.log)
  [Workspace check and inventory](../reports/rewrite-408-workspace-check.log)

- A 25 MiB PDF with a compressed image across a range boundary and a
  separately compressed alpha mask passed through the exact staged PDF.js
  worker. The fixture verified all 6,144 decoded RGBA pixels and a raw
  worker peak of 198,223 bytes. The image ranges stayed dormant until
  rendering requested them.
  [PDF fixture tests](../reports/rewrite-408-pdf-tests.log)

- Files opens a 25 MiB PDF in the signed macOS development app through the
  new compatibility 182 capture operation. The witness rendered the first
  page and toolbar glyph, scrolled to the last page with native wheel input,
  then closed the preview and verified the source bytes. It sampled peak
  RSS of 36 MiB for the runtime, 142 MiB for Desktop and 256 MiB for the
  browser host. The runtime tests verified immutable retry, cross-kind
  refusal, revocation, and the scoped 32 MiB PDF quota. The bounded dev
  stage pairs the exact host and asset manifest, and the bundle verifies
  all 94 upstream archives, 26 patched trees, and 8 standalone notices.
  [Signed PDF result](../reports/native-window/run-54e0439ee60f3e5d/desktop-pdf.json)
  [Memory samples](../reports/rewrite-407-native-large-memory.json)
  [Files integration tests](../reports/rewrite-407-files-tests.log)
  [Quota test](../reports/rewrite-407-pdf-quota.log)
  [Desktop sink test](../reports/rewrite-407-pdf-sink.log)
  [Source and signature verification](../reports/rewrite-407-bundle-proof.log)
  [Stock Browser window result](../reports/native-window/run-f28f31bd2b8fcbfa/desktop-browser-panel-dev.json)
  [Production broker authentication](../reports/rewrite-407-production-broker.log)
  [Workspace check and inventory](../reports/rewrite-407-workspace-check.log)

- The isolated bounded PDF candidate loaded the 407-asset stage in native
  Servo. The 25 MiB and 64 MiB fixtures rendered both pages after reading
  about 257 KiB each. The host rejected full and oversized range requests,
  and closing the capture revoked a paused reader. Across two runs at each
  size, the isolated process peaked between 206.1 and 206.7 MiB RSS. The
  ordinary small PDF and local Browser frame also passed. The signed Files
  path still needs its scoped large-capture operation.
  [Native memory results](../reports/rewrite-406-native-memory.json)
  [Small PDF probe](../reports/rewrite-406-native-small-pdf.log)
  [Local Browser frame](../reports/rewrite-406-browser-frame.log)
  [Asset tests](../reports/rewrite-406-bounded-assets-tests.log)
  [Pinned candidate audit](../reports/rewrite-406-servo-audit/audit.json)
  [Isolated host and notice digests](../reports/rewrite-406-host-candidate.json)
  [Workspace check and inventory](../reports/rewrite-406-workspace-check.log)

- The pinned PDF.js client, viewer, range transport and bounded worker now
  work together in a private Chrome fixture. A 26,215,367-byte document
  rendered the first and last page colors through five validated `206`
  responses, transferring 263,111 bytes. The worker retained 263,111 raw
  payload bytes and peaked at 65,536 in-flight range bytes. The viewer
  closed cleanly. The client and worker tests also verified abort during a
  held response and rejection of malformed ranges, budget failures, and
  whole-document operations. The signed Cate app's 8 MiB preview limit
  remains while Servo, Files capture and aggregate memory acceptance are
  pending.
  [Complete viewer result](../reports/rewrite-405-bounded-viewer-chrome.json)
  [Dedicated worker probe](../reports/rewrite-405-bounded-preview-chrome.json)
  [Client and worker tests](../reports/rewrite-405-bounded-preview-node.log)

- Native dev and release assembly accept the exact Servo native PDF pull
  source digest after the pinned eight-target audit. The staged host passed
  the routed XPC frame and title probes and rendered PDF scan pixels through
  IOSurface. The signed dev bundle verified 94 upstream archives, 26 patched
  source trees, 8 standalone notices, and the observed build notices. The
  Browser panel in that bundle rendered, repainted and scrolled a local page
  through wheel input. Files rendered the PDF toolbar glyph and first page,
  scrolled to the last page with native wheel input, then returned to Files
  and preserved the original bytes. Earlier graphical attempts timed out
  waiting for the PDF control. The fixture now seeds the PDF before app
  startup, checks its digest, and reports an early app exit. The app, host,
  and broker used ad-hoc signatures. The production fixture rejected ad-hoc
  use of the release identity.
  [Stage receipt](../reports/rewrite-404-stage-receipt.json)
  [Bundled source verification](../reports/rewrite-404-bundle-proof.log)
  [Native PDF host evidence](../reports/rewrite-404-native-pdf-mach.log)
  [Native PDF result](../reports/native-window/run-dda1dcdbf0c14372/desktop-pdf.json)
  [Native Browser result](../reports/native-window/run-e328a0b700e4e4a6/desktop-browser-panel-dev.json)
  [Production broker authentication](../reports/rewrite-404-production-broker.log)
  [Workspace check and inventory](../reports/rewrite-404-workspace-check.log)

- Two isolated large-PDF fixtures passed against PDF.js 6.5.438. The first
  opened a PDF with range-only transport and checked cancellation, exact
  response size, and concurrency limits. The second tested a chunk store
  that limits resident bytes and contiguous copies while sharing its
  storage across independent stream cursors. The viewer and worker manager
  still need to join these paths and measure total process memory.
  [Transport and worker tests](../reports/rewrite-404-pdf-leaf-fixtures.log)

- The private Servo pull overlay now connects JavaScript reads to the captured
  PDF file. The isolated host rendered the expected first frame of a local
  page. In a native offscreen WebView, PDF.js rendered all four scan colors
  with its dedicated worker. A paused full PDF reader caused zero payload
  reads while an independent eight-byte range finished. Four 64 KiB reads
  then reached JavaScript. Reader cancellation and AbortSignal settled
  without reading payload. Closing the capture caused the paused reader's
  next read to reject and the host denied a new request. The lock is unchanged
  and the pinned audit passed on all eight targets. The existing PDF limits
  stay in place pending large-document process memory acceptance.
  [Overlay replay](../reports/rewrite-403-native-overlay-replay.log)
  [Local first-frame probe](../reports/rewrite-403-servo-frame.log)
  [Native PDF probe](../reports/rewrite-403-native-pdf-cancellation.log)
  [Host tests](../reports/rewrite-403-host-tests-loopback.log)
  [Native origin probe](../reports/rewrite-403-native-pdf-origin.log)
  [Pinned candidate audit](../reports/rewrite-403-servo-audit/audit.json)
  [Replay instructions](../fixtures/servo-svg-alignment/pull-native.md)

- The isolated Servo overlay passes the demand endpoint through FetchThread
  and the resource thread in the response metadata of an opted-in fetch.
  The in-process replay verified one credited chunk at a time, cancellation
  during a blocked read through both the demand endpoint and the normal
  Fetch path, idle callback drop, length mismatch, terminal short input
  and the upstream buffered regression.
  [Pull replay](../reports/rewrite-402-net-replay-test.log)
  [Buffered regression](../reports/rewrite-402-net-replay-buffered.log)
  [Workspace check and inventory](../reports/rewrite-402-workspace-check.log)

- An isolated Servo Net overlay accepts response headers with a dormant
  exact-length body. Its locked fixture verified the 64 KiB credit ceiling,
  zero reads before demand, an independent response while the first body
  was paused, recovery of one outstanding read after canceling its waiter,
  terminal short reads, and source release after dropping a body. The
  normal Fetch path refused the new body and the upstream buffered test
  passed. JavaScript credit delivery and native PDF streaming remain open.
  [Servo Net replay](../reports/rewrite-401-net-replay-test.log)
  [Workspace check and inventory](../reports/rewrite-401-workspace-check.log)
  [Replay instructions](../fixtures/servo-svg-alignment/pull-interceptor.md)

- Desktop receives admitted PDFs into an unlinked device file, verifies the
  bulk transfer and PDF header, then streams the exact length to the browser
  host. The live fixture crossed two bulk windows and verified the captured
  header and tail after replacing the workspace file. It also checked
  invalid-header rejection, capture replacement and owner-only close.
  The host fixture verified partial-upload cancellation and the client
  fixture verified release of the exact fetch after sink completion. A
  fresh ad-hoc-signed app rendered the first and last PDF pages with native
  wheel input and returned to Files. The first graphical attempt timed out
  waiting for the preview control, then the same bundle passed on retry.
  The same bundle rendered, repainted and scrolled a local Browser page.
  [Native PDF result](../reports/native-window/run-03421a65bfe9e825/desktop-pdf.json)
  [Native Browser result](../reports/native-window/run-d39e622089c46d73/desktop-browser-panel-dev.json)
  [Live Desktop fixture](../reports/rewrite-400-desktop-pdf-runtime-final.log)
  [Host fixture](../reports/rewrite-400-host-tests.log)
  [Client ownership tests](../reports/rewrite-400-file-client.log)
  [Workspace check and inventory](../reports/rewrite-400-workspace-check.log)

- Observed Files reads copy the exact regular-file snapshot into an unlinked
  runtime file and publish it through the existing bounded bulk lane. The
  multi-window fixture verified the original SHA-256 after replacing the
  source and retiring the listing, then verified that release fenced the
  handle and exact retry. The confined copy test verified that source growth
  cannot write bytes past the requested bound. The live Desktop workspace
  fixture opened an observed snapshot through a separate browser host and
  verified the captured bytes after replacing the source.
  The graphical rerun stopped at preflight because the Mac console was locked.
  [Files suite](../reports/rewrite-399-files-serial.log)
  [Confined copy suite](../reports/rewrite-399-foundation.log)
  [Live Desktop workspace fixture](../reports/rewrite-399-desktop-pdf-runtime.log)
  [Workspace check and inventory](../reports/rewrite-399-workspace-check.log)
  [Native preflight](../reports/native-window/run-c5b6336d6a270650/preflight.json)

- The pinned PDF.js 6.5.438 range probe in Chrome rendered a page from a
  25,166,358-byte document after transferring 131,606 bytes. The dedicated
  worker retained a backing array equal to the document length after explicit
  garbage collection. Destroying a second load aborted its held range before
  the adapter supplied any body bytes to the worker. Servo response streaming
  and native cancellation need their own acceptance.
  [Range probe](../reports/rewrite-399-pdf-range-retention.json)

- Files opens a listed PDF in Cate's local preview through the shared isolated
  host. The pinned PDF.js stylesheet paints the toolbar controls with bundled
  SVGs. The ad-hoc-signed app test sampled the sidebar glyph and first page,
  sent a native wheel event and sampled the glyph and last page. Browse Files
  closed the preview and preserved the original bytes. The staged bundle
  verified all 405 PDF.js assets, and the same app rendered, repainted and
  scrolled a local page in the normal Browser panel. PDF captures are
  currently limited to 8 MiB.
  [Native PDF result](../reports/native-window/run-9d5dd7848bbb975a/desktop-pdf.json)
  [First page](../reports/native-window/run-9d5dd7848bbb975a/pdf-first.png)
  [Last page after scrolling](../reports/native-window/run-9d5dd7848bbb975a/pdf-scrolled.png)
  [Browser window result](../reports/native-window/run-640a84e69ef3e284/desktop-browser-panel-dev.json)
  [Pinned candidate audit](../reports/rewrite-398-servo-audit/audit.json)
  [Stage receipt](../reports/rewrite-398-servo-stage-receipt.json)
  [Workspace check](../reports/rewrite-398-workspace-check.log)

- The Desktop browser, Files, PDF pane and browser worker tests passed.
  The inventory maps 411 of 3,288 legacy scenarios. The latest mappings
  cover HTTP and HTTPS loopback routing with the original origin and port,
  and refusal of non-loopback destinations before the connector can dial.
  [Loopback routing test](../reports/rewrite-tunnel-routing.log)
  [Connector refusal test](../reports/rewrite-397-browser-runtime.log)
  [Inventory](../reports/rewrite-412-inventory.log)
  [Kiro caption test](../reports/rewrite-411-kiro-title.log)
  [Workspace presence test](../reports/rewrite-410-presence-final.log)
  [Grok conversation test](../reports/rewrite-warning-delivery-grok-final.log)
  [Content search test](../reports/rewrite-history-search-search.log)
  [Signed Files merge](../reports/native-window/run-fae98a1c2d95f4e3/desktop-files.err)
  [Runtime merge test](../reports/rewrite-389-text-buffers.log)
  [Workspace check and inventory](../reports/rewrite-412-workspace-check.log)
  [Browser routing tests](../reports/rewrite-394-browser.log)
  [Desktop browser tests](../reports/rewrite-397-browser-runtime.log)
  [PDF pane tests](../reports/rewrite-397-pdf-pane.log)
  [Directory client suite](../reports/rewrite-399-directory-client.log)
  [Runtime Files suite](../reports/rewrite-399-files-serial.log)
  [Native Save As confirmation](../reports/native-window/run-c0e2c1e3e3478911/desktop-files.err)
  [Markdown link routing](../reports/rewrite-native-pages-markdown-worker-final.log)

- The isolated host serves native PDF frames on the private control lane.
  The ad-hoc-signed macOS broker fixture imported the scan colors from a real
  IOSurface, observed `Busy` until release after close, rejected the retired
  token, and rendered a replacement at a fresh generation. It observed zero
  workspace connector requests. The same audited candidate passed the routed
  Browser scroll fixture and both native PDF probes.
  [PDF frame and lifecycle test](../reports/rewrite-396-servo-pdf-mach.log)
  [Native viewer and close test](../reports/rewrite-396-servo-viewer.log)
  [Browser scroll test](../reports/rewrite-396-servo-scroll.log)
  [Candidate audit](../reports/rewrite-396-servo-audit/audit.json)

- The Desktop workspace PDF regression refused a close from a sibling client
  sharing the same browser host. The capture stayed readable for its owner,
  who could still close it after disconnecting. The pinned workspace check
  passed with 396 of 3,288 legacy scenarios mapped, including the terminal
  parser's Unicode and attribute behavior across byte boundaries.
  [Live workspace PDF test](../reports/rewrite-396-desktop-pdf-runtime.log)
  [Workspace check and inventory](../reports/rewrite-396-workspace-check.log)

- The audited Servo candidate rendered the pinned PDF.js viewer and a
  captured scan in a native offscreen WebView. PDF.js started a dedicated
  worker and produced all four expected canvas colors. The document route
  returned `206` with `Content-Range: bytes 0-7/709` and the exact PDF header.
  The origin probe also read back the painted marker after a module worker
  and its import ran. It denied inline script, unrelated origins, unlisted
  paths and mismatched request destinations. All four audit checks passed on
  the eight release targets.
  [PDF.js viewer probe](../reports/rewrite-395-servo-viewer-native.log)
  [Origin and worker probe](../reports/rewrite-395-servo-origin-final.log)
  [Candidate audit](../reports/rewrite-395-servo-audit/audit.json)

- An editor watch or capture reporting `Gone` for the current clean buffer
  retires the view and preserves its last text as read-only. This includes
  read-only previews with a refresh queued. Stale replies and pending local
  work preserve their existing state. All 54 native-feature editor tests
  passed, including the Markdown link test for anchors, `mailto:` and
  `javascript:` that now covers its pinned legacy scenario. The workspace
  check and pinned audit passed with 395 of 3,288 scenarios mapped.
  [Editor tests](../reports/rewrite-395-editor.log)
  [Workspace check and inventory](../reports/rewrite-395-workspace-check.log)

- The isolated browser host separates authorized PDF resource reads from pipe
  framing. Both subprocess PDF tests passed against the verified 405-asset
  stage, covering range reads, stale origins, changed assets and cleanup of a
  partial upload.
  [PDF resource tests](../reports/rewrite-394-pdf-host.log)
  [PDF asset verification](../reports/rewrite-394-pdf-assets.log)
  [Servo probe](../fixtures/pdf-viewer/README.md)

- Double-click selection resolves wide-character padding to its glyph before
  checking word boundaries. Wide whitespace and concealed glyphs now stop the
  selection on the same line and across a wrap. All eight terminal selection
  tests passed with the native desktop feature enabled.
  [Terminal selection tests](../reports/rewrite-394-terminal.log)

- The legacy default search exclusion scenario now maps to two engine tests
  covering hidden content, project exclusions and nested ignore rules. The
  workspace check passed against the pinned advisory snapshot with 394 of
  3,288 legacy scenarios mapped.
  [Search tests](../reports/rewrite-history-search-search.log)
  [Workspace check and inventory](../reports/rewrite-394-workspace-check.log)

- Desktop can capture a PDF using the directory page that identified it. A
  private runtime fixture atomically replaced the file with identical bytes,
  refused the stale page before launching the browser host, then admitted a
  fresh page and read its exact PDF range through the audited host binary.
  The pinned 405-asset viewer stage passed verification.
  [PDF workspace and host test](../reports/rewrite-393-pdf-workspace-final.log)
  [PDF asset check](../reports/rewrite-393-pdf-assets.log)

- A terminal drag ending on wide-character wrap padding now highlights the
  visible glyph that the copy operation includes. A wrap pad whose glyph is
  outside the observed frame cannot extend the selection. All seven terminal
  selection tests passed.
  [Terminal selection tests](../reports/rewrite-393-terminal-selection.log)

- The legacy Markdown preview and source toggle map to the Desktop editor
  session and signed macOS Files tests. The pinned workspace audit passed
  with 393 of 3,288 legacy scenarios mapped.
  [Markdown preview session test](../reports/rewrite-392-files.log)
  [Graphical Files test](../reports/native-window/run-64a51be46af07ea1/desktop-files.err)
  [Workspace check and inventory](../reports/rewrite-393-workspace-check.log)

- A pinned source replay ran PDF.js's original worker URL selection in Node.
  `cate-pdf` selected a blob wrapper and the HTTPS same-origin control selected
  the worker module directly. The replay checked the reviewed Servo origin,
  worker fetch and response interception source and rejected a modified
  archive. Native origin and response policy still need runtime acceptance.
  [PDF origin replay](../reports/rewrite-pdf-origin-replay.json)
  [Archive rejection](../reports/rewrite-pdf-origin-negative.log)

- When the current first open returns Gone for a selected file, Desktop
  returns to Files, drops the stale page and requests a new listing. A late
  reply from another attachment and a reply on an existing buffer keep
  their existing editor handling. All 30 editor-session and 13 Files-session
  tests passed.
  [Editor session tests](../reports/rewrite-392-editor.log)
  [Files session tests](../reports/rewrite-392-files.log)

- Terminal wheel input discards fractional movement when the painted grid
  changes. All seven pointer tests passed, including PTY reports and local
  scrollback across two different grid geometries.
  [Terminal pointer tests](../reports/rewrite-392-terminal.log)

- The complete pinned PDF.js viewer rendered an image page in headless
  Chromium using responses from the audited browser host's private PDF
  channel. The fixture's loopback bridge loaded the viewer toolbar and a
  dedicated worker, sampled the rendered canvas, checked a `206` range response,
  and confirmed that closing the origin retired the document. Servo's opaque
  `cate-pdf` origin still needs to satisfy PDF.js worker startup and the native
  response policy before on-screen acceptance.
  [Full-viewer fixture result](../reports/rewrite-pdf-full-viewer.json)

- The legacy editor Save shortcut maps to the signed macOS Files probe that
  sent Command-S to the focused dirty editor and verified the exact file
  bytes. The workspace check and pinned audit passed with 392 of 3,288
  legacy scenarios mapped.
  [Graphical Save shortcut](../reports/native-window/run-ffc7b2d142ad7c17/desktop-files.err)
  [Workspace check and inventory](../reports/rewrite-392-workspace-check.log)

- Opening the exact path of a deleted file recovers a retained draft when
  its confined parent still exists. Private runtime tests verified the
  same draft and revision after restart, refusal of a replacement dangling
  link, and recreation only after an explicit save. The existing Desktop
  Drafts catalog regression also passed.
  [Missing-path recovery test](../reports/rewrite-391-missing-draft.log)
  [Desktop Drafts catalog test](../reports/rewrite-391-catalog.log)

- Terminal tracking sends the matching mouse release when Command or Fn is
  added after a press that went to the PTY. All six pointer tests passed,
  including exact SGR bytes with Control held, release outside the grid,
  and duplicate suppression.
  [Terminal pointer tests](../reports/rewrite-391-terminal-pointer.log)

- The offline PDF.js probe stages 405 pinned assets twice and exercises a
  text page and an image-only page in a real module worker. Headless Chromium
  decoded and checked four canvas color samples from the image page. Native
  Servo PDF rendering remains pending.
  [Offline PDF probe report](../reports/rewrite-pdf-scanned.json)

- The legacy deleted-file recovery case maps to the signed macOS Files
  probe. It verified that Recreate File wrote the exact visible draft and
  returned the editor to its saved state. The inventory maps 391 of 3,288
  legacy scenarios. The pinned workspace audit passed.
  [Graphical recreation evidence](../reports/native-window/run-64a51be46af07ea1/desktop-files.err)
  [Workspace check and inventory](../reports/rewrite-391-workspace-check.log)

- Reopening a clean file after an external invalid UTF-8 write replaces the
  old buffer with a bounded read-only preview in one checkpoint. The old
  watch and save handle report Gone. The private runtime fixture verified
  the preview after restart and confirmed that a pending save still opens
  its frozen buffer.
  [Clean buffer replacement RPC test](../reports/rewrite-390-reopen.log)

- When disk text becomes unavailable after a conflict, Desktop Save As can
  create a new copy of the retained draft. The runtime fixture verified the
  copy's exact bytes and preserved the invalid source bytes. A settled older
  view that receives Gone becomes read-only and offers close and reopen.
  All 29 editor-session and 12 Files-session tests passed.
  [Save As RPC test](../reports/rewrite-390-save-copy.log)
  [Editor session tests](../reports/rewrite-390-editor-session.log)
  [Files session tests](../reports/rewrite-390-files-session.log)

- The legacy canvas-mount smoke test maps to the signed workspace-window
  probe that captured the canvas and both fixture panels. The rebuilt
  inventory maps 390 of 3,288 legacy scenarios. The pinned workspace audit
  passed.
  [Signed workspace window](../reports/native-window/run-97de698861221210/desktop-workspace.json)
  [Workspace check and inventory](../reports/rewrite-390-workspace-check.log)

- The native terminal startup probes record launch admission, the receipt,
  canvas demand, both catalogs and the first screen. In a fresh signed
  Cate Dev app the trace reached a writable frame, then the graphical OSC 8
  probe retired a stale click and opened the exact fresh loopback address.
  The earlier startup stall did not reproduce in this run.
  [Terminal startup trace](../reports/native-window/run-2b98f7b279ffaa33/probe.log)
  [Graphical terminal result](../reports/native-window/run-2b98f7b279ffaa33/desktop-terminal-link.json)

- Desktop requests both terminal catalogs when it receives a successful shell
  launch in the current runtime epoch. A private Unix-socket regression
  verified the running terminal and its input capability before a canvas
  refresh. All 36 document-session tests passed. The cause of the earlier
  graphical startup stall remains unknown.
  [Terminal launch receipt test](../reports/rewrite-389-terminal-receipt.log)
  [Document-session tests](../reports/rewrite-389-document-session.log)

- A dirty draft can reopen on its original path after an external write makes
  the disk file invalid UTF-8. A second client and a restarted runtime see the
  same buffer, revision and saved baseline with disk text marked unavailable.
  The save refused to overwrite the invalid bytes. After the original bytes
  were restored, the same save request committed the draft. The original
  read-only preview test and all 24 text-buffer integration tests passed.
  [Draft recovery RPC test](../reports/rewrite-389-draft.log)
  [Read-only preview RPC test](../reports/rewrite-389-preview.log)
  [Text-buffer integration tests](../reports/rewrite-389-text-buffers.log)

- The legacy image-preview scenario now maps to the Files and worker tests
  that verify exact decoded image bytes without allocating a text editor.
  The inventory contains 389 replacement scenarios.
  [Workspace check and inventory](../reports/rewrite-389-workspace-check.log)

- On macOS 15.2 and later, the Browser first-frame failure probe can compare
  the failed window capture with the same unobstructed foreground screen
  region. It verifies the exact Cate window and page before and after capture
  and records only whether the palette matches. The full Swift probe
  typechecked. The diagnostic has no graphical failure sample yet.
  [Swift probe typecheck](../reports/rewrite-browser-first-frame-screen-typecheck.log)

- Returning from a workspace to Welcome gives an admitted read-only preview
  close up to two seconds to finish on its original connection. A Desktop
  worker fixture started a private local engine, returned to Welcome, converted
  the file to UTF-8, and reopened it as editable. A connection loss can still
  interrupt the close.
  [Desktop worker integration test](../reports/rewrite-388-worker-final.log)
  [Files session tests](../reports/rewrite-388-files-session.log)

- The Browser URL inventory maps the legacy absolute HTTP(S) case to the
  shared address classifier test. The inventory now maps 388 of 3,288
  scenarios. The workspace check and pinned dependency audit passed.
  [Workspace and inventory check](../reports/rewrite-388-final-check.log)

- The macOS terminal link probe uses an isolated shell to replace an OSC 8
  link between Command-mousedown and mouseup. It requires the stale gesture
  to leave the terminal active and a fresh click to open the exact loopback
  address in the same Cate window. The complete Swift probe typechecked, and
  the shell emitted all three expected link records on a real PTY.
  The graphical run passed both gestures in an ad-hoc-signed Cate Dev app.
  One earlier run stayed on Waiting for terminal after Start Shell.
  [Swift probe typecheck](../reports/rewrite-terminal-link-native-swift.log)
  [PTY link replacement](../reports/rewrite-terminal-link-native-pty.log)
  [Graphical terminal result](../reports/native-window/run-21c936c6fc32bddb/desktop-terminal-link.json)
  [Earlier terminal startup timeout](../reports/native-window/run-23c561d4b94b2a6f/window.png)

- The graphical Browser probe now records whether the exact foreground Cate
  window still exposes Loading or Retry in Accessibility when the first
  screenshot fails. It preserves the screenshot error and keeps the page
  identity in scope throughout the inspection. A fresh ad-hoc Cate Dev run
  painted the initial page, its JavaScript repaint and the view after 860
  pixels of native scrolling. The failure diagnostic did not trigger in
  that run.
  [Swift probe typecheck](../reports/rewrite-browser-first-frame-ax-typecheck.log)
  [Graphical Browser result](../reports/native-window/run-efc3d36505c79ead/desktop-browser-panel-dev.json)

- Closing a Desktop read-only preview lets an active Drafts request finish
  first. If a disk refresh advances the preview version, Desktop observes the
  same buffer and retries the close once on the original attachment. The
  admitted RPC fixture verified the stale close refusal, the successful close
  at the refreshed version, and a writable reopen after UTF-8 conversion.
  All 12 Files-session and 27 editor-session tests passed.
  [Admitted macOS RPC fixture](../reports/rewrite-next-387-files-native.log)
  [Files session tests](../reports/rewrite-next-387-desktop-files.log)
  [Editor session tests](../reports/rewrite-next-387-desktop-editor.log)

- Terminal OSC 8 Command-click binds the press and release to the same panel,
  screen cursor, grid and link. Terminal output between mouse-down and
  mouse-up can retire that gesture. All seven terminal link tests passed.
  [Terminal link tests](../reports/rewrite-next-387-terminal-final.log)

- The legacy folder-row OS drop case maps to the signed macOS AppKit probe.
  It verified the copy result, the exact bytes in the target folder and the
  imported file's visible row. The inventory now maps 387 of 3,288 scenarios.
  [Signed folder-drop result](../reports/native-window/run-17041cef626b89b6/desktop-file-drop.json)
  [Inventory verification](../reports/rewrite-next-387-inventory-final.log)
  [Workspace check and pinned audit](../reports/rewrite-next-387-final-check.log)

- Non-UTF-8 files open as bounded read-only text previews. The workspace
  runtime tracks the original disk bytes and refuses edit, Save, Save As
  and save reconciliation. The admitted local RPC fixture verified that
  the Latin-1 bytes and read-only mode survive restart, and that a close
  and reopen after UTF-8 conversion creates a writable buffer. Desktop
  keeps the preview read-only through reconnect and drains an admitted
  close reply before the next editor takes the command slot. A disconnect
  before the close reaches its runtime can leave the preview retained.
  All 27 Desktop editor-session and 10 Files-session tests passed.
  [Runtime RPC fixture](../reports/rewrite-readonly-files-rpc.log)
  [Desktop editor session tests](../reports/rewrite-readonly-desktop-editor.log)
  [Desktop Files session tests](../reports/rewrite-readonly-desktop-files.log)
  [Workspace check and inventory](../reports/rewrite-readonly-final-check.log)

- Newly opened UTF-8 files expose logical editor text and preserve a
  leading byte-order marker on disk. Save As and its interrupted
  reconciliation use the source file's encoding. The signed format-4
  text registry persists that encoding. The format-3 fixture restores
  the original offsets, history, and prepared save. All 44 focused
  tests passed, and the legacy BOM case is mapped.
  [Text-buffer integration tests](../reports/rewrite-editor-bom.log)
  [Text-buffer recovery tests](../reports/rewrite-editor-bom-owner.log)
  [Workspace check and inventory](../reports/rewrite-bom-final-check.log)

- Runtime startup reserves space for a missing workspace directory and
  activity lock before binding its endpoint. Existing registrations can
  restart at either exact capacity limit. The 11 Unix socket recovery tests
  passed on macOS, including refusal of new startup without creating an
  activity lock or workspace directory.
  [Registry capacity and recovery tests](../reports/rewrite-registry-capacity.log)

- Terminal Copy Selection checks the displayed panel, screen revision,
  viewport, and range when the action starts and when the clipboard reply
  arrives. All six Desktop terminal selection tests passed.
  [Terminal selection tests](../reports/rewrite-terminal-copy-scope.log)

- Open Copy is bound to the save receipt displayed by the editor and its
  current file connection. A later save or attachment replacement retires
  the earlier action. All 26 editor-session and nine Files-session tests
  passed.
  [Editor session tests](../reports/rewrite-saved-copy-editor.log)
  [Files session tests](../reports/rewrite-saved-copy-files.log)

- An admitted content search scoped to a workspace link into a private
  external directory returns a typed `Gone` refusal and emits zero rows.
  The same fixture still streams the 12 expected workspace matches. This
  replaces the legacy external-scope refusal case. The inventory also
  maps the permanent `.git` scope exclusion with ignore rules disabled,
  bringing the verified replacement count to 382.
  [Admitted search fixture](../reports/rewrite-search-external-scope.log)
  [Permanent `.git` exclusion](../reports/rewrite-history-search-search.log)
  [Workspace check and inventory](../reports/rewrite-headless-final-check.log)

- The title-capable Servo candidate passed the pinned eight-target audit.
  Its offscreen probe matched the expected 64 × 64 frame and title. The
  private XPC fixture matched two page titles and both sets of Metal pixel
  samples. The reviewed stage includes the verified corresponding source
  and notices. It is the default host for
  `cargo xtask dev --native --fresh`. The fresh ad-hoc app showed the
  initial and script-updated title with one document request and one
  History visit. A second default bundle rendered, repainted, and scrolled
  the local page with 860 physical wheel pixels. A private bundle with the
  same host recorded the final redirect destination once. The previous
  History stage is retained at `target/servo-dev-stage-before-titles`.
  [Candidate audit](../reports/rewrite-live-title-servo-audit/audit.json)
  [Stage receipt](../reports/rewrite-live-title-servo-stage-receipt.json)
  [XPC and offscreen frame evidence](../reports/rewrite-live-title-servo-stage-frame.log)
  [Default native title probe](../reports/native-window/run-20e3b21e2e9df1bb/desktop-browser-panel-dev.json)
  [Default native scroll probe](../reports/native-window/run-2eecff1697914f07/desktop-browser-panel-dev.json)
  [Native redirect probe](../reports/native-window/run-e6e9e47c76c21914/desktop-browser-panel-dev.json)

- The foreground Browser can report admitted titles through the leased
  page-driver connection. The runtime uses a reserved document author,
  preserving the user's edit counter. The runtime suite verifies lease
  ownership, stale revisions, title bounds, clearing, unchanged values, and
  the following user edit. A paused-clock fixture aborts the document owner
  after the title event and before its persistence flush. The replacement
  owner recovers the durable document, and the client replays the queued user
  edit with its original operation key. The workspace check passed with
  380 legacy scenario replacements.
  [Runtime Browser tests](../reports/rewrite-live-title-runtime.log)
  [Title rollback and user edit replay](../reports/rewrite-title-crash-recovery.log)
  [Desktop Browser tests](../reports/rewrite-live-title-worker.log)
  [Workspace check and inventory](../reports/rewrite-live-title-check.log)

- The native ad-hoc Browser records one History visit for the final
  document after a foreground link navigation, including an HTTP redirect.
  The direct-link and redirect fixtures each saw two visits, one for the
  original page and one for the linked destination. The redirect fixture
  saw zero visits for the intermediate URL. A replaced canvas demand waits
  for its own accepted frame before the worker records a visit. The
  address, repaint, scroll, and truncated-response regression passed
  again in a fresh ad-hoc bundle.
  [Native direct-link fixture](../reports/native-window/run-27d35b48cf53cb16/desktop-browser-panel-dev.json)
  [Native redirect fixture](../reports/native-window/run-f3ae0958376701ed/desktop-browser-panel-dev.json)
  [Native History and scroll regression](../reports/native-window/run-d02108f28acf7fa0/desktop-browser-panel-dev.json)
  [Desktop Browser tests](../reports/rewrite-link-history-browser.log)
  [Workspace check and pinned audit](../reports/rewrite-link-history-check.log)

- The coverage inventory maps the legacy bare-word URL classification
  case to the desktop address classifier test.
  [Workspace check and inventory](../reports/rewrite-link-history-check.log)

- The native ad-hoc Browser records one History visit for a confirmed local
  address submission after the isolated host reports a successful document
  load and the owning canvas accepts its frame. The fixture verified the
  initial, repainted, and scrolled page, then rendered a truncated response
  and confirmed the original visit count stayed at one. The canvas wakes
  its window to redraw accepted frames and discards copies whose demand is
  retired.
  The same fixture passed with `cargo xtask dev --native --fresh` and the
  default verified stage. The previous stage is at
  `target/servo-dev-stage-before-history`.
  [Native History and scroll fixture](../reports/native-window/run-58f7b12df5618aa7/desktop-browser-panel-dev.json)
  [Native frame trace](../reports/native-window/run-58f7b12df5618aa7/desktop-browser-panel-dev.err)
  [Desktop Browser tests](../reports/rewrite-history-product-browser-final.log)
  [Workspace check and pinned audit](../reports/rewrite-history-product-check-final.log)

- The isolated Servo History host passed the pinned audit on all eight
  release targets. Its real 64 × 64 loopback frame matched both expected
  colors. The probe distinguished the complete document from a disconnect
  before headers and a truncated body. The HTTP loader now reports body
  read failures to the parser and retires failed cache entries. Exact
  corresponding-source replay covers the five History trees, including
  Servo Net.
  [Pinned audit](../reports/rewrite-history-candidate-final-audit/audit.json)
  [Offscreen frames and load outcomes](../reports/rewrite-history-integrated-frame.log)
  [Corresponding source evidence](../reports/rewrite-history-candidate-source-evidence.json)
  [XPC stage frames](../reports/rewrite-history-integrated-stage-frame.log)
  [Reviewed stage receipt](../reports/rewrite-history-integrated-stage-receipt.json)

- A Browser tab opened from the current view takes focus when the view sees
  the tab ID allocated by its exact workspace edit. Intermediate document
  updates preserve the current selection. A peer can open the same address
  without taking that view's focus. The intent survives temporary loss of
  layout controls in the same workspace epoch. Explicit selection, a newer
  queued open, or a different epoch retires it. All 31 document projection
  tests and 35 desktop Browser tests passed. A fresh ad-hoc bundle passed
  the full native Browser Library fixture twice, including New Tab, and
  captured the initial, repainted, and scrolled states of a local page. The
  follow-up build with the reconnect fix passed New Tab in both native runs
  and rendered and scrolled the local page again. The full Library runs on
  that build timed out later at the Compact viewport and History controls.
  [Document projection tests](../reports/rewrite-browser-open-client.log)
  [Desktop Browser tests](../reports/rewrite-browser-open-final-desktop.log)
  [Workspace check and pinned audit](../reports/rewrite-browser-open-check.log)
  [First native Library pass](../reports/native-window/run-10e106d5da79064d/desktop-browser-library.err)
  [Second native Library pass](../reports/native-window/run-7469f96842a75da3/desktop-browser-library.err)
  [Later viewport timeout](../reports/native-window/run-56a0a85649c4f8a5/desktop-browser-library.err)
  [Later History timeout](../reports/native-window/run-bbab9ebead15494b/desktop-browser-library.err)
  [Native render and scroll](../reports/native-window/run-f1f233760243def2/desktop-browser-panel-dev.json)

- The isolated Servo History candidate carries the main-document HTTP
  outcome for the current top-level pipeline. Its source replay verified
  both patch digests and retained every routed package version and dependency
  edge. The baseline and candidate loopback harnesses passed five tests,
  including responses closed before headers and truncated response bodies.
  [Candidate and verification commands](../fixtures/servo-svg-alignment/release-source-evidence.md#main-document-outcome-candidate)
  [Source replay](../reports/rewrite-servo-main-resource-source.log)
  [Loopback tests](../reports/rewrite-servo-main-resource-loopback-native.log)

- Browser Library Open uses the exact displayed bookmark or history row.
  The runtime fixture rejects an action sent from another section, an
  action from a replaced History list containing the same address, and a
  proposed edit with a different address. Current rows still create panels
  and open tabs after runtime confirmation. All four Browser session tests
  and three Browser Library view tests passed.
  [Browser session tests](../reports/rewrite-library-rows-session.log)
  [Browser Library view tests](../reports/rewrite-library-rows-view.log)
  [Workspace check and pinned audit](../reports/rewrite-library-rows-check.log)

- A fresh ad-hoc Mac development app rendered a private loopback page,
  repainted it, and scrolled it with 860 wheel pixels. The full native
  Browser Library fixture passed on an awake console, including both row
  opens and a download export. An earlier run confirmed the New Tab edit
  and timed out waiting for its displayed address. The intervening retry
  stopped at graphical preflight because the display was asleep.
  [Native Browser render and scroll](../reports/native-window/run-563b2e5e38192b02/desktop-browser-panel-dev.json)
  [Passing Library probe](../reports/native-window/run-81373b5640b39be8/desktop-browser-library.err)
  [Earlier New Tab timeout](../reports/native-window/run-00305e08314c619d/desktop-browser-library.err)
  [Retry preflight](../reports/native-window/run-e1ea0e5891f92550/preflight.err)

- The editor retries a busy Save As only while the original file attachment,
  revision, disk baseline, and next save operation remain current. An
  intervening draft or save retires the request. All 25 editor session tests
  passed.
  [Editor session tests](../reports/rewrite-library-rows-editor.log)

- The coverage inventory maps the legacy Markdown image-resolution case to
  the desktop preview regression. Web and inline data images stay
  outside the local workspace path resolver.
  [Passing preview regression](../reports/rewrite-library-rows-preview.log)

- The ad-hoc macOS Browser waited on a held local response, showed Retry,
  and displayed the original document after a single HTTP request. The
  fixture waits through most of the render timeout before polling the
  Accessibility tree and detects early app exit directly. In an earlier run
  with continuous polling, the window closed after about ten seconds.
  The final bundle also passed the native repaint and scroll fixture.
  [Native Retry](../reports/native-window/run-ebc1e8bf68f01c00/desktop-browser-panel-dev.json)
  [Native scroll](../reports/native-window/run-f3a3b4515665417c/desktop-browser-panel-dev.json)
  [Workspace and pinned audit](../reports/rewrite-native-retry-check.log)

- Undo and Redo retry a busy response only while their original file
  attachment and settled head are current. The editor regression covers
  peer recapture and an intervening local draft. All 24 editor session
  tests passed. The inventory also maps the legacy minimal replacement
  scenario to the passing scalar-boundary and no-op edit regressions.
  [Editor tests](../reports/rewrite-native-retry-editor.log)
  [Text replica tests](../reports/text-three-way-test.log)

- The Browser canvas exposes its loading status to Accessibility and offers
  Retry when the worker reports a failed first frame. Retry renews the
  viewport demand for the same tab and navigation. The Browser tests
  verify that a retired failure or Retry action cannot affect the current
  page. The ad-hoc macOS fixture passed normal render, repaint and scroll.
  [Canvas tests](../reports/rewrite-browser-feedback-canvas-final.log)
  [Worker tests](../reports/rewrite-browser-feedback-worker.log)
  [Native scroll](../reports/native-window/run-e7645d5e5df23e1a/desktop-browser-panel-dev.json)

- Desktop binds Undo and Redo to the settled file attachment and head
  observed by the toolbar or keyboard action. It rejects queued actions
  superseded by a peer edit, and old actions remain retired after reconnect.
  All 24 editor session tests passed.
  [Editor session tests](../reports/rewrite-browser-feedback-editor.log)

- The legacy blank launch-prompt scenario is mapped to the passing Rust
  model test for provider launch arguments. The inventory now has 376
  declarations with replacements.
  [Provider model suite](../reports/agent-foundation-model.log)
  [Current inventory and workspace checks](../reports/rewrite-browser-feedback-check.log)

- Desktop retries an unavailable Browser snapshot once on the same
  authenticated control pipe with the same request. Busy leaves the pipe
  open and consumes no frame sequence. Seven frame-client and eight
  Browser worker tests passed, including the bounded retry and recovery.
  The ad-hoc macOS app displayed the initial, repainted and scrolled pixels
  from one local document in the native Browser fixture.
  [Frame client tests](../reports/rewrite-page-recovery-browser.log)
  [Browser worker tests](../reports/rewrite-page-recovery-worker.log)
  [Native Browser fixture](../reports/native-window/run-057288995bdc6847/desktop-browser-panel-dev.json)
  [Workspace and pinned audit](../reports/rewrite-page-recovery-check-final.log)

- Desktop binds rendered Find Replace and Replace All to the current file
  attachment. The reconnect regression rejects queued and delayed actions
  from the retired attachment even when the file contents and head are
  unchanged. All 23 editor session tests passed.
  [Editor session tests](../reports/rewrite-page-recovery-editor.log)

- The pinned legacy mDNS hint scenario is mapped to `test-native --bonjour`.
  Its passing macOS fixtures resolve the matching endpoint and exclude an
  unrelated advertisement. The source replay verified 3,288 declarations
  across 543 files, and the rebuilt validator accepted the mapping.
  [Legacy mDNS inventory](../reports/rewrite-mdns-legacy-inventory.log)
  [Current inventory validation](../reports/rewrite-page-recovery-inventory.log)

- The routed Browser host keeps painting internally during load. If the
  matching URL finishes loading without a new frame notification, it
  requests Servo's display-list readiness before exporting a surface. All
  13 host tests passed, and the isolated XPC fixtures captured real scroll,
  repaint and linked-page pixels. The rebuilt host is the default dev
  stage, with the same pinned dependency graph and reviewed source inputs.
  The final ad-hoc native app captured initial, repainted and scrolled
  pixels from one local document. The probe reacquires its own window
  before observing each pixel state.
  [Host tests](../reports/rewrite-first-frame-host-verified-unit.log)
  [Isolated scroll](../reports/rewrite-first-frame-verified-scroll.log)
  [Isolated repaint](../reports/rewrite-first-frame-verified-repaint.log)
  [Isolated navigation](../reports/rewrite-first-frame-verified-navigation.log)
  [Native Browser scroll](../reports/native-window/run-08fd791cc6cb4958/desktop-browser-panel-dev.json)
  [Pinned audit](../reports/rewrite-first-frame-pinned-audit/audit.json)
  [Workspace checks](../reports/rewrite-first-frame-workspace-check.log)
  [Broker authentication](../reports/rewrite-first-frame-broker-auth.log)
  [Stage receipt](../reports/rewrite-first-frame-stage-receipt.json)

- Desktop binds Reload, Keep and Merge conflict actions to the file
  attachment that produced them. An unchanged recapture rejects old disk
  and shared-draft actions after reconnect. All 22 editor session tests
  passed, including the regression that accepts the current actions.
  [Editor session tests](../reports/rewrite-first-frame-editor-final.log)

- The legacy local-workspace startup scenario is mapped to the signed
  macOS workspace probe with a private runtime. The extraction replay
  verified 3,288 declarations across 543 files.
  [Legacy inventory replay](../reports/rewrite-first-frame-legacy-smoke-inventory.log)

- Desktop preserves Browser focus when a new viewport size replaces the
  frame for the same page. It retires the previous input token and accepts
  new input only against the newly painted generation. The Browser canvas
  regression also covers an unfocused resize, a missing viewport and a
  replacement page. All 10 Browser canvas and eight Browser worker tests
  passed. The viewport transition was exercised in the canvas unit test.
  [Browser canvas tests](../reports/rewrite-browser-resize-unit.log)
  [Browser worker tests](../reports/rewrite-browser-resize-worker.log)
  [Native keyboard form](../reports/native-window/run-a6d8ecd7fa2a8134/desktop-browser-panel-dev.json)
  [Isolated host scroll](../reports/rewrite-browser-resize-isolated-scroll.log)
  [Isolated host repaint](../reports/rewrite-browser-resize-isolated-repaint.log)
  [Workspace and pinned dependency checks](../reports/rewrite-browser-resize-check.log)

- Desktop binds rendered Recreate, Save As and overwrite review actions to
  the file attachment that produced them. An unchanged recapture after
  reconnect rejects the old intents and accepts fresh ones against the
  retained draft. All 21 editor session tests passed.
  [Editor session tests](../reports/rewrite-browser-resize-editor.log)

- The macOS Browser receives the characters provided by AppKit for
  ordinary printable key events. The native dev app focused a local form,
  inserted ASCII and `é` in order, removed the final character with
  Backspace, and submitted with Enter. The page verified the exact edit
  sequence and value in a single document. The native Terminal Kitty
  press and release fixture also passed.
  [Native Browser keyboard test](../reports/native-window/run-b8e9bf33a40867e7/desktop-browser-panel-dev.json)
  [Native Terminal keyboard test](../reports/native-window/run-0182750ab66fd619/desktop-terminal-keyboard.json)
  [Workspace and pinned dependency checks](../reports/rewrite-browser-unicode-check.log)

- Desktop retires queued writes and late Prepare Save acknowledgments
  when the file control attachment changes. A same-epoch reconnect
  recaptures the pending save journal for **Check Save**. The editor
  regression covers both a late prepare and a stale busy reply without
  restarting the write. All 20 editor session tests passed.
  [Editor session tests](../reports/rewrite-browser-unicode-editor.log)

- The admitted workspace tunnel exchanged exact HTTP request and response
  bytes with an IPv4 loopback server. The passing fixture now covers the
  corresponding legacy HTTP scenario in the inventory.
  [Native tunnel test](../reports/rewrite-browser-unicode-tunnel-retry.log)
  [Inventory validation](../reports/rewrite-browser-unicode-inventory.log)

- Desktop preserves committed Browser navigation while the visible canvas
  panel replaces its frame request. The native dev app followed a link with
  one request per document, adopted the loaded page in the same panel, and
  showed both documents' pixels. Separate native fixtures verified primary
  click and wheel input. All eight Browser worker tests passed.
  [Native link navigation](../reports/native-window/run-a8c23e973a742e9b/desktop-browser-panel-dev.json)
  [Native primary click](../reports/native-window/run-d859921e1681f6fd/desktop-browser-panel-dev.json)
  [Native wheel input](../reports/native-window/run-d4d06c61a839741b/desktop-browser-panel-dev.json)
  [Browser worker tests](../reports/rewrite-native-browser-input-worker.log)

- Desktop reconnects an editor to its previously admitted text buffer. A
  missing backing file leaves the retained draft available and exposes the
  explicit Recreate action for that same buffer. A new editor still opens
  by path. All 19 Desktop editor session tests passed.
  [Desktop editor session tests](../reports/rewrite-native-browser-input-editor.log)

- The native filename-search regression now verifies default workspace
  scope against the legacy fixture. It finds the root `widget.ts` and
  excludes the matching file under `node_modules`. The passing test is
  mapped to the exact legacy scenario in the coverage inventory.
  [Native file search test](../reports/rewrite-native-browser-input-files.log)
  [Inventory validation](../reports/rewrite-native-browser-input-inventory.log)

- On Apple Silicon, `cargo xtask dev --native --fresh` validates the reviewed
  routed host stage at `target/servo-dev-stage`, embeds the browser host and
  XPC service, and ad-hoc signs the private dev app. The normal dev command
  reached Desktop and engine readiness with ad-hoc signatures on the app,
  broker, and host. The production XPC fixture authenticated the private
  dev peers, launched and reaped the exact routed child, and rejected an
  ad-hoc app using the release identifier. The native Browser test captured
  the initial page, an in-place repaint, and the result of wheel input in
  the same panel. The loopback fixture served one document and one mutation
  request. Release authentication requires the Apple signing team.
  [Dev signing and startup](../reports/rewrite-native-browser-dev-signing.log)
  [Production broker fixture](../reports/rewrite-native-browser-dev-xpc.log)
  [Staged host scroll fixture](../reports/rewrite-native-browser-dev-staged-scroll.log)
  [Native app Browser result](../reports/native-window/run-09d0d865ab81eade/desktop-browser-panel-dev.json)
  [Scrolled Browser panel](../reports/native-window/run-09d0d865ab81eade/browser-canvas-scrolled.png)

- Desktop gives the previous Browser host time to finish its orderly shutdown
  before opening a replacement. The host keeps the private profile lock held
  through Servo teardown. A real child regression holds a write past control
  EOF and verifies that replacement waits for it. The native XPC and Metal
  fixture verifies that an expiring cookie and localStorage survive a clean
  same-profile relaunch and are absent in a separate profile at the same
  origin. IndexedDB remains at the pinned Servo release's disabled default.
  The Browser host, Desktop lifecycle, and profile tests passed. Native
  keyboard, navigation, and repaint fixtures also passed with the rebuilt host.
  [Desktop lifecycle tests](../reports/rewrite-browser-storage-desktop.log)
  [Workspace profile tests](../reports/rewrite-browser-storage-profiles.log)
  [Native website storage](../reports/rewrite-browser-storage-website-storage-native.log)
  [Pinned eight-target audit](../reports/rewrite-browser-storage-audit/audit.json)
  [Staged native frame](../reports/rewrite-browser-storage-stage-native.log)
  [Release-stage receipt](../reports/rewrite-browser-storage-stage-receipt.json)
  [Staged source and notice verification](../reports/rewrite-browser-storage-stage-verify.log)

- A peer reopening an unchanged editor file joins the retained draft and
  version without republishing the recovery checkpoint. The regression
  pins the old checkpoint inode and verifies its identity and bytes as
  well as the source file. The native text-buffer suite passed with 22
  tests. Its subprocess entry point ran through the crash-recovery test.
  [Native editor tests](../reports/rewrite-parallel-browser-storage-text-buffers.log)

- The native SSH askpass fixture holds two outstanding prompts on one private
  service. Canceling one command withdraws only its prompt, and the surviving
  command receives its exact answer and returns the expected folder listing.
  All three askpass tests passed on macOS. Both scenarios in the legacy
  askpass source now map to native tests.
  [Native SSH prompt tests](../reports/rewrite-parallel-browser-storage-ssh.log)
  [Inventory validation](../reports/rewrite-parallel-browser-storage-inventory.log)

- The focused Desktop Browser page receives printable text and common
  editing keys. Its bounded queue rechecks the confirmed URL, page
  generation, and current focus before dispatch. Desktop shortcuts remain
  with the shell, Tab stays with the page, and Shift-Tab moves focus back to
  the shell. The native XPC and Metal fixture verified ASCII and Unicode
  insertion, Backspace, Enter submission, one document request, and retained
  first-frame pixels. The fixture checks the ordered edit events and final
  focused value. The host framing, Desktop control, worker, and canvas
  tests passed. The signed Desktop keyboard fixture type-checked.
  [Host tests](../reports/rewrite-browser-keyboard-host.log)
  [Desktop control tests](../reports/rewrite-browser-keyboard-desktop.log)
  [Worker tests](../reports/rewrite-browser-keyboard-worker.log)
  [Canvas tests](../reports/rewrite-browser-keyboard-canvas.log)
  [Native form and frame fixture](../reports/rewrite-browser-keyboard-native.log)
  [Pinned audit](../reports/rewrite-browser-keyboard-audit/audit.json)
  [Release-stage receipt](../reports/rewrite-browser-keyboard-stage-receipt.json)
  [Signed fixture type check](../reports/rewrite-macos-browser-keyboard-swift-typecheck.log)

- The routed Browser host reports a different committed top-level URL
  without sending frames under the old generation. Desktop submits the
  guarded workspace navigation edit and adopts the already-loaded WebView
  only after exact acceptance and document confirmation. A stale or
  unavailable adoption can fall back to one fresh pull for the confirmed
  URL. The native XPC and Metal link fixture verified one request for each
  document, rejection of stale adoption, and correct pixels on both the
  adopted frame and the retained first frame. The click, wheel, and repaint
  checks also passed. The signed Desktop link fixture type-checked.
  [Client acceptance tests](../reports/rewrite-browser-navigation-projection.log)
  [Host framing tests](../reports/rewrite-browser-navigation-host.log)
  [Desktop control tests](../reports/rewrite-browser-navigation-desktop.log)
  [Worker tests](../reports/rewrite-browser-navigation-worker.log)
  [Native navigation fixture](../reports/rewrite-browser-navigation-navigation-native.log)
  [Pinned audit](../reports/rewrite-browser-navigation-audit/audit.json)
  [Release-stage receipt](../reports/rewrite-browser-navigation-stage-receipt.json)
  [Signed fixture type check](../reports/rewrite-browser-panel-navigation-swift-typecheck.log)

- A plain primary click in Desktop is bound to the same painted Browser page
  on press and release. It waits for any outstanding copy and release,
  rechecks the URL and viewport, and dispatches a complete press and release
  to capable hosts. The host, Desktop browser, worker, and canvas tests
  passed. The native XPC and Metal fixture verified a local button click
  changed the pixels with one document request and kept the original
  IOSurface intact. The native wheel and changed-paint checks also passed.
  The opt-in signed Desktop click fixture type-checked. On-screen acceptance
  remains open.
  [Host control tests](../reports/rewrite-browser-click-host.log)
  [Desktop browser tests](../reports/rewrite-browser-click-desktop.log)
  [Worker tests](../reports/rewrite-browser-click-worker.log)
  [Canvas tests](../reports/rewrite-browser-click-canvas.log)
  [Native click and frame fixture](../reports/rewrite-browser-click-native.log)
  [Pinned audit](../reports/rewrite-browser-click-audit/audit.json)
  [Release-stage receipt](../reports/rewrite-browser-click-stage-receipt.json)
  [Signed fixture type check](../reports/rewrite-browser-panel-click-swift-typecheck.log)

- The browser host binds each admitted generation to a canonical requested
  URL. It permits viewport changes for the same page and refuses retired
  generations and reassigned URLs before asking Servo to render.
  The native XPC fixture reproduced the retired-generation failure on the
  preceding host. The rebuilt, audited host rejected both invalid requests,
  rendered both local pages, and kept the first IOSurface intact. The
  connector received one document request per page. The same binary passed
  the native wheel and changed-paint checks and was staged with its notices
  and corresponding source.
  [Host control tests](../reports/rewrite-page-generation-host.log)
  [Pinned audit](../reports/rewrite-page-generation-servo-audit/audit.json)
  [Native generation and frame fixture](../reports/rewrite-page-generation-native.log)
  [Release-stage receipt](../reports/rewrite-page-generation-stage-receipt.json)

- The Desktop Markdown diagram action waits for the editor snapshot to
  acknowledge the latest local revision and checks that the selected
  fence belongs to that snapshot.
  [Desktop regression](../reports/rewrite-page-generation-editor.log)

- The curated Skills fixture cancels an admitted download, verifies that
  the fetch and install lock are released without project writes, and
  retries the same selection through trusted publication.
  [Skills regression](../reports/rewrite-page-generation-skills.log)

- The legacy inventory now extracts the five separate iOS chat-arrival
  assertions from the archived Swift harness. Their replacements remain
  pending. The extractor verified 3,288 declarations across 543 files.
  [Extraction replay](../reports/rewrite-page-generation-legacy.log)
  [Workspace inventory](../reports/rewrite-page-generation-inventory.log)

- The Browser panel passes wheel input from the focused painted page to its
  isolated host. Desktop translates the pointer and deltas into viewport
  pixels. The worker serializes wheel input with frame copy and release,
  and Servo checks the active navigation and viewport before dispatch.
  The portable host, Desktop browser, worker, and canvas tests passed.
  The audited Apple Silicon host rendered the first 64×64 frame through
  private XPC. Metal sampled the second section after one wheel event and
  verified the retained first frame. The connector saw one document request.
  The verified host is staged with the pinned audit, dependency notices,
  94 original crate archives, and 24 patched source trees.
  The optional signed Desktop wheel fixture type-checked. On-screen acceptance
  still requires a team-signed app and a physical input session.
  [Host control tests](../reports/rewrite-browser-wheel-host.log)
  [Desktop browser tests](../reports/rewrite-browser-wheel-desktop.log)
  [Worker scheduling tests](../reports/rewrite-browser-wheel-worker.log)
  [Canvas geometry tests](../reports/rewrite-browser-wheel-canvas.log)
  [Pinned Servo audit](../reports/rewrite-browser-wheel-audit/audit.json)
  [Native wheel fixture](../reports/rewrite-browser-wheel-native.log)
  [Release-stage receipt](../reports/rewrite-browser-wheel-stage-receipt.json)
  [Signed fixture type check](../reports/rewrite-browser-panel-wheel-swift-typecheck.log)

- The routed browser refreshes the current canvas demand after its first
  copied frame. It asks for changed frames only after the host advertises
  support. An unchanged reply leaves the displayed frame and sequence intact.
  The native fixture withheld a DOM mutation until it saw that reply, then
  verified changed Metal pixels on the same URL and the retained first frame.
  Routed WebSocket and legacy native fixtures also passed. The signed Browser
  panel gate type-checks and rejects the unsigned bundle at signature preflight.
  The refreshed host is staged with its audited sources and notices. Positive
  on-screen acceptance remains open.
  [Changed-paint fixture](../reports/rewrite-browser-changed-paint-native.log)
  [Desktop frame tests](../reports/rewrite-browser-refresh-desktop.log)
  [Worker scheduling tests](../reports/rewrite-browser-refresh-worker.log)
  [Signed gate preflight](../reports/rewrite-browser-panel-gate.log)
  [Refreshed host receipt](../reports/rewrite-browser-refresh-stage-receipt.json)

- The macOS Desktop canvas can request the selected tab's first frame from
  a provisioned routed browser. The workspace worker validates the confirmed
  attachment, tab, and navigation while it issues loopback tunnel tickets.
  Pages, PDFs, and diagrams share a process and control pair per profile.
  GPUI copies each admitted frame before replying to release it and checks the
  current viewport and demand again before painting. Tests cover shared
  page and PDF framing, preview preservation, shutdown races, stale canvas
  demand, and routed bundle provisioning. Release-signed launch and visible
  panel acceptance remain open.
  [Browser library tests](../reports/rewrite-browser-desktop-library-tests.log)
  [Canvas tests](../reports/rewrite-browser-desktop-canvas-tests.log)
  [Worker tests](../reports/rewrite-browser-desktop-worker-tests.log)
  [Provisioning tests](../reports/rewrite-browser-desktop-provision-tests.log)
  [Native Clippy](../reports/rewrite-browser-desktop-clippy.log)

- The authenticated browser dial listener forwards loopback through an
  admitted workspace tunnel. A current engine fixture received the original
  HTTP authority and returned the page bytes. Dropping the connector closed
  both sockets and the workspace stayed live. Listener tests cover wrong
  tokens, nonloopback denial, exact port dispatch, and retirement during
  admission. The native broker fixture verified the page host's two private
  environment entries and the empty environment for other browser launches.
  [Workspace tunnel test](../reports/rewrite-browser-routing-workspace.log)
  [Listener tests](../reports/rewrite-browser-routing-listener.log)
  [Broker launch fixture](../reports/rewrite-macos-browser-broker-dial.log)

- The audited Apple Silicon routed host built with the pinned Servo
  dialer patch. The signed native fixture verified that the host fetched
  two pages and their stylesheets through the private connector with the
  original HTTP authority. The frame proof covers pixels, stale releases,
  retained storage, and exit on EOF. A separate native run verified a
  same-origin WebSocket upgrade and message. The routed release stage binds
  the host, source replay, dependency notices, and frame proof to the same
  audit. The unsigned Apple Silicon app carries the verified host, 94
  original crate archives, 24 patched trees, and 568 host package notices.
  The bundled host reproduced the HTTP, stylesheet, WebSocket, and frame
  results. Public routing, live Desktop presentation, and release-signed
  XPC authentication remain open.
  [Pinned audit](../reports/rewrite-browser-routing-audit/audit.json)
  [Native HTTP frames](../reports/rewrite-browser-routing-native.log)
  [Native WebSocket](../reports/rewrite-browser-routing-websocket.log)
  [Routed source evidence](../reports/rewrite-browser-routing-source-evidence.json)
  [Stage receipt](../reports/rewrite-browser-routing-stage-receipt.json)
  [Assembly tests](../reports/rewrite-browser-routing-xtask-test.log)
  [Bundle proof](../reports/rewrite-browser-routing-bundle-proof.log)
  [Bundled host native fixture](../reports/rewrite-browser-routing-bundle-native.log)

- The private page control record carries a navigation generation, physical
  viewport dimensions, and the bounded HTTP or HTTPS URL. Host tests reject
  malformed requests and verify that a busy response leaves the exact frame
  release aligned. Desktop's pipe tests verify the selected page request and
  release sequence. The private dial record tests cover explicit ports,
  canonical IP and DNS authorities, and malformed targets.
  The macOS worker and GPUI adapters compile with the native UI. The worker
  owns the host and control pipes, and GPUI owns the Metal copy. The default
  host rejects page mode. An isolated routed candidate uses patched Servo
  HTTP and WebSocket dials. Live panel presentation and release-signed XPC
  remain open.
  [Host control tests](../reports/rewrite-browser-page-host-tests.log)
  [Desktop control tests](../reports/rewrite-browser-page-control-tests.log)
  [macOS native check](../reports/rewrite-browser-page-native-check.log)
  [Pinned workspace audit](../reports/rewrite-browser-page-policy/audit.json)

- The numbered Servo release stage binds the exact audited lock, observed
  host notices, and two-frame proof to the browser executable. The source
  replay keeps the original Servo Paint archive and adds its verified
  IOSurface patch tree. The stage contains 94 crate archives, 23 patched
  trees, eight standalone notices, and notices for 568 observed packages.
  The unsigned Apple Silicon app contains the same executable and sources.
  Running the bundled executable through the signed fixture reproduced
  both frames and verified backpressure, stale release, and clean exit.
  [Pinned release audit](../reports/servo-numbered-release-audit/audit.json)
  [Source evidence](../reports/rewrite-numbered-release-source-evidence.json)
  [Stage receipt](../reports/rewrite-numbered-release-stage-receipt.json)
  [Frame proof](../reports/rewrite-numbered-release-frame-proof.json)
  [Assembly tests](../reports/rewrite-numbered-release-xtask-test.log)
  [App assembly receipt](../reports/rewrite-numbered-release-assembly.json)
  [Bundle source verification](../reports/rewrite-numbered-release-bundle-proof.log)
  [Bundled host native fixture](../reports/rewrite-numbered-release-bundle-native.log)
  [Frozen graph reconstruction](../reports/rewrite-browser-page-frozen-replay.log)

- The macOS broker client validates the app and broker signing identities,
  adopts the verified child PID and control pipes, and receives numbered
  IOSurfaces. In the native fixture it rejected unsigned startup and wrong
  sender PID, frame sequence, and geometry. It imported a valid BGRA
  surface. The release-signed app path remains open.
  [Native broker client](../native/browser-broker/README.md)
  [Broker client fixture](../reports/rewrite-macos-browser-broker-client.log)

- The signed macOS fixture pulled two numbered Servo frames from one
  WebView using the private control connection. The host published one
  outstanding IOSurface at a time and required its exact sequence for
  release. Metal verified each navigated page and confirmed the retained
  first surface kept its pixels after the second arrived. The host exited
  cleanly on control EOF. The pinned audit passed on all eight targets.
  Normal Desktop presentation and a reusable producer pool remain open.
  [Native frame lifecycle](../reports/rewrite-servo-frame-lifecycle-native.log)
  [Repeated native frame lifecycle](../reports/rewrite-servo-frame-lifecycle-repeat.log)
  [Numbered release host build](../reports/rewrite-numbered-release-build.log)
  [Numbered release host native fixture](../reports/rewrite-numbered-release-host-native.log)
  [Desktop frame admission tests](../reports/rewrite-servo-frame-desktop.log)
  [Pinned audit](../reports/servo-frame-lifecycle-audit/audit.json)
  [Source replay](../reports/rewrite-servo-frame-lifecycle-source.log)
  [Workspace check](../reports/rewrite-servo-frame-workspace-check.log)

- The macOS desktop assembler stages the fixed browser XPC service for
  Servo bundles and records its executable digest. Native staging tests
  verified arm64 and x86_64 executable targets and the macOS 12 service
  minimum. The broker rejected standalone and ad hoc identity in its
  native smoke test. A full assembly replay staged and verified the
  broker with the previously reviewed host. The staged broker also
  rejected the ad hoc signed bundle. Authentication in a release-signed
  app remains open.
  [Assembly tests](../reports/rewrite-servo-frame-bundle.log)
  [Assembly receipt](../reports/rewrite-servo-frame-broker-assembly.json)
  [Assembled broker identity check](../reports/rewrite-servo-frame-broker-identity.log)
  [Broker checks](../reports/rewrite-macos-browser-broker-compile.log)

- The offline Desktop Skills fixture passed an install conflict through the
  workspace worker and actual runtime. The reported conflict reached
  Desktop, the user-owned file survived, and retry installed the skill
  after the fixture cleared the collision.
  [Desktop and runtime test](../reports/rewrite-servo-frame-skills.log)

- An ad hoc signed macOS fixture launched its GPU producer through an
  embedded application XPC broker. The broker authenticated the signed
  client, returned the child PID and private control pipes, and scoped
  Mach port inheritance to its own launch. The app imported the child's
  IOSurface and matched all four synthetic pixels. The same executable
  could not connect to the private XPC service outside its app bundle.
  [Broker fixture](../fixtures/browser-surface/launch/README.md)
  [Native broker result](../reports/rewrite-macos-browser-surface-xpc-launch.log)

- The audited arm64 Servo host transferred a real 64×64 loopback WebView
  frame to the signed macOS fixture. The fixture used the normal private
  profile lock and nonce bootstrap, then requested a single frame in the
  explicit surface-probe mode. Servo copied the framebuffer into a BGRA
  IOSurface on the GPU. Metal in the receiving process matched both RGBA
  samples, and closing the control pipe let the broker reap the host. The
  retained host repeated the transfer and passed the standalone frame
  probe. Normal browser-panel presentation and frame lifecycle remain
  open.
  [Eight-target pinned audit](../reports/servo-native-surface-audit/audit.json)
  [Native host build](../reports/rewrite-servo-native-surface-build.log)
  [Real Servo transfer](../reports/rewrite-macos-browser-surface-servo.log)
  [Repeated transfer](../reports/rewrite-macos-browser-surface-servo-repeat.log)
  [Retained binary digest](../reports/rewrite-servo-native-surface-artifact.sha256)
  [Workspace check](../reports/rewrite-servo-normal-host-check.log)

- Desktop Skills settings confirms removal of the exact displayed source
  repository and subdirectory. Cancelling or leaving the screen retires
  the confirmation. The stale-confirmation and refresh-result tests passed.
  The native window probe includes Cancel and Confirm and still needs an
  awake macOS console with the capture and input permissions.
  [Skills settings tests](../reports/rewrite-skill-source-removal-tests.log)
  [Console preflight](../reports/rewrite-servo-normal-console.log)

- The macOS browser surface fixture draws four exact colors in an offscreen
  OpenGL framebuffer, copies the pixels on the GPU into a BGRA IOSurface,
  and waits for the producer fence. The child hands a private Mach send
  right to the parent, which verifies the child PID from the kernel audit
  trailer and imports the surface in Metal. All four samples matched.
  The browser host uses the same transfer shape in the signed fixture.
  [Native surface fixture](../fixtures/browser-surface/README.md)
  [Transfer result](../reports/rewrite-macos-browser-surface-fixture.log)

- GPUI's macOS Metal compositor accepts BGRA CoreVideo surfaces through its
  existing texture cache. Native tests passed for BGRA channel order,
  premultiplied alpha, clipping, and the existing NV12 path. The pinned
  GPUI source patch replayed byte for byte against the upstream crate.
  The asynchronous copy into separately owned BGRA storage also passed
  native tests. GPUI painted the copied pixels after the source changed,
  and the copier rejected NV12 and oversized input.
  [Metal compositor tests](../reports/rewrite-browser-gpui-metal.log)
  [Metal compositor rerun](../reports/rewrite-numbered-release-gpu-compositor.log)
  [Independent Metal copy tests](../reports/rewrite-numbered-release-gpu-copy.log)
  [Source replay](../reports/rewrite-gpui-bgra-source-replay.log)
  [Workspace check and pinned audits](../reports/rewrite-browser-integration-check.log)

- All six focused Desktop notification tests passed. Dismiss callbacks
  retire only the banner instance that the person saw. A replacement
  warning or a reconnect banner for a new attachment keeps its own
  dismissal.
  [Notification tests](../reports/rewrite-browser-integration-notifications.log)

- All 21 focused Skills tests passed. The registered preview regression
  pauses a preview across the normal source removal RPC and verifies the
  retired source returns `Gone`. The separate uncertainty regression
  covers a registry change whose durability could not be confirmed.
  [Skills tests](../reports/rewrite-browser-integration-skills.log)

- The approved Servo candidate passes all four pinned dependency checks
  on all eight release targets. The policy adds exact package and
  version exceptions for all 94 reviewed records. The historical source
  and notice replay still matches byte for byte. The isolated arm64 macOS
  browser host built with SpiderMonkey from source and rendered the local
  loopback page. Both RGBA samples matched the fixture in a 64×64
  offscreen frame. The unsigned macOS candidate contains the verified
  host, notices for 568 observed package identities, 94 original crate
  archives, 22 patched source trees, and eight standalone notice files.
  The packaged host also passed the loopback frame check. Desktop Browser
  and PDF surface integration remain open.
  [Approved audit](../reports/servo-approved-audit/audit.json)
  [Source replay](../reports/rewrite-servo-release-source-replay.json)
  [Native host build](../reports/rewrite-servo-release-build.log)
  [First Servo frame](../reports/rewrite-servo-release-first-frame.log)
  [Verified bundle contents](../reports/rewrite-servo-release-bundle-verified.json)
  [Packaged frame](../reports/rewrite-servo-release-packaged-frame.log)
  [Packaging tests](../reports/rewrite-servo-release-packaging-final.log)

- The installed iOS Worktrees fixture passed on compatibility 181,
  including worktree filtering, retired actions, exact committed PTY
  bytes, and pairing restoration after relaunch.
  [Simulator result](../reports/mobile-app-target.gazSppZj/direct-app-result.txt)
  [Installed PTY trace](../reports/mobile-app-target.gazSppZj/direct-app-terminal-pty.log)

- Presence snapshots carry the requesting device from the admitted runtime
  connection in protocol compatibility 181. Mobile filters its own device
  even when all 64 publication slots are occupied. The full-feed test
  kept the other device visible after publication was refused. The
  client rejected malformed, changed, and inconsistent local device
  identities. Seven client tests, forty mobile tests, and six runtime
  presence tests passed.
  [Client presence tests](../reports/rewrite-mobile-identity-client.log)
  [Mobile tests](../reports/rewrite-mobile-identity-mobile.log)
  [Runtime presence tests](../reports/rewrite-mobile-identity-presence.log)
  [Workspace check and pinned audit](../reports/rewrite-mobile-identity-check.log)

- Add Bookmark in Desktop History checks the exact displayed page at
  the view and session before reading the row's URL and title. The
  admitted regression refused a retired row and saved a fresh row at
  the same address.
  [Desktop Library regression](../reports/rewrite-mobile-identity-desktop.log)

- The installed iOS Direct fixture now distinguishes an enqueue refusal,
  a terminal control error, and a PTY byte failure. A local PTY smoke
  verified the exact fourteen committed UTF-8 bytes and both rejection
  paths for changed or extra bytes. The installed default Simulator
  fixture passed through pairing restoration after relaunch, and its
  PTY trace confirmed the exact committed bytes. The earlier missing
  receipt did not recur in this run.
  [PTY diagnostic smoke](../reports/rewrite-mobile-identity-pty-smoke.log)
  [Installed default result](../reports/mobile-app-target.TW3H3q09/direct-app-result.txt)
  [Installed PTY trace](../reports/mobile-app-target.TW3H3q09/direct-app-terminal-pty.log)
  [Pairing restore](../reports/mobile-app-target.TW3H3q09/direct-app-restore-result.txt)

- The linked-checkout monitor follows bounded symbolic HEAD chains
  through private and shared refs. Fifteen monitor tests passed. The
  native Git fixture observed each of three ref changes before the
  polling fallback.
  [Repository monitor tests](../reports/rewrite-mobile-identity-repository.log)

- Desktop Files sends the exact displayed source page when renaming.
  The runtime checks the connection's page, current directory observation,
  and native source identity for both Rename and Move. The admitted tests
  refused another connection's page and a replacement at the old path,
  then accepted the exact replacement from a fresh page.
  [Rename regression](../reports/rewrite-observed-files.log)
  [Move regression](../reports/rewrite-observed-move.log)
  [Desktop worker regression](../reports/rewrite-observed-desktop-worker.log)

- The editor's native event worker retries an interrupted confined read
  once. The regression reconciled the new bytes without waiting for another
  event and exercised the retry bound. All seven disk-event tests passed,
  including native parent watch recovery.
  [Editor disk-event tests](../reports/rewrite-observed-editor.log)

- The default iOS Direct fixture traced the collaborator failure to an
  overlap between the new and retiring connections after manual reconnect.
  Mobile now identifies its device from the current published presence
  and excludes all connections from that device. The Rust regression
  includes both connections and keeps the other device visible. All forty
  mobile Rust tests passed in that batch.
  The installed retry passed collaborator and keep-awake checks and
  reached the committed Terminal text step, where the expected PTY
  marker did not arrive in that earlier run.
  [Default fixture diagnosis](../reports/mobile-app-target.38wAeNM9/direct-app-result.txt)
  [App and runtime handshake](../reports/mobile-app-target.38wAeNM9/direct-app-handshake.log)
  [Mobile Rust tests](../reports/rewrite-observed-mobile.log)
  [Workspace check and pinned audit](../reports/rewrite-observed-check-after-presence.log)
  [Installed retry result](../reports/mobile-app-target.Uom33vPn/direct-app-result.txt)
  [Installed retry handshake](../reports/mobile-app-target.Uom33vPn/direct-app-handshake.log)

- The final Servo source replay verified every audited source and notice.
  All thirteen WebDriver author files matched Mozilla's public Git and
  Mercurial release snapshots byte for byte, and both snapshots carried
  the same notices. The crate's recorded Git hash remained unavailable
  from the checked mirrors. The complete replay passed eighteen verifier
  tests. The pre-approval audit recorded the separate policy rejection.
  [Complete audit evidence](../reports/servo-embedding-probe/compatibility-syn-final-release-source-complete.json)
  [Verifier tests](../reports/servo-embedding-probe/compatibility-syn-final-release-source-tests.log)
  [Mozilla publication record](https://bugzilla.mozilla.org/show_bug.cgi?id=1938333#c14)

- The earlier Servo source replay verified embedded MPL headers for seventeen
  packages against source files from their exact upstream revisions.
  It checked the pinned full MPL text and the archived PLY BSD notice for
  Servo Script Bindings, along with the vendored MarkupSafe notice in
  Stylo. It also matched SpiderMonkey's archived license pointer to
  Mozilla's exact vendored changeset and verified the referenced notice
  inventory. All seventeen source verifier tests passed at that stage.
  [Final replay](../reports/servo-embedding-probe/compatibility-syn-final-embedded-release-sources.json)
  [Verifier tests](../reports/servo-embedding-probe/compatibility-syn-final-embedded-release-sources-tests.log)
  [Official Mozilla notice inventory](https://hg-edge.mozilla.org/releases/mozilla-esr153/raw-file/d63de7b9609253a860fbb0050f678700f4cdc492/toolkit/content/license.html)

- Following a relation to the already displayed iOS Terminal reuses its
  exact view receipt after checking the attachment, relation and worktree
  scope. All forty mobile Rust tests passed. The installed Worktrees
  fixture confirmed that repeat activation preserves the live output and
  unsent draft. Two default fixture runs stopped before the relation
  check, first at keep-awake confirmation from the second client and
  then at collaborator presence.
  [Mobile Rust tests](../reports/rewrite-independent-mobile.log)
  [Installed Worktrees result](../reports/mobile-app-target.tx989eHX/direct-app-result.txt)
  [First default run](../reports/rewrite-independent-ios-default.log)
  [Second default run](../reports/rewrite-independent-ios-default-retry.log)

- Native process fixtures passed for two independent recovery paths.
  A killed browser host released its profile while a second host kept
  its profile and answered on the same pipe. A production engine returned
  the exact failed launch receipt after the absent program became runnable,
  then started and stopped a real PTY through a new request. Replaying the
  superseded request returned Conflict, and the engine kept its epoch.
  [Browser host process tests](../reports/rewrite-independent-browser.log)
  [Production engine regression](../reports/rewrite-independent-runtime-native.log)
  [Workspace check and pinned audit](../reports/rewrite-independent-check.log)

- The isolated Servo candidate now resolves only Syn 3.0.10. The final
  thirteen macros passed nine focused tests in both control and aligned
  fixtures. An independent replay reproduced the lock and all 53 patched
  package trees. Frozen advisory, source, and dependency-ban checks passed
  across the eight-target audit. License rejections are unchanged at 93 per
  target and 94 on Windows. The initial source replay matched all 22 rejected
  patched packages, with 19 standalone notices verified.
  [Frozen audit summary](../reports/servo-embedding-probe/compatibility-syn-final-summary.json)
  [Final source evidence](../reports/servo-embedding-probe/compatibility-syn-final-release-sources.json)
  [Diplomat and JNI smoke](../reports/servo-embedding-probe/compatibility-diplomat-jni-aligned-final.log)
  [Independent derive smoke](../reports/servo-embedding-probe/compatibility-syn-derives-aligned-tests.log)

- Review history and diff pagination apply to the exact displayed capture.
  The Desktop regression rejected old history pages, recreated captures,
  and late or duplicate row navigation. All four Review session tests
  passed. The signed app built successfully. Native preflight found no
  awake, logged-in console for the graphical run.
  [Review session tests](../reports/rewrite-syn-final-desktop.log)
  [Signed Review preflight](../reports/native-window/run-7094b8efac5cf313/preflight.err)
  [Workspace check and pinned audit](../reports/rewrite-syn-final-check.log)

- The Servo source verifier replayed the Synstructure candidate's audited
  path-package trees and matched all 19 rejected patched sources. Fifteen
  also have verified notices. It rejects a changed tree and a replaced
  archive notice, and all fifteen verifier tests passed. The retained audit
  still has four patched-source notices and fifteen registry notices open.
  [Source and notice evidence](../reports/servo-embedding-probe/compatibility-synstructure-release-sources.json)
  [Verifier tests](../reports/servo-embedding-probe/compatibility-synstructure-release-sources-tests.log)

- Admitted Files requests now report a descendant as gone when a regular
  file replaces its directory ancestor. The regression exercised listing,
  reading, and scoped search, then retried after recreating the directory
  and verified the exact restored bytes and search result. All three
  directory-watch tests passed.
  [Files regression](../reports/rewrite-syn-owners-files.log)
  [Workspace check and pinned audit](../reports/rewrite-syn-owners-check.log)

- The isolated Servo candidate moved eleven more Syn 2 owners through the
  Bindgen, Servo macro, and Windows macro lanes. Thirteen remain. Both
  Bindgen variants produced byte-identical Rust from Clang and compiled its
  layout assertions. Both media and tracing variants passed. All six Windows
  macros compiled and generated identical expansion tokens in the host
  replay. The frozen eight-target audit verified 906 registry archives and
  retained the Syn duplicate group and the same license findings.
  [Candidate audit and remaining owners](../reports/servo-embedding-probe/compatibility-syn-owners-summary.json)
  [Bindgen output](../reports/servo-embedding-probe/compatibility-bindgen-syn-aligned-ffi.rs)
  [Servo macro tests](../reports/rewrite-syn-owners-servo-aligned-final.log)
  [Windows host replay](../reports/rewrite-syn-owners-windows-replay.log)

- A newer admitted Browser Downloads upload can replace a full-size grant
  on the same connection. The regression preserved the earlier grant after
  an invalid request, retired its ticket on replacement, and streamed and
  committed the full 16 MiB successor. The published bytes matched the
  requested digest. All six Browser Data tests passed.
  [Runtime regression](../reports/rewrite-syn-downloads-browser-data.log)
  [Workspace check and pinned audit](../reports/rewrite-syn-downloads-check.log)

- The isolated Servo candidate moved all five old Synstructure consumers to
  0.14 and Syn 3. Both macro fixture variants passed. The frozen audit left
  Syn as the only duplicate group on all eight targets, with unchanged
  license findings. All 915 registry archive checksums matched the candidate
  lock. An offline replay reconstructed all 31 patched source trees and
  matched their hashes before and after the candidate audit. A tampered
  input was refused before source extraction.
  [Audit and source evidence](../reports/servo-embedding-probe/compatibility-synstructure-summary.json)
  [Aligned macro tests](../reports/servo-embedding-probe/compatibility-synstructure-aligned-tests.log)
  [Reconstruction and inputs](../fixtures/servo-svg-alignment/synstructure.md)

- Outbound local connections now use `LocalClientStream` through launcher,
  Desktop, CLI, Direct control and engine bridge callers. The stdio bridge
  uses the shared async stream split. The local and bulk transport suites and
  all three native bridge regressions passed, including remote close with
  stdin still open and signed runtime reconnect. Windows native pipe
  acceptance remains pending. All ten host-independent evidence tests
  passed.
  [Local transport tests](../reports/rewrite-platform-seams-transport.log)
  [Bridge tests](../reports/rewrite-platform-seams-bridge-fixture.log)
  [Windows evidence replay tests](../reports/rewrite-platform-seams-windows-replay.log)
  [Workspace check and pinned audit](../reports/rewrite-platform-seams-check.log)

- The Servo offscreen acceptance fixture now has a private IPv4 loopback
  page and two exact pixel expectations from one frame readback. The two
  HTTP fixture tests passed. Native rendering remains pending on a
  policy-eligible candidate.
  [Loopback HTTP fixture tests](../reports/rewrite-platform-seams-loopback.log)

- The isolated GPUI HTML alignment uses the Servo parser and RC DOM 0.40
  family. Both parser variants passed malformed HTML, code whitespace,
  and Markdown entity offset checks. All 921 registry archives matched the
  aligned lock. The frozen audit removed ten duplicate groups on each macOS
  target and left Syn and Synstructure on all eight targets. The advisory
  and source checks passed. License findings stayed the same, including the
  direct Servo rejection.
  [Candidate audit comparison](../reports/servo-embedding-probe/compatibility-gpui-html-summary.json)
  [Baseline fixture](../reports/servo-embedding-probe/compatibility-gpui-html-control-final.log)
  [Aligned fixture](../reports/servo-embedding-probe/compatibility-gpui-html-smoke-final.log)

- The Servo source verifier checked the direct package and all 77 additional
  rejected registry archives from the retained Itertools audit. Forty archives
  matched the exact revision and manifest required to cite Servo's pinned MPL
  notice. Packaged and exact upstream notices closed five additional records.
  All fourteen verifier tests passed. Full source preflight for that retained
  audit still fails with fifteen registry notices and sixteen path-source
  records open.
  [Source and notice evidence](../reports/servo-embedding-probe/compatibility-itertools-release-sources.json)
  [Verifier tests](../reports/servo-embedding-probe/compatibility-itertools-release-sources-tests.log)

- The focused signed Repository History probe opened a primary commit,
  the primary root commit, and a distinct commit from an adopted worktree.
  It confirmed the exact diff text in the owned window for all three.
  [Signed History result](../reports/native-window/run-48da7dc3a5016a5f/desktop-repository-history.json)

- The full signed Files gate passed on the current build. An outside
  creation returned Page 2 to a fresh Page 1, the editor exercised draft
  recovery and exact saved bytes, and the native drag populated the chosen
  directory. The probe now retains an owned-window screenshot if the
  pagination reset lookup fails.
  [Signed Files result](../reports/native-window/run-64a51be46af07ea1/desktop-files.json)
  [Signed Files postflight](../reports/rewrite-native-pages-native-files.log)

- The full signed Repository gate passed on the current build. It verified
  diff modes, linked staging and unstaging including an exact rename,
  primary and linked history, the selected branch tip, and managed worktree
  archive and restoration. The postflight confirmed the restored checkout
  and Git registration against the captured bytes.
  [Signed Repository result](../reports/native-window/run-43539706aa911c58/desktop-repository.json)
  [Restored worktree postflight](../reports/native-window/run-43539706aa911c58/restored-worktree.txt)

- An admitted directory watch now reports a persistent change when a
  regular file replaces an ancestor. The regression verified that the old
  pagination request is retired, a fresh listing reads the recreated
  directory, and the old watch is retired. All three directory-watch tests
  passed, including alias and root confinement.
  [Directory-watch tests](../reports/rewrite-native-pages-directory.log)

- Desktop Markdown file links preserve percent-encoded native Unix bytes.
  The resolver tests verified the exact bytes and rejected traversal,
  encoded separators, control characters, and self-links. All 26 targeted
  Markdown and Repository tests passed.
  [Desktop tests](../reports/rewrite-native-pages-desktop.log)
  [Admitted Markdown worker](../reports/rewrite-native-pages-markdown-worker-final.log)

- The focused iOS Terminal input routes hardware Tab and Escape through
  its cursor-checked send path. The installed Direct Simulator fixture
  exercised UIKit command routing, verified the exact PTY bytes, and
  checked that the text draft and marked text were preserved. The device
  and simulator build checks passed. Physical keyboard acceptance remains
  a device gate.
  [Installed Direct fixture](../reports/mobile-app-target.YGZmJIWy/direct-app-result.txt)
  [Candidate app gate](../reports/rewrite-native-pages-mobile-app.log)
  [Workspace check and pinned audit](../reports/rewrite-native-pages-check.log)

- The terminal screen regression attaches a viewer halfway through a split
  mouse-tracking reset. The Rust runtime sends the mode change in the next
  screen delta, and the shared client stops encoding pointer movement once
  it installs that delta. All 19 screen tests passed. The real PTY
  continuation test also verified that pointer movement queues no input
  after continuing an exited TUI in a fresh shell.
  [Terminal screen tests](../reports/rewrite-ghost-input-screen-tests.log)
  [Real PTY continuation](../reports/rewrite-ghost-input-pty-native.log)

- The focused signed Desktop file-drop probe opens Files and drags a real
  AppKit file URL onto a directory row. It verified the copy operation,
  exact destination bytes, absence of a parent-folder copy, and the visible
  destination row. The full Files workflow retains its own drop check.
  [Signed drop evidence](../reports/native-window/run-17041cef626b89b6/desktop-file-drop.json)
  [Destination shown in Files](../reports/native-window/run-17041cef626b89b6/native-drop-listed.png)
  [Desktop and worker regressions](../reports/rewrite-drop-library-desktop-receipt.log)

- Desktop Browser Library rechecks the exact displayed list before sending
  a bookmark or History row removal. Starting a new History query retires
  the previous rows. Seven targeted Browser Library tests passed, including
  the stale row and search regressions. The signed Library gate passed,
  including ordinary row removals, confirmation, and download save and
  removal.
  [Signed Library evidence](../reports/native-window/run-4d669251d5d3ae12/desktop-browser-library.json)

- The Browser Host subprocess regression truncated a PDF upload after a
  valid header. The profile retained only its lock, a successor reacquired
  it, and the fresh origin served the exact new PDF bytes. The retired
  origin could no longer serve data. The real stage passed verification
  with all 405 pinned assets.
  [Partial PDF regression](../reports/rewrite-drop-library-pdf-host.log)
  [PDF stage check](../reports/rewrite-drop-library-pdf-assets.log)

- A Foundation state regression verifies that an existing unreadable
  record refuses save and preserves its permissions and exact bytes.
  The eleven state tests and the inventory check passed. The exact legacy
  declaration has a replacement test and the rest of its workflow remains
  pending.
  [State tests](../reports/rewrite-drop-library-foundation.log)
  [Legacy inventory](../reports/rewrite-drop-library-inventory.log)

- iOS Conversation shows Jump to Latest while loaded messages extend
  below the viewport. The installed Direct Simulator fixture verified the
  exact latest Kiro reply on first open, after loading older messages, and
  after reopen. It preserved the exact partially visible row through
  pagination and verified the action hid at the end and after closing.
  The device and simulator app builds passed.
  [Installed Direct fixture](../reports/mobile-app-target.LbXrJOrP/direct-app-result.txt)
  [Candidate app gate](../reports/rewrite-drop-library-mobile-app.log)

- An earlier signed Files probe completed both renames before a later search
  result lookup timed out. Its next attempt stopped at the Page 1
  pagination lookup. The signed Repository probe exercised Unified, Split,
  Wrap Lines and Word Differences. It timed out opening the adopted
  worktree's Review Changes action. The next attempt stopped on a screen
  capture stream error during the diff presentation.
  [Files search attempt](../reports/native-window/run-f3d868ddd0d8925e/desktop-files.err)
  [Files pagination retry](../reports/native-window/run-236949fef2f96cf1/desktop-files.err)
  [Repository worktree attempt](../reports/native-window/run-d4a1cf0782333151/desktop-repository.err)
  [Repository capture retry](../reports/native-window/run-69cab38cd180a55b/desktop-repository.err)
  [Workspace check and pinned audit](../reports/rewrite-drop-library-check.log)

- The pinned GPUI macOS adapter accepts local file URLs and legacy
  filename arrays. Reading the first advertised file format preserves
  the supplied representation when AppKit synthesizes an alias. All
  three private pasteboard tests passed, covering exact paths, duplicate
  entries, and rejection of non-file or remote URLs. The upstream archive
  and patch replay matched all retained source files and notices. The
  signed build succeeded. The Files retry stopped at the editor rename
  input before reaching the drag.
  [AppKit tests](../reports/rewrite-appkit-history-pasteboard-fixture.log)
  [Pinned source replay](../reports/rewrite-appkit-history-vendor-replay.log)
  [Workspace check and pinned audit](../reports/rewrite-appkit-history-check.log)
  [Signed Files retry](../reports/rewrite-appkit-history-signed-files-retry.log)

- Desktop History binds commit selection and Older Commits to the exact
  displayed page and checkout. The regression rejected actions from a
  retired page or checkout and verified the current immutable commit and
  exact pagination cursor. All 29 targeted Desktop tests passed. The
  signed Repository retry stopped at the Unified control before History.
  [Desktop tests](../reports/rewrite-appkit-history-desktop-final.log)
  [Signed Repository retry](../reports/rewrite-appkit-history-signed-repository-retry.log)

- Desktop branch comparisons now bind the queued action to the exact
  displayed inventory and checkout. The Repository suite passed all 27
  tests, including the regression that replaces both displayed tips and
  rejects the retired action. An unchanged refresh preserves the selection.
  The signed probe verified the linked branch diff before timing out at a
  later History control. Its standalone retry stopped on a locked console.
  [Repository tests](../reports/rewrite-branch-files-desktop.log)
  [Signed linked comparison](../reports/native-window/run-f8a1d36a0138c125/worktree-branch.png)
  [Standalone Repository preflight](../reports/rewrite-branch-files-signed-repository-retry.log)
  [Workspace check and pinned audit](../reports/rewrite-branch-files-check.log)

- Curated Skills install and update revalidate the selected source after
  the bundle fetch and retain it through publication. A held-download
  fixture verified that removing or rebinding the selected source publishes
  nothing, and that refreshing the catalog with the same source still
  installs the exact downloaded bytes. All 19 Skills catalog tests passed.
  [Skills catalog tests](../reports/rewrite-skill-files-catalog.log)
  [Workspace check and pinned audit](../reports/rewrite-skill-files-check.log)

- Desktop can create a managed worktree directly from a row in the current
  Branches list. The form keeps the selected commit through confirmation.
  The real-engine fixture moved the branch after opening the form and
  verified the detached checkout still used the original commit and file
  bytes. All 27 native Repository tests passed. The signed Repository
  probe selected the branch row and verified the exact commit and bytes
  through the create, archive, and restore flow.
  [Repository tests](../reports/rewrite-worktree-picker-desktop.log)
  [Signed Repository gate](../reports/rewrite-worktree-picker-graphical.log)
  [Workspace check and pinned audit](../reports/rewrite-worktree-picker-check.log)

- Desktop opens saved Markdown in split preview. Recovered drafts and
  opens directed to a line start in source. Preview visibility and its
  resource scope belong to the current editor attachment. All 27 Files
  and Editor session tests passed. The admitted engine fixture loaded
  exact WebP pixels and opened links through the default preview. The
  signed Files probe verified that the preview appeared before any toggle
  and closed on request. Three targeted drop tests passed. The real-engine
  fixture verified that a retired page cannot authorize a directory-row
  drop and a current page can. The full signed Files gate passed. It
  verified refreshed pagination, editor saves and image previews, and a
  native drop with exact bytes and a visible row in the intended directory.
  [Session tests](../reports/rewrite-markdown-default-desktop.log)
  [Admitted-engine preview test](../reports/rewrite-markdown-default-admitted.log)
  [Signed preview evidence](../reports/native-window/run-c782e414ee39c2ba/markdown-default.png)
  [Targeted drop tests](../reports/rewrite-skill-files-desktop.log)
  [Full signed Files gate](../reports/rewrite-branch-files-signed-files.log)
  [Visible dropped file](../reports/native-window/run-6bf39e7890da3106/native-drop-listed.png)
  [Workspace check and pinned audit](../reports/rewrite-markdown-default-check.log)

- The installed OpenCode 1.19.3 suite passed all seven cases and the
  projected usage probe. The edit case ran the provider's native tool
  against an existing file and a previously absent file. The fixture
  verified exact checkout bytes and re-read the authenticated Modified
  and Added Review records and their fragments after runtime restart.
  [Pinned input verification](../reports/rewrite-opencode-create-input.log)
  [Installed OpenCode suite](../reports/rewrite-opencode-create-installed.log)

- The isolated Servo candidate aligns the five remaining Itertools owners
  to 0.14.0. Both host test variants passed, and Bindgen generated
  byte-identical bindings that passed the native layout test. The frozen
  audit removed one duplicate diagnostic on each of eight release targets.
  The direct Servo MPL-2.0 rejection remains on every target.
  [Candidate audit](../reports/servo-embedding-probe/compatibility-itertools-summary.json)
  [Iterator and Bindgen tests](../reports/servo-embedding-probe/compatibility-itertools-smoke.log)

- All five installed Claude Code 2.1.311 tests passed. The new fixture
  ran native Read and Edit calls over loopback in an owned PTY, verified
  exact checkout bytes, and read the exact before and after fragment from
  the authenticated conversation's Review record after the PTY exited.
  A fresh runtime returned the same record and fragment. The legacy
  recorded-changes workflow references the fixture as foundation coverage.
  [Installed Claude suite](../reports/rewrite-claude-native-edit-restart.log)

- Desktop Repository publishes the empty, loading, and unavailable file
  inventory messages as accessibility labels. The signed Repository
  gate passed on an awake console and verified the empty inventory label
  after Stage and Unstage for a file edit and a rename. The legacy worktree
  form references the real-engine create-from-commit fixture as foundation
  coverage. The inventory check passed.
  [Signed Repository gate](../reports/rewrite-repository-accessible-inventory-acceptance.log)
  [Coverage inventory](../reports/rewrite-accessible-inventory-coverage.log)
  [Workspace check and pinned audit](../reports/rewrite-claude-edit-repository-check-final.log)

- Desktop Repository can create a managed worktree from a loaded commit or
  branch comparison. The existing creation form retains the exact
  displayed commit through confirmation and retry. The real-engine Desktop
  fixture rejected a superseded comparison action, moved primary HEAD
  before confirmation, and verified the new worktree's original commit and
  file bytes. All 26 native Repository tests passed. The signed macOS
  Repository gate created a worktree from the branch comparison and
  verified the exact commit and file before and after archive and restore.
  The workspace check and pinned dependency audit passed.
  [Repository suite](../reports/rewrite-worktree-from-commit-desktop.log)
  [Signed Repository run](../reports/rewrite-worktree-from-commit-graphical-acceptance.log)
  [Created worktree capture](../reports/native-window/run-e6be6ff304e45232/worktree-created.png)
  [Workspace and pinned dependency audit](../reports/rewrite-worktree-from-commit-check.log)

- Browser History cancels pending reads when the user changes or closes a
  search. Replacing a search preserves an in-flight mutation. Retry History
  resubmits the search field after a read failure. Three client tests and
  the admitted Desktop History fixture passed. The client regression
  covers a stale poll that shares the new search's snapshot cursor.
  [Client History tests](../reports/rewrite-worktree-from-commit-history-client.log)
  [Admitted History fixture](../reports/rewrite-worktree-from-commit-history-direct.log)

- All four installed Claude Code 2.1.311 tests passed. The interactive
  fixture sent native `/clear`, observed the old conversation retire with
  native lifecycle hooks, and sent a fresh model request on the same owned
  PTY without prior context.
  [Pinned and signed executable](../reports/rewrite-claude-clear-inputs.log)
  [Installed Claude suite](../reports/rewrite-worktree-from-commit-claude.log)

- The isolated Servo candidate aligns Stylo's Rand dependency. The same
  seed remains repeatable within each version and samples stay in the
  required interval. Some samples differ between versions. The frozen
  audit removes two duplicate diagnostics per release target. Direct
  Servo MPL-2.0 remains rejected.
  [Candidate audit](../reports/servo-embedding-probe/compatibility-stylo-rand-summary.json)
  [Native sampling fixture](../reports/servo-embedding-probe/compatibility-stylo-rand-smoke.log)

- Desktop Repository offers Branches from a selected linked worktree.
  Compatibility 179 reads that checkout's current branch and HEAD, captures
  the displayed tips, and retains the verified checkout through the merge
  base, file list, and lazy diff. The real Git fixture verified the merge
  base of divergent branches, raw and filtered inventories, exact diff
  text, and rejection of a stale checkout selection. Three runtime branch
  tests and all 26 native Repository tests passed. The workspace check and
  pinned dependency audit passed. The signed Repository helper compiled
  and passed the sampler check. The locked, sleeping console prevented
  graphical execution.
  [Admitted linked branch fixture](../reports/rewrite-linked-branches-direct.log)
  [Runtime branch regressions](../reports/rewrite-linked-branches-runtime.log)
  [Native Repository suite](../reports/rewrite-linked-branches-desktop-native.log)
  [Workspace and pinned dependency audit](../reports/rewrite-linked-branches-check.log)
  [Swift compile and console preflight](../reports/rewrite-linked-branches-swift.log)

- Both installed Codex 0.155.0 tests passed. The interactive fixture sent
  `/rename` through its owned PTY and verified the exact Unicode title in
  the native session index and authenticated Conversation response. The
  conversation page and generation stayed the same.
  [Pinned executable evidence](../reports/rewrite-codex-title-inputs.log)
  [Installed Codex suite](../reports/rewrite-linked-branches-codex.log)

- Desktop Usage renders all registered historical providers, including Pi.
  Switching to Pi retires the previous provider's request. All four Usage
  tests passed. The signed Pi resume fixture now checks that the picker
  exposes Pi in the owned window. The helper compiled and graphical
  execution remains pending.
  [Desktop Usage tests](../reports/rewrite-linked-branches-usage.log)

- The isolated Servo candidate aligns the Darling dependencies of
  SeaQuery Derive, Stylo Derive, and To Shmem Derive. Both versions passed
  four native behavior tests covering SQL names, CSS serialization, and
  shared-memory conversion. The frozen audit removed three duplicate
  diagnostics on every release target. Advisories and sources passed.
  Direct Servo MPL-2.0 remains rejected.
  [Replay recipe](../fixtures/servo-svg-alignment/README.md#darling-and-syn-alignment)
  [Candidate audit](../reports/servo-embedding-probe/compatibility-darling-summary.json)
  [Native baseline](../reports/servo-embedding-probe/compatibility-darling-before-smoke.log)
  [Native candidate](../reports/servo-embedding-probe/compatibility-darling-after-smoke.log)

- Desktop Repository opens History and single-commit diffs for a selected
  linked worktree. Compatibility 178 binds each page and file list to the
  verified checkout selection. The real Git fixture checked distinct HEADs,
  pagination and stale cursors, exact diff text, and whitespace filtering.
  The native Repository suite passed all 26 tests. The workspace check and
  pinned dependency audit passed. The signed helper compiled and passed its
  sampler check. The locked, sleeping console prevented the graphical run.
  [Admitted linked checkout](../reports/rewrite-linked-history-desktop-final.log)
  [Git history regressions](../reports/rewrite-linked-history-runtime.log)
  [Native Repository suite](../reports/rewrite-linked-history-desktop-native.log)
  [Workspace and pinned dependency audit](../reports/rewrite-linked-history-check.log)
  [Swift compile and console preflight](../reports/rewrite-linked-history-swift.log)

- The installed Pi 1.6.0 fixture sends `/name` through the resumed native PTY.
  A title-only update publishes the exact Unicode name and preserves the
  conversation page and generation. The fixture observes no model request
  for that command and verifies that `/new` retires the title. Both pinned
  Pi tests passed using the verified Node and package tree.
  [Pinned inputs](../reports/rewrite-pi-title-install.log)
  [Installed Pi suite](../reports/rewrite-linked-history-pi.log)

- The signed Desktop Relations probe exercises directed creation, kind and
  Unicode label edits, duplicate rejection, and undo and redo of removal.
  The Swift helper compiled with warnings as errors and passed the sampler
  check. Input preflight found a locked, sleeping console. The real runtime
  test separately verified that relation undo preserves a peer replacement.
  [Probe command](development.md)
  [Swift compile and console preflight](../reports/rewrite-signed-desktop-relations-swift.log)
  [Runtime relation regression](../reports/rewrite-linked-history-relations.log)

- The isolated Servo candidate ports its C expression parser to Nom 8.
  Both parser variants passed six upstream Clang tests and one doctest.
  Bindgen emitted byte-identical Rust. The frozen audit removed one
  duplicate dependency diagnostic per release target. Advisories and
  sources passed. Direct Servo MPL-2.0 remains rejected on every target.
  [Replay recipe](../fixtures/servo-svg-alignment/README.md#c-expression-parser-alignment)
  [Candidate audit](../reports/servo-embedding-probe/compatibility-cexpr-summary.json)
  [Native verification](../reports/servo-embedding-probe/compatibility-cexpr-verification.log)

- iOS Relations can create a directed edge between two selected workspace
  panels. The form captures the attachment and document revision, and
  submits the existing Add Relation operation with the chosen kind and
  optional label. Both installed Direct Simulator modes required explicit
  endpoints, refused a duplicate ordered pair, and confirmed the exact
  new relation from a second client. Both also verified editing and removal
  of that same relation and pairing recovery after relaunch. The workspace
  check and pinned dependency audit passed.
  [Installed default fixture](../reports/rewrite-relation-create-ios-default.log)
  [Installed Worktrees fixture](../reports/rewrite-relation-create-ios-worktrees.log)
  [Workspace and pinned dependency audit](../reports/rewrite-relation-create-check.log)

- The signed Desktop editor probe paired two isolated clients over loopback
  Direct through Share and Join. It verified exact draft convergence, kept
  a stale draft local, and confirmed that the surviving client saved the
  exact bytes after the guest exited. The probe waits for the guest Join
  screen and reacquires each owning window before copying pairing values.
  In-process multi-window editing has its own acceptance gate.
  [Probe command](development.md)
  [Signed two-client Editor result](../reports/native-window/run-5aef60c7183daa6b/desktop-editor-clients.json)
  [Admitted Direct pairing regression](../reports/rewrite-relation-create-desktop-join.log)
  [Two-client editor convergence regression](../reports/rewrite-relation-create-desktop-editor.log)

- The installed OpenCode 1.19.3 model-turn fixture now checks that the native
  session title reaches the default terminal caption before a Conversation
  request. It verifies that a user caption remains in the document while
  the authenticated conversation retains the native title.
  [Installed provider suite](../reports/rewrite-relation-create-opencode.log)

- The isolated Servo Bindgen candidate aligns two build dependencies. The
  pinned native variants used the same Apple Clang, generated byte-identical
  Rust, and passed the C macro and bitfield checks. The frozen audit reports
  one fewer duplicate diagnostic on each release target. Servo's direct
  MPL-2.0 rejection still applies on all eight targets.
  [Replay recipe](../fixtures/servo-svg-alignment/README.md#bindgen-build-dependencies)
  [Candidate audit](../reports/servo-embedding-probe/compatibility-bindgen-summary.json)
  [Native verification](../reports/servo-embedding-probe/compatibility-bindgen-native-smoke.log)

- iOS Relations edits the kind and optional label from a swipe or
  Accessibility action. The existing conditional relation operation
  preserves the ID and endpoints. Both installed Direct Simulator modes
  rejected an edit after a peer relabel, retired the editor on reconnect,
  and confirmed the exact kind and Unicode label through a second client.
  All 40 mobile Rust tests passed. The workspace check and pinned
  dependency audit passed.
  [Installed default fixture](../reports/rewrite-ios-provider-ios-default.log)
  [Installed Worktrees fixture](../reports/rewrite-ios-provider-ios-worktrees.log)
  [Shared generated binding inputs](../reports/rewrite-ios-provider-ios-pins.log)
  [Mobile Rust tests](../reports/rewrite-ios-provider-mobile.log)
  [Workspace and pinned dependency audit](../reports/rewrite-ios-provider-check.log)

- Panel moves follow a chosen split that collapses during the move, including
  a surviving group that merges into a same-axis parent. A later move using
  the retired split ID is rejected. All 39 model document tests and the
  runtime placement undo fixture passed. The exact legacy scenario brings
  the inventory to 366 replacements.
  [Document tests](../reports/rewrite-ios-provider-model.log)
  [Runtime placement undo](../reports/rewrite-ios-provider-layout-rpc.log)
  [Legacy scenario evidence](../reports/rewrite-ios-provider-legacy-layout.log)

- The pinned OpenCode 1.19.3 installed fixture holds a model reply while two
  attached prompts queue. Withdrawing the first prompt clears its attachment
  stage and preserves the second prompt's captured file. The model receives the
  exact surviving bytes. Both attachments are absent from the saved transcript
  and a subsequent manual turn. The full installed OpenCode suite passed.
  [Pinned executable checksums](../reports/rewrite-ios-provider-opencode-pins.log)
  [Installed provider suite](../reports/rewrite-ios-provider-opencode.log)

- The isolated Servo candidate aligns Fontconfig Parser with the XML version
  already used by Usvg. Both versions passed native tests for alias and
  include order, directory resets, entity expansion and malformed XML. The
  locked candidate verifies 948 registry archives and drops one duplicate
  dependency diagnostic on each iOS and Linux target. Advisories and sources
  pass. The direct Servo MPL-2.0 rejection still applies on all eight targets.
  [Replay recipe](../fixtures/servo-svg-alignment/README.md#fontconfig-xml-alignment)
  [Native fixture results](../reports/servo-embedding-probe/compatibility-fontconfig-native-smoke.log)
  [Pinned candidate audit](../reports/servo-embedding-probe/compatibility-fontconfig-summary.json)

- Desktop Repository applies Ignore Whitespace to the file list and the
  selected diff. Compatibility 177 adds filtered inventories for primary
  comparisons and linked worktrees. The runtime omits verified
  whitespace-only text changes and retains structural, binary and unreadable
  changes. The raw comparison restores Stage and Unstage. All 26 Desktop
  Repository tests passed. Separate runtime and Direct fixtures exercised
  real Git comparisons and selected linked-worktree observation.
  The signed macOS Repository probe showed the whitespace-only working
  change in raw mode, hid it when filtering, and restored it on toggle.
  It also verified live updates in an adopted checkout and the managed
  archive, verification, and restoration flow. The workspace check and
  pinned dependency audit passed.
  [Repository suite](../reports/rewrite-whitespace-inventory-desktop.log)
  [Runtime comparison tests](../reports/rewrite-whitespace-inventory-runtime.log)
  [Admitted Direct checkout](../reports/rewrite-whitespace-inventory-direct.log)
  [Signed Repository result](../reports/native-window/run-090467ae529fabaa/desktop-repository.json)
  The separate signed History probe opened the primary commit, its root
  commit, and a distinct commit from the adopted checkout.
  [Signed Repository History result](../reports/native-window/run-a751e6aae2ed67dc/desktop-repository-history.json)
  [Workspace and pinned dependency audits](../reports/rewrite-whitespace-inventory-check.log)

- Dock split collapse merges newly exposed same-axis children with their
  parent while preserving the parent ID, order and effective weights.
  All 38 model document tests and the runtime placement undo fixture passed.
  The exact legacy collapse scenario brings the inventory to 365 replacements.
  [Document tests](../reports/rewrite-whitespace-inventory-model.log)
  [Runtime placement undo](../reports/rewrite-whitespace-inventory-layout-rpc.log)
  [Legacy scenario replay](../reports/rewrite-legacy-dock-collapse-inventory.log)

- The isolated Servo lock incorporates the verified WebRender CoreText
  alignment. The audit verified 950 registry archives. Advisories and sources
  pass. Duplicate diagnostics fall to 20 per macOS target and 11 per iOS
  target, with 11 per Linux target and 10 on Windows. The direct Servo MPL-2.0
  rejection still applies on every target. The offscreen frame remains pending.
  [CoreText replay recipe](../fixtures/servo-svg-alignment/README.md#webrender-coretext-alignment)
  [Combined audit summary](../reports/servo-embedding-probe/compatibility-coretext-composed-summary.json)
  [Raw audit diagnostics](../reports/servo-embedding-probe/compatibility-coretext-composed-audit.tar.gz)

- iOS Relations can remove a shared relation through the swipe action or
  the accessible row action. Removal uses the displayed attachment,
  document revision, and exact relation in a conditional edit. The
  default and Worktrees Simulator fixtures follow the relation to a live PTY,
  reject stale removal actions after reconnect and peer relabeling, and
  confirm from a second client that removal preserved both endpoint
  panels. All 40 mobile Rust tests passed.
  [Installed iOS default fixture](../reports/rewrite-relation-batch-ios-default.log)
  [Installed iOS Worktrees fixture](../reports/rewrite-relation-batch-ios-worktrees.log)
  [Mobile Rust tests](../reports/rewrite-relation-batch-mobile.log)

- The document model enforces one relation per ordered panel pair.
  Updates, clearing optional fields, and removal retain the existing
  relation identity. All 37 model document tests passed. The exact legacy
  relation edit scenario brings the inventory to 364 replacements.
  [Document tests](../reports/rewrite-relation-batch-model.log)
  [Legacy scenario replay](../reports/rewrite-legacy-relation-pair-inventory.log)

- The isolated Servo candidate now aligns Headers, Content Security Policy,
  and WebDriver with the existing SHA and Base64 versions. Both variants
  passed native WebSocket handshake, CSP hash, and WebDriver error tests.
  The combined lock removes eight old versions. The frozen audit removes
  seven duplicate diagnostics per target, leaving 25 on macOS, 13 on iOS,
  11 on Linux, and 10 on Windows. Advisories and sources pass. The license
  findings still include direct Servo MPL-2.0 on every target.
  [Digest audit summary](../reports/servo-embedding-probe/compatibility-digest-summary.json)
  [Native comparison](../reports/servo-embedding-probe/compatibility-digest-native-smoke.log)

- The pinned OpenCode 1.19.3 conventional terminal can attach text files to
  queued prompts. The installed test replaces the source after enqueue,
  observes the exact captured bytes in the matched model request, and
  repeats the same text manually. The attachment stays out of the stored
  conversation and the manual model request. Six staging and cleanup tests
  passed.
  [Installed attachment fixture](../reports/rewrite-opencode-batch-installed.log)
  [Attachment staging tests](../reports/rewrite-opencode-batch-attachment-core.log)
  [Full pinned OpenCode suite](../reports/rewrite-opencode-batch-installed-suite.log)

- The document model rejects directed relation cycles across all four
  relation kinds. A rejected edit preserves the confirmed document, and
  cyclic stored documents use the existing byte-preserving quarantine
  path. All 36 model document tests and 18 runtime document-owner tests
  passed. The runtime fixture verifies the original bytes and warning on
  two fresh opens. Mapping the legacy graph cycle scenario brings the
  inventory to 363 exact replacements.
  [Document tests](../reports/rewrite-opencode-batch-relations.log)
  [Runtime document-owner tests](../reports/rewrite-opencode-batch-document-owner.log)
  [Legacy scenario replay](../reports/rewrite-legacy-relation-cycle-inventory.log)

- A focused Servo WebDriver candidate removes the unused Cookie 0.16.2
  dependency and aligns Thiserror to 2.0.21. Locked metadata across all
  eight release targets removes the three older library and macro entries
  while preserving the default server feature. Native tests verify cookie
  wire fields and exact error messages, status codes, and JSON.
  [Patch and resolver evidence](../fixtures/servo-svg-alignment/README.md)
  [Native wire tests](../reports/servo-embedding-probe/compatibility-webdriver-native-smoke.log)

- The combined private Servo lock applies the verified IPC, Mach2, Jiff,
  Petgraph, SeaQuery Derive, and WebDriver patches. The reconstructed
  baseline reproduced the prior policy diagnostics on all eight targets.
  The combined lock removes eight old package versions and verifies 962
  registry archives. Advisories and sources pass. Duplicate-version
  diagnostics fall to 32 per macOS target, 20 per iOS target, 18 per Linux
  target, and 17 on Windows. Every target still fails dependency bans and
  licenses, including the direct Servo 0.8.0 MPL-2.0 rejection.
  [Combined audit summary](../reports/servo-embedding-probe/compatibility-composed-summary.json)
  [Raw audit diagnostics](../reports/servo-embedding-probe/compatibility-composed-audit.tar.gz)

- Desktop Markdown HTTP and HTTPS links open a workspace Browser tab or
  panel. The private-engine fixture rejects a stale preview and a
  mismatched Browser operation, then confirms the normalized loopback URL
  including its port, query, and fragment. All ten Markdown tests and the
  Browser Library opening regression passed. Signed pointer delivery and
  live rendering remain pending.
  [Markdown tests and worker fixture](../reports/rewrite-opencode-batch-markdown-browser.log)
  [Browser Library regression](../reports/rewrite-opencode-batch-browser-library.log)
  [Browser host process tests](../reports/rewrite-opencode-batch-browser-host.log)
  [Workspace and pinned dependency audits](../reports/rewrite-opencode-batch-check.log)

- Desktop Markdown previews open document-relative workspace file links
  through Files. The worker rechecks the displayed text, preview attachment,
  and editor generation, then uses the existing file authorization and
  editor lifecycle. Seven Markdown tests passed. A private-engine fixture
  rejects a stale click and opens the file with the exact encoded Unicode
  name. Signed pointer delivery awaits an unlocked Mac.
  [Markdown tests](../reports/rewrite-links-batch-markdown.log)
  [Admitted file opening fixture](../reports/rewrite-links-batch-worker.log)
  [Files session tests](../reports/rewrite-links-batch-files.log)
  [Editor session tests](../reports/rewrite-links-batch-editor-session.log)
  [Workspace and pinned dependency audits](../reports/rewrite-links-batch-check.log)

- iOS Relations displays confirmed direction, kind, and label. Following
  a relation selects a visible Terminal only after the workspace rechecks
  the exact relation and current attachment and worktree filter. All 40
  mobile Rust tests passed. Both installed fixture modes followed the
  relation to a live PTY and rejected captured rows after reconnect and
  after a second client removed the relation with both endpoints retained.
  The default mode also verified the retained document quarantine warning.
  [Mobile Rust tests](../reports/rewrite-links-batch-mobile.log)
  [Installed Relations and Worktrees fixture](../reports/rewrite-links-batch-ios-worktrees.log)
  [Installed Relations and quarantine fixture](../reports/rewrite-links-batch-ios-default.log)

- The terminal screen fuzz target exercises JSON and binary packets with
  the pinned nightly harness. It checks round trips and verifies that a
  rejected delta preserves the last accepted frame. The seeded arm64
  AddressSanitizer run completed 10,000 cases with the isolated lock intact.
  All nine fixed terminal screen protocol regressions passed.
  [Target and replay instructions](../fuzz/README.md)
  [AddressSanitizer run](../reports/rewrite-terminal-fuzz-asan.log)
  [Stable protocol tests](../reports/rewrite-links-batch-terminal-screen.log)

- An isolated Servo candidate aligns SeaQuery Derive to Heck 0.5.0 while
  preserving the prior ASCII word boundaries for derived SQL identifiers.
  Locked metadata across all eight release targets removes Heck 0.4.1 from
  the focused graph. Both versions pass native tests for derived identifiers,
  explicit Unicode names, and exact SQLite SQL.
  [Patch and focused verification](../fixtures/servo-svg-alignment/README.md)
  [Native compatibility tests](../reports/servo-embedding-probe/compatibility-heck-native-smoke.log)

- Repository text comparisons now use the virtualized GPUI diff viewer.
  Split and Unified layouts, word emphasis, wrapping, and context reuse the
  verified runtime file sides and hunks. The adapter preserves line order,
  Unicode text, and missing-final-newline markers and rejects unverified
  ranges. All 23 Desktop repository tests passed, including the real-engine
  Stage and Unstage fixture. The macOS probe compiled. The locked console
  prevented on-screen verification.
  [Desktop repository suite](../reports/rewrite-diff-batch-desktop.log)
  [macOS probe compile and console preflight](../reports/rewrite-diff-batch-swift.log)
  [Workspace and pinned dependency audits](../reports/rewrite-diff-batch-check.log)

- iOS Worktrees shows the current attachment's worktree status and panel
  bindings. Selecting a worktree filters the panel list, and All Panels
  clears the filter. Reconnect or removal retires the previous selection.
  All 40 mobile Rust tests passed. The installed iOS Simulator fixture
  creates and archives a managed Git checkout through a second admitted
  client and verifies the UIKit filter, a bound PTY, and stale row refusals.
  The Worktrees fixture uses a healthy document because the runtime blocks
  worktree publication during document quarantine. The default installed
  fixture separately passed the quarantine warning checks.
  [Mobile Rust suite](../reports/rewrite-diff-batch-mobile.log)
  [Installed Worktrees and Direct fixture](../reports/rewrite-diff-batch-ios-app-retry-2.log)
  [Default Direct and quarantine fixture](../reports/rewrite-diff-batch-ios-app-retry-3.log)
  [Private Simulator cleanup](../reports/rewrite-diff-batch-ios-cleanup-2.log)

- The legacy inventory maps the shared Browser viewport scenario to an
  admitted two-client engine test. Both clients observe Mobile dimensions.
  Invalid dimensions and blank navigation preserve the observed sequence and
  viewport. The inventory verifies 362 replacements across 3,284 declarations
  and retains 535 workflows pending review.
  [Two-client engine fixture](../reports/rewrite-diff-batch-browser-legacy.log)
  [Legacy source and test replay](../reports/rewrite-legacy-browser-viewport-inventory.log)
  [Inventory verification](../reports/rewrite-diff-batch-inventory.log)

- iOS shows admitted collaborators on the current Direct connection and
  groups their connections by device. It reports foreground attention and
  terminal focus. Replacing an attachment clears its collaborator list, and
  a failed presence poll leaves document and terminal requests connected.
  All 40 mobile Rust tests passed. The installed iOS 26.5 Simulator fixture
  verifies the app's first presence update and the other client's displayed
  row, including disconnect, reconnect and scene retirement. The fixture uses
  immediate UIKit navigation transitions and checks the actual visible view.
  A private-device check verifies Simulator cleanup after success and failure.
  [Mobile presence and control routing tests](../reports/rewrite-viewport-batch-mobile.log)
  [Installed iOS Direct fixture](../reports/rewrite-viewport-batch-ios-app.log)
  [Private Simulator cleanup](../reports/rewrite-viewport-batch-simulator-cleanup.log)

- Compatibility 176 persists browser viewport settings on the panel.
  Older documents open as Compact. Mobile uses 390 × 844, Desktop uses
  1280 × 800, and Custom accepts integer sides from 1 to 4096 pixels.
  The real engine restores the Mobile setting after restart, rejects stale
  and invalid edits, and retains settings across tab changes. All 14 Desktop
  browser tests passed. The macOS signed-app probe compiles with the viewport
  controls. On-screen verification awaits an unlocked Mac, and resizing a live
  page depends on the Servo renderer.
  [Model defaults and dimensions](../reports/rewrite-viewport-batch-model.log)
  [Admitted engine restore and validation](../reports/rewrite-viewport-batch-engine.log)
  [Desktop browser tests](../reports/rewrite-viewport-batch-desktop.log)
  [macOS probe compile](../reports/rewrite-viewport-batch-swift.log)
  [Workspace and pinned dependency audits](../reports/rewrite-viewport-batch-check.log)

- The legacy Files inventory now maps the missing-target symlink scenario to
  an admitted RPC regression. The runtime returns `Unauthorized` for the escaped
  path even when the target file is absent. The inventory verifies 361
  replacements across 3,284 declarations and retains 535 workflows pending
  review.
  [Focused Files RPC regression](../reports/rewrite-viewport-batch-legacy-files.log)
  [Legacy source replay](../reports/rewrite-legacy-confined-missing-file-inventory.log)
  [Inventory verification](../reports/rewrite-viewport-batch-inventory.log)

- Desktop Files and Markdown admit static lossy and lossless WebP through
  the same bounded image decoder used for PNG and JPEG. The decoder checks
  the complete file structure and dimensions before decoding. Animated,
  malformed, and oversized files fall back to the existing unavailable
  preview or Markdown alternative text. Codec tests cover exact pixels and
  format rejection. The real-engine fixture reads a mixed-case WebP filename
  through Files and Markdown and confirms the same decoded pixels in both.
  The macOS signed-app test probe compiles with both WebP paths. On-screen
  verification awaits an unlocked Mac console.
  [Decoder and preview tests](../reports/rewrite-preview-batch-decoder.log)
  [Admitted Files and Markdown fixture](../reports/rewrite-preview-batch-worker.log)
  [Native probe compile and console preflight](../reports/rewrite-preview-batch-swift.log)
  [Workspace and pinned dependency audits](../reports/rewrite-preview-batch-check.log)

- Four legacy terminal keyboard scenarios now map to the Mac fallback tests.
  They verify that the fallback is absent for plain keys, additional
  modifiers, and simulated non-Mac routing. All 12 terminal keyboard tests
  passed. The inventory verifies 360 replacements across 3,284 declarations
  and retains 535 workflows pending review.
  [Terminal keyboard tests](../reports/rewrite-preview-batch-terminal-keys.log)
  [Legacy source and test replay](../reports/rewrite-legacy-terminal-fallback-inventory.log)
  [Inventory verification](../reports/rewrite-preview-batch-inventory.log)

- The PDF.js stage now packages the pinned Debian Liberation source archive
  and copyright notice alongside the original source archive. The 405-asset
  stage reproduced byte for byte and preserves all 403 earlier asset and
  notice digests. The stage producer, Rust checker and bundle copy reject
  missing or changed source files. The real browser-host process serves the
  pinned viewer assets and admitted PDF byte ranges while keeping all three
  font source files outside the resource origin. An unsigned app assembled
  from the ARM64 release build passes the 405-asset check and preserves all
  three source file digests and the original stage manifest.
  [Offline staging and replay](../reports/rewrite-pdf-debian-stage-replay.json)
  [Rejected source inputs](../reports/rewrite-pdf-debian-stage-negatives.log)
  [Bundle stage copy checks](../reports/rewrite-preview-batch-pdf-copy.log)
  [Private PDF origin verification](../reports/rewrite-preview-batch-pdf-host.log)
  [Unsigned Desktop assembly receipt](../reports/rewrite-preview-batch-app-assembly.json)
  [Embedded PDF asset verification](../reports/rewrite-preview-batch-pdf-bundle.log)

- Desktop shows admitted collaborators grouped by device. The existing
  document connection reports active-window attention, visible canvas or dock
  panels, focus, and real mouse and keyboard interaction. A display or report
  from a retired attachment cannot update its replacement. The real-engine
  worker fixture verifies exact focus and activity, observes the old publisher
  disappear while the runtime stays live, and proves the replacement does not
  replay activity. Presence synchronizes before the workspace opens. All 193
  Desktop tests passed, including the remote picker, Repository, and Scrollback
  worker regressions. The client keeps polling if the runtime refuses a
  presence publication at capacity and retries once a fresh observation shows
  a free slot. Graphical acceptance awaits an unlocked Mac console.
  [Desktop native worker suite](../reports/rewrite-presence-batch-desktop.log)
  [Client presence and recovery](../reports/rewrite-presence-batch-capacity.log)
  [Runtime presence authority](../reports/rewrite-presence-batch-engine-presence.log)
  [Workspace and pinned dependency audits](../reports/rewrite-presence-batch-check.log)

- The iOS foreground workspace shows retained storage warnings on the admitted
  Direct connection. Workspace warnings appear in restricted sessions and clear
  when the attachment retires. Desktop and mobile share the same epoch, revision,
  and reply validation. The mobile poll leaves room for other control traffic.
  All 38 mobile Rust tests passed. The installed iOS 26.5 Simulator fixture
  shows the retained quarantine warning after declining trust, clears it on
  disconnect, and shows it again after reconnect. The device target built as
  part of the candidate probe. Physical-device acceptance remains pending.
  [Mobile Rust tests](../reports/rewrite-presence-batch-mobile.log)
  [Shared warning controller checks](../reports/rewrite-presence-batch-client.log)
  [Engine warning admission](../reports/rewrite-presence-batch-engine-warnings.log)
  [Installed iOS Direct app fixture](../reports/rewrite-presence-batch-ios-app.log)

- The four PDF.js Liberation Sans fonts match Debian's `1:1.07.4-11`
  package byte for byte. An offline replay verifies the Debian patch series,
  the packaged copyright record and the historical build inputs. Two modern
  FontForge builds from independently patched sources produced identical
  outputs. Three raw tables differ from the release. Every character mapping
  matches. Exact historical regeneration remains pending. The earlier stage
  passed checks for all 403 assets.
  [Font rebuild replay](../reports/rewrite-pdf-font-rebuild.json)
  [Replay and rejection cases](../reports/rewrite-pdf-font-rebuild-verification.log)
  [PDF asset stage check](../reports/rewrite-pdf-font-assets-check.log)

- The legacy Review inventory maps the staged rename from `tracked.txt` to
  `folder/naïve file.txt` to the real Git RPC regression. The regression checks
  both literal paths on SHA-1 and SHA-256 v4 indexes. The inventory verifies
  356 replacements across 3,284 declarations in 543 source files and retains
  535 workflows pending review.
  [Real rename regression](../reports/rewrite-presence-batch-legacy-rename.log)
  [Legacy source and test evidence](../reports/rewrite-legacy-unicode-rename-inventory.log)
  [Inventory verification](../reports/rewrite-presence-batch-inventory.log)

- Compatibility 175 adds Stage and Unstage for paired renames in Review. Working
  comparisons recognize unique raw blob and executable-mode matches between
  a deleted tracked file and an untracked regular file within an 8 MiB read
  budget. Ambiguous or changed-content moves remain separate rows. The
  prepared plan carries both oriented paths, and the runtime publishes
  both index entries under one Git index lock. Tests cover stale source and
  destination changes, mismatched pairs, preservation of working bytes and
  unrelated staged entries, and SHA-1 and SHA-256 v4 indexes.
  The real-engine Desktop Review suite verifies staging and unstaging the
  same displayed rename against Git. The signed Repository probe pressed
  Stage and Unstage on a visible rename in an adopted worktree. Stage moved
  exactly the source index entry to the destination. Unstage restored the
  complete NUL-delimited index listing. The working rename and primary
  checkout files and index were preserved.
  [Rename classification and ambiguity checks](../reports/rewrite-index-rename-status.log)
  [Native index and shadow tests](../reports/rewrite-index-rename-unit.log)
  [Files integration suite](../reports/rewrite-index-rename-files.log)
  [Desktop Review suite](../reports/rewrite-index-rename-desktop.log)
  [Native probe compile and sampler](../reports/rewrite-index-rename-swift.log)
  [Signed linked-worktree result](../reports/native-window/run-afc2beb22469137f/desktop-repository.json)
  [Signed rename action trace](../reports/native-window/run-afc2beb22469137f/desktop-repository.err)
  [Workspace and pinned dependency audits](../reports/rewrite-index-rename-check.log)
  [Current admitted index tests](../reports/rewrite-423-index-tests.log)
  [Current Repository session tests](../reports/rewrite-423-repository-session-tests.log)
  [Current workspace and pinned audit](../reports/rewrite-423-workspace-check.log)

- Native compatibility 184 adds the Repository **Changes** view for staged
  and working patches. It retains partially staged rows whose net change
  cancels, shows available net counts on selection, and binds Stage and
  Unstage to their displayed patch and current checkout. Admitted runtime
  tests covered chained renames, canceled net change, unborn HEAD, and
  linked-checkout authority. A real Desktop connection read both patches
  and applied each prepared plan against a private Git index. The ad-hoc
  app built and started. The locked console prevented the signed
  graphical witness from running.
  [Protocol test](../reports/rewrite-424-protocol.log)
  [Combined runtime tests](../reports/rewrite-424-engine-combined.log)
  [Linked runtime test](../reports/rewrite-424-engine-linked.log)
  [Repository session tests](../reports/rewrite-424-repository-session-tests.log)
  [Desktop connection test](../reports/rewrite-424-desktop-live.log)
  [Workspace checks and pinned audit](../reports/rewrite-424-workspace-check.log)
  [Native preflight](../reports/rewrite-424-repository-native.log)

- Native compatibility 185 shows available net counts in the Repository
  Changes list before a file is selected. A canceled partially staged file
  keeps both area entries and 0 additions and deletions. The runtime checks
  linked-checkout authority and bounds count inputs to 8 MiB. Rows stay
  visible when text counts are unavailable. Admitted Git tests verified
  mixed counts, canceled changes, chained renames and an unborn HEAD. A
  real Desktop connection read the collapsed inventory, expanded both
  patches and applied each exact index plan.
  [Admitted inventory tests](../reports/rewrite-425-engine-combined.log)
  [Admitted linked scope](../reports/rewrite-425-engine-linked.log)
  [Desktop connection test](../reports/rewrite-425-desktop-live.log)
  [Workspace checks and pinned audit](../reports/rewrite-425-workspace-check.log)

- Native compatibility 186 adds confirmed Discard for modified tracked
  text files in Repository. The prepared action binds the displayed patch
  and checkout. Apply restores the indexed text under the Git index lock
  and preserves the file's ordinary permissions. Tests verified primary and
  linked checkout isolation, stale-plan refusal, Git conversion refusal,
  and preservation of editor-owned drafts. A real Desktop connection
  rejected a stale action and verified the restored staged bytes. The
  signed graphical replay remains pending on the locked console.
  [Primary runtime test](../reports/rewrite-426-engine-discard-final.log)
  [Linked runtime test](../reports/rewrite-426-engine-linked.log)
  [Confirmation and session tests](../reports/rewrite-426-repository-session.log)
  [Desktop connection test](../reports/rewrite-426-desktop-live.log)
  [Native probe compile](../reports/rewrite-426-discard-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-426-workspace-check.log)

- Repository Discard also recreates deleted tracked text from the selected
  checkout's index. It binds the observed absence and the identity of the
  existing parent. Recreated files use owner-private permissions and retain
  the Git executable bit. Admitted primary and linked tests verified exact
  staged bytes and index preservation. The primary test refused a changed
  parent and protected a retained editor draft across restart. A real
  Desktop connection rejected a stale action after another file appeared,
  then restored the staged bytes after fresh confirmation. The signed
  graphical replay remains pending on the locked console.
  [Foundation publication tests](../reports/rewrite-427-foundation.log)
  [Primary runtime tests](../reports/rewrite-427-engine-discard-final.log)
  [Linked runtime test](../reports/rewrite-427-engine-linked.log)
  [Desktop connection test](../reports/rewrite-427-desktop-live.log)
  [Confirmation and session tests](../reports/rewrite-427-repository-session.log)
  [Native probe typecheck](../reports/rewrite-427-discard-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-427-workspace-check.log)

- A primary-checkout Working Tree or Changes summary opens its working
  file in the workspace Files session without fetching a diff. The worker
  refused an action from a superseded comparison and verified that a fresh
  summary opened the current bytes and dismissed Repository. A Changes row
  uses the working rename destination and excludes deleted paths. Exact
  linked-checkout file admission remains pending. The macOS console was
  locked during verification, so the signed graphical replay stays pending.
  [Real-engine worker test](../reports/rewrite-428-open-worker.log)
  [Repository tests](../reports/rewrite-428-repository.log)
  [Native probe typecheck](../reports/rewrite-428-open-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-428-workspace-check.log)

- Native compatibility 187 opens text from a linked checkout inside the
  workspace through its existing file owner. The runtime verified the exact
  checkout and file identities, refused aliases and replaced checkouts, and
  kept text saves confined to the selected worktree. The real Desktop worker
  opened the linked file from its summary, dismissed Repository, and saved
  an edit while preserving the primary checkout, its index, and the linked
  file's staged bytes. An adopted checkout outside the workspace requires
  a separate admitted connection. The managed-checkout graphical probe
  typechecked. Signed replay remains pending on the locked console.
  [Managed text runtime test](../reports/rewrite-429-engine-open.log)
  [Adopted sibling boundary test](../reports/rewrite-429-engine-linked.log)
  [Real-engine Desktop opening and save](../reports/rewrite-429-open-worker-final.log)
  [Text buffer tests](../reports/rewrite-429-engine-text.log)
  [Editor session tests](../reports/rewrite-429-editor.log)
  [Repository tests](../reports/rewrite-429-repository.log)
  [Native probe typecheck](../reports/rewrite-429-open-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-429-workspace-check.log)

- Native compatibility 188 adds bounded bulk captures for linked
  worktree files inside the workspace. The admitted tests verified exact
  bytes, byte limits, immutable retry, release, and refusal after trust
  revocation or checkout replacement. The real Desktop worker decoded the
  linked WebP and delivered the linked PDF bytes as a private export while
  preserving the originals in both checkouts. An adopted checkout outside
  the workspace requires a separate admitted connection. The native image
  probe typechecked. Signed replay remains pending on the locked console.
  [Managed runtime tests](../reports/rewrite-430-engine-managed.log)
  [Adopted sibling boundary test](../reports/rewrite-430-engine-linked.log)
  [Real-engine Desktop image and document opening](../reports/rewrite-430-open-worker.log)
  [Image preview tests](../reports/rewrite-430-image.log)
  [Primary image and Markdown worker test](../reports/rewrite-430-primary-image.log)
  [Files session tests](../reports/rewrite-430-files.log)
  [File connection tests](../reports/rewrite-430-client-files.log)
  [Document export tests](../reports/rewrite-430-export.log)
  [Native image probe typecheck](../reports/rewrite-430-media-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-430-workspace-check.log)

- Native compatibility 189 resolves an adopted external worktree from the
  trusted source and opens it through separate workspace admission. The
  destination checks the directory and file identities in its own text
  or bulk capture. The real Desktop worker verified the sibling's separate
  trust prompt, loaded its file, and saved through the destination owner
  while preserving the primary file and both Git indexes. The destination
  test refused changed files, changed roots, and aliases. A separate
  destination runtime transferred the exact admitted bytes over bulk and
  refused the same proof with a different root identity. Direct opening
  requires separate access to the destination workspace. The signed local
  replay awaits an unlocked console.
  [Source and destination runtime sockets](../reports/rewrite-431-source-destination-final.log)
  [Destination owner tests](../reports/rewrite-431-destination.log)
  [Real-engine Desktop external open and save](../reports/rewrite-431-handoff-worker.log)
  [Native probe typecheck](../reports/rewrite-431-external-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-431-workspace-check.log)

- The Desktop worktree handoff passed against a private loopback OpenSSH
  daemon with generated keys. The worker verified that the same SSH target
  authenticated for the destination workspace, presented a separate trust
  decision, and saved only the sibling file. Both Git indexes stayed
  byte-identical. The daemon fixture is shared with the existing SSH
  transport replay.
  [OpenSSH handoff worker test](../reports/rewrite-432-ssh-worker.log)
  [SSH picker regression test](../reports/rewrite-432-picker.log)
  [OpenSSH transport test](../reports/rewrite-432-ssh-bridge.log)
  [Workspace checks and pinned audit](../reports/rewrite-432-workspace-check.log)

- Repository shows its bounded inventory in one summary scroller and keeps
  multiple file diffs open. Stage, Unstage, and Discard remain scoped to
  the focused file. The real Desktop worker verified concurrent Working
  Tree and Changes patches, individual collapse, and reuse of a completed
  current patch after Collapse All. The client test verified that pending
  loads retire on collapse. The signed graphical probe typechecked and
  awaits an unlocked console.
  [Repository client tests](../reports/rewrite-433-client.log)
  [Real-engine Desktop expansion test](../reports/rewrite-433-repository-worker-final.log)
  [Repository view and session tests](../reports/rewrite-433-repository-final.log)
  [Native probe typecheck](../reports/rewrite-433-multi-expansion-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-433-workspace-check-final.log)

- Compatibility 190 displays the bounded old and new raster sides for
  expanded Repository comparisons. Runtime fixtures verified exact staged,
  working, historical, and linked bytes, bulk release, and invalidation
  after a same-size edit above the text diff limit. The real Desktop
  worker decoded distinct Index and Working Tree pixels, displayed the
  missing HEAD side in Changes, and cleared previews on collapse.
  PDF and document export regressions passed. The signed graphical probe
  typechecked. Its on-screen replay remains pending on the locked console.
  [Wire and size tests](../reports/rewrite-434-protocol.log)
  [Runtime image captures and invalidation](../reports/rewrite-434-engine-images-final.log)
  [Real-engine Desktop image comparisons](../reports/rewrite-434-image-worker-final.log)
  [Image decoder tests](../reports/rewrite-434-image-decoder.log)
  [Document export tests](../reports/rewrite-434-export.log)
  [Native probe typecheck](../reports/rewrite-434-repository-images-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-434-workspace-check-final.log)

- Review Changes in Files opens the matching file in Repository's combined
  Changes view. The real Desktop worker rejected a stale listing action,
  expanded the exact working diff, and continued through the stage and
  unstage regression. The Repository session also verified a staged-only
  selection. Closing a listing waits for an active native watch operation
  on the file worker so the handoff preserves the connection. Text patches
  display three unchanged lines around each change by default. Full File
  Context shows the bounded text already loaded. The graphical probe
  typechecked and awaits an unlocked console.
  [Real-engine Files handoff](../reports/rewrite-435-context-worker.log)
  [Repository view and session tests](../reports/rewrite-435-repository.log)
  [Files session tests](../reports/rewrite-435-files.log)
  [Engine listing tests](../reports/rewrite-435-engine-listings.log)
  [Native probe typecheck](../reports/rewrite-435-repository-context-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-435-workspace-check.log)

- Compatibility 191 adds Ignore Whitespace to Repository Changes. The runtime
  filters verified content-only rows using the net HEAD-to-working diff.
  Primary and adopted checkout fixtures verified filtered counts, exact
  staged and working patch inputs, and preservation of binary, large,
  structural, and untracked changes. Filtered patches retire mutation
  receipts until the unfiltered view is restored. The Desktop worker
  switched filters during an image diff reload and verified that the
  abandoned read leaves room for the new inventory. Four legacy Repository
  scenarios now reference Rust replacements. The graphical probe
  typechecked and awaits an unlocked console.
  [Wire tests](../reports/rewrite-436-protocol.log)
  [Primary runtime fixture](../reports/rewrite-436-engine-combined.log)
  [Adopted runtime fixture](../reports/rewrite-436-engine-linked.log)
  [Real-engine Desktop replay](../reports/rewrite-436-worker.log)
  [Repository session tests](../reports/rewrite-436-repository.log)
  [Legacy inventory](../reports/rewrite-436-inventory.log)
  [Native probe typecheck](../reports/rewrite-436-combined-whitespace-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-436-workspace-check.log)

- Compatibility 192 adds a staged commit form to Repository Changes and
  Staged. The Desktop session keeps drafts for the exact checkout and
  retires a preview when Git changes. Admitted runtime tests verified first
  and subsequent commits, stale HEAD and index refusal, index lock
  contention, and linked checkout isolation. The real Desktop worker
  submitted a draft and verified the staged blob, parent, and unchanged
  index, working file, and primary HEAD. The transaction uses repository-local
  identity. The signed graphical probe typechecked and awaits an
  unlocked console.
  [Wire tests](../reports/rewrite-437-protocol.log)
  [Admitted staged commits](../reports/rewrite-437-admitted-commit.log)
  [Files regression suite](../reports/rewrite-437-files-regression.log)
  [Repository view and session tests](../reports/rewrite-437-desktop-review.log)
  [Real-engine Desktop worker](../reports/rewrite-437-desktop-worker.log)
  [Native probe typecheck](../reports/rewrite-437-staged-commit-swift.log)
  [Workspace checks and pinned audit](../reports/rewrite-437-workspace-check.log)

- Compatibility 193 records the staged commit in the selected checkout's
  symbolic HEAD reflog. Admitted tests verified exact old and new object
  IDs, first-commit subjects, linked checkout isolation, existing logs
  with automatic creation disabled, and rejection of native lock contention
  and symlinked logs. The commit receipt distinguishes a recorded commit
  from an unsuccessful companion log write. Desktop can retry the staged
  preview while keeping its draft and previous commit status. The real
  Desktop worker recovered a preview blocked by Git's merge state and
  committed the same draft. The signed probe typechecked and awaits an
  unlocked console.
  [Wire tests](../reports/rewrite-438-protocol.log)
  [Admitted Git reflog fixtures](../reports/rewrite-438-admitted-commit.log)
  [Repository view and session tests](../reports/rewrite-438-desktop-review.log)
  [Real-engine Desktop retry](../reports/rewrite-438-desktop-worker.log)
  [Native probe typecheck](../reports/rewrite-438-native-probe.log)
  [Workspace checks and pinned audit](../reports/rewrite-438-workspace-check.log)

- A runtime can load commit author defaults from its host's private
  `device/git-config`. Repository values override the host per key, and
  the resolved signing policy still gates commits. The host reads the file
  once at startup. Admitted tests verified author and committer fields,
  ignored includes and workspace lookalike files, and kept Repository
  reads available after a malformed configuration. Setup is documented
  for local, SSH and foreground runtimes.
  [Runtime Git identity setup](development.md#runtime-git-identity)
  [Git identity parser tests](../reports/rewrite-439-git-identity-unit.log)
  [Admitted commit fixtures](../reports/rewrite-439-admitted-commit.log)
  [Full Files regression suite](../reports/rewrite-439-files-regression.log)
  [Real-engine Desktop author check](../reports/rewrite-439-desktop-worker.log)
  [Workspace checks and pinned audit](../reports/rewrite-439-workspace-check.log)

- Compatibility 194 runs trusted staged commit hooks with the selected
  Git identity. The admitted test verified hook order, exact staged
  bytes, message edits, unauthorized and stale rejection, and refusal
  when a hook changes the staged index. Post-commit failure preserves the
  receipt. The fixture exercised both a failed hook and a hook that moved
  the disposable checkout after publication. The real Desktop worker
  verified the commit warning and the resulting staged blob.
  [Staged commit hook setup](development.md#staged-commit-hooks)
  [Wire tests](../reports/rewrite-440-protocol.log)
  [Admitted Git commit fixtures](../reports/rewrite-440-admitted-commit.log)
  [Real-engine Desktop hook warning](../reports/rewrite-440-desktop-worker.log)
  [Repository view and session tests](../reports/rewrite-440-desktop-review.log)
  [Full Files suite replay](../reports/rewrite-440-files-regression-replay.log)
  [Workspace checks and pinned audit](../reports/rewrite-440-workspace-check.log)

- Staged commits support SSH signing with the runtime host's private
  `device/git-signing-key`. Git verified the signatures on SHA-1 and
  SHA-256 commit objects. Admitted tests also verified the exact staged
  blob and author, rejection of unavailable or insecure keys, and
  repository overrides. Restart cleanup retired an interrupted private
  signing snapshot while preserving unrelated entries and symlinks.
  The real Desktop worker created a signed commit using the device key
  and verified it with Git.
  [Runtime SSH signing setup](development.md#runtime-git-identity)
  [Admitted signed commit fixtures](../reports/rewrite-441-admitted-commit.log)
  [Signing snapshot cleanup test](../reports/rewrite-441-signing-cleanup.log)
  [Real-engine Desktop signing test](../reports/rewrite-441-desktop-worker.log)
  [Full Files regression suite](../reports/rewrite-441-files-regression.log)
  [Workspace checks and pinned audit](../reports/rewrite-441-workspace-check.log)

- Staged commit signing supports OpenPGP through the host's private
  `device/git-openpgp` keyring. The gated fixture used a certification
  primary and a signing subkey in SHA-1 and SHA-256 repositories. Git
  verified the authorized key hierarchy, and the runtime rejected
  repository attempts to substitute the program or key.
  [Runtime signing setup](development.md#runtime-git-identity)
  [Native OpenPGP commit verification](../reports/rewrite-442-openpgp.log)
  [Git identity regression tests](../reports/rewrite-442-git-identity.log)
  [Full Files regression replay](../reports/rewrite-442-files-regression-replay.log)
  [Real-engine Desktop SSH signing regression](../reports/rewrite-442-desktop-worker.log)
  [Workspace checks and pinned audit](../reports/rewrite-442-workspace-check.log)

- Staged commit signing supports X.509 with a host-configured GpgSM
  executable, a pinned 40-digit hexadecimal certificate fingerprint,
  and a private `device/git-x509` keyring. Native Git verified the CMS
  signatures in SHA-1 and SHA-256 repositories. The runtime rejected
  repository signer and certificate overrides while preserving the staged index.
  The verifier fixture translates Git's stdin argument for GpgSM 2.5.21.
  The existing OpenPGP and Desktop SSH signing regressions passed.
  [Runtime signing setup](development.md#runtime-git-identity)
  [Native X.509 commit verification](../reports/rewrite-443-x509.log)
  [OpenPGP regression](../reports/rewrite-443-openpgp-regression.log)
  [Real-engine Desktop SSH signing regression](../reports/rewrite-443-desktop-worker.log)
  [Files regression suite](../reports/rewrite-443-files-regression.log)
  [Workspace checks and pinned audit](../reports/rewrite-443-workspace-check.log)

- Repository's Branches view creates a branch and switches the selected
  checkout. Compatibility 195 binds the submitted name to the visible
  checkout, symbolic HEAD or detached state, and exact start commit when
  one exists. Native runtime tests cover SHA-1 and SHA-256 repositories,
  an adopted linked checkout, and a checkout before the first commit.
  They confirm that compatible staged and working bytes survive and
  that the runtime refuses stale requests, occupied branch names, and
  conflicting tracked or ignored files.
  [Runtime Files tests](../reports/rewrite-445-files.log)
  [Desktop branch session tests](../reports/rewrite-445-desktop-branch-session-final.log)
  [Real-engine Desktop worker](../reports/rewrite-445-desktop-worker-final.log)
  [Workspace checks and pinned audit](../reports/rewrite-445-workspace-check.log)

- Repository's Branches view also switches to an existing local branch
  or creates and switches to a local branch that tracks a displayed
  remote branch.
  Compatibility 196 binds the displayed target ref and commit to the
  selected checkout. The native runtime checks cover SHA-1 and SHA-256,
  refusal of a stale tip or a branch used by a linked checkout, and
  preservation of compatible staged and working edits. The offline
  tracking fixture verifies the exact upstream, refusal of an occupied
  local name, and protection against an existing Git config lock.
  [Admitted branch switch tests](../reports/rewrite-446-switch.log)
  [Desktop branch session tests](../reports/rewrite-446-desktop-session-final.log)
  [Real-engine Desktop worker](../reports/rewrite-446-desktop-worker-final.log)
  [Workspace checks and pinned audit](../reports/rewrite-446-workspace-check.log)

- Repository's Branches view offers confirmed Delete Branch for local,
  noncurrent branches. Compatibility 197 binds the confirmation to
  the displayed branch and selected checkout. The runtime invokes
  Git's merged-branch rule from the primary repository and refuses an
  already-held config lock. Native tests cover SHA-1 and SHA-256,
  upstream-merged and HEAD-merged deletion, linked-worktree protection,
  a stale tip, and preservation of the index, local edits, and file
  filter configuration.
  [Admitted branch deletion tests](../reports/rewrite-447-delete-final.log)
  [Desktop confirmation test](../reports/rewrite-447-desktop-session.log)
  [Real-engine Desktop worker](../reports/rewrite-447-desktop-worker-final.log)
  [Files regression suite](../reports/rewrite-447-files-final.log)
  [Workspace checks and pinned audit](../reports/rewrite-447-workspace-check-final.log)

- Repository's Branches view offers confirmed Clean Up Merged Branches.
  Compatibility 198 preserves the exact eligible refs shown at confirmation
  and uses Git's non-forcing deletion rule. The SHA-1 and SHA-256 runtime
  fixture confirms mixed outcomes, including preservation of stale,
  unmerged, in-use, and undisplayed branches, plus the exact index, HEAD,
  and working files. Cleanup rejects duplicate targets even when their
  wire encodings differ.
  [Admitted branch cleanup test](../reports/rewrite-448-cleanup-runtime.log)
  [Desktop confirmation test](../reports/rewrite-448-desktop-session.log)
  [Real-engine Desktop worker](../reports/rewrite-448-desktop-worker.log)
  [Files regression suite](../reports/rewrite-448-files.log)
  [Workspace checks and pinned audit](../reports/rewrite-448-workspace-check.log)

- Repository offers Stash Changes and Pop Stash for the selected
  checkout. Compatibility 199 binds both operations to HEAD and the
  shared stash tip. The native SHA-1, SHA-256, and adopted checkout
  fixtures verify distinct staged and working snapshots, preserved
  untracked files, stale-tip refusal, and conflict retention. A successful
  Pop uses Git's default index behavior. The Files suite also verifies
  refusal of a configured external merge driver with the stash and
  index preserved.
  [Admitted stash tests](../reports/rewrite-449-stash-runtime.log)
  [Desktop stash session](../reports/rewrite-449-desktop-session.log)
  [Real-engine Desktop worker](../reports/rewrite-449-desktop-worker.log)
  [Files regression suite](../reports/rewrite-449-files.log)
  [Workspace checks and pinned audit](../reports/rewrite-449-workspace-check.log)

- Repository's Branches view submits Fetch for `origin` and refreshes
  the comparison and branch inventory. Compatibility 200 supports
  anonymous HTTPS and workspace-confined bare repositories. The local
  SHA-1 and SHA-256 fixture verifies scoped update and pruning, refusal
  of unsafe mappings, rewrites and escaping aliases, and preservation
  of HEAD, index, working files, tags, FETCH_HEAD, and other remotes.
  A separate admitted check verified live anonymous HTTPS into a named
  tracking ref.
  [Admitted local Fetch](../reports/rewrite-450-fetch-runtime.log)
  [Admitted live HTTPS Fetch](../reports/rewrite-450-https-runtime.log)
  [Desktop Fetch session](../reports/rewrite-450-desktop-session.log)
  [Real-engine Desktop worker](../reports/rewrite-450-desktop-worker.log)
  [Files regression suite](../reports/rewrite-450-files.log)
  [Workspace checks and pinned audit](../reports/rewrite-450-workspace-check.log)

- Repository's Branches view offers Pull (Fast-Forward) for an attached
  local branch with a configured remote upstream. Compatibility 201
  revalidates the checkout and HEAD after scoped Fetch and integrates
  using native Git. The admitted SHA-1 and SHA-256 fixture verifies
  preservation of disjoint staged and working edits and refusal of
  stale HEAD, required merge signature verification, overlapping edits,
  and divergent history. Pull in an adopted linked checkout preserves
  the primary checkout.
  [Admitted Pull tests](../reports/rewrite-451-pull-runtime.log)
  [Live HTTPS Fetch regression](../reports/rewrite-451-https-fetch.log)
  [Files regression suite](../reports/rewrite-451-files.log)
  [Desktop Pull session](../reports/rewrite-451-desktop-session-final.log)
  [Real-engine Desktop worker](../reports/rewrite-451-desktop-worker-final.log)
  [Workspace checks and pinned audit](../reports/rewrite-451-workspace-check-final.log)

- Fetch and Pull can use the runtime's explicitly injected GitHub
  credential for its authorized HTTPS repository. The native
  subprocess uses the existing anonymous pipe and checks the exact
  protocol, host, and repository path. Native tests use a synthetic
  token to verify the authorized path, anonymous behavior on a mismatch,
  and refusal of a remote name shadowing the authorized URL.
  [Native Fetch credential tests](../reports/rewrite-452-native-credential.log)
  [Existing PR credential regression](../reports/rewrite-452-pr-regression.log)
  [Real-engine Desktop worker](../reports/rewrite-452-desktop-worker.log)
  [Files regression suite](../reports/rewrite-452-files.log)
  [Live public Fetch with unrelated credential provisioned](../reports/rewrite-452-https-fetch-final.log)
  [Workspace checks and pinned audit](../reports/rewrite-452-workspace-check-final.log)

- Repository's Branches view offers Push of the displayed attached
  branch to its configured upstream. Compatibility 202 sends one
  non-forcing refspec to an authorized GitHub HTTPS repository or a
  workspace-confined bare destination. The admitted SHA-1 and SHA-256
  fixture verifies exact commit selection even with a same-named
  hexadecimal ref, a distinct configured push URL, stale and divergent
  refusal, preservation of staged and working edits, and sender and
  receiver hook suppression. On a case-insensitive filesystem the
  fixture verifies refusal of an aliased receiver reflog. Repositories
  requiring signed pushes are refused before transfer.
  [Admitted Push tests](../reports/rewrite-453-push-runtime-final.log)
  [Desktop Push session](../reports/rewrite-453-desktop-session.log)
  [Real-engine Desktop worker](../reports/rewrite-453-desktop-worker-final.log)
  [Shared credential tests](../reports/rewrite-453-credential-regression.log)
  [Live anonymous HTTPS Fetch regression](../reports/rewrite-453-https-fetch.log)
  [Files regression suite](../reports/rewrite-453-files.log)
  [Workspace checks and pinned audit](../reports/rewrite-453-workspace-check.log)

- Repository's Branches view offers Merge (Fast-Forward) from a different
  local branch into the selected attached checkout. Compatibility 203 binds
  both observed tips and uses the isolated native fast-forward path. The
  admitted SHA-1 and SHA-256 fixture verifies exact commit selection despite
  a hexadecimal ref alias, preserves disjoint staged and working edits,
  exercises a verified linked checkout, and checks stale tip, overlap,
  divergence, in-progress merge, and signature policy refusals.
  [Files suite and admitted merge fixture](../reports/rewrite-454-files.log)
  [Desktop merge session](../reports/rewrite-454-desktop-session.log)
  [Real-engine Desktop worker](../reports/rewrite-454-desktop-worker.log)
  [Workspace checks and pinned audit](../reports/rewrite-454-workspace-check.log)

- Repository's Worktrees view offers confirmed Merge into Primary.
  Compatibility 204 binds a verified linked checkout and both attached
  branch tips. The runtime previews the merge with local Git before touching
  the primary checkout. The admitted fixture covers ordered merge parents in
  SHA-1 and SHA-256 repositories, exact source preservation, and refusal of
  dirty, stale, conflicting, and signing-required operations. The managed
  fixture also checks untracked files and protects ignored nested linked
  checkouts from incoming tracked paths. The legacy inventory now maps the
  dirty-primary and conflict scenarios.
  [Files suite and admitted merge fixtures](../reports/rewrite-455-files-final.log)
  [Desktop confirmation session](../reports/rewrite-455-desktop-session.log)
  [Real-engine Desktop worker](../reports/rewrite-455-desktop-worker-final.log)
  [Legacy inventory validation](../reports/rewrite-455-inventory.log)
  [Workspace checks and pinned audit](../reports/rewrite-455-workspace-check.log)

- Repository's Worktrees view offers confirmed Update from Primary.
  Compatibility 205 integrates the observed local primary commit into the
  observed clean linked checkout. Native conflicts remain in the linked
  checkout for local resolution. The admitted SHA-1 and SHA-256 fixture
  verifies ordered merge parents, committed source bytes despite primary
  edits, stale and dirty refusal, and native conflict stages confined to
  the linked checkout. Fetch is a separate operation.
  [Files suite and admitted update fixture](../reports/rewrite-456-files.log)
  [Desktop confirmation tests](../reports/rewrite-456-desktop-session.log)
  [Real-engine Desktop worker](../reports/rewrite-456-desktop-worker.log)
  [Workspace checks and pinned audit](../reports/rewrite-456-workspace-check.log)

- The ad-hoc-signed macOS app verified both worktree integration actions
  through Accessibility. The native probe read the displayed branch tips,
  cancelled the first merge without changing either checkout, and confirmed
  a merge with exactly two ordered parents. It then fast-forwarded the linked
  branch and verified that a later conflict left all three index stages and
  the exact merge source in a different linked checkout. The primary
  checkout's branch, index, and working files were preserved by both updates.
  [Native protocol 205 result](../reports/native-window/run-8350b932d1894f82/desktop-worktree-integration.json)
  [Native Accessibility actions](../reports/native-window/run-8350b932d1894f82/desktop-worktree-integration.err)

- The same compatibility 205 bundle came from `cargo xtask dev --native
  --fresh` with ad-hoc signing and no Apple team identifier. A Browser run
  reached the loopback origin and stalled before the first visible frame.
  The retry captured initial paint, repaint, and a distinct frame after
  614 pixels of native wheel input in the Browser panel.
  [Browser paint and scroll result](../reports/native-window/run-11bb956a77099624/desktop-browser-panel-dev.json)
  [Browser first-frame stall](../reports/native-window/run-c2c5343f0e27b1d1/desktop-browser-panel-dev.err)
  [Workspace checks and pinned audit](../reports/rewrite-457-workspace-check.log)

- The opt-in Browser trace records demand, host replies, copy, release, and
  GPUI paint submission. A failed native run admitted and queued the first
  frame while active. The screen witness later lost foreground while the
  exact window and address remained available. A second run reacquired
  foreground and displayed Retry after a pull error before any loopback
  requests. The comparison that defers repaint until after load also
  failed at the pull before reaching the origin. A fresh bundle and a
  repeat with the same bundle both reacquired their exact window and
  verified initial paint, repaint, and scrolling. The cause of the early
  pull error remains open.
  [Frame handoff](../reports/native-window/run-8f3373bea304a95a/probe.log)
  [Window and address observations](../reports/native-window/run-8f3373bea304a95a/desktop-browser-panel-dev.err)
  [Early pull failure](../reports/native-window/run-5ce2c089c67cfc74/probe.log)
  [Reactivation and Retry observations](../reports/native-window/run-5ce2c089c67cfc74/desktop-browser-panel-dev.err)
  [Post-load comparison](../reports/native-window/run-cd4e42adf490db2c/desktop-browser-panel-dev.err)
  [Fresh signed app](../reports/native-window/run-bb77d5f2997ad4c4/desktop-browser-panel-dev.json)
  [Repeat with the same signed bundle](../reports/native-window/run-5c827b601d48f5da/desktop-browser-panel-dev.json)
  [Workspace checks and pinned audit](../reports/rewrite-458-workspace-check.log)

- Browser launch diagnostics label the failed phase and retain the original
  I/O cause. Native broker startup has a 15-second aggregate budget for code
  validation and two independently bounded XPC exchanges. Paused-clock tests
  verify an admissible startup sequence cut short by the previous aggregate
  budget and a hung startup that still expires. Both graphical baselines
  passed, so the phase of the earlier intermittent error remains unconfirmed.
  [Native deadline and error-context tests](../reports/rewrite-459-native-unit.log)
  [Initial graphical baseline](../reports/native-window/run-bddc2c2fc8663c87/desktop-browser-panel-dev.json)
  [Repeated graphical baseline](../reports/native-window/run-4bd8f5e26c12ad7a/desktop-browser-panel-dev.json)
  [New budget with native paint, repaint, and scroll](../reports/native-window/run-7ff11ebc114be181/desktop-browser-panel-dev.json)
  [Development and release-identity authentication fixture](../reports/rewrite-459-broker-auth.log)
  [Workspace checks and pinned audit](../reports/rewrite-459-workspace-check.log)

- The Browser profile slot binds pending startup to its launch mode and
  exact page connector. A replacement gets its own attempt after an
  unrelated launch fails. An old connector's retirement leaves another
  connector's pending launch in place once it acquires the slot.
  Native-feature Browser tests verify both cases and the existing profile
  shutdown and flush. The isolated Servo fixture reaped a routed child,
  reopened its profile with cookies and local storage intact, and verified
  a separate profile at the same HTTP origin.
  [Browser lifecycle tests](../reports/rewrite-460-browser-suite.log)
  [Isolated XPC profile handoff](../reports/rewrite-460-profile-handoff.log)
  [Pinned dependency audit](../reports/rewrite-460-pinned-audit.log)
  [Workspace check stopped in concurrent agent launch code](../reports/rewrite-460-workspace-check-latest.log)

- Foreground repository reads, content search, and project skill operations
  now wait for the serialized trust worker through at most 16 queued slots.
  Waiting requests release their slot when canceled and reverify durable
  trust when admitted. Idle terminal caption checks skip the worker.
  Automatic skill reconciliation can complete after the trust or CLI
  policy transition instead of losing work to brief contention.
  All 55 standard Files cases passed under serial and two-thread schedules.
  The trust suite verified overflow, cancellation, and revalidation.
  Both separately gated Files cases also passed using a disposable second
  filesystem and the pinned public HTTPS catalog with an empty environment.
  [Serial Files suite](../reports/rewrite-files-recovery-serial.log)
  [Two-thread Files suite](../reports/rewrite-files-recovery-parallel.log)
  [Trust worker tests](../reports/rewrite-files-recovery-trust.log)
  [Native cross-filesystem worktree creation](../reports/rewrite-files-recovery-cross-filesystem.log)
  [Live pinned public catalog installation](../reports/rewrite-files-recovery-public-catalog.log)
  [Workspace and pinned dependency audits](../reports/rewrite-files-recovery-check.log)

- Compatibility 174 adds Stage and Unstage to Desktop Review and admits
  them for verified selected linked worktrees. The desktop enables the
  action after the prepared one-path diff matches the displayed diff. It
  retires the exact plan on a selection, checkout, comparison, connection,
  or observed content change. The linked index owner rechecks the recorded
  managed or adopted generation and native Git identities before
  publication. The admitted fixture edits the linked index, preserves the
  primary index, and refuses a plan carried across checkout replacement.
  The real-engine Desktop worker passes fresh Stage and Unstage and
  rejects an earlier plan after an external file edit. The signed Repository
  probe compiles with linked index verification. On-screen acceptance awaits
  an unlocked console.
  [Linked ownership checks](../reports/rewrite-review-index-authority.log)
  [Admitted linked Stage and Unstage](../reports/rewrite-review-index-linked.log)
  [Desktop Review controls, session, and worker](../reports/rewrite-review-index-desktop.log)
  [Signed Repository probe compilation](../reports/rewrite-index-edit-native-probe.log)
  [Workspace and pinned dependency audits](../reports/rewrite-review-index-check.log)

  The Stage and Unstage verification exposed a broader Files regression.
  Those initial results preceded the trust-worker scheduling fix above.
  [Original serial Files regression suite](../reports/rewrite-review-index-files-serial.log)

- Compatibility 173 adds `repository.prepareIndexEdit` and
  `repository.applyIndexEdit` for one-path Stage and Unstage in a trusted
  workspace checkout. The runtime compares the observed path, HEAD, index,
  and working bytes where applicable under Git's index lock. It uses
  built-in clean conversion and prepares index bytes in a private Git
  repository. The admitted fixture verifies native v4 indexes with SHA-1
  and SHA-256, clean conversion, new files and deletions, preservation of
  unrelated staged entries, and refusal of stale HEAD or working bytes and
  a foreign lock.
  [Native lock, clean, and shadow index tests](../reports/rewrite-index-edit-engine.log)
  [Admitted Git index and Files tests](../reports/rewrite-index-edit-admitted.log)
  [Workspace and pinned dependency audits](../reports/rewrite-index-edit-check.log)

- A managed macOS Direct listener can publish through an explicitly
  provisioned `cate-engine serve --bonjour-helper` executable. The engine
  refuses helper paths inside the workspace, binds publication to the
  observed interface, and keeps manual listeners outside discovery. The
  native helper uses system DNS-SD and only advertises a runtime public-key
  digest as a selection hint in TXT. Candidate dialing still requires
  pinned QUIC and the workspace hello.
  `cargo xtask test-native --bonjour` verifies genuine LocalOnly DNS-SD
  publication and withdrawal, a mismatched hint, rejection of a listener
  that copies the hint, and successful negotiation with the pinned runtime.
  It starts the real engine and observes enable, Off, exit, persisted
  restart, and manual-host exclusion. A paired desktop fixture moves the
  runtime twice and keeps the saved pairing intact. It verifies rejection
  of the listener that copied the hint, ignoring an unrelated hint, and
  reuse of the last admitted address by the live desktop session.
  The native shell reads the executable from the app's real Helpers
  directory and supplies it to verified local engine starts. Release
  assembly stages it with the desktop's architecture and deployment target;
  native development signs it and provisions a stable per-run copy for the
  prelaunched engine. A disposable release-profile build with reduced
  optimization verifies the helper digest and the app's Local Network
  declarations. Its ad-hoc signature verifies recursively. Developer ID
  permission attribution, physical LAN acceptance and non-Apple adapters
  remain pending.
  [Native Bonjour and managed Direct lifecycle](../reports/rewrite-bonjour-native.log)
  [Paired desktop reconnect through native Bonjour](../reports/rewrite-desktop-bonjour-native.log)
  [Signed development bundle and helper tamper check](../reports/rewrite-desktop-bonjour-bundle.log)
  [Assembled desktop fixture and signature check](../reports/rewrite-desktop-bonjour-assembly.log)
  [Unsigned assembly receipt](../reports/rewrite-desktop-bonjour-assembly.json)
  [Desktop helper path validation](../reports/rewrite-desktop-bonjour-settings.log)
  [Transport and candidate-authentication tests](../reports/rewrite-bonjour-unit.log)
  [Workspace executable and alias refusal](../reports/rewrite-bonjour-provisioning.log)
  [Direct runtime regression tests](../reports/rewrite-desktop-bonjour-direct-regression.log)
  [Workspace and pinned dependency audits](../reports/rewrite-desktop-bonjour-check.log)

- Markdown diagram selection now retains the parser's exact fence span and
  source under the current editor and workspace attachment. The trusted
  editor offers Render diagram for supported fences and reports renderer
  availability inline while keeping source visible. The native binary
  tests verify stale preview and attachment rejection, a replaced source,
  and feedback scoped to one of two identical fences. Decoded Mermaid
  and MathJax labels use the same allowlist as literal labels while
  retaining the original snapshot and span. The admitted
  fixture rejects a sibling fence, a replaced snapshot, a different
  editor, and a stale attachment. The signed graphical run waits for an
  unlocked Mac. Visible rendered output still requires Servo.
  In an app bundle, the desktop discovers the regular sibling browser
  executable and the asset directories under Resources. A valid diagram
  selection launches that host only when the diagram stage is configured.
  The admitted fixture verifies that a stale request leaves it unopened,
  a valid request verifies the configured assets, and workspace closure
  reaps the same child. With both pinned stages configured, one process
  serves independent PDF and diagram captures. Shipping the eligible host
  remains a release gate.
  [Native Markdown parser fixtures](../reports/rewrite-native-editor-markdown.log)
  [Decoded fence and exact selection tests](../reports/rewrite-lifecycle-markdown.log)
  [Encoded fence through the admitted host](../reports/rewrite-lifecycle-diagram-origin.log)
  [Admitted Markdown selection fixture](../reports/rewrite-native-editor-diagram-workspace.log)
  [Native diagram action and source fallback](../reports/rewrite-editor-acceptance-diagram-desktop-final.log)
  [Pinned diagram host test](../reports/rewrite-editor-acceptance-diagram-host.log)
  [Current admitted workspace replay](../reports/rewrite-editor-acceptance-diagram-workspace-verified.log)
  [App bundle browser discovery](../reports/rewrite-host-composition-bundle-discovery.log)
  [Configured host lifetime](../reports/rewrite-host-composition-diagram-workspace.log)
  [Shared PDF and diagram process](../reports/rewrite-host-composition-shared-host.log)

- The desktop workspace opens a diagram capture on its owned browser
  host from a caller-supplied Markdown block. The typed pipe fixture checks
  immutable source, bounded ranges, and renderer-specific scripts. The
  admitted workspace fixture confirms that a same-epoch reconnect
  retires the old attachment's handle, a newer capture survives stale
  close, and shutting the workspace's browser resources reaps the host.
  Servo rendering remains pending.
  [Typed desktop pipe fixture](../reports/rewrite-mobile-diagram-pipe.log)
  [Admitted workspace diagram fixture](../reports/rewrite-mobile-diagram-workspace.log)
  [Shared-pipe PDF regression](../reports/rewrite-mobile-diagram-pdf-regression.log)

- The local Prompt Queue offers **Choose Files** when an exact terminal
  reports its verified attachment checkout. Compatibility 154 carries the
  checkout in the terminal queue snapshot. The picker merges paths with
  the typed draft, rejects outside paths and excessive selections, and
  drops results if the composer or checkout has changed. The installed
  Claude fixture verifies that the exact terminal reports its actual
  checkout and still stages the original file snapshot. The locked Mac
  console prevented an on-screen picker run.
  [Desktop picker fixture](../reports/rewrite-picker-origin-desktop.log)
  [Installed checkout and attachment fixture](../reports/rewrite-picker-origin-claude.log)

- The browser host can admit a pinned Mermaid and MathJax candidate stage
  through its private pipe. Each document receives an opaque origin with
  bounded source reads and scripts for its renderer. The host fixture
  rejects cross-origin reads, encoded traversal, changed assets, and a
  stale close against a newer diagram. Native presentation and release
  packaging remain pending.
  [Diagram stage verification](../reports/rewrite-diagram-stage.json)
  [Browser host fixture](../reports/rewrite-picker-origin-host.log)

- Offline desktop diagram packaging reproduces the existing browser-host
  resources with a pinned schema-2 asset overlay. It includes 104 asset
  entries and extracts 67 notice files for all 65 packages identified in
  Mermaid's source map. The packaged resources pass the browser host's
  private-origin fixture. The verifier rejects omitted or modified notices,
  unexpected files, symlinks, corrupt archives, and removal of pending
  release gates. ELK corresponding-source review, STIX2 glyph lineage,
  application bundle integration, and Servo rendering remain pending.
  [Packaging and replay](../assets/browser/diagrams/README.md)
  [Manifest and notice verification](../reports/rewrite-diagram-packaging-verification.log)
  [Browser host using the packaged resources](../reports/rewrite-skills-pins-diagram-host.log)

- The ELK source stage matches the embedded Mermaid input to the exact
  ElkJS npm bundle and the bundle committed at its publication revision.
  It preserves the pinned ElkJS source and an official Eclipse ELK 0.12.0
  candidate, with an inventory spanning all ten imported Java source roots.
  The publishing attestation identifies the ElkJS commit. Exact provenance
  for the generating Eclipse ELK checkout and mutable Gradle snapshot
  remains pending, along with runtime source and notice coverage.
  [ELK source replay](../reports/rewrite-mermaid-elk-source-verification.log)
  The contemporaneous ELK master and the 0.12.0 release match all 645
  inventoried inputs and both notices. The public CI record still leaves
  the resolved MELK snapshot and worker's exact source checkout unresolved.
  The explicit distribution check verifies stage integrity before refusing
  pending ELK and STIX2 reviews.
  [Historical comparison and distribution gate](../reports/rewrite-mermaid-elk-history-verification.log)
  The stable MELK 0.12.0 source JAR matches 10 editable and 42 checked-in
  generated members of the pinned Eclipse ELK release. The offline verifier
  checks 69 member digests and traces eight additional generated Java
  sources to their Xtend inputs. Worker snapshot provenance remains open.
  [Stable MELK source comparison](../reports/rewrite-mermaid-melk-source.json)
  [Deterministic replay and tamper checks](../reports/rewrite-mermaid-melk-source-verification.log)

- Compatibility 153 enables Grok **Usage** on a live terminal. The engine
  pins the transcript only after an authenticated Stop from the exact
  checkout and provider session. The owned PTY and admitted socket fixture
  verifies pending usage before Stop, rejection of a foreign checkout,
  incremental totals with duplicate responses counted once, and rejection
  of a replaced transcript. Signed Grok Build 1.0.83 reports Running and
  Idle through the Cate bridge and returns matching live and historical
  totals of 19 input and 7 output tokens. Both the single-turn and
  interactive CLI gates pass. The desktop Usage view remains unverified.
  [Owned PTY and socket fixture](../reports/rewrite-grok-math-socket.log)
  [Signed Grok PTY gates](../reports/rewrite-picker-origin-grok-proof.log)

- Grok now resumes an authenticated provider session after a Cate runtime
  restart. The proof binds the exact checkout, updates file identity, and
  bounded companion chat history. A changed or symlinked companion blocks
  resume, and a later authenticated Stop can refresh the proof. The signed
  Apple Silicon CLI fixture verifies the new runtime epoch and original
  provider session ID, then submits typed input and receives a second reply
  using the original conversation through a private loopback model.
  An exact retry using the original exited cursor returns the same resume
  receipt and leaves exactly one live terminal before the follow-up turn.
  [Signed restart and conversation contract](../reports/rewrite-parallel-grok-resume-verified.log)
  [Installed Grok exact retry](../reports/rewrite-lifecycle-queues-grok.log)
  [Resume proof and rejection cases](../reports/rewrite-parallel-grok-resume-proof.log)

- Runtime startup reclaims receipt-backed prompt attachment stages after
  obtaining the workspace lease. A subprocess fixture holds the lease
  and stages a real attachment, then is terminated. Competing startup
  preserves its files, and the replacement runtime removes the abandoned
  stage. Fixtures also preserve changed, replaced, and receipt-less stages.
  [Crash and ownership fixtures](../reports/rewrite-pdf-recovery-crash.log)

- The Prompt Queue accepts up to four checkout-relative text files in
  Codex, Claude Code, and Pi sessions. Compatibility 151 binds capture to the
  exact live terminal, and 152 enables Claude Code. Pinned Codex 0.155.0 and
  Claude Code 2.1.311 fixtures queue a file during a held turn, change the
  original file, and verify that the queued model request receives the
  original snapshot and completion cleans it up. The Claude fixture also
  verifies that a manually submitted recovery turn receives no attachment
  context. The pinned Pi 1.6.0 gate delivers the original UTF-8 as
  transient user text on the exact queued turn. It retains the stage
  during the turn, cleans it on settlement, and verifies that the next
  manual request and saved transcript omit the attachment. A second
  attachment queued behind the held turn survives withdrawal of the first
  prompt. The fixture confirms only the withdrawn snapshot is deleted and
  neither its prompt nor its bytes reaches the model or saved transcript.
  Other attachment providers and on-screen verification remain pending.
  [Installed Codex attachment gate](../reports/rewrite-prompt-origin-codex.log)
  [Installed Claude attachment gate](../reports/rewrite-provider-pdf-claude.log)
  [Installed Pi attachment gate](../reports/rewrite-pi-queue-installed.log)
  [Installed Pi attachment withdrawal](../reports/rewrite-parallel-pi-attachment-withdraw.log)
  [Confined staging tests](../reports/rewrite-prompt-origin-staging.log)
  [Desktop unit suite with the private engine](../reports/rewrite-prompt-origin-desktop-serial.log)

- Workspace **Usage** offers Grok history in compatibility 152. The engine
  reads exact workspace and linked-checkout buckets from the configured
  Grok store, reports per-model tokens and costs, and verifies file identity
  across scan pages. Reader and admitted socket fixtures cover scope,
  dates, costs, continuation, and replacement. The desktop controller
  retires the prior scan when Grok is selected. The pinned Grok Build
  1.0.83 gate reads token totals from a loopback turn. The signed
  interactive CLI preserves 123,456,789 synthetic USD ticks on its
  native turn and model records. The admitted history RPC returns
  12,346 microdollars for the turn. The one-shot control omits cost.
  Production billing and on-screen cost presentation remain unverified.
  [Grok reader fixtures](../reports/rewrite-provider-pdf-grok.log)
  [Admitted socket fixtures](../reports/rewrite-provider-pdf-socket.log)
  [Desktop Usage fixtures](../reports/rewrite-provider-pdf-desktop.log)
  [Installed Grok history and cost gate](../reports/rewrite-mobile-sync-grok-rerun.log)

- The desktop workspace owns one PDF capture through its existing browser
  host. The admitted socket fixture verifies trusted capture, a shared
  browser process, capture replacement, stale close, attachment loss, and
  cleanup when the workspace closes. Files keeps PDFs visible and blocks
  opening them in the text editor while the renderer is unavailable.
  Open in Default App works from the exact displayed PDF page entry or
  current search match. The worker verifies the captured PDF header and
  passes a bounded mode-0600 copy to the opener. The private opener
  fixtures verify exact bytes and preservation of the workspace original.
  A missing header creates no export. Signed on-screen acceptance remains
  pending.
  The native PDF window and Servo rendering remain pending.
  [Workspace PDF broker fixture](../reports/rewrite-provider-pdf-workspace.log)
  [Files controller fixture](../reports/rewrite-provider-pdf-files.log)
  [PDF listing authority](../reports/rewrite-pdf-selection-pdf-actions-final.log)
  [PDF listing and search opener fixtures](../reports/rewrite-pdf-selection-external-files-final.log)

- The desktop browser launcher opens one PDF snapshot through its private
  host pipe and reads bounded ranges and pinned PDF.js assets from its
  opaque origin. A canceled upload retires the pipe, and a stale origin
  cannot read or close its replacement. Private browser bootstrap version 3
  sends the origin with each PDF close. The raw host fixture rejects a
  version 2 bootstrap and verifies that an old close leaves the replacement
  readable. The workspace fixture rejects
  an outside path and passes a confined, immutable capture to the host.
  The pinned stage contains 403 files. The native pipe fixture verifies
  exact ranges and content types for 17 representative resources, EOF
  clamping, and rejection of a same-size modification outside the requested
  range. Restoring the original asset makes that origin usable again.
  Desktop PDF controls, origin response headers in Servo, and rendering
  remain pending.
  [Native browser host fixture](../reports/rewrite-prompt-origin-pdf.log)
  [Desktop launcher process fixtures](../reports/rewrite-pdf-recovery-browser.log)
  [Pinned PDF raw host fixture](../reports/rewrite-export-handoff-host-pdf.log)
  [Pinned PDF stage and digest](../reports/rewrite-rename-pdf-stage.log)
  [Expanded native PDF resource fixture](../reports/rewrite-rename-pdf-native-pdf.log)
  [Desktop PDF subprocess fixtures](../reports/rewrite-export-handoff-desktop-pdf.log)
  [Admitted workspace capture fixture](../reports/rewrite-pdf-recovery-workspace.log)

- **Usage** shows OpenCode totals in the terminal Conversation toolbar
  and, with compatibility 150, in the workspace history selector. The
  admitted socket fixture verifies date cutoffs, primary and linked
  checkout scope, reported cost, and invalidation when a WAL changes
  during a scan. The installed OpenCode 1.19.3 fixture returns identical
  live and historical tokens for a conventional loopback turn. Its native
  V2 fixture writes a projected-only assistant step, and Cate reads the
  original database and verifies 12 input and 4 output tokens. The reader
  uses conventional messages for mixed sessions to avoid duplicate totals.
  The Cate-owned V2 fixture initializes the project hook with an exact
  read-only project request, authenticates the native session-created
  event, and verifies matching live and historical totals on that terminal.
  A standalone pinned V2 probe holds two model calls around a genuine
  native read tool call. The exact session stays active between model
  steps and leaves the active set after the final stop. Durable history
  and the original SQLite projection confirm both steps. The pinned
  build's wait route returns HTTP 503. Cate's project extension now
  uses the provider-owned coordinator to report Running and Idle for
  the exact already-admitted V2 session. The signed owned-PTY fixture
  verifies both states, alongside four passing conventional OpenCode
  cases. Coordinator inactivity settles activity without confirming a
  successful turn or consumption of a queued prompt. On-screen
  verification remains pending.
  [Pinned provider fixtures](../reports/rewrite-history-catalog-opencode.log)
  [SQLite usage fixtures](../reports/rewrite-history-catalog-reader.log)
  [Admitted historical usage socket fixture](../reports/rewrite-history-catalog-socket.log)
  [Desktop usage controller](../reports/rewrite-history-catalog-desktop.log)
  [Installed conventional and projected usage gates](../reports/rewrite-mobile-opencode-integrated.log)
  [Pinned V2 lifecycle probe](../reports/rewrite-opencode-v2-lifecycle-fixture.log)
  [Signed OpenCode runtime gate](../reports/rewrite-mobile-trust-opencode-installed.log)
  The signed prompt probe observes API admission without model work, then
  promotes the same native user message ID into one model-visible prompt.
  The plugin event lacks PTY input origin, and the model step's assistant
  message ID has no user-message link. V2 queue acknowledgement still
  needs an authoritative terminal-delivery signal.
  [Pinned OpenCode prompt admission](../reports/rewrite-opencode-prompt-admission-fixture.log)
  [Mixed-layout historical usage socket fixture](../reports/rewrite-mobile-opencode-socket.log)
  [Cate-owned V2 usage fixture](../reports/rewrite-native-editor-opencode-final.log)

- The Skills index builder discovers public GitHub entries from the
  declared repository and directory. It resolves source refs to commits,
  applies the existing curation rules, and publishes only after the new
  index validates. Loopback fixtures verify commit pinning, rate limits,
  metadata limits, and preservation after an incomplete crawl. An
  unauthenticated run combined the public `anthropic-skills/docx` entry
  with Cate CLI and Cate Theme read from the supplied checkout. The public
  entry records the commit it read. First-party commit pins read Git
  trees and blobs from the supplied checkout. Modified and untracked
  working tree files are outside the resulting snapshot. An unavailable
  pin or missing pinned directory preserves the previous output. The
  maintenance workflow pins the first-party source to a reviewed revision
  and stages the catalog and its asset digest for a pull request from a
  dedicated branch. The proposal job verifies the generation digest and
  reconstructs the catalog-only manifest against the triggering revision
  before applying either file.
  Both replacements are staged before publication. A failed manifest rename
  restores the previous index bytes and mode, and the same proposal can be
  retried. Local staging, tamper rejection, and workflow structure checks passed.
  A partial manifest write while preparing the review removes the incomplete
  review directory. The fixture verifies both tracked assets retain their bytes
  and the retry stages and applies the same verified pair.
  Discovery now checks each in-scope `SKILL.md` download against the byte
  count in its pinned Git tree. The loopback fixture returns HTTP 200 with
  a short body and verifies that the prior index is preserved byte-for-byte.
  Discovery requires GitHub to identify the repository as public before
  requesting its commits or raw files, even when credentials can read it.
  The loopback fixture verifies
  that private or unclassified metadata preserves the existing index and
  that a public retry can publish a commit-pinned result.
  Each fetched skill must also match the Git blob ID from the pinned tree.
  The loopback suite preserves the prior index after a same-length
  substitution or a missing, malformed, or null blob ID, then publishes
  after an exact retry. Thirteen Skills tests and seven proposal staging
  tests passed.
  A hosted scheduled run, review PR, and runtime feed cutover remain pending.
  [Curation and discovery fixtures](../reports/rewrite-history-catalog-skills.log)
  [Checkout and public repository verification](../reports/rewrite-history-catalog-skills-public.log)
  [Proposal staging tests](../reports/rewrite-prompt-origin-skills-stage.log)
  [Publication rollback and retry](../reports/rewrite-skills-review-rollback.log)
  [Partial review write and retry](../reports/rewrite-skills-review-stage.log)
  [Current Skills index tests](../reports/rewrite-next-parallel-skills.log)
  [Short response rejection](../reports/rewrite-parallel-ui-skills.log)
  [Public repository eligibility](../reports/rewrite-editor-search-skills.log)
  [Pinned blob verification](../reports/rewrite-path-editor-skills.log)
  [Proposal staging suite](../reports/rewrite-path-editor-skill-stage.log)
  [Workflow structure check](../reports/rewrite-prompt-origin-skills-workflow.log)
  [Proposal handoff and failure cases](../reports/rewrite-skills-review-apply.log)
  [Pinned first-party discovery fixtures](../reports/rewrite-skills-pins-tests.log)
  [Catalog replay from the maintained pin](../reports/rewrite-skills-pins-catalog.log)
  The desktop catalog fixture timed out in the parallel suite and passed
  on its own and in the full serial suite.
  [Parallel attempt](../reports/rewrite-prompt-origin-desktop.log)
  [Isolated replay](../reports/rewrite-prompt-origin-desktop-skills-replay.log)

- The first offline PDF.js 6.5.438 release stage reproduced 403 packaged assets
  and an exact provenance manifest from the pinned distribution and
  matching Liberation font source. The asset checker accepts the full
  stage and rejects removed entries, unlisted files, and altered assets.
  An offline lineage check ties the four packaged Liberation Sans faces to
  their pinned 1.07.4 FontForge sources. Each face matches 681 advance widths
  and 668 Unicode mappings. The verifier rejects changed metrics, mappings,
  faces, and archive digests. It also compares all 2,724 outline records
  and component placements, expanding eight flattened source composites.
  Of these, 2,709 match exactly and 15 differ by at most half a design unit.
  Deterministic replay rejects changed contours and component placements.
  Byte-for-byte FontForge rebuilding remains open.
  Headless Chrome rendered visible text from a loopback PDF with its module
  worker and bundled standard font. The fixture also compiled the local WASM
  codecs and checked their JavaScript fallbacks, CMap, and ICC inputs.
  The unsigned release app now embeds the verified stage and its notices
  under `Contents/Resources/pdf` when assembly receives `--pdf-stage`.
  The packaged tree passes the checker and the private document-origin
  fixture serves its pinned bytes and admitted PDF ranges. The copy fixture
  rejects altered assets and notices. Servo response headers and native
  viewing remain pending.
  [Release staging and loopback evidence](../reports/rewrite-pdf-release-assets.json)
  [Asset checker verification](../reports/rewrite-history-catalog-pdf-check.log)
  [Liberation font lineage](../reports/rewrite-pdf-liberation-lineage.json)
  [Deterministic replay and rejection cases](../reports/rewrite-pdf-liberation-lineage-verification.log)
  [Liberation outline comparison](../reports/rewrite-pdf-liberation-outlines.json)
  [Outline replay and rejection cases](../reports/rewrite-pdf-liberation-outlines-verification.log)
  [Unsigned app assembly receipt](../reports/rewrite-find-package-assembly-final.log)
  [Embedded PDF stage check](../reports/rewrite-find-package-bundled-pdf.log)
  [Private browser host with embedded assets](../reports/rewrite-find-package-pdf-origin.log)
  [Asset and notice tamper cases](../reports/rewrite-find-package-pdf-copy-final.log)

- The pinned Mermaid 12.3.0 candidate reproduces its offline browser bundle
  and identifies 65 bundled package versions. Headless Chrome rendered
  flowchart and sequence diagrams and preserved the source for invalid
  notation. The fixture strips an external SVG link that Mermaid's strict
  mode emits. Production navigation, distribution notices and source
  obligations, MathJax, and Servo rendering remain pending.
  [Offline Mermaid fixture](../fixtures/mermaid-viewer/README.md)
  [Browser verification](../reports/rewrite-mermaid-viewer.json)
  [Bundled package audit](../reports/rewrite-mermaid-license-audit.json)

- The pinned MathJax and STIX2 4.1.3 candidates stage 35 identical files.
  Headless Chromium renders arithmetic and aligned equations, loads local
  dynamic glyph modules, and retains source for invalid TeX. The offline
  source verifier identifies the five OTF input names and matches 900
  bundled outlines against each of three official STIX builds. The readable
  and staged modules agree on all 6,137 nonempty dynamic outlines across
  Normal, Bold, Italic, and Bold Italic. STIX 2.12 b168 uniquely matches all
  965 Bold outlines. Every candidate matches both italic faces and shares
  the same one-unit closing segment difference for Normal U+2396. Exact
  input hashes, generator provenance, and Servo rendering remain release gates.
  [Offline MathJax fixture](../fixtures/mathjax-viewer/README.md)
  [Browser verification](../reports/rewrite-mathjax-viewer.json)
  [STIX2 lineage and replay](../reports/rewrite-stix2-lineage-verification.log)
  [Dynamic Bold lineage and replay](../reports/rewrite-stix2-dynamic-bold-lineage-verification.log)
  [All dynamic Bold outlines](../reports/rewrite-stix2-dynamic-bold-full.json)
  [Full comparison replay and rejection cases](../reports/rewrite-stix2-dynamic-bold-full-verification.log)
  [All four dynamic faces](../reports/rewrite-stix2-dynamic-faces.json)
  [Pinned replay and corrupted input rejection](../reports/rewrite-stix2-dynamic-faces-verification.log)
  [Native diagram-origin gate](../reports/rewrite-parallel-diagram-origin.log)
  [Browser host with pinned PDF and diagram stages](../reports/rewrite-parallel-viewer-host-pinned.log)

- Legacy scenario extraction recognizes the shared Playwright workspace
  helper and records the local and network suite repetition for 64 static
  declarations. Five exact replacements cover Git change areas, stale diff
  replies, cached diff reuse, workload retention, and Direct device pairing
  and revocation. Five further mappings cover notification delivery policy,
  private filesystem modes, symlink entry handling, and workspace root
  listing. Seven RPC mappings cover negotiation, recovery-only access,
  method rejection, cancellation, deadlines, and caller isolation. Four
  further mappings cover shared trust, first-open readiness, stale window
  requests, and retained and live notifications. Three bulk RPC mappings
  cover cancellation and cleanup, byte-window backpressure, and automatic
  acknowledgments. Four more declarations map to private state publication
  and defaults, lifetime rechecks after settings changes, and typed
  nested-workspace admission. The inventory verifies
  324 replacements across 3,267 declarations in 535 source files and
  records 528 workflows pending review.
  [Inventory verification](../reports/rewrite-workspace-boundaries-inventory.log)
  [Current inventory verification](../reports/rewrite-observation-inventory.log)
  [Nested workspace and lifetime replacements](../reports/rewrite-observation-coverage-native.log)
  [Bulk transport replacement tests](../reports/rewrite-workspace-boundaries-bulk.log)
  [Runtime replacement tests](../reports/rewrite-parallel-acceptance-runtime.log)
  [Shared trust replacement](../reports/rewrite-parallel-acceptance-shared-trust.log)
  [First-open replacement](../reports/rewrite-parallel-acceptance-first-open.log)
  [Stale window replacement](../reports/rewrite-parallel-acceptance-navigation.log)
  [Named replacement test rerun](../reports/rewrite-headless-mapped-tests.log)
  [Immutable replay and additional transitions](../reports/rewrite-legacy-transitions-inventory.log)
  [Additional transition tests](../reports/rewrite-native-recovery-legacy-tests.log)
  [RPC scenario replay](../reports/rewrite-protocol-parity-inventory.log)
  [RPC replacement test rerun](../reports/rewrite-portable-recovery-rpc.log)

- The signed Browser Library and Review probes now cover five additional
  legacy scenarios. These exercise History filtering, opening and removing
  a visit, confirmed history clearing, independent commit disclosure, and
  captured pull request grouping. The inventory verifies 347 replacements
  across 3,267 declarations and retains 527 workflows pending review.
  [Inventory verification](../reports/rewrite-native-file-actions-inventory.log)
  [Native reference registry tests](../reports/rewrite-native-file-actions-inventory-unit.log)

- Typed Browser addresses add three exact replacements for host normalization
  and Return submitting the focused address editor. The inventory verifies 350
  replacements across 3,267 declarations and retains 527 workflows pending.
  [Inventory and workspace checks](../reports/rewrite-resume-address-check-quiet.log)

- The desktop can queue an agent **needs input** notification after an
  authenticated agent completes a turn. Compatibility 148 binds the
  completion sequence to the live terminal. The protocol, model, client,
  and desktop fixtures verify identity, quiet reconnect, debounce, and
  cancellation on reset. The admitted socket fixture verifies two successive
  completions and retirement when the terminal exits. On-screen notification
  delivery remains pending because the Mac console was locked.
  [Admitted hook and PTY fixture](../reports/rewrite-completion-notices-socket.log)
  [Notification policy fixtures](../reports/rewrite-completion-notices-client.log)
  [Desktop observation fixtures](../reports/rewrite-completion-notices-transport.log)
  [Desktop notification view fixtures](../reports/rewrite-completion-notices-desktop.log)

- Compatibility 159 adds port-only loopback tunnel requests to admitted
  workspace controls. The runtime tries IPv4 and IPv6 loopback and consumes
  each ticket once. The native integration fixture passes through Unix,
  the desktop session, the stdio bridge, Direct QUIC, and multiplexed
  relay. It verifies ordered half-close, independent control traffic,
  wrong-device and wrong-session rejection, ticket replay, quota, issuing
  control closure, and grant revocation. The browser route policy has
  fixtures for normalized URLs, mixed DNS answers, private addresses, and
  rebinding. Restricted browser routes deny known IPv6 translation addresses
  that can reach private IPv4 destinations, and DNS answer sets above 64
  addresses fail in full. A running desktop control can prepare two openings
  without waiting for either resource, and closing the control retires them.
  An active desktop forward now stops as soon as the issuing control
  retires. A private duplex fixture keeps the runtime peer open and verifies
  closure at both ends without delivering queued bytes.
  A private macOS OpenSSH listener verifies transfers with generated keys
  through the real machine launcher. It confirms that a stale opening starts
  no extra SSH command. A separate SSH host and native WSL still need acceptance.
  The pinned Servo source audit confirms that WebSockets bypass its HTTP
  proxy connector. Renderer integration needs coverage of both socket paths
  and a policy-eligible Servo build.
  [Native tunnel routes and resource regressions](../reports/rewrite-tunnel-resource-regressions.log)
  [IPv4 and IPv6 socket test](../reports/rewrite-tunnel-dialer.log)
  The admitted Unix session now has an IPv6-only integration fixture. It
  verifies the exact `::1` peers, transfer in both directions, half-close,
  single-use tickets, and cleanup when the issuing control disconnects.
  [Admitted IPv6 fixture](../reports/rewrite-parallel-next-direct.log)
  [Tunnel framing and negotiation tests](../reports/rewrite-tunnel-transport.log)
  [Browser route policy tests](../reports/rewrite-tunnel-routing.log)
  [IPv6 translation and DNS answer bounds](../reports/rewrite-link-routing-browser.log)
  [Desktop tunnel opening lifecycle](../reports/rewrite-connector-tunnel.log)
  [Active tunnel retirement](../reports/rewrite-shell-continue-tunnel.log)
  [Local, Direct, relay, and IPv6 loopback fixtures](../reports/rewrite-shell-continue-tunnel-runtime.log)
  [Private OpenSSH fixture](../reports/rewrite-connector-ssh.log)
  [Servo connector source audit](../reports/servo-embedding-probe/connector-source-audit.json)

- Compatibility 158 adds Pi to workspace **Usage**. The admitted socket
  fixture verifies an explicitly configured Pi store, primary and linked
  checkout attribution, foreign checkout exclusion, fork accounting,
  provider-reported versus unknown cost, and duplicate response handling.
  A continuation is scoped to its connection and rejects transcript
  replacement. The pinned Pi 1.6.0 fixture reports 22 input and six output
  tokens through the trusted history RPC after two loopback model turns on
  the owned PTY. Desktop on-screen verification remains pending.
  [Admitted historical usage fixture](../reports/rewrite-admitted-lanes-history.log)
  [Pinned Pi history and provider regressions](../reports/rewrite-pi-historical-installed.log)

- Workspace **Usage** now offers separate Codex and Claude Code history.
  Compatibility 147 binds a scan and its continuation to the selected
  provider. The admitted socket fixture verifies linked-checkout scope
  and counts a copied response once after filtering by date. The installed
  Claude Code 2.1.311 fixture returns identical live and historical totals
  for a loopback turn. The desktop fixture verifies that changing providers
  retires pending results. On-screen verification remains pending.
  [History reader and socket fixtures](../reports/rewrite-claude-history-engine.log)
  [Installed Claude fixtures](../reports/rewrite-claude-history-installed.log)
  [Desktop history fixtures](../reports/rewrite-claude-history-desktop.log)

- A running Claude Code terminal now offers **Usage** in its Conversation
  toolbar. The admitted runtime reads the authenticated transcript, counts
  repeated content blocks once per response, and retires totals when the
  conversation changes. The socket fixture verifies append refresh, reset,
  and admission. Pinned Claude Code 2.1.311 also produced the exact token
  totals through the normal usage RPC after an isolated loopback turn.
  On-screen verification remains pending.
  [Admitted Claude PTY fixture](../reports/rewrite-claude-usage-socket.log)
  [Installed Claude usage and regression fixtures](../reports/rewrite-claude-usage-installed.log)

- Compatibility 146 adds workspace **Usage → Price Overrides**. Trusted
  clients can save or remove one exact model override at the displayed
  revision. The normal socket fixtures verify admission, concurrent edit
  conflicts, preservation of configured rates, restart persistence, and
  stable prices within an existing history scan. The desktop refreshes
  historical usage after a confirmed write. On-screen verification remains
  pending.
  [Workspace socket and persistence fixtures](../reports/rewrite-override-lanes-engine.log)
  [Desktop price editor fixtures](../reports/rewrite-override-lanes-desktop.log)

- Compatibility 145 adds historical Codex cost estimates from the private
  workspace price file. The socket fixture verifies that missing rates leave
  token totals available, an exact override wins, a continuation retains the
  previous rate after an edit, and Refresh picks up the new rate. Invalid
  settings remain on disk for correction. The desktop distinguishes unknown,
  zero and partial estimates. A bundled rate catalog and on-screen
  verification remain pending.
  [Historical usage socket and pricing fixtures](../reports/rewrite-price-lanes-engine.log)
  [Desktop cost display fixtures](../reports/rewrite-price-lanes-desktop.log)

- The editor offers Create Copy and Folders for a nested Save As path.
  Compatibility 143 binds that choice to the exact prepare request and
  receipt. The socket fixture verifies that Prepare creates no folders,
  publication leaves the source unchanged, and a competing directory
  survives cancellation and staging cleanup. Foundation fixtures cover
  anchor replacement by a symlink, and the engine restart fixture recovers
  the published file using its retained inode. On-screen verification
  remains pending.
  [Admitted file RPC fixtures](../reports/rewrite-next-lanes-files.log)
  [Native staging fixtures](../reports/rewrite-next-lanes-staged.log)
  [Restart recovery fixtures](../reports/rewrite-next-lanes-recovery.log)

- The desktop can schedule engine installation pruning against a configured
  signed package cache. Its timer waits one interval before the first pass,
  prevents overlapping passes, and joins any admitted pass during shutdown.
  The signed-cache fixture removes an inactive archive and preserves the
  selected, pinned, and leased builds. The native shell uses a 24-hour
  interval when `CATE_DESKTOP_ENGINE_ARCHIVE_CACHE` is configured.
  [Scheduler fixture](../reports/rewrite-next-lanes-scheduler.log)
  [Signed cache fixture](../reports/rewrite-next-lanes-cache.log)

- The legacy inventory maps 296 of 3,267 declarations to replacement
  evidence. Recent mappings cover third-client document bootstrap,
  mobile workspace history restore, and desktop removal of a saved
  remote machine pin. Pi and worktree workflows now also name six
  verified foundation cases and retain the scenario gaps in the inventory.
  The pull-request checkout workflow now maps all three scenarios. The
  native failure fixture verifies cleanup of the partial stage and branch
  while a concise error identifies the PR. A corrected remote head can
  reuse the same checkout name. A real Git fixture also verifies forgetting
  an unregistered adoption after an unrelated folder replaces the checkout.
  Startup tests cover a crash before checkout and a durably approved removal
  that had yet to finish. A worktree removal denied by the filesystem
  preserves the Ready entry, checkout files, index, and refs.
  The other 529 workflows remain pending.
  [Files fixture evidence](../reports/coverage/84338-1795345809634191000/tests.log)
  [Deleted-file recreation fixture](../reports/rewrite-prompt-origin-desktop-serial.log)
  [Exact installed-test registration](../reports/rewrite-welcome-inventory-registration.log)
  [Native pull-request checkout tests](../reports/rewrite-mobile-invite-pr-checkout.log)
  [Worktree crash and restart tests](../reports/rewrite-mobile-scene-worktrees.log)
  [Worktree permission and recovery tests](../reports/rewrite-ios-app-worktrees.log)
  [Inventory check](../reports/rewrite-ios-app-inventory.log)
  [Trusted startup worktree replay](../reports/rewrite-mobile-scene-worktree-boot.log)
  [Inventory verification](../reports/rewrite-mobile-scene-inventory.log)

- The workspace Usage panel groups historical Codex totals by device-local
  date and model for seven- or thirty-day ranges. Compatibility 144 adds
  explicit calendar cutoffs to the trusted history RPC. The normal socket
  fixture verifies UTC and shifted boundaries, linked-worktree inclusion,
  foreign checkout exclusion, exact-boundary continuation, checkout changes
  during a scan, and trust revocation. The desktop fixture checks spring and
  fall daylight-saving boundaries. Native on-screen verification and provider
  limits remain pending.
  [Workspace usage RPC fixture](../reports/rewrite-calendar-lanes-socket.log)
  [Desktop usage controller fixtures](../reports/rewrite-calendar-lanes-desktop.log)

- Desktop Skills manages the selected catalog entry for a chosen agent
  provider. Bundled, curated, and registered entries use their existing
  trusted engine paths. Search and preview cancellation leave a mutation
  running. Compatibility 141 reads managed installations from the trusted
  runtime and refreshes after a mutation. The desktop checks the displayed
  target against the latest inventory. An offline desktop worker fixture
  restarts the runtime between install and update and verifies removal
  preserves an edited file. A live RPC fixture downloads a pinned public
  GitHub bundle, verifies its exact files and ownership record, confirms
  retry reuse, and removes the files after retiring the source. On-screen
  verification remains pending.
  [Desktop runtime restart fixture](../reports/rewrite-skill-inventory-desktop.log)
  [Trusted inventory RPC fixture](../reports/rewrite-skill-inventory-rpc.log)
  [Mutation transport fixtures](../reports/rewrite-catalog-install-transport.log)
  [Catalog trust and admission](../reports/rewrite-catalog-install-admission.log)
  [Live registered Skills download](../reports/rewrite-native-boundaries-skills.log)
  [Pinned public source](../fixtures/workspace/external-skills.md)

- The desktop Markdown preview offers Copy code for fenced code blocks.
  Fixture payloads preserve whitespace and line endings for plain blocks
  and blocks inside lists and quotes. The signed Files probe verified the
  exact clipboard bytes for a plain fence and used the native wheel to
  scroll the preview from its first heading to its last. It preserves
  readable clipboard representations before copying and restores them
  while the fixture's verified copy is still current. The legacy Canvas
  scenario still requires native pointer Copy in plain, list, and quote
  blocks and horizontal code-block scrollbar drags at the three recorded
  zoom levels.
  [Markdown copy fixtures](../reports/rewrite-catalog-install-markdown.log)
  [Signed clipboard and wheel result](../reports/native-window/run-ffc7b2d142ad7c17/desktop-files.err)
  [Clipboard isolation typecheck](../reports/rewrite-markdown-clipboard-isolation-typecheck.log)

- The historical Codex reader discovers dated and archived rollouts under
  an explicitly configured provider root. It rejects duplicate, copied, or
  replaced transcripts. The trusted runtime reader admits the exact primary
  workspace and Ready worktrees whose native Git identities verify. It
  rechecks trust and checkout identity around each bounded read. Historical
  scanning for additional providers remains pending.
  [Historical usage fixtures](../reports/rewrite-catalog-install-history.log)
  [Trusted worktree usage fixture](../reports/rewrite-skill-inventory-history-worktrees.log)

- A running Codex terminal offers **Usage** in its Conversation toolbar.
  Compatibility 140 adds `agent.liveUsage`, which returns token totals by
  model for the verified conversation generation. Refresh continues the
  bounded scan. The desktop retires stale replies when the connection,
  terminal, or conversation changes. The native PTY fixture verifies
  admission, unchanged refresh, appended usage, and transcript replacement.
  On-screen desktop verification remains pending.
  [Native PTY and workspace RPC](../reports/rewrite-live-usage-pty.log)
  [Desktop usage scope fixture](../reports/rewrite-live-usage-desktop.log)

- Offline Skills index generation validates candidates against declared
  sources, requires descriptions, and applies the 10,000-star minimum to
  external sources. The builder and runtime share a seed validator. The
  archive replay curates 950 entries and preserves the two declared
  first-party skills. Public GitHub discovery is covered above.
  [Curation policy tests](../reports/rewrite-skills-index-tests.log)
  [Archived catalog replay](../reports/rewrite-skills-index-archive.log)

- Desktop agent permission notifications use admitted activity and a
  subsequent session catalog from the same connection. The delivery timer
  rechecks current activity, device-local preferences, and window focus.
  Switching or reconnecting clears pending alerts. When Cate is inactive,
  it uses the operating system notification center. An active window can show a
  banner when the user enables focused delivery. Native on-screen
  notification presentation remains pending. The desktop requests dismissal
  of posted alerts on resumption, terminal replacement, or retirement of their
  workspace connection. Native view tests verify one-time dismissal and
  independent treatment of alerts from multiple panels.
  [Activity request fixtures](../reports/rewrite-alerts-transport.log)
  [Device notification preferences](../reports/rewrite-alerts-preferences.log)
  [Desktop delivery state fixture](../reports/rewrite-alerts-native.log)
  [Posted alert retirement tests](../reports/rewrite-admitted-lanes-notifications.log)

- The engine reads bounded increments of the configured live Codex
  transcript tied to an authenticated terminal. The cursor retains turn
  scope and model across complete lines and rejects foreign scope,
  malformed context, and replaced transcripts. Archived session scans,
  other providers, and copied history attribution remain pending.
  [Codex usage fixtures](../reports/rewrite-alerts-usage.log)
  [Trusted native terminal fixture](../reports/rewrite-alerts-usage-pty.log)

- Legacy coverage verification parses Rust declarations and recognizes
  explicitly registered native and installed-provider tests. Comments,
  strings, helper functions, macro bodies, and unregistered ignored tests
  cannot supply test evidence.
  [Coverage verifier fixtures](../reports/rewrite-alerts-inventory-tests.log)

- Desktop Skills opens the selected workspace's catalog. Search and
  paging use existing catalog RPCs. Preview uses a cancellable request and
  renders Markdown with HTML, links, and images disabled. A retired result
  cannot replace the current query or reopen a closed preview. Refresh catalog
  asks the workspace runtime to refresh its catalog. A successful refresh
  rereads the current filter from the first page. Busy, unavailable, and expired
  requests preserve the displayed results. Native on-screen verification
  and a live upstream refresh remain pending.
  [Catalog request fixtures](../reports/rewrite-parallel-skills-requests.log)
  [Desktop catalog fixtures](../reports/rewrite-parallel-skills-desktop.log)
  [Offline workspace worker fixture](../reports/rewrite-parallel-skills-worker.log)
  [Catalog refresh requests](../reports/rewrite-runtime-poll-skills-request.log)
  [Native catalog refresh state](../reports/rewrite-runtime-poll-skills-ui.log)

- The client notification gate coalesces pending alerts by workspace and
  panel and samples settings and focus at delivery. The agent activity
  adapter uses the exact live terminal incarnation for permission waits and
  cancels on resumption or replacement.
  [Notification policy and activity fixtures](../reports/rewrite-parallel-notification.log)

- Engine usage aggregation consumes normalized records from workspace-admitted
  sessions. It deduplicates provider responses, uses explicit local-day
  boundaries, and resolves price overrides, reported costs, and known rates
  in that order. Additional provider stores and subscription limits remain
  pending in the desktop view.
  [Aggregation fixtures](../reports/rewrite-parallel-usage.log)

- New PR worktrees use writable local branches without overwriting existing
  refs. A retry uses the same owned checkout after local commits. Native Git
  fixtures verify branch-name collisions, preservation of local commits,
  archive and restore checks, and replay after ref publication.
  [PR branch and credential fixtures](../reports/rewrite-pr-branch-native.log)
  [Trusted boot recovery](../reports/rewrite-pr-branch-recovery.log)
  [Worktree RPC fixtures](../reports/rewrite-pr-branch-worktree-rpc.log)

- Unix engine startup supports an explicitly supplied owner-only,
  repository-scoped GitHub credential file. Inspection and Git fetch use it
  only for the matching trusted origin. The native Git helper fixture verifies
  that Git receives the credential only for the approved repository. Live
  private GitHub verification and desktop account enrollment remain pending.
  [Native credential fixtures](../reports/rewrite-pr-branch-native.log)
  [Trust and origin admission](../reports/rewrite-pr-branch-rpc.log)

- Desktop Worktrees can inspect a direct HTTPS GitHub PR link, show its exact
  commit before confirmation, and retry the same checkout. Compatibility 139
  adds the read-only inspection RPC. A missing head fetch runs in a private
  bare repository. The native Git fixture verifies the selected commit and
  history, rejects a moved ref before import, and checks preservation of the
  workspace's pre-existing refs, Git configuration, and `FETCH_HEAD`. Live
  GitHub verification and on-screen verification remain pending.
  [Isolated native Git fetch](../reports/rewrite-pr-fetch-native.log)
  [Desktop form tests](../reports/rewrite-pr-fetch-desktop.log)
  [Inspection and checkout admission](../reports/rewrite-pr-fetch-rpc.log)
  [Trusted boot replay](../reports/rewrite-pr-fetch-recovery.log)

- Trusted runtime checkout of a public GitHub pull request verifies the
  workspace origin, PR number, and exact head. Compatibility 138 introduced
  the request, and the native checkout journal retains the PR association
  through replay, archive, and restore.
  The origin fixture verifies SCP, HTTPS, and SSH forms through local Git
  configuration and rejects a lookalike host. The exact legacy remote
  parsing scenario now points to that test in the coverage inventory.
  [PR verifier and native lifecycle](../reports/rewrite-pr-checkout-provenance.log)
  [RPC admission and origin checks](../reports/rewrite-pr-checkout-rpc.log)
  [GitHub origin test](../reports/rewrite-444-github-origin.log)
  [Legacy inventory check](../reports/rewrite-444-inventory.log)

- Worktree agent resume stamps now include the committed terminal incarnation,
  trust grant, authenticated transcript, and verified checkout identity. An
  isolated Codex PTY fixture verifies the same provider conversation resumes
  in the same checkout after restart. It refuses a replaced panel and a
  different adopted checkout at the same path and commit.
  [Native provider resume tests](../reports/rewrite-worktree-resume-runtime.log)

- Repository's Open Terminal action verifies the current managed checkout and
  its shared Ready record. It creates and reveals a bound panel, then requests
  a shell after the panel is visible and durable. Two native desktop unit tests
  verify eligibility and placement. On-screen verification remains pending.
  [Desktop action tests](../reports/rewrite-desktop-worktree-terminal.log)

- A native worktree agent launch uses the verified checkout for child cwd
  and hook installation. Continuing a command in a shell preserves the
  original checkout, and the runtime refuses continuation after the path is
  replaced even if the replacement is adopted. The native fixture uses a
  configured agent test executable and the ordinary coordinated terminal
  launch.
  [Terminal launch and continuation](../reports/rewrite-worktree-agent-continuation.log)
  [Hook writing and checkout identity](../reports/rewrite-worktree-agent-hooks.log)

- Trusted runtime startup reconciles missing shared worktree records after a
  native create, archive, or restore receipt. The fixture restarts through
  normal runtime boot with each receipt present and its document change
  absent. It verifies the restored identity, no duplicate revisions, and
  preservation of an unrelated linked checkout.
  [Boot reconciliation](../reports/rewrite-worktree-boot-replay.log)
  [Worktree RPC regressions](../reports/rewrite-worktree-boot-rpc.log)

- Unix runtime shell and command launches can use a terminal panel's Ready
  worktree binding. The runtime verifies the native registration against its
  managed or adopted record, then passes the opened directory to the PTY child.
  Tests verify the working directory and reject an unowned or replaced
  checkout. A native PTY fixture also replaces the pathname after opening
  the directory and proves the child uses the original descriptor.
  [Terminal owner tests](../reports/rewrite-worktree-terminal.log)
  [Native PTY directory test](../reports/rewrite-worktree-native-pty.log)
  [Pinned portable-pty patch replay](../reports/rewrite-worktree-pty-vendor-replay.log)

- Managed worktree creation publishes a durable Ready document record after
  verifying the native checkout. Archive removes the unbound record, and
  restore republishes the same identity. A local RPC fixture covers concurrent
  retries, a runtime restart, and attempts to forge PR metadata.
  [Managed checkout, archive, and restoration](../reports/rewrite-managed-worktree-shared-rpc.log)

- Editor conflict controls carry the rendered buffer head and external disk
  capture. Shared-draft controls also carry the local edit revision. Stale
  controls and retries preserve newer text and require a fresh choice. All
  eleven editor session tests passed. The focused signed Mac probe verifies
  that Reload installs the observed disk contents. Keep Draft preserves the
  editor text and leaves the external bytes on disk until explicit Save.
  Reopening verifies the saved draft. A second admitted editor supplies a
  competing draft and verifies the resulting shared text. The signed probe
  presses Use Shared Draft, then verifies Apply My Draft after a newer peer
  revision while retaining the local text. Both choices preserve the exact
  disk bytes until explicit Save. The stale-revision test verifies that a
  superseded action leaves the newer draft intact.
  [Editor conflict action tests](../reports/rewrite-editor-conflict-actions.log)
  [Signed disk conflict result](../reports/native-window/run-49d9fd984f86d0ce/desktop-editor-conflict.json)
  [Signed shared-draft result](../reports/native-window/run-be07a51fbc14e7a6/desktop-editor-conflict.json)
  [Stale shared-draft action test](../reports/rewrite-foreground-welcome-editor-unit.log)
  [Two admitted editors](../reports/rewrite-foreground-welcome-editor-peers.log)

- Compatibility 137 carries a verified captured worktree PR number in Review.
  The runtime uses the authenticated hook's capture directory, one matching
  Ready worktree record, and verified Git linkage for every reported path.
  The runtime fixture confirms that the association and diff survive removal
  of the checkout and restart. Review groups verified commits within PR
  headings and shows records with no captured association explicitly.
  [Authenticated capture and restart](../reports/rewrite-review-pr-runtime.log)
  [Desktop grouping and selected diff tests](../reports/rewrite-review-pr-desktop.log)
  Verified commit groups now expand and collapse independently within each
  PR bucket. The desktop regression covers reordered records, stale hidden
  controls, and preserving a selected diff across collapse and reopen.
  The signed Review fixture verifies a distinct PR #42 group and its linked
  checkout commit. Collapsing that commit hides its rows and leaves the
  primary checkout rows available. The selected captured diff returns after
  expansion and independent working-file changes.
  [Review disclosure regression](../reports/rewrite-parallel-desktop-fixture.log)
  [Signed PR disclosure and retained diff](../reports/native-window/run-017123d39a3f6909/desktop-review.json)

- A Unix runtime removes orphaned private JSON staging files from its data
  directory once it has obtained exclusive writer admission. Startup preserves
  quarantined state, unrelated files, unsafe entries, and staging belonging
  to other directories. A real SIGKILL before or after atomic rename confirms
  which record survives for first writes and replacements. Power-loss
  durability and native Windows verification remain pending.
  [Process interruption](../reports/rewrite-state-publication-crash.log)
  [Store tests](../reports/rewrite-state-publication-store.log)
  [Executable boot with writer admission](../reports/rewrite-state-publication-boot.log)

- Native compatibility 136 adds Auto Layout, Stack in Row, Stack in Column,
  and Tidy Grid. The desktop supports Shift-click selection and commits each
  command as a single guarded layout edit. Its inverse checks the same
  participants, including unchanged nodes. Whole-canvas edits also compare
  membership. The native desktop compiles, all five geometry tests pass, and
  two real local RPC clients verify undo, redo, and stale edits caused by peer
  geometry and membership changes. On-screen verification remains pending
  because the macOS console was locked.
  [Native compilation](../reports/rewrite-canvas-arrange-native.log)
  [Arrangement geometry tests](../reports/rewrite-canvas-arrange-geometry.log)
  [Two-client layout history tests](../reports/rewrite-canvas-arrange-runtime.log)

- The legacy inventory records 237 replacements. The latest mappings cover
  the four offline Skills curation cases.
  [Document persistence and quarantine](../reports/document-backup-engine-tests.log)
  [Device identity](../reports/device-identity-full-test.log)
  [Workspace check and inventory verification](../reports/rewrite-live-usage-check.log)

- Native compatibility 135 adds shared-border resizing. Dragging a cardinal
  border previews the adjacent nodes together and clamps the displacement
  against the tightest minimum. The runtime checks adjacency, minimums and
  the moving axis together. Undo and redo preserve perpendicular peer edits
  while the same nodes still share the border. On-screen verification remains
  pending.
  [Native compilation](../reports/rewrite-shared-border-native.log)
  [Shared-border geometry tests](../reports/rewrite-shared-border-geometry.log)
  [Two-client resize and history fixture](../reports/rewrite-shared-border-runtime.log)

- The desktop canvas exposes the local Snap to Grid preference. Moves preview
  the snapped origin, and resize snaps the moving edges on release subject
  to the node minimum. Option bypasses snapping. The device stores the
  preference privately and it defaults to off. On-screen verification remains
  pending.
  [Native compilation](../reports/rewrite-canvas-snap-native.log)
  [Canvas geometry and preference tests](../reports/rewrite-canvas-snap-test.log)

- Native compatibility 134 adds guarded canvas resize from edges and corners.
  The preview respects panel and mini-dock sizing and keeps the opposite
  edge fixed when dragging top or left. The runtime compares the paired
  fields and sizing minimums in the resize, undo, and redo. On-screen
  verification remains pending.
  [Native compile](../reports/rewrite-canvas-resize-native.log)
  [Canvas geometry tests](../reports/rewrite-canvas-resize-geometry.log)
  [Protocol tests](../reports/rewrite-canvas-resize-protocol.log)
  [Concurrent resize and history tests](../reports/rewrite-canvas-resize-runtime.log)

- Native canvas titles support dragging a node. The preview moves its relations
  with it, and release inside the canvas submits one guarded geometry change.
  On-screen drag verification remains pending.
  [Native compile](../reports/rewrite-canvas-move-native.log)
  [Canvas preview tests](../reports/rewrite-canvas-move-geometry.log)
  [Concurrent geometry and undo fixture](../reports/rewrite-canvas-move-runtime.log)

- The native canvas and dock toolbars expose workspace layout undo and redo.
  Canvas keyboard focus enables Command-Z and Shift-Command-Z. The trusted
  worker tracks the exact inverse to confirmation and reports an expired
  terminal receipt while keeping other entries available.
  On-screen keyboard and toolbar verification remain pending.
  [Native compile](../reports/rewrite-layout-history-native.log)
  [Keyboard mapping test](../reports/rewrite-layout-history-shortcut.log)
  [Desktop layout history tests](../reports/rewrite-layout-history-runtime.log)
  [Expired terminal history test](../reports/rewrite-layout-history-expired.log)
  [Replacement-runtime replay regression](../reports/rewrite-layout-history-projection.log)

- The native canvas draws shared relations between visible nodes. It shows
  direction and the stored label or relation kind, and projects explicit
  attachment sides and waypoints together with the nodes during pan and zoom.
  Connect Panels selects two endpoints and creates the link. Selecting its
  label opens the kind, label, and removal controls. Writes compare the
  observed relation against current shared state and confirmed changes enter
  layout history. The native desktop compile and three geometry tests pass.
  On-screen verification remains pending.
  [Native compile](../reports/rewrite-relation-editor-native.log)
  [Relation geometry tests](../reports/rewrite-relation-editor-geometry.log)
  [Runtime document relation tests](../reports/rewrite-relation-editor-runtime.log)

- The native workspace shows retained document quarantine and save-blocking
  warnings from the confirmed document state. It leaves read-only views
  available and disables layout mutations while saving is paused. The signed
  warning gate verifies the banner, disabled layout controls, and the exact
  preserved bytes of a damaged document.
  The desktop also polls the runtime's retained warning stream on the
  current admitted connection. A restricted desktop fixture receives an
  existing quarantine and a later external-edit warning over that route.
  Desktop state tests deliver each warning kind once, keep both banners
  available, and retire posted alerts when the connection closes.
  Operating system notification presentation remains pending.
  [Signed workspace warning evidence](../reports/native-window/run-c2ef7ecb25972f87/document-quarantined.png)
  [Restricted desktop over a real runtime](../reports/rewrite-warning-delivery-runtime-final.log)
  [Warning cursor, retry, and retirement tests](../reports/rewrite-warning-delivery-poll.log)
  [Native notification state tests](../reports/rewrite-warning-delivery-native-final.log)

- Splitting a panel beside its own singleton dock stack or Canvas mini dock
  leaves the layout unchanged after validating the split. The document
  model, client and native owner tests verified 28 new legacy mappings.
  The inventory records 115 replacement scenarios. Recent mappings cover
  trust-gated content search, bundled skill precedence, SSH prompt
  responses and canceled navigation, direct panel propagation, shared
  buffers, idle-only updates, trust persistence, structured Git hunks,
  workspace recency, terminal lifecycle, direct pairing, and Review
  diff retention, runtime repair epochs, rejected pairing proofs, and
  terminal trust revocation, relay eviction, authenticated key checks,
  Direct re-pairing, local Forget, and private grant durability.
  The source workflows remain pending review for their other scenarios.
  [Legacy inventory evidence](../reports/rewrite-interaction-document-inventory.log)
  [Current inventory verification](../reports/rewrite-durable-pairing-integrated-check.log)

- Compatibility 123 adds paginated Review history and lazy file diff reads for
  authenticated agent edits. Claude `Edit` and Codex `apply_patch` capture
  bounded tool-reported fragments under the exact terminal source. A native
  fixture verifies that two PTY sources stay distinct after their panels
  close, independent disk edits leave the captured diff unchanged, and the
  record survives a runtime restart. It also checks replay deduplication,
  symlink rejection, caller identity and trust revocation. The native macOS
  Review panel opens through the workspace canvas, filters active and closed
  terminal sources, groups records by conversation and lazily displays
  bounded captured diff rows. The signed gate verifies an empty active
  source, a closed source's rename after an independent disk edit, and
  closing and adding the panel again. Compatibility 124 adds admitted
  observation of durable agent edits. The signed gate verifies that two
  new edits appear from an authenticated terminal without manual refresh
  and that a selected diff stays open. PR grouping and other providers remain
  pending.
  [Agent edit history evidence](../reports/rewrite-parallel-agent-edits-native.log)
  [Signed Review panel evidence](../reports/native-window/run-934026a5f310c309/review-captured-diff.png)
  [Signed live Review evidence](../reports/native-window/run-81222db2d8191306/review-live-pinned.png)

- Compatibility 128 groups eligible Codex additions by verified matching
  commit. The engine checks the confined primary checkout, captured file bytes,
  branch baseline and its current first-parent child. Conflicting retained path
  evidence stays in conversation groups. A real Git and PTY fixture verifies
  that the match and original diff survive restart after Git administration
  moves. A desktop projection test keeps the selected diff and row page open
  when a match appears. The signed desktop test commits two live fixture
  additions, then confirms Review shows the exact commit heading and the
  previously selected diff together. An active poll rechecks eligible
  candidates once per second, and a real Git fixture verifies it wakes
  promptly after a commit made while the poll is waiting.
  When a newer full page displaces the selected record, its visible card
  can still open other captured files from that exact record. The native
  session fixture verifies commit and pull-request regrouping, selected diff
  retention, refusal of unrelated paths, and retirement on collapse.
  A saturated closed-source cache keeps the active filter, selected record,
  and sources on the current page selectable within its existing bound.
  [Engine history tests](../reports/rewrite-review-matching-commit-engine.log)
  [Pending poll regression](../reports/rewrite-runtime-review-engine.log)
  [Desktop projection test](../reports/rewrite-review-matching-commit-desktop.log)
  [Retained Review record actions](../reports/rewrite-owned-transitions-review.log)
  [Review source cache test](../reports/rewrite-workspace-boundaries-review.log)
  [Signed Review evidence](../reports/native-window/run-ab827dbb2c6b1b91/review-verified-commit.png)

- Review also matches eligible additions in verified reciprocal linked Git
  worktrees. The runtime binds the retained evidence to the exact checkout,
  Git administration, common repository and workspace identities. Real Git
  fixtures exercise linked-root opens, restart, identical relative names in
  separate checkouts, and rejection of replaced, foreign, mixed or ambiguous
  evidence. Review continues to show workspace-relative paths.
  [Linked Review tests](../reports/rewrite-linked-review.log)
  [Explicit linked workspace test](../reports/rewrite-linked-review-open.log)

- The native workspace header opens Power controls showing the runtime's
  confirmed manual mode and automatic keep-awake state. Signed macOS Cate
  verified a timed assertion, opening and closing the controls, and turning
  off keep-awake. The gate tied the real macOS assertion to the fixture
  engine and verified its release.
  [Native power evidence](../reports/native-window/run-78a3f2986ae23241/desktop-power.json)

- Trusted iOS Direct workspaces show the runtime's confirmed manual and
  automatic keep-awake state. The user can start a 30-minute request or
  turn it off. The control sends the displayed epoch and revision,
  refreshes after a refused request, and discards replies from retired
  attachments. The installed Simulator app sets and cancels a timed
  request. A second admitted client verifies the duration, expiry, and
  cancellation revision, and the app retires the controls on close.
  The candidate links against the device and Simulator SDKs.
  Physical-device execution remains pending.
  [Mobile Rust tests](../reports/rewrite-power-mobile-rust.log)
  [Installed iOS Direct app evidence](../reports/mobile-app-target.HdV8s0el/direct-app-result.txt)
  [Candidate app build and private runtime result](../reports/rewrite-power-ios-candidate.log)
  [Workspace and pinned dependency audits](../reports/rewrite-power-providers-check.log)

- Native Terminal Find searches the retained grid using the existing runtime
  search contract. The signed macOS gate navigates between a live result and
  an older scrollback result, observes wrap status through Accessibility, and
  verifies that closing Find restores the live viewport. The renderer checks
  the result revision and viewport before highlighting matching cells.
  The signed keyboard gate opens Find with Command-F, navigates with Return
  and Shift-Return, and verifies Escape sends the next input to the exact live
  PTY that opened Find.
  The native binary fixture checks that a capacity refusal preserves the
  query, match origin, and exact viewport across three bounded retries.
  A conflict or deadline ends the attempt. The retry path has no fresh
  signed window run.
  [Signed Terminal Find evidence](../reports/native-window/run-51cbb03c132a380f/terminal-search-history.png)
  [Signed Terminal Find keyboard test](../reports/native-window/run-7a765a520ab2b1c2/desktop-terminal.json)
  [Desktop capacity retry fixture](../reports/rewrite-find-package-desktop.log)

- Native terminal scrollback pages through retained output with Shift–Page Up
  and Shift–Page Down, and returns to live output with Shift–End or Back to Live.
  The scroll wheel uses the local viewport when the foreground program has not
  requested mouse tracking. The signed keyboard fixture enters a command, pages
  up and down while terminal focus remains active, returns through Back to Live,
  and confirms Terminal Find still works afterward.
  [Signed terminal scrollback evidence](../reports/native-window/run-ea67baa959b22749/terminal-scrollback.png)

- Workspace Skill Sources lists registered GitHub repositories with their
  optional ref and subdirectory. The signed macOS fixture rejects an invalid
  repository, verifies that normalized registration survives closing and
  reopening the pane, checks that refresh is enabled, and removes the source.
  The runtime fixture covers restart persistence. Typed desktop fixtures cover
  refresh deadlines and the confirmed discovery count.
  [Signed Skill Sources evidence](../reports/native-window/run-da79384a26c9981a/registered-skill-source.png)

- `cargo xtask test-update --scenario engine-feed-recovery` builds two
  native engine fixtures and exercises the signed stable feed through a local
  file-only download fixture. A truncated archive leaves the previous verified
  installation selected across device reopen and leaves the cache empty.
  Retrying the complete archive advances selection and replaces the runtime
  once it has a sole idle client. `engine-activation-recovery` occupies the
  endpoint after runtime shutdown and verifies that activation preserves the
  competing path. The desktop selection owner restores the verified earlier
  build only while the failed build is still selected. Reopening after fixture
  repair starts that build under a fresh epoch and recovers the document.
  The signed macOS probe makes the verified replacement fail at serve,
  restores through the workspace header, and verifies the preserved canvas
  and selected build. The manual packaged updater also journals and
  atomically swaps two signed macOS app bundles in an isolated installation
  root. Its native fixture launches a failing candidate, rejects a damaged
  candidate at acceptance, restores and relaunches the previous bundle,
  and verifies the signed engine selection stays byte-for-byte unchanged.
  Automatic update discovery and LaunchServices integration remain pending.
  [Signed engine feed recovery evidence](../reports/rewrite-next-engine-feed.log)
  [Engine activation recovery evidence](../reports/rewrite-recovery-activation.log)
  [Signed recovery control evidence](../reports/native-window/run-946bcba068b65fde/recovery-restored.png)
  [Packaged app recovery evidence](../reports/rewrite-followup-packaged-recovery-final.log)

- `desktop-app-update activate` starts the selected signed application under
  injected device paths and accepts it after the owned child confirms window and
  device readiness. A startup failure reaps the candidate, restores the previous
  bundle and relaunches it. The journal fences a second launch after an
  interrupted attempt. The signed fixture verifies rollback, acceptance and
  engine selection preservation. The real macOS desktop confirms readiness on
  successful startup and withholds it when device initialization fails.
  [Signed activation and rollback evidence](../reports/rewrite-integration-packaged-update.log)
  [Native desktop readiness evidence](../reports/rewrite-integration-packaged-native-readiness.log)

- The macOS packaged updater prepares a feed entry for offline signing from
  the verified installed and staged apps. `activate-feed` checks the detached
  signature, selected channel, target and code hashes before the normal
  activation transaction. The native two-build fixture rejects a changed
  manifest, a signed entry for another channel or target, and a stale prior app hash.
  A valid entry launches once, accepts after readiness and leaves the engine
  selection unchanged. Automatic update discovery and production trust
  configuration remain pending.
  [Signed app feed evidence](../reports/rewrite-distribution-app-feed-verified.log)

- `desktop-app-update stage-feed` downloads the signed entry's HTTPS archive,
  verifies its exact byte length and digest, checks the extracted app's code
  signature and target, and publishes the staged bundle without replacement.
  The packaged fixture uses a controlled downloader and native signatures. It
  verifies short, overlong and changed payloads, link rejection, existing
  destination preservation, idempotent retry and subsequent activation.
  [Signed staging fixture](../reports/rewrite-acceptance-app-staging.log)

- `desktop-app-update archive` creates the updater's gzip-compressed tar
  from a signed macOS app. It checks the native identity, round-trips the
  archive through the strict updater reader, and publishes to a new
  owner-private path. The packaged recovery fixture uses the publisher
  output for feed preparation, signed HTTPS staging, and activation.
  It also verifies unsigned-source refusal and preserves an occupied
  archive destination byte-for-byte.
  A disposable ad-hoc signed copy of the full Apple Silicon release
  bundle retained all 439 files byte-for-byte, including the dependency
  notices and both covered-source archives.
  [Packaged updater fixture](../reports/rewrite-444-packaged-app-recovery.log)
  [Full release bundle archive check](../reports/rewrite-444-large-app-archive.log)

- `desktop-app-update fetch-feed` retrieves the manifest and detached signature
  over HTTPS, verifies the selected channel, target and pinned release key, and
  publishes both exact records to a new private directory. A loopback TLS
  fixture rejects an untrusted certificate, invalid signature, oversized
  response and occupied output, then retrieves, stages and activates the
  verified app using the same saved records.
  [HTTPS update fixture](../reports/rewrite-next-app-https-final.log)

- `desktop-app-update discover-and-stage` verifies an HTTPS feed, saves the
  signed records, and stages the archive in one invocation. The fixture
  interrupts staging with a truncated archive while the desktop lease is
  held. It verifies the saved bytes and unchanged update journal, retries
  the download from those records, and exercises a fresh successful
  discovery and stage. Activation uses the saved records after the lease
  releases.
  [Online staging and recovery fixture](../reports/rewrite-integrations-app-update.log)
  Discovery verifies that the signed transition applies to the installed
  app and holds the installation lock through record publication. The
  signed HTTPS fixture verifies that a stale feed and a busy installation
  leave the same records path available for a retry.
  [Signed app recovery fixture](../reports/rewrite-parallel-update.log)
  The updater commands now cancel an owned transfer on Ctrl+C. The signed
  recovery fixture holds a real TLS archive transfer after its first byte,
  cancels it, verifies curl exited and partial staging was removed, and
  retries using the same signed records. Application scheduling and restart
  handoff remain pending.
  [Cancellable archive fixture](../reports/rewrite-app-update-cancel.log)

- The macOS update port in `cate-foundation` now owns authenticated feed
  retrieval, staging and activation. Packaging commands use the same
  port with private paths and a pinned key. The signed two-build
  fixture verifies version and archive checks, transfer cancellation,
  retry from saved records, startup rollback and healthy activation.
  A focused signed fixture sends malformed readiness from a live candidate.
  Activation reaps it, restores the original bundle identities, and starts
  the previous app once across retries.
  A second live candidate sends only part of the readiness record and stays
  alive through the startup deadline. The fixture verifies the same rollback,
  process cleanup, and idempotent retry.
  [Shared updater recovery fixture](../reports/rewrite-updater-reusable-native.log)
  [Malformed readiness rollback gate](../reports/rewrite-signed-malformed-readiness-fixture.log)
  [Partial readiness timeout gate](../reports/rewrite-signed-partial-readiness-fixture.log)

- The macOS desktop update controller schedules a single discovery and
  staging operation against an injected signed feed. It retains the same
  deadline across interrupted polling, supports explicit cancellation and
  retry from verified records, and offers a one-shot restart handoff.
  An owner-managed app starts the controller from a private update profile.
  Welcome offers Restart to Update after staging. The app drains its workspace
  worker and releases the bundle lease before activating the retained feed.
  The signed integration fixture verifies staging while leased, retry, exact
  feed handoff, readiness after activation, and refusal to offer a rolled-back
  transition again. Successive signed updates retain the inactive bundle
  under its journaled identity, protect a leased staged app, and
  recover publication when the old bundle has already been retained.
  After rollback, scheduled discovery rejects both the last failed transition
  and a transition already moved to retention. It keeps the old signed
  records and stages a new feed from a separate private slot. The signed
  fixture rejects a mismatched signature, interrupts the archive transfer,
  and retries from those new records after recreating the controller.
  Welcome reports a completed rollback from the restored application's
  journal. The signed fixture reads the status while the updater still holds
  the transaction lock and rejects a copied bundle with a different inode.
  The relaunched app now continues its first discovery check when the updater
  releases that lock, within the original deadline.
  Restart to Update revalidates the staged pair before accepting the shell
  handoff. Welcome offers Retry Update if it cannot revalidate the pair.
  The signed integration fixture removes the staged app and substitutes a
  differently signed bundle with the same version. Retry preserves the
  substitute, the running lease, and the installed app. Once the slot is
  empty, it stages the exact retained signed update even after the saved
  signature file changes. A separate explicit handoff then activates the
  candidate. Signed on-screen verification of Retry Update remains pending.
  [Signed restaging and activation](../reports/rewrite-update-selection-signed-update.log)
  The opt-in Welcome restart fixture now compiles the Accessibility driver,
  validates the two supplied signed bundles in a private installation, and
  checks replacement readiness and engine selection after pressing the
  button. Its offline test reuses the signed staging records without a
  transfer and rejects a signed substitute with the same version and a
  different code hash. Two native development builds with fixture product
  versions 2.1.0 and 2.1.1 compiled and passed strict ad-hoc signature
  checks. At launch the console was asleep and locked, so preflight
  stopped before either bundle launched. On an unlocked console, a
  diagnostic run reached the real button and recorded that AppKit quit
  the previous app before it could write an update journal. The shell now
  stops and wakes the AppKit event loop for an approved update. The Rust
  shell drains its workers and releases the running lease before activation.
  The next signed run accepted the 2.1.0 to 2.1.1 update after pressing
  Restart to Update. The previous process exited cleanly, a different
  signed process showed Welcome, the engine selection stayed the same,
  and the replacement released its lease on fixture shutdown.
  [Desktop update-owner tests](../reports/rewrite-native-share-lib.log)
  [Signed updater integration](../reports/rewrite-desktop-update-live-package.log)
  [Staged update revalidation and activation](../reports/rewrite-parallel-ui-update-final.log)
  [Native desktop build](../reports/rewrite-desktop-update-live-build.log)
  [Console state](../reports/rewrite-desktop-update-live-console.log)
  [Successive signed updates](../reports/rewrite-update-rotation-signed.log)
  [Scheduled discovery after rollback](../reports/rewrite-app-rediscovery-signed-final.log)
  [Welcome fixture offline staging](../reports/rewrite-ios-app-welcome-offline.log)
  [Locked-console preflight](../reports/rewrite-ios-app-welcome-preflight.log)
  The Welcome fixture now verifies each supplied and copied bundle's
  signing identity and code hash. The Accessibility driver checks the
  live process signature and its private process group before pressing
  Restart and before accepting replacement readiness. An offline native
  probe rejected mismatched hashes, groups, signing identifiers, and
  retired process IDs.
  [Native signed process checks](../reports/rewrite-welcome-signed-process-check.log)
  [Hardened offline staging](../reports/rewrite-ios-persistence-welcome.log)
  [Signed substitute and retry fixture](../reports/rewrite-ios-keychain-welcome.log)
  [Native fixture builds and signature pins](../reports/rewrite-welcome-pair-build-final.log)
  [Native quit and missing journal](../reports/rewrite-foreground-welcome-native-diagnostic.log)
  [Accepted signed Welcome restart](../reports/rewrite-foreground-welcome-native-fixed.log)
  [Feed binding for the two signed native builds](../reports/rewrite-welcome-pair-feed.json)
  [Graphical gate preflight](../reports/rewrite-welcome-graphical.log)
  [Console recheck](../reports/rewrite-welcome-graphical-recheck.log)
  [Rollback status and identity fixture](../reports/rewrite-recovery-notice-signed.log)
  [Relaunch lock regression](../reports/rewrite-app-relaunch-contention.log)
  [Relaunch profile isolation](../reports/rewrite-update-rotation-launch-env.log)

- Online app staging now requires a signed release-version transition.
  The packaged fixture rejects a downgrade and equal SemVer precedence
  before archive download. It also verifies both signed bundle version
  claims, including the candidate before publication and the pair before
  activation. Older hash-only entries still work through explicit staging
  and activation.
  [Signed app version checks](../reports/rewrite-app-version-feed.log)

- In an owner-private managed installation, macOS Cate holds a shared
  running lease for the life of the desktop. Replace and Rollback require
  exclusive access before moving a bundle. The signed packaged fixture
  verifies refusal while a lease is held, preservation of the update
  journal, and successful exchange after release. A signed native desktop
  run confirms Replace and Rollback reject live apps and succeed after
  the owned processes exit.
  [Packaged recovery evidence](../reports/rewrite-managed-app-update.log)
  [Signed native lease evidence](../reports/rewrite-managed-running-native.log)

- Alacritty now uses Base64 0.23.1 with scalar encoding, and Automerge selects
  Itertools 0.14.0. A differential probe matched both Base64 versions over
  65,536 byte pairs, valid payloads and malformed inputs. The macOS graph
  comparison with the isolated GPUI build leaves Rand and Rand Core version
  differences. Source and notice evidence is in
  `reports/gpui-base64-itertools-alignment.json`.

- The isolated GPUI core, scheduler and PHF generator ports use Rand 0.10.4.
  GPUI core passed 420 unit tests with two timing benchmarks ignored. The
  scheduler passed all 31 tests. The PHF probe verified 5,518 lookups and
  reproduced all eight sampled Rand 0.9 table layouts. The macOS GPUI core
  normal/build graph selects Rand 0.10.4 and Rand Core 0.10.1. Its policy audit
  still has advisory, duplicate-version and license failures. GPUI Kit,
  the merged graph and native verification remain pending. Evidence is in
  `reports/gpui-core-rand-port.json` and `reports/gpui-rand-candidate.json`.

- A copy of the Cate workspace passes `cargo check` on arm64 macOS with GPUI Kit 0.10.0
  using Syntect, the three Rand ports and the GPUI Base/Component clock and
  palette patches. Its normal/build graph resolves one Rand and one Rand Core
  version, and the candidate preserves the original lockfile package identities.
  The window prototype links as an arm64 executable in that workspace copy.
  The pinned policy audit reports three maintenance advisories, 19 duplicate
  crate names and 13 license failures. macOS reported a window for the prior
  signed prototype, but window capture and the native inspection bridge both
  failed. Product wiring and visual/input verification remain pending. Evidence
  is in `reports/gpui-merged-probe.json`.

- The merged arm64 macOS candidate also passes `cargo check` with Resvg/Usvg
  0.50.0 and Skrifa 0.49.0. GPUI core passed 421 unit tests, including all
  eight SVG tests, with two timing benchmarks ignored. The pinned audit now
  reports Bincode as the sole maintenance advisory, 17 duplicate crate names
  and 13 license failures. The Windows menu dependency was updated in the
  replayable patch and still requires Windows verification. Evidence is in
  `reports/gpui-merged-svg.json`.

- The merged arm64 macOS candidate uses JSON dumps for Syntect and Two-face
  syntax assets. It passes `cargo check`, and the pinned audit finds no
  maintenance advisories in the selected graph. The audit still reports 17
  duplicate crate names and 13 license failures. The seven regenerated assets
  and the converter used to produce them are pinned in
  `reports/gpui-merged-codec.json`.

- The merged arm64 macOS candidate passes `cargo check` after aligning the
  Dirs, Itertools, Spin, TOML and Cbindgen dependencies. The pinned audit
  now reports seven duplicate crate names and 13 license failures, with
  advisories and sources passing. Channel and locale probes match the
  baseline, and both versions of the generated window shaders compile and
  link with Xcode's Metal tools. Native rendering, input and shipping
  integration remain pending. Evidence is in `reports/gpui-merged-utility.json`.

- The merged arm64 macOS candidate passes `cargo check` with one version each
  of Bitflags, Hashbrown and Miniz Oxide. All 205 AccessKit consumer tests pass.
  The PNG and OpenEXR variants cross-decode exactly, the watch-flag and URI
  results match the baseline, and locale behavior is unchanged in the probe.
  The pinned audit reports four duplicate crate names and 13 license failures,
  with advisories and sources passing. Evidence is in
  `reports/gpui-merged-graph.json`.

- The merged arm64 macOS candidate passes `cargo check` with AccessKit on
  objc2 0.6.5 and AppKit/Foundation 0.3.2. Syn is the sole duplicate dependency
  name. The pinned audit passes advisories and sources and reports 14 license
  failures, including AccessKit's added Chromium source attribution. A
  detached native NSView probe verifies subclass installation and teardown,
  focus, a button action and styled text against the published baseline.
  Window and physical-input verification remain pending. Evidence is in
  `reports/gpui-merged-objc.json`.

- The merged arm64 macOS candidate compiles with Syn 3.0.10 as its sole Syn
  version. The pinned audit passes advisories, duplicate versions and sources.
  Its 14 license failures remain. The window prototype links, its shader
  compiles and links, and the candidate matches 278 C/C++ headers from the
  published Cbindgen fixtures. All 37 Pin Project and 74 Tracing tests pass.
  Native presentation and input remain pending. Evidence is in
  `reports/gpui-merged-syn.json`.

- The final merged arm64 macOS GPUI candidate passes advisories, duplicate
  versions, licenses and sources under the 14 previously reviewed exact-version
  exceptions. The repository policy still rejects those 14 license requirements.
  The review bundle retains 2,033 files, including source, notices and four
  replayable patches. Its verifier rejects tampered notices, missing covered
  source and policy changes. Shipping distribution integration remains pending.
  Evidence and bundle digests are in `reports/gpui-merged-license.json`.

- The reviewed arm64 macOS candidate builds an ad-hoc signed window probe.
  The probe reads the expected BGRA sample from its real 960 × 640 Metal
  drawable. Direct and LaunchServices launches both report a skipped frame.
  The console's main display was asleep, and the native inspection bridge
  failed to start. Presentation, window capture and input remain pending.
  The signed probe and evidence are indexed in `reports/gpui-native-frame.json`.

- `cargo xtask test-native --gpui-probe <app>` verifies the signed prototype's
  window with ScreenCaptureKit on macOS. An asleep-console run stops during
  preflight. An awake-console run captured the actual owned window at 960 × 704
  and matched all 25 sampled background pixels. The PNG and preflight results
  are in `reports/native-window/`. Native input and product AppDriver
  integration remained pending at this stage.

- `cargo xtask test-native --gpui-input <app>` adds a focused-window check,
  semantic Accessibility selectors, a native press and before/after capture to
  the macOS prototype runner. The awake local console was locked, so the input
  preflight failed before launching the probe. The action still needs verification
  in an unlocked graphical session.
  A repeat on 2026-11-22 verified the signed probe and found Screen Recording
  and Accessibility permission available. The display was asleep and the
  console was locked, so input preflight stopped before launch. Evidence is
  in `reports/native-window/run-0eeadb6dedfa3d15/`.

- A later unlocked run captured the signed GPUI window at 960 × 704,
  matched all 25 interior samples, and recorded a nonzero Metal presentation
  timestamp. The input helper now waits for AppKit registration. It located
  the focused fixture window and its Accessibility button. The rendered
  counter is visible in the captured window and was recognized by Vision in a
  separate check. The revised helper compiles and will verify the rendered
  counter around the native press. The last input preflight found the console
  locked. End-to-end input and product AppDriver integration remain pending.
  Evidence is in `reports/native-window/run-9593d2e46e95e136/` and
  `reports/native-window/run-f3b89d029eb629a3/`.

- The native input helper uses one deadline for both captures and sets a
  one-second timeout on the selected Accessibility button. It logs the
  response from a single press. The updated Swift helper compiled with
  warnings treated as errors. The console was asleep and locked at preflight,
  so the revised input path remains unverified.

- The macOS native probe and desktop E2E runner use one owner-private kernel lock
  in the system-selected user temporary directory. Concurrent invocations fail
  before launching a test fixture, even across checkouts and `TMPDIR` overrides.

- The workspace resolves Syn 3.0.10 through the selected Clap, Serde, Thiserror,
  and Tokio macro versions. The vendored Automerge crate now uses explicit spans
  for its six formerly annotated functions, keeping its trace fields and error
  events without the Syn 2 tracing macro dependency. Both updated vendor patches
  replay against their pinned archives. The macOS comparison with the isolated
  GPUI build leaves differences for four shared packages. Source, notice and
  graph evidence for that isolated candidate is in
  `reports/gpui-syn-alignment.json`.

- The workspace aligns Bytes 1.12.2, signal-hook-registry 1.4.8 and
  serde_json 1.0.154 with the observed macOS GPUI candidate. A sampled encoder
  comparison found different byte spellings for 95,121 of 199,916 finite
  floats. The document owner retains the previous float format for receipt
  digests, with a regression using a digest from the prior encoder. Published
  archive and notice digests are in `reports/gpui-patch-alignment.json`.
  The merged GPUI graph remains pending.

- `cargo xtask build` and `build-engine` can report the packages used by an
  actual build with `--dependency-inventory`. The JSON includes the exact
  observed package identities, declared license metadata and Cargo.lock digest
  for matching notices to a build. The macOS observations contain 123 engine
  packages and 129 workspace packages. Comparing the workspace with the isolated
  GPUI candidate found 13 shared package names with different selected versions.
  The comparison in `reports/gpui-workspace-version-comparison.json` uses each
  build's compiler artifacts. The merged graph and release notice packaging
  remain pending.

- `cargo xtask build-engine --dependency-notices` and the corresponding
  workspace build mode emit notices from the actual observed Cargo packages.
  The Apple Silicon builds produced 128 engine and 134 workspace entries.
  The collector checks digests for the retained Hexane, Fiat Crypto and SQLite
  notices and rejects an observed package with missing notice text. New Unix
  engine archives require a notice report that names the build and matches both
  executable digests. Signed formats 2 and 3 include the notice file.
  Verification and installation still accept the original format 1 layout.
  Desktop release packaging and GPUI source distribution remain pending.

- The engine archive catalog bundles the Rust `cate-cli` skill, its agent
  reference and the Cate MIT notice. The manifest pins the adapted files to
  their legacy source revision and records the current byte digests. Asset
  checks also validate the engine's archive catalog. The native theme format
  remains pending.

- Format 3 engine archives include the signed skill catalog. Native release
  verification, installation, feed publication and pruning can use the archive
  after the checkout catalog changes. Formats 1 and 2 keep the external catalog
  requirement.

- Compatibility 98 exposes bundled skill discovery and file reads to admitted
  workspace clients. The installed-engine launcher passes the versioned bundle
  directory to the runtime. Startup validates the catalog, licenses and skill
  digests before serving a snapshot with bounded pages and file chunks.

- Compatibility 99 adds explicit project-local installation of bundled skills
  for trusted workspaces. The runtime publishes each skill directory with its
  `.cate-skill.json` ownership record and reuses a matching installation on
  retry.

- Compatibility 100 can explicitly adopt a legacy bundled skill in a trusted
  workspace. The runtime checks the legacy manifest and the managed file
  hashes, publishes the new ownership record, and reports whether a newer
  bundle is available.

- Compatibility 101 adds explicit bundled skill updates. The runtime checks
  the installed ownership record and hashes, publishes the new bundle and
  record atomically, and carries local files forward. Edited managed copies
  and collisions require manual resolution.

- Compatibility 102 adds explicit bundled skill removal. The runtime removes
  verified managed files and the ownership record together. Edited and
  unmanaged files remain in place. Clean bundles are detached as a whole,
  and a repeated removal succeeds once the record is absent.

- Trusted workspaces with the skills opt-in now seed and refresh bundled
  skills at startup and after trust or policy changes. A first seed requires
  an existing provider tool directory. Project intent records preserve
  removals across runtime restarts and releases. Managed hashes protect edits
  and support refreshes of verified legacy copies.

- Compatibility 103 adds `repository.worktrees` for trusted workspace clients.
  The Unix runtime reads bounded Git registrations, verifies the checkout's
  reciprocal link, and distinguishes missing checkouts from unverified ones.
  A native test uses real Git-created worktrees.

- Compatibility 116 adds trusted worktree adoption. The runtime verifies the
  existing reciprocal Git registration and records it in private workspace
  state. Repeated requests reuse the same record, and restart retains it.
  Inventory marks replaced or broken registrations stale.
  The signed macOS Repository pane listed and adopted a real external Git
  worktree. Compatibility 119 requires the observation token from inventory.
  The runtime rejects a changed registration or checkout even when its name
  and path match the observed row.
  [Worktree adoption evidence](../reports/rewrite-native-test-adoption-rpc-landed.log)
  [Signed Repository evidence](../reports/native-window/run-e3c9eca7f60f8fe4/desktop-repository.json)

- Compatibility 125 adds explicit forgetting of verified stale adopted
  worktree records. The current record and fresh Git observation bind the
  confirmation. The runtime removes only the adoption journal entry. Its
  real Git test rejects stale observations and verifies that a surviving
  checkout, Git administration and branch refs are preserved. The signed
  Repository gate verifies cancellation, confirmed forgetting and adoption
  after repairing the Git registration. For a retained registration, a
  replacement directory at the original path can be explicitly forgotten.
  The confirmation binds its exact directory identity and a further
  replacement requires a fresh observation.
  [Replacement checkout and stale observation tests](../reports/rewrite-mobile-enroll-worktrees.log)
  [Admitted forget RPC](../reports/rewrite-mobile-enroll-worktree-rpc.log)
  [Runtime test](../reports/rewrite-next-batch-worktree-recovery-runtime.log)
  [Signed forget evidence](../reports/native-window/run-fc75b234f41b10ad/worktree-forgotten.png)

- Compatibility 118 adds trusted worktree creation. The runtime rehashes the
  selected commit's checkout objects in a private bare repository and uses
  Git with a controlled configuration to prepare a detached checkout and
  reciprocal registration. It copies each directory into private staging
  on the destination's filesystem and publishes it via a no-replace rename.
  Startup recovery reconciles interrupted copies and renames. It also
  reclaims private stages abandoned before checkout if a durable receipt
  still matches their exact filesystem identity. Inventory distinguishes
  managed, pending, adopted, and stale records. A local RPC
  fixture verified admission, concurrent identical requests, collision
  preservation, and restart with the workspace and runtime storage on
  distinct mounted filesystems. The signed native pane captures the full
  HEAD commit, creates the named checkout, and shows the managed record.
  The fixture verifies the exact bytes from the captured commit. Panel
  binding remains pending.
  [Cross-filesystem runtime evidence](../reports/rewrite-create-cross-rpc.log)
  [Native worktree contents](../reports/native-window/run-e3c9eca7f60f8fe4/managed-worktree-file.txt)
  [Worktree recovery evidence](../reports/rewrite-admit-worktree-volume-final.log)

- Real Git fixtures exercise reversible quarantine of managed worktrees.
  They refuse changed checkouts, including ignored content, and panel-bound
  checkouts. Recovery restores an interrupted checkout move when the live
  path is vacant and preserves both directories when it is occupied.
  Recovery requires a durable attestation before sealing an archive. The
  count-bounded fixture inventory distinguishes pending, recoverable,
  restore-blocked, and unverified archives.
  [Worktree removal fixture evidence](../reports/rewrite-bind-removal-final.log)

- The document owner can reserve a durable worktree binding snapshot for
  native operations. It excludes new and reassigned panel bindings and
  worktree registry edits while allowing unrelated edits. The reservation
  retains the workspace lease after the document actor stops. A real Git
  quarantine fixture holds the reservation across native work and verifies
  concurrent binding rejection.
  [Document owner evidence](../reports/rewrite-bind-document-final.log)

- Compatibility 120 adds `repository.removeWorktree` and archive inventory.
  The trusted runtime holds the document reservation through native work and
  requires the confirmed observation for the exact managed checkout. It refuses
  dirty checkouts and those still present in the document's worktree registry.
  Successful removal preserves the checkout and Git administration directory.
  The local RPC fixture verifies stale observation refusal, dirty file
  preservation, concurrent retries, and the same receipt after restart.
  The signed macOS Repository gate confirms cancellation preserves the live
  checkout, then compares the archived tracked file and Git metadata with
  their original bytes.
  Panel-close policy, Files draft coordination, and explicit archive expiry
  remain pending.
  [Removal RPC evidence](../reports/rewrite-remove-rpc.log)
  [Signed archive evidence](../reports/native-window/run-a3a56233b5473b5b/archived-worktree.txt)

- Compatibility 121 adds explicit `repository.restoreWorktree`. The runtime
  checks the archive observation, retained checkout and index, and referenced
  Git data. Journaled no-replace moves restore both directories. Startup
  returns interrupted restores to quarantine when both identities resolve
  without a collision. The local Git and RPC fixtures cover stale requests,
  occupied paths, concurrent retries, and retrieval after restart. Restored
  checkouts receive new observations so a delayed removal cannot archive
  them again. The signed Repository gate archives and restores a managed
  checkout and compares the tracked file and Git metadata across both moves.
  A separate process exits between the directory moves and the journal
  seal. A recovery collision preserves both directory identities, the index,
  the journal, and independent bytes. Moving the collision aside lets startup
  re-quarantine the archive and restore using the original observation.
  [Worktree recovery tests](../reports/rewrite-recovery-worktree-unit.log)
  [Interrupted restore collision test](../reports/rewrite-restore-interruption-collision.log)
  [Restore RPC evidence](../reports/rewrite-recovery-worktree-rpc.log)
  [Signed restore evidence](../reports/native-window/run-c9e564d3d2702d8c/restored-worktree.txt)

- Recoverable managed archives retain their commits through a journaled
  Git reference. The engine recognizes packed refs and refuses to overwrite
  a competing ref or recreate a sealed ref that went missing. Real Git
  tests expire reflogs, pack refs, prune an unreachable control object, and
  restore the archived checkout. If Git removes the empty registration
  directory, restoration or new creation uses the same journaled no-replace
  repair. Startup also uses it for interrupted archives and restores after
  proving the quarantined checkout and registration identities. The real
  Git fixture prunes the empty parent in Prepared, Attested, and Restoring
  phases and verifies that a competing checkout or replacement registration
  blocks repair without losing data.
  A competing parent remains untouched and blocks restoration.
  Terminal checkout admission and historical usage now consult the same
  live journal observation as Repository. Real Git fixtures refuse
  admission while an interrupted restore has reciprocal native paths
  under an unsealed journal, then pin the original directory and use the
  rotated observation after a sealed restore.
  This gate covers Git's file-ref backend. Retention expiry remains pending.
  [Git retention and restore evidence](../reports/rewrite-controls-retention-final.log)
  [Interrupted archive after Git prunes the parent](../reports/rewrite-native-recovery-worktree.log)
  [Terminal and usage admission across restoration](../reports/rewrite-boundary-routes-worktrees.log)

- Compatibility 127 adds **Verify Archive** in Repository. The runtime checks
  the observed archive against its Git commit, checkout bytes, registration,
  index and retention ref. Signed macOS Cate verifies that the check preserves
  those bytes, then restores the same archive. The result describes that
  observation. The observation includes the sealed retention ref and its
  target commit. Changing or backfilling that ref requires a fresh
  observation, including for existing pinned archives. The Git fixtures
  verify stale observations are rejected and archived objects survive
  reflog expiry and garbage collection. Restore checks the evidence again
  when requested.
  The desktop publishes verification success after the refreshed inventory
  confirms the exact recoverable observation in the receipt. The fixture
  checks replacement, restore-blocked and missing results, and failed
  inventory reads. Fresh signed graphical acceptance remains pending.
  [Signed archive verification evidence](../reports/native-window/run-8838ab0e0a76835a/worktree-verified.png)
  [Archive RPC evidence](../reports/rewrite-integration-archive-rpc.log)
  [Desktop archive confirmation](../reports/rewrite-host-composition-archive-verify.log)

- Compatibility 104 adds explicit bundled skill synchronization to a verified
  linked Git worktree. Per-bundle mirror ownership tracks source changes,
  protects independent installs and checkout edits, and retires matching files
  after an explicit source uninstall.

- Bundled skill mirrors now reconcile after successful source mutations and at
  startup in trusted workspaces. The runtime discovers newly registered
  checkouts, refreshes unchanged mirrors, and retries recorded removals when a
  checkout returns.

- Verified linked worktrees can migrate unedited legacy mirror bundles. The
  runtime checks the complete version 1 ownership digest, records native
  ownership, and removes only the migrated row. A native fixture uses the
  legacy hash framing for text and binary files and verifies preservation of
  edited copies. Digests with unsupported filename collation remain unverified.

- Compatibility 105 adds admitted workspace RPCs for listing, adding and
  removing external skill sources. The private registry validates GitHub
  references, retains stable IDs across retries and restarts, and preserves
  invalid storage for inspection. The native settings view remains pending.

- Compatibility 106 adds `skill.catalog` for offline curated discovery. The
  engine embeds 950 entries of pinned metadata from the legacy index. Native
  tests verify admission, bounded pages, case-insensitive queries, and bundled
  precedence.

- Compatibility 107 adds explicit HTTPS refresh of the curated skill catalog.
  The runtime retains its pinned or last valid snapshot when refresh fails.
  Catalog cursors are tied to the snapshot revision. Loopback tests verify
  bounded responses and redirect rejection. Automated index publication
  remains pending.

- Compatibility 108 adds `skill.preview` for admitted workspace clients.
  Bundled previews read the verified archive snapshot. Public curated
  previews use bounded GitHub Contents requests for the catalog's refs and
  paths. Credential-backed previews and native rendering remain pending.

- Compatibility 109 adds `skill.refreshSource` for registered public GitHub
  repositories. The runtime discovers regular `SKILL.md` files within the
  configured path, adds them to catalog pages, and pins previews to the
  discovered commit. It keeps the previous results on a failed refresh and
  drops the runtime cache on source removal.
  A preview revalidates the exact registered source after fetching Markdown.
  The injected fetch fixture holds the read across removal and replacement,
  rejects both stale results, and verifies a retry uses the new commit.
  Curated previews now revalidate the same source identity. A held-fetch
  test removes, rebinds, and preserves the selected entry through catalog
  refresh, and verifies that a fresh preview uses the new ref.
  [Skills preview tests](../reports/rewrite-find-package-skills-preview.log)
  [Curated refresh and catalog suite](../reports/rewrite-lifecycle-skills.log)

- Compatibility 110 adds installation, update, and removal of public curated
  and registered catalog skills in trusted workspaces. The runtime downloads
  each bundle from a single commit within bounded limits, then checks trust
  again before publishing its files and ownership record together. Managed
  updates and offline removal preserve local edits and independent copies.
  Explicit install adopts a legacy curated copy when its stable catalog ID,
  provider, destination, and managed files match the bundle fetched from a
  single commit. It publishes the native record in place and preserves
  edited, aliased, or ambiguous copies. The fixture verifies retry and
  native removal. Private GitHub access remains pending.
  [Curated skill adoption tests](../reports/rewrite-legacy-curated-adoption.log)
  Public catalog downloads verify the tree named by the resolved commit and
  each file's blob ID and length. The tests reject inconsistent tree metadata
  and modified downloads of the expected size.
  [Catalog blob integrity tests](../reports/rewrite-skill-catalog-blob-integrity.log)
  Explicit install also adopts a legacy registered copy when the existing
  source UUID pins the full commit and the complete scoped tree identifies
  one legacy-visible skill path. The runtime verifies the manifest and
  managed file bytes before recording native ownership. Mutable sources,
  edits, and ambiguous paths are preserved. Removal and refresh use the
  same snapshot lock as publication. Fixtures cover repeated install,
  offline removal, stable IDs across refresh, and admitted source RPC.
  [Registered catalog tests](../reports/rewrite-registered-skill-test.log)
  [Source RPC test](../reports/rewrite-registered-skill-rpc.log)
  Catalog install, update, and verified removal now reconcile mirrors in
  ready linked checkouts. The real Git fixture verifies that independent and
  edited copies survive. Trusted startup and Cate's worktree operations catch
  up checkouts added or restored after publication. A durable removal record
  lets a returning checkout retire its managed files and keep local edits.
  The runtime retains that record if an offline or archived checkout may
  still need it. An open trusted workspace observes external Git worktree
  additions and returning checkouts while managed catalog work exists. The
  observer checks registered checkout identities without taking the foreground
  trust operation's admission slot. The 2 MiB mirror member limit remains.
  [External skill mirror tests](../reports/rewrite-external-mirror-skill-catalog.log)
  [Bundled skill mirror regression](../reports/rewrite-external-mirror-bundled.log)
  [Live creation and offline removal fixture](../reports/rewrite-catalog-mirror-catchup-native.log)
  [Removal intent and reinstall tests](../reports/rewrite-catalog-mirror-catchup-lib.log)
  [Live external Git worktree tests](../reports/rewrite-live-catalog-observation.log)

- Compatibility 111 adds workspace name and literal content search and
  trusted Git status and file diff requests. Searches use bounded confined
  traversal, report truncation, and require trust for content. Git reads use
  pinned Gitoxide for HEAD, index, worktree and commit data.
  Gitoxide opens metadata by path after the runtime verifies repository
  layout and rejects aliases. Descriptor-bound Git metadata access remains
  pending for concurrent path replacement.

- Compatibility 112 adds checkout commit history and directory-scoped
  workspace search. History pages bind to HEAD and shallow-clone boundaries
  and provide immutable commit IDs for file comparisons. Search accepts
  additional ignore patterns and returns workspace-relative paths within the
  chosen scope.

- Compatibility 113 adds incremental workspace search and trusted branch
  comparisons. Search sends bounded, replayable batches and stops on
  cancellation or connection close. Trusted content polls recheck workspace
  trust. Branch inventory supplies immutable local and remote-tracking tips.
  The runtime selects the merge base for a file comparison through Gitoxide.

- Compatibility 114 adds a bounded changed-file inventory for staged,
  working-tree and immutable commit comparisons. Rows carry old paths for
  exact renames so the client can request file diffs lazily. The shared
  client now drives live workspace search across the desktop control
  connection, including cancellation, retry, backpressure and replacement.

- Compatibility 115 adds `repository.watch` and `notifications.poll` to the
  native workspace control connection. The repository owner shares bounded
  active-checkout scans among admitted, trusted clients and returns separate
  status and content revisions. Document quarantine and persistence warnings
  are retained for admitted clients for the runtime epoch. Native file events
  coalesce and wake active repository watches, with periodic reads as a
  fallback. A native macOS atomic edit test proves a content-only revision
  before the periodic fallback. When the workspace root is a verified
  linked checkout, the watcher also observes its Git admin directory. A
  real Git fixture verifies that staging in the primary checkout leaves
  the linked revision unchanged, staging in the linked checkout advances
  both revisions before fallback, and revoking trust drops the watcher.
  The monitor also observes the checked-out branch's loose ref and the
  shared packed-refs file through nonrecursive watches. The native fixture
  verifies packed ref deletion, loose ref recreation, and retargeting
  after HEAD switches branches. A bounded symbolic branch chain now follows
  exact shared ref targets, including remote-tracking refs. The real Git
  fixture redirects an alias, observes its new target before polling, and
  checks that former and unrelated targets leave the checkout unchanged.
  Creating or replacing a primary checkout's
  `.git` directory rebuilds the native watch. The real Git fixture stages a
  change through the replacement scope before the periodic fallback.
  On nonrecursive backends the primary watch resolves the active loose branch
  refs and replans when a nested ref directory appears or changes identity.
  The forced nonrecursive scope fixture and a native Git HEAD update pass on macOS.
  Compatibility 156 adds two trusted scoped reads from the primary workspace.
  A managed or adopted registration can
  supply status and a file diff after verification of its exact observation.
  An unadopted, substituted, or stale checkout cannot supply those results.
  The runtime pins the selected checkout and Git directories and rejects
  a checkout moved out and back during the read. A restored managed checkout
  requires its new observation.
  Compatibility 157 adds a scoped live watch and the desktop selector for
  Working Tree and Staged review. The watch binds its cursor to the exact
  checkout and runtime epoch, delivers native updates, and rejects a cursor
  from another selection. The native Git gates cover content-only changes,
  unrelated primary edits, and trust revocation during a poll. Native
  watchers are released after their last active poll. The signed macOS
  fixture selects an adopted checkout, observes a live content-only diff
  update, and returns to the primary checkout's distinct bytes at the same
  path. The repository gate also exercises its existing archive and restore.
  [Native repository monitor](../reports/rewrite-parallel-linked-monitor.log)
  [Native Git watch scope tests](../reports/rewrite-runtime-poll-repository.log)
  [Primary branch watch tests](../reports/rewrite-confined-operations-repository.log)
  [Linked checkout shared-ref transitions](../reports/rewrite-welcome-shared-refs-final.log)
  [Native symbolic branch transitions](../reports/rewrite-parallel-git-monitor.log)
  [Symbolic remote-tracking ref transitions](../reports/rewrite-observation-git.log)
  [Admitted linked status and diff](../reports/rewrite-next-parallel-linked-read.log)
  [Managed checkout restore and new observation](../reports/rewrite-next-parallel-managed-read.log)
  [Checkout changes during a scoped read](../reports/rewrite-next-parallel-worktrees.log)
  [Native scoped watch](../reports/rewrite-scoped-git-watch.log)
  [Admitted scoped watch](../reports/rewrite-scoped-git-admitted.log)
  [Desktop checkout selection and cursor retirement](../reports/rewrite-scoped-desktop.log)
  [Connected desktop review and content refresh](../reports/rewrite-scoped-desktop-connected.log)
  [Signed checkout selection and live refresh](../reports/native-window/run-f24b90a996fbe1b8/desktop-repository.json)
  [Admitted repository watch RPC](../reports/rewrite-welcome-repository-rpc.log)

- The native notification fixture verifies that a cancelled poll releases
  the connection's slot. An outstanding replacement poll receives a live
  document persistence warning after an external edit. The warning stays
  available to other admitted clients, and the external bytes are preserved.
  [Native notification delivery and cancellation](../reports/rewrite-workspace-boundaries-files-final.log)

- The desktop canvas has a toolkit-independent viewport projection for pan,
  pointer-anchored zoom and visible-node selection. The shared review session
  drives lazy changed-file and diff requests through the desktop connection.
  Canvas directional selection uses the nearest eligible center in the
  requested cone. Review row windows preserve original line numbers and
  cap each window at 200 rows.

- The native workspace Repository view uses the trusted runtime connection
  to list working-tree, staged, commit, and branch changes and load selected
  file diffs. Compatibility 117 resolves the first parent in the runtime.
  History compares an initial commit against an empty tree. Branches
  compares the selected branch tip against its merge base with checkout HEAD.
  A signed macOS gate verified working, staged, initial-commit, first-parent,
  and divergent branch diffs against a real Git fixture. The view retains a
  selected diff while newer revisions are checked. Additional Git mutations
  remain pending.
  [Repository evidence](../reports/native-window/run-93e4355fb6a1b58d/desktop-repository.json)

- The native split diff can hide and restore unchanged context using its
  existing diff snapshot. Changed lines keep their original line numbers.
  The signed repository fixture verified that context disappeared and came
  back while the changed lines remained visible.
  [Diff context evidence](../reports/native-window/run-3c23e6dbe885d5bf/desktop-repository.json)

- Open text buffers reconcile with native events from their parent directories
  and bounded confined fallback checks. Installing a new or replaced watch
  also rechecks its parent for changes made since the last read. The native
  registration fixture adopts a clean atomic replacement and preserves a
  dirty draft with outside conflict evidence while polling is disabled.
  Bounded ancestor watches now also recover a disappeared and replaced parent.
  The event-only fixture observes the missing state, preserves a dirty draft
  after recreation, and receives another clean write through the rearmed watch.
  An event-only recheck also clears a stale conflict and adopts the captured
  external text after undo returns the draft to its accepted baseline. The
  regression verifies the external file is unchanged by reconciliation.
  The first watch recheck now uses the published parent interest even while
  open is still publishing activity. A regression pauses that publication,
  changes a real file, and delivers the parent hint with periodic polling
  disabled. A second participant joins the buffer and sees the reconciled
  text.
  [Disk-watch regression suite](../reports/rewrite-parallel-workstreams-editor.log)
  [Text-buffer integration suite](../reports/rewrite-parallel-workstreams-editor-integration.log)
  Compatibility 116 adds
  `files.watchListing` for connection-owned directory listings. A coalesced
  native hint triggers a confined recheck, with a periodic check for missed
  events. Native Files starts watching after the first page and opens a
  fresh cursor on invalidation. It discards stale pages and retires the
  listing when opening the editor. Socket fixtures cover create, rename,
  delete, cursor retirement, and symlink and root replacement. The native
  watcher retries a failed registration on the next poll for the same
  listing. A backend report of lost events also retires a cached native
  registration. A fixture simulates the initial failure and then the loss
  of an established registration, and verifies a real directory event
  after the same listing reattaches. The native
  client fixture verifies a refresh from a partially paged listing. Next Page
  applies to the exact listing and page the pane displays. The signed Files
  gate advances to Page 2 of a 129-file directory, creates a file externally,
  observes Page 1 without manual refresh, and verifies that the new entry
  becomes visible.
  A background capacity refusal now preserves the displayed page and
  continuation. The desktop schedules the exact watch again after 250 ms.
  The scripted socket test checks the fresh request ID and unchanged
  listing. The controller fixture checks pagination and stale retry tokens.
  [Native client refresh evidence](../reports/rewrite-review-directory-session.log)
  [Native text watch registration](../reports/rewrite-parallel-text-watches.log)
  [Native recovery after parent replacement](../reports/rewrite-scoped-editor-recovery.log)
  [Event-driven adoption after undo](../reports/rewrite-parallel-acceptance-editor-events.log)
  [Admitted text disk observation](../reports/rewrite-parallel-text-admitted.log)
  [Native directory registration recovery](../reports/rewrite-admitted-lanes-listings.log)
  [Directory watcher loss and reattachment](../reports/rewrite-observation-directory.log)
  [Admitted directory and file watch tests](../reports/rewrite-observation-directory-admitted.log)
  [Admitted directory watch regressions](../reports/rewrite-admitted-lanes-files.log)
  [Directory controller](../reports/rewrite-editor-acceptance-client.log)
  [Desktop capacity timer](../reports/rewrite-editor-acceptance-directory-control.log)
  [Native filesystem refresh](../reports/rewrite-editor-acceptance-desktop-watch.log)
  [Files worker directory operations](../reports/rewrite-editor-acceptance-directory-worker-final.log)

- Compatibility 163 adds New Folder to desktop Files. Creation takes one
  name in the currently displayed directory, requires an existing confined
  parent, and refuses occupied entries. The runtime fixture verifies
  admission, concurrent creation, nested native names, aliased parents and
  root replacement. The restricted-workspace desktop worker publishes the
  new folder on a refreshed listing, rejects an action addressed to another
  parent, and displays collision feedback. The signed Files helper compiles
  with an on-screen creation check. The graphical run waits for an unlocked
  Mac console.
  [Confined directory tests](../reports/rewrite-new-folder-foundation-final.log)
  [Admitted file operations](../reports/rewrite-new-folder-engine-final.log)
  [Desktop worker result and suite run](../reports/rewrite-new-folder-desktop-serial.log)
  [Console preflight](../reports/rewrite-new-folder-console.log)

- Compatibility 164 adds New File to desktop Files. It creates one empty
  regular file through the existing confined parent and refreshes the
  listing. Real runtime tests verify exclusive creation, unchanged
  contents on retry, and refusal of missing and aliased parents. The
  desktop worker fixture opens the newly listed file through the editor and
  observes its empty text, with stale parent requests fenced. All 152
  desktop tests pass. The signed helper compiles with both New File and
  New Folder checks. The console remains locked for graphical acceptance.
  [Confined filesystem tests](../reports/rewrite-new-file-foundation.log)
  [Runtime Files suite](../reports/rewrite-new-file-engine.log)
  [Desktop suite](../reports/rewrite-new-file-desktop-final.log)
  [Console preflight](../reports/rewrite-new-file-console.log)
  [Signed pagination evidence](../reports/native-window/run-fae98a1c2d95f4e3/desktop-files.err)

- Compatibility 165 adds Rename for regular files and folders in the
  displayed Files directory. The native filesystem suite verifies exclusive
  publication and rechecks a replaced source or parent. The admitted runtime
  suite verifies one winner across competing clients, occupied destination
  preservation, rejection of dirty and pending saves, and retirement of an
  old clean buffer ID. The desktop worker verifies the refreshed listing and
  byte preservation. All 12 filesystem tests, 50 runtime Files tests, 21
  text-buffer tests, and 154 desktop tests passed. Three opt-in tests
  remained ignored. The workspace check passed the pinned dependency audit
  across all eight release targets.
  The signed helper compiled with file and folder rename checks. The
  locked macOS console prevented on-screen verification. The legacy editor
  scenario that follows a renamed file with unsaved edits remains pending.
  New File, New Folder, and Rename now retain the exact page observed when
  the prompt opens. The worker rejects a replaced page, even with equal
  contents, and verifies the observed source kind before renaming.
  [Native prompt scope](../reports/rewrite-pdf-selection-prompt-final.log)
  [Admitted Files worker](../reports/rewrite-pdf-selection-directory-final.log)
  A competing destination that appears after preparation leaves the source
  in place and restores the clean buffer's exact identity and text through
  restart. A subsequent successful move retires that ID. The native
  filesystem test distinguishes this refusal from a replaced source.
  [Clean-buffer restoration](../reports/rewrite-rename-pdf-clean-buffer.log)
  [Native rename publication tests](../reports/rewrite-rename-pdf-confined.log)
  [Confined filesystem tests](../reports/rewrite-files-rename-foundation-native.log)
  [Runtime Files suite](../reports/rewrite-files-rename-engine.log)
  [Text-buffer suite](../reports/rewrite-files-rename-text-buffers.log)
  [Desktop suite](../reports/rewrite-files-rename-desktop.log)
  [Workspace check](../reports/rewrite-files-rename-check.log)
  [Console preflight](../reports/rewrite-files-rename-console.log)

- Compatibility 169 adds `files.moveEntry` for regular files and folders
  between existing directories in the workspace checkout. The runtime
  checks exact confined parents, preserves occupied destinations, and
  serializes publication with text edits and save intents. Clean buffer
  IDs at the old path retire before publication. The native filesystem
  fixtures preserve inode identity and exercise collisions and changed
  parents. Two admitted clients verify dirty and pending-save refusal,
  preserved destination bytes, and reopening the moved file with a new
  buffer ID. A move from Files carries the exact source page, so replacing
  a listed entry before the action is refused. The runtime also protects
  a missing draft whose differently spelled name could occupy the same
  native destination. Desktop Files keeps the entry's native name and
  takes an explicit workspace-relative destination folder.
  [Confined filesystem tests](../reports/rewrite-move-foundation.log)
  [Two-client move test](../reports/rewrite-move-runtime.log)
  [Native desktop Files worker](../reports/rewrite-move-desktop-worker.log)
  [Native name and destination path test](../reports/rewrite-move-desktop-parser.log)
  [Same-directory rename regression](../reports/rewrite-move-rename-regression.log)
  [Workspace and pinned dependency audits](../reports/rewrite-move-update-check.log)

- Compatibility 170 adds bounded regular-file import through the destination
  workspace service. One admitted control connection owns the grant and
  exact commit receipt. The destination checks the uploaded size and digest,
  reserves the exact native parent before checking retained text work, and
  publishes without replacing an entry. A request for `.cate/tmp/` may
  prepare that directory inside the checkout. The native tests remove
  owned staging after a late collision or a replaced parent. Separate
  source and destination runtimes transfer binary bytes and verify admission,
  connection ownership, release, and sticky success and collision receipts.
  Desktop Files can copy a regular file up to 8 MiB, return to Workspaces,
  and paste it in an explicitly opened folder in another workspace. The
  private in-memory copy survives the workspace switch. The desktop worker
  rejects a stale paste request, preserves the occupied destination and
  captured bytes, then publishes the explicit retry and refreshes Files.
  Signed graphical acceptance remains pending.
  [Confined file publication](../reports/rewrite-import-foundation.log)
  [Collision and parent replacement cleanup](../reports/rewrite-import-stage-cleanup.log)
  [Two-runtime transfer](../reports/rewrite-import-two-runtimes.log)
  [Desktop Files across two workspaces](../reports/rewrite-import-desktop-worker.log)
  [Workspace and pinned dependency audits](../reports/rewrite-import-check.log)

- Desktop Files and the workspace canvas accept OS drops of up to 16
  regular files, each up to 8 MiB. Files uses the displayed directory,
  and the canvas uses `.cate/tmp/`. The canvas drop is scoped to the
  displayed document and its file attachment. The desktop captures
  each file under its resolved parent, preserves binary bytes and native
  names, and refuses symlink leaves and special files. The native worker
  fixture verifies both destinations, stale canvas rejection, batch
  limits, source preservation, and partial success with an occupied
  destination. The AppKit drag helper compiled and passed its sampler.
  Signed on-screen drag execution awaits an awake, logged-in console.
  [Capture and real-engine worker](../reports/rewrite-os-drop-worker.log)
  [Cross-workspace copy regression](../reports/rewrite-os-drop-copy-regression.log)
  [Swift helper and console preflight](../reports/rewrite-os-drop-swift.log)
  [Workspace and pinned dependency audits](../reports/rewrite-os-drop-check.log)

- Compatibility 171 adds an observed page to file captures from Copy File
  and listed PDF export. The runtime keeps the regular-file identities
  from each connection's latest page and validates the exact directory and
  file around the read. The admitted tests refuse another control session's
  page, wrong paths, a replaced entry, and a symlink. A previously granted
  immutable capture can still be downloaded or retried until release.
  The Direct fixture verifies a fresh listed capture after revocation and
  reconnect. Search exports and ordinary reads use the path-based contract.
  The legacy inventory records the verified move and default OS-drop
  outcomes. Folder-row drag and cross-client watch outcomes remain pending.
  The adjacent repository-watch fixture now waits through the explicit
  trust-worker capacity response after a trust transition and still checks
  the denied and admitted outcomes.
  [Wire encoding and bounds](../reports/rewrite-listed-capture-wire.log)
  [Exact client retry and detach](../reports/rewrite-listed-capture-client.log)
  [Confined native capture](../reports/rewrite-listed-capture-foundation.log)
  [Direct file resource stream](../reports/rewrite-listed-capture-direct.log)
  [Admitted workspace Files tests](../reports/rewrite-listed-capture-engine-final.log)
  [Desktop system-opener files](../reports/rewrite-listed-capture-export.log)
  [Desktop cross-workspace copy](../reports/rewrite-listed-capture-copy.log)
  [Desktop copy repeat](../reports/rewrite-listed-capture-copy-repeat.log)
  [Legacy source and replacement verification](../reports/rewrite-listed-capture-legacy.log)
  [Workspace and pinned dependency audits](../reports/rewrite-listed-capture-check.log)

- Compatibility 172 lets the Files pane import into a directory row on its
  current page. A fresh observed grant belongs to the listing connection.
  Publication checks the listed destination's device and inode, including
  after another import changes the contents of the directory. The same
  check applies to Paste File into the displayed directory. The admitted
  fixture covers foreign and retired pages, a symlink row, a replaced
  directory, and a repeat of the refused commit. The desktop worker verifies
  a two-file import into a row while still displaying the parent, including
  exact bytes and refusal of an unlisted destination. The AppKit probe builds
  and passes its sampler. Signed on-screen execution and the legacy folder-row
  drag mapping await an awake, logged-in console.
  [Confined filesystem tests](../reports/rewrite-directory-drop-foundation.log)
  [Admitted workspace Files tests](../reports/rewrite-directory-drop-engine.log)
  [Desktop Files worker](../reports/rewrite-directory-drop-desktop.log)
  [Observed cross-workspace paste regression](../reports/rewrite-directory-drop-copy.log)
  [AppKit probe and console preflight](../reports/rewrite-directory-row-swift.log)
  [Workspace and pinned dependency audits](../reports/rewrite-directory-drop-check.log)

- The Browser Library save-picker fixture holds a reply across Downloads,
  Bookmarks, and Downloads again. The view discards that reply and dispatches
  the fresh record and destination to the admitted download worker. The
  fixture checks the saved bytes and the absence of the retired destination.
  [Browser Library picker and admitted save](../reports/rewrite-browser-picker-navigation.log)
  [Desktop browser regression tests](../reports/rewrite-browser-picker-final.log)

- The macOS terminal input handler binds composition to the focused writable
  terminal and its displayed cursor. Marked text stays local and commits pass
  through the shared terminal encoder. A terminal with verified access to
  its exact AppKit view asks that view to discard retired composition on
  the foreground executor outside the GPUI update. Replacement terminal
  handlers wait for that cancellation. Tests cover stale callbacks, canvas
  replacement, and delivery of the first fresh unmarked commit.
  `cargo xtask test-native --desktop-terminal-ime` opened the real GPUI terminal
  canvas on macOS and exercised AppKit's text-client callbacks. It verified
  UTF-16 marked ranges, no marked-text requests, one exact Unicode commit,
  and refusal of an old commit after the terminal attachment changed.
  Signed acceptance through an installed input method and a live PTY
  remains pending.
  [Composition reset tests](../reports/rewrite-terminal-ime-reset.log)
  [AppKit terminal probe](../reports/rewrite-browser-open-terminal-ime-xtask.log)
  [Keyboard regression tests](../reports/rewrite-terminal-ime-reset-keys.log)

- A clean buffer adopts an external disk edit by splicing the changed
  UTF-8 range. The native buffer fixture verifies a one-character Unicode
  replacement under a tight operation quota, no causal change on a repeat
  refresh, and convergence with an offline participant's edit.
  [Native text buffer suite](../reports/rewrite-observation-editor.log)

- The native Files pane lists runtime directory pages and runs cancellable
  name and content searches in the selected folder. The signed gate switches
  modes, opens a name-matched folder and file, replaces the query, and opens
  a literal content match at its line. The editor opens the shared text
  buffer, follows runtime head updates, and sends UTF-8 splices against the
  observed revision. Save prepares and commits an existing-file transaction.
  The pane exposes reload, keep-draft, three-way merge, and save-reconciliation
  actions when the runtime reports a conflict or pending save. The signed macOS fixture
  listed a folder, opened a line-numbered content match, edited through the
  native text area, and reopened the buffer before and after Undo. It then
  verified Redo and the exact saved Unicode bytes on disk. Undo and Redo
  use the shared client's participant history and the runtime's inverse
  operation. Native Find navigates literal matches in the captured draft in
  both directions. Return and Shift-Return move between matches, wrapping at
  the ends. The native range tests cover UTF-8 offsets and overlapping query
  candidates. The current signed Files run verifies Undo and Redo after
  reopening, the exact Accessibility selection range in both directions,
  and the native Save and Save As shortcuts. It verifies the empty folder
  status through Accessibility, protects a changed overwrite destination,
  and checks exact bytes after explicit recreation. The Markdown preview
  verifies image refresh, fenced-code clipboard bytes, and wheel input
  through the normal macOS pointer route to the rendered end of the pane.
  Replace and Replace All submit one operation against the displayed buffer
  revision. The signed macOS gate replaced three matches, reopened the
  runtime buffer, and verified that one Undo reverted the replacement.
  When an acknowledged text update replaces the pane's displayed text,
  the pane retains its scroll offset and maps its active selection through
  the inferred UTF-8 splice. The native test covers independent caret and
  selection positions. A real local workspace test verifies that two
  observers converge, closing one watch suppresses its in-flight reply while
  the other keeps editing, and reopening observes the current shared head.
  The remaining observer also keeps its attachment after disconnection.
  [Signed Files search evidence](../reports/native-window/run-4eae52405e19da90/desktop-files.json)
  [Current complete signed Files workflow](../reports/native-window/run-ffc7b2d142ad7c17/desktop-files.err)
  [Native Markdown scroll endpoint](../reports/native-window/run-ffc7b2d142ad7c17/markdown-scroll-end.png)
  [Native Find regression tests](../reports/rewrite-native-interactions-editor-find-bin.log)
  [Editor Find range tests](../reports/rewrite-editor-search-native.log)
  [Editor Find console preflight](../reports/rewrite-editor-search-console.log)
  [Native editor selection regression](../reports/rewrite-parallel-ui-editor.log)
  [Real workspace editor observers](../reports/rewrite-lifecycle-queues-document.log)
  [Native editor adapter tests](../reports/rewrite-lifecycle-queues-native-editor.log)

- Compatibility 160 adds Whole Word to desktop Find, Replace, and Replace All.
  The editor and runtime use the same case-sensitive Unicode boundary matcher.
  The connected fixture refuses offsets embedded in a word, preserves those
  occurrences during Replace All, and rejects replacements from an outdated
  version after a peer edit. Existing literal replacement requests retain
  their previous wire shape. The signed Files probe verifies the displayed
  zero-match status through Accessibility after enabling Whole Word.
  The dependency graph check permits the pinned Regex packages on the text
  model's matcher branch and rejects them when linked directly by the protocol.
  [Pure matcher and wire tests](../reports/rewrite-whole-word-model.log)
  [Connected editor replacement fixture](../reports/rewrite-whole-word-runtime.log)
  [Scoped dependency graph tests](../reports/rewrite-whole-word-architecture.log)
  [Native editor tests](../reports/rewrite-whole-word-desktop.log)
  [Signed Whole Word status](../reports/native-window/run-879a55f472751fe6/file-whole-word.png)

- Compatibility 161 adds Match Case to Find, Replace, and Replace All. The
  option is on by default. When off, Unicode simple case folding preserves the
  original byte ranges and composes with Whole Word. The connected fixture
  verifies that replacing a term with its own spelling can change differently
  cased occurrences, preserves embedded matches, and returns the same version
  on a repeat with no remaining edits. The signed Files probe verifies four
  matches through Accessibility after turning Match Case off.
  Replace and Replace All bind the exact displayed buffer and match
  request to the active Find view. The editor session test refuses a
  different buffer with the same causal version and retires an exact retry
  once a new local draft arrives.
  [Matcher and wire tests](../reports/rewrite-match-case-model.log)
  [Connected case-only replacement fixture](../reports/rewrite-match-case-runtime.log)
  [Signed Match Case status](../reports/native-window/run-879a55f472751fe6/file-match-case-off.png)
  [Replica tests](../reports/rewrite-match-case-replica.log)
  [Native editor tests](../reports/rewrite-match-case-desktop.log)
  [Find and editor request tests](../reports/rewrite-boundary-routes-editor-final.log)
  [Live peer replacement fixture](../reports/rewrite-boundary-routes-replace-connected.log)
  [Console preflight](../reports/rewrite-match-case-console.log)

- Desktop editor views now preserve their selection and caret around
  unchanged text between distinct peer edits in one capture. The connected
  fixture commits two replacements from a peer and checks the selection and
  caret against the actual captured UTF-8 bytes. Large rewrites use the
  bounded comparison's prefix and suffix fallback.
  [Model comparison tests](../reports/rewrite-selection-model.log)
  [Two-client editor fixture](../reports/rewrite-selection-connected.log)
  [Desktop editor tests](../reports/rewrite-selection-desktop.log)

- The native editor binds Command-S and Command-Shift-S to the existing Save
  and Save As paths. The keymap fixture verifies that both bindings resolve
  only in the workspace editor context. The signed Files helper posts both
  shortcuts to the focused editor, checks the exact saved bytes, and creates
  a copy through the Save As field. The helper compiles. Graphical verification
  is pending on the locked Mac console.
  [Editor tests](../reports/rewrite-editor-actions-native.log)
  [Console preflight](../reports/rewrite-editor-actions-console.log)
  Restricted workspaces default to Names and disable Contents while trust is
  absent. Focused native Files tests pass. The signed remote-picker proof is
  pending because the console was locked at preflight.
  [Restricted search tests](../reports/rewrite-restricted-files-search-unit.log)
  [Signed probe preflight](../reports/native-window/run-e22dc0eb2c61dba8/preflight.json)
  Native Save As creates a new workspace-relative file and retains the
  source buffer and its history. Open Copy opens the confirmed destination
  as a separate buffer. The signed gate edited the copy and verified the
  distinct Unicode bytes in both paths. The signed gate also verified that a
  split Markdown preview renders and follows an unsaved edit while the source
  bytes on disk stay intact. Native preview resolves document-relative static
  PNG and JPEG files through admitted file reads. It bounds each image to
  512 KiB, 1536 pixels per side, and 1,048,576 pixels total. It renders up to
  four images and retires reads on close or
  draft replacement. Compatibility 122 adds admitted `files.watchPaths`
  for confined file observations. Native notifications and bounded metadata
  rechecks drive the watch. Missing preview parents use a surviving unaliased
  ancestor for native hints. Each recheck can register a closer parent, and a
  replaced workspace root fails the directory identity check.
  The preview issues a new capture when the observed
  file version changes and falls back to rate-limited rereads if the watch
  fails. A failed capture retires its old version stamp so a recovered
  watch can reread a restored image at the same version. A paused-clock
  regression verifies that the reread respects the existing backoff.
  Idle healthy watches transfer metadata only. The signed Files gate
  verifies rendered pixels after an in-place edit and atomic replacement
  with the Markdown draft unchanged. The signed gate also verifies that
  a JPEG and a PNG render together from that draft. Files also opens PNG
  and JPEG directly in a standalone preview without allocating a text
  buffer. The signed gate opens both formats, observes replacement pixels,
  and checks that closing the view returns to the listing with the old
  pixels gone. The standalone viewer adds Fit Image, Actual Size and step
  zoom. The signed Files gate measures display pixels in all three modes
  and after same-path image replacement. Additional image formats,
  multi-window editing, diagrams, and math remain pending.
  The desktop editor now binds each delayed draft to the buffer revision
  rendered by that view. A draft based on text changed by another view
  stays local for Keep Draft or Reload. A real runtime test uses two
  admitted editor connections and verifies convergence and continued editing
  after one disconnects. The signed multi-window gesture gate remains pending.
  [Native editor draft handling](../reports/rewrite-next-parallel-editor-native.log)
  [Two admitted editor connections](../reports/rewrite-next-parallel-editor-connected.log)
  [File, history, and Save As evidence](../reports/native-window/run-64e0621c87e074df/desktop-files.json)
  [Files watch and Markdown evidence](../reports/native-window/run-66ac79165a693140/desktop-files.err)
  [Path watch socket evidence](../reports/rewrite-controls-path-watch.log)
  [Confined ancestor watch evidence](../reports/rewrite-workspace-boundaries-watches.log)
  [Missing-parent recovery over the workspace connection](../reports/rewrite-workspace-boundaries-files-final.log)
  [Signed local image refresh evidence](../reports/native-window/run-dd564d128fd8eca0/markdown-image-replaced.png)
  [Signed JPEG preview evidence](../reports/native-window/run-edbe0f593f331c0e/markdown-jpeg.png)
  [Signed standalone image evidence](../reports/native-window/run-ee9e284d5c67b71f/standalone-replaced.png)
  [Signed image sizing evidence](../reports/native-window/run-e39b9775b3eabf15/standalone-fit.png)
  [Preview watch recovery tests](../reports/rewrite-shell-continue-preview-final.log)

- The native Files list and search offer Open in Default App for supported
  Office documents. The desktop reads through the current workspace
  attachment and opens a private verified copy, using the 8 MiB file read
  limit. Native tests verify stale read rejection, private permissions,
  export ownership, and cleanup. A native worker fixture uses a real engine
  and an injected opener to verify the exact bytes, local path, and removal
  on shutdown. Holding that opener also verifies that Files can close and
  the active copy stays available until shutdown joins the task.
  LaunchServices and on-screen interaction remain pending.
  [Native Files routing](../reports/rewrite-native-export-files-verified.log)
  [Private export and cleanup tests](../reports/rewrite-native-export-staging.log)
  [Real-engine export handoff](../reports/rewrite-export-handoff-native-final.log)
  [Held opener and shutdown ownership](../reports/rewrite-host-lifecycle-export.log)

- An earlier GPUI candidate replayed offline against the workspace.
  The arm64 macOS advisory and source checks pass. The macOS duplicate-version
  check reports Hashbrown and Heapless, and the active license policy still
  rejects 12 candidate license requirements. The unfiltered advisory check
  reports five unmaintained packages. The candidate remains isolated from the
  production graph. See the `reports/rewrite-monitor-notices-gpui-*.log` logs.

- The subsequent macOS candidate removes the unused Linux and Web GPUI
  dependencies from the resolved graph and aligns Hashbrown and Heapless.
  The Intel EXR path uses the port of Multiversion Macros to Syn 3. The
  advisory and source checks pass with the opt-in `native-ui` feature, and
  all eight release target graphs pass duplicate-version and license checks
  with 11 previously reviewed exact-version allowances in the scratch
  policy. The desktop compile-check passes on Apple Silicon and Intel.
  The default engine graph, including dev dependencies, stays free of GPUI.
  Candidate inputs and verification are recorded in
  `reports/rewrite-gpui-next.json`.

- The macOS desktop now enables the reviewed GPUI graph through `native-ui`.
  The macOS workspace and desktop build commands select that feature, and
  the dependency audit includes it for the advertised release targets.
  The binary opens a workspace window, lists recent local workspaces, and
  uses the runtime to open selected folders and resolve trust. The macOS
  smoke test captured the signed development bundle's production window and
  verified the rendered Workspaces and Open Folder labels. The arm64
  desktop build also generated notices for 426 observed packages and bound
  them to its build executable digest.

- The native view renders canvas nodes and mini-dock titles from the live
  workspace document. The signed app opened an isolated runtime through
  `--workspace` and rendered both fixture panel titles. Saved-window reopen
  and remote selection remain pending.
  The native picker opens from the Accessibility press. The cancellation gate
  still fails because the tested panel proxy exposes no cancel action or
  enabled close control. [Canvas evidence](../reports/native-window/run-97de698861221210/desktop-workspace.json)
  [Picker evidence](../reports/native-window/run-f8c82626e5d801f7/desktop-input.err)

- The native terminal view requests live screens for visible terminal panels
  in a trusted workspace. The user starts a runtime-configured shell
  explicitly. The renderer paints cells, colors, wide glyphs, and the
  cursor, and the view routes focused key-down events through the shared
  terminal adapter. The pointer adapter uses the painted grid bounds and
  active terminal modes for click, drag, release, and wheel reporting.
  A signed macOS smoke test started the fixture shell, focused its terminal
  through Accessibility, sent a printable key and Return directly to the
  owned process, and verified the PTY's exact-line receipt in the window.
  Pointer mapping and encoding have Rust fixture coverage. The opt-in native
  mouse gate checks the system pointer is inside the selected cell before
  posting to Cate. A process-directed event followed the system pointer in
  the capture, so exact mouse receipt remains pending. Fit Terminal uses the
  painted cell size and viewport to request a PTY resize. The signed fixture
  confirmed the PTY started at 24 rows by 80 columns and resized to 7 rows by
  64 columns after an explicit press. The dedicated fit probe observes an
  Accessibility window resize and requires the PTY grid to remain unchanged
  until the explicit press. Its Swift helper typechecks, and a real PTY
  exercises both the expected resize and an early resize rejection. The
  dedicated graphical run, selection, and IME verification remain pending.
  [Terminal evidence](../reports/native-window/run-3fb94c43c7f4fa7a/desktop-terminal.json)
  [Guarded mouse gate evidence](../reports/native-window/run-b5ba84033b5ebfbd/desktop-terminal-mouse.err)
  [Fit Terminal gate evidence](../reports/native-window/run-592b3eae329ac719/desktop-terminal.json)
  [Dedicated fit probe PTY witness](../reports/rewrite-terminal-fit-shell.log)
  [Swift probe typechecks](../reports/rewrite-parallel-ui-swift.log)

- The browser host subprocess test verifies exclusive access to a private
  profile, clean exit on control-pipe EOF, and successful reacquisition.
  It also checks that the current host reports the renderer as unavailable.

- The native Browser Library uses the workspace bookmark feed and history
  query endpoints. Closing it cancels the feed poll and preserves outstanding
  bookmark mutations. Reopening requests a fresh snapshot. The signed macOS
  gate created a fixture bookmark, reopened the library, then removed the
  bookmark and verified the empty History view. It rendered the completed
  fixture download and saved it through the native panel. A later signed
  gate canceled a partially staged save and retried it. The native removal
  confirmation then retired the runtime's download after an acknowledged
  request, and the gate verified the exported file's exact bytes. Runtime
  browser tests cover history with visits and bookmarks across connections and
  restarts. [Browser Library evidence](../reports/native-window/run-85269fbfb4e2fb23/desktop-browser-library.json)
  [Signed download removal evidence](../reports/native-window/run-970390c36983100e/download-removed.png)
  The signed probe opens a bookmark and a History result, filters by title
  and URL independently, and removes the same visit before exercising
  cancel and confirm for Clear History. It also opens, pins, navigates, and
  closes a second tab from the native canvas. The private runtime document
  confirms each advancing sequence and preserves the original bookmark tab.
  [Current signed Browser Library probe](../reports/native-window/run-1953df36983ab5c5/desktop-browser-library.json)
  [Confirmed Browser tab changes](../reports/native-window/run-1953df36983ab5c5/browser-tabs.json)
  The tab-strip close control now targets its own tab. The signed probe
  closes a tab while preserving both the personally displayed bookmark
  and the separate workspace-active tab. It then closes the displayed tab
  from its row and verifies that closing the last tab produces a fresh blank
  tab with a new ID. The private runtime records each sequence.
  [Signed Browser row close](../reports/native-window/run-1f98e29c295965df/browser-tabs.json)
  The admitted desktop fixture verifies opening displayed Bookmark and
  History results at their confirmed addresses. The Browser History suite
  checks that blank and new-tab addresses leave the history unchanged.
  Leaving Downloads retires the native save selection while its chooser
  remains open. The callback fixture rejects the retired result after
  returning to Downloads and admits a fresh selection after it drains.
  [Admitted Browser Library fixture](../reports/rewrite-find-highlight-library-runtime.log)
  [Browser History fixture](../reports/rewrite-find-highlight-browser-engine.log)
  [Download picker lifetime test](../reports/rewrite-find-package-desktop-final.log)

- `assemble-desktop` staged a macOS app with verified release build notices
  and a reproducible covered-source archive for Cbindgen and Option-Ext. The
  development bundle passed ad-hoc signature verification and the live
  workspace gate. Developer ID signing and notarization remain pending.

- Desktop startup can reopen a selected, saved workspace through the
  existing local or remote startup owner. The operation is tied to the
  current window selection, sidebar membership and device. Welcome stays
  idle until a workspace is selected. The native shell can open a recent
  local workspace.

- The Rust mobile bridge now uses shared workspace history and navigation
  rules. Per-scene opens distinguish local paths and remote host slots,
  reject stale completions, and record a selection after the shell reports
  synchronization. It exposes owned per-scene snapshots and shared history
  restore, forget, and sidebar ordering. Rust fixtures verify that stale
  moves and pending opens cannot undo a forget action. The isolated UniFFI
  0.32.2 fixture generated Swift bindings and ran navigation and handle
  ownership checks on an iOS 26.5 simulator. The installed UIKit fixture uses
  those bindings to show open and recent workspaces and exercise selection,
  close with fallback, restore, and forget. The published candidate's
  Syn 2 duplication and MPL-2.0 packages fail the workspace policy.
  Its optional generator reaches an unmaintained TOML parser. An isolated
  Syn 3 port and parser substitution passed duplicate-version and advisory
  checks. The candidate's license review remains open.
  Fresh independent locks confirm the defaults-disabled simulator runtime
  has no generator TOML dependency. It passes advisory and source checks
  but retains both Syn versions and six denied MPL-2.0 packages. The isolated
  host generator still selects the unmaintained TOML parser.
  The fixture's `--policy` preflight now runs separate iOS device,
  simulator, and macOS generator checks without compiling or booting a
  simulator. It checks the pinned advisory snapshot and package digests
  and returns failure when any partition fails.
  The fixture's `--candidate-policy` also replays the Syn and parser
  changes from verified archives. Advisories, bans, and sources pass for
  all three partitions. The pinned license policy rejects six MPL-2.0
  packages in each runtime graph and eight in the generator graph.
  The fixture's `--candidate-source-review` verifies the eight UniFFI
  archives against their declared upstream revision and identifies
  generator templates incorporated into binding output. Its reproducible
  manifest covers 347 source matches, eight patched files, and 38 templates.
  The review bundle includes the verified MPL text omitted from the archives.
  The offline verifier replays the checked-in patches from retained pinned
  archives and checks every bundle entry. It reproduced the recorded manifest
  and rejected eight tampered bundles.
  Shipping bindings, native transport composition, and the Swift app
  shell remain pending.
  [iOS navigation fixture](../reports/rewrite-native-mobile-ios.log)
  [UIKit workspace navigation evidence](../reports/mobile-navigation.QIPNGRdQ/workspace-navigation.png)
  [Candidate policy audit](../reports/rewrite-native-mobile-policy.log)
  [Candidate advisory rerun](../reports/rewrite-native-mobile-candidate-advisories.log)
  [Separate runtime and generator policy evidence](../reports/mobile-binding-policy/summary.json)
  [Reusable policy preflight evidence](../reports/mobile-binding-policy/reusable-preflight.log)
  [Reproducible candidate policy results](../reports/rewrite-mobile-uniffi-candidate-policy.log)
  [Candidate source and notice evidence](../reports/rewrite-mobile-uniffi-source-review.json)
  [Offline source replay and tamper evidence](../reports/rewrite-mobile-uniffi-offline-source-verify.log)
  The candidate host probe linked the generated Swift bindings to the Rust
  bridge and passed navigation and handle-ownership tests on macOS. The
  interface typechecked against both iOS SDKs. The candidate simulator
  probe linked the patched Rust library for arm64 iOS Simulator, ran those
  navigation and ownership checks, and installed the UIKit fixture on an
  isolated iPhone 17 Pro running iOS 26.5. The app verified selection,
  close, restore, and forget. The XCFramework probe packages both arm64
  libraries, compares their bytes and generated headers with the build
  inputs, links the UIKit consumer for the device SDK, and runs the
  simulator app against the packaged simulator slice. Physical-device
  execution and the release license gate remain pending.
  [Candidate host and SDK verification](../reports/rewrite-uniffi-candidate-host-probe.log)
  [Candidate simulator link and test log](../reports/rewrite-mobile-diagram-sim.log)
  [Candidate UIKit screenshot](../reports/mobile-candidate-navigation.NWM16GwM/workspace-navigation.png)
  [XCFramework link and simulator proof](../reports/rewrite-native-editor-xcframework.log)

- The Rust mobile workspace bootstrap uses the shared document connection
  after transport negotiation. An authenticated loopback Direct test
  delivers the subscription reply and fetches the snapshot on a separate
  admitted stream. History and scene selection update after snapshot
  validation. Closing and reopening a scene discards the old connection's
  late reply. The committed scene retains its projection and selection on
  disconnect. The authenticated reconnect requests one retained change
  made by another client while the mobile scene was offline. The resumed
  projection matches the runtime snapshot and ignores a reply belonging
  to the retired transport. Reusing a closed scene ID does not admit
  operations on its former session. Clock-controlled tests expire an
  unanswered document poll while retaining the confirmed projection,
  and verify that a late trust reply is retired and the exact choice
  retries after backoff. The private Direct pump wakes for the earliest
  request deadline. With both cleanup replies held, a retired subscription
  and bulk release expire without dropping the attachment.
  The candidate app linked for both iOS SDK targets. The installed UIKit
  fixture with those bindings reconnects after a scoped network change and
  scene activation, then restores and forgets the exact pairing.
  [Mobile bridge tests](../reports/rewrite-mobile-reconnect-core.log)
  [Authenticated Direct open and reconnect](../reports/rewrite-mobile-reconnect-direct.log)
  [Direct runtime regression suite](../reports/rewrite-mobile-reconnect-direct-suite.log)
  [Mobile document and trust deadline tests](../reports/rewrite-boundary-routes-mobile-final.log)
  [Installed Direct app result](../reports/mobile-app-target.faugsET5/direct-app-result.txt)
  [Candidate app build and Simulator replay](../reports/rewrite-boundary-routes-ios.log)
  [Workspace check and pinned dependency audit](../reports/rewrite-boundary-routes-check-final.log)

- Mobile opening routes document and trust requests through the same
  shared control router as desktop. The paired Direct fixture confirms
  that a valid document and unresolved trust keep the scene pending.
  An explicit decline opens the workspace without execution trust. On
  reconnect, the bridge resumes the document and observes trust anew.
  The abandoned grant is returned as disconnected and stays absent on
  the runtime.
  [Shared control routing](../reports/rewrite-mobile-trust-router.log)
  [Authenticated mobile trust and reconnect](../reports/rewrite-mobile-trust-direct-rerun.log)
  [Desktop trust regression](../reports/rewrite-mobile-trust-desktop.log)

- The native Rust mobile Direct adapter uses the declared device identity
  and runtime pin for negotiation, control, and document bulk streams.
  Its authenticated engine fixture rejects the wrong pin and incompatible
  protocol versions and drives document and trust opening, disconnect,
  and resume through that adapter.
  A private fixture engine exports ephemeral pins for Swift consumers and
  exits when the test signals completion.
  [Mobile Direct adapter acceptance](../reports/rewrite-mobile-direct-engine-final.log)
  The mobile upload fixture denies the resource grant on another
  connection, sends it over the issuing connection, and verifies the
  applied panel title through a separate runtime client.
  [Connection-bound upload](../reports/rewrite-mobile-simulator-upload.log)
  [Direct and relay regression suite](../reports/rewrite-mobile-direct-regression.log)
  [Swift fixture engine export](../reports/rewrite-mobile-direct-export.log)

- The optional generated-binding Swift host fixture opens a real pinned
  Direct connection to the private engine. It receives the document and
  trust state, declines execution trust, commits the scene, and resumes
  over a replacement connection. Late callbacks and a retired transport
  cannot act for the replacement. The same authenticated lifecycle
  passed in an isolated arm64 iOS 26.5 simulator. The separate installed
  UIKit fixture verified selection, close, restore, and forget. Physical
  device execution, the production app, and shipping binding policy
  remain pending.
  [Swift Direct and iOS SDK proof](../reports/rewrite-mobile-swift-direct-probe.log)
  [Authenticated simulator run](../reports/rewrite-mobile-swift-direct-simulator.log)

- Mobile Direct retries a busy trust decision on the same attachment while
  continuing to receive frames. Replacing the attachment retires the timer.
  The Rust fixture checks the exact retried choice and stale timer rejection.
  The generated Swift host fixtures and the iOS device and Simulator
  interface typechecks passed.
  [Mobile trust retry tests](../reports/rewrite-native-export-mobile.log)
  [Generated Swift host and SDK checks](../reports/rewrite-native-export-mobile-host.log)

- The mobile controller reserves a scene's workspace open before negotiating
  a Direct connection. In the installed UIKit fixture, closing the workspace
  in one scene withdraws the held open in the other. The late peer cannot
  select or restore the closed workspace. The fixture also verifies reopening
  and Keychain restoration against a private Direct runtime.
  [Installed two-scene fixture](../reports/rewrite-host-lifecycle-mobile-app.log)
  [Simulator screenshot](../reports/mobile-app-target.tLIIFvnC/direct-app.png)

- iOS Welcome offers a confirmed Forget action for each saved Direct
  workspace. It removes the exact Keychain publication, retires matching
  scene presentations, and checkpoints workspace history. The installed
  simulator fixture cancels once, rejects a stale confirmation after a
  replacement publication, then forgets the current pairing while another
  scene is open. It checks both Keychain contents and restored history.
  [Installed iOS fixture](../reports/rewrite-independent-ios-app.log)

- iOS Welcome offers **Refresh Saved Workspaces** even when the chooser is
  empty. If listing fails after enrollment commits, the user can refresh
  using the saved pairing. The installed simulator fixture reloads an empty
  and a stale chooser from Keychain, verifies the exact current publication,
  and refreshes again after removing it.
  [Installed Welcome refresh fixture](../reports/rewrite-editor-search-ios.log)

- Selecting a saved iOS workspace now begins synchronization when its
  controller first appears. First-time trust remains an explicit choice. The
  installed simulator fixture verifies the exact pending workspace before
  trust, a relaunch that opens using the saved decision, and retirement of a
  competing pending open.
  [Installed single-tap Direct fixture](../reports/rewrite-editor-actions-ios.log)

- iOS Welcome now offers Cancel during saved workspace discovery. The
  installed simulator holds an authenticated folder response, checks that
  Cancel immediately restores the chooser with the exact Keychain pairing,
  and verifies the late response leaves navigation and history untouched.
  A second open through the same saved row succeeds.
  [Installed workspace discovery fixture](../reports/rewrite-selection-ios.log)

- When a saved iOS pairing changes after folder validation, the workspace
  offers Back to Saved Workspaces so the user can refresh and select the
  current pairing. The installed simulator replaces the Keychain
  publication before connection, verifies that the stale open leaves
  selection and history intact without a Keychain checkpoint, and opens
  the refreshed row with a new checkpoint.
  [Installed pairing replacement fixture](../reports/rewrite-library-live-ios-final.log)

- iOS Welcome offers Recent first and Saved order. Recent first remains
  the default, and Saved order follows the restored sidebar. Both keep
  closed and never-opened pairings available. The installed Simulator
  verifies both row orders, exact selection of a closed pairing, and
  unchanged Keychain history. The choice belongs to the current scene.
  [Installed Welcome ordering fixture](../reports/rewrite-workspace-scrollback-ios.log)

- Closing an iOS workspace returns to Welcome after the close succeeds. The
  installed simulator verifies that Close clears the selection, preserves
  recents and the saved pairing, retires a competing pending open, and lets
  the user reopen the workspace from its saved row.
  [Installed Direct Close and reopen fixture](../reports/rewrite-history-clear-ios.log)

- Canceling an uncommitted iOS workspace open returns to Welcome. The
  installed simulator cancels from the first trust prompt, verifies that
  selection, recents, and persisted history remain empty, and reopens the
  workspace from the same saved pairing.
  [Installed Direct cancellation fixture](../reports/rewrite-whole-word-ios.log)

- A fresh iOS Direct workspace open saves recents and sidebar order to the
  private Keychain before displaying the admitted workspace. The installed
  simulator fixture reads the checkpoint before any scene lifecycle callback
  and restores the history without recreating the live scene or a pending
  workspace open. A save failure leaves the live workspace usable and offers
  **Retry Saving History**. The installed simulator fixture injects a single
  failed write, checks the previous Keychain checkpoint, retries successfully
  while the same workspace remains open, and verifies relaunch restoration.
  [Installed Direct fixture](../reports/rewrite-library-open-ios.log)
  [Simulator relaunch result](../reports/mobile-app-target.aCfSU45j/direct-app-restore-result.txt)
  [Installed Keychain retry fixture](../reports/rewrite-native-library-ios.log)
  [Retry run relaunch result](../reports/mobile-app-target.h3GsFrRB/direct-app-restore-result.txt)

- A committed iOS Direct scene keeps observing its attached peer. The
  installed simulator fixture revokes the device grant on the live
  runtime, observes Disconnected with the same workspace selected, then
  reapproves the isolated device and reconnects. Scene retirement and
  connection replacement stop observation of the old attachment.
  [Installed Direct liveness fixture](../reports/rewrite-connector-ios.log)

- On iOS, the workspace shows a read-only list of confirmed panel IDs
  and kinds. The installed fixture adds a terminal panel through a second
  admitted client, confirms its visible row, and revokes the phone's grant.
  It removes the panel while the phone is disconnected, verifies that the
  phone retains the last confirmed row, then reconnects and observes the
  empty state. The candidate app builds for iOS device and Simulator.
  The generated Swift lifecycle fixture rejects panel reads from retired
  attachments and proves that a confirmed empty list is distinct from
  an unavailable projection.
  Physical-device execution and shipping binding approval remain pending.
  [Candidate app and Simulator run](../reports/rewrite-parallel-next-ios.log)
  [Installed panel lifecycle result](../reports/mobile-app-target.c3P3dSv1/direct-app-result.txt)
  [Generated Swift attachment fixture](../reports/rewrite-parallel-next-ios-host.log)

- Selecting an iOS Terminal row opens a read-only viewport for that exact
  confirmed panel, current session and terminal on the active attachment.
  The mobile client validates screen packets through the shared screen
  controller. Native Rust fixtures cover replacement discovery, scoped
  retirement, and rendering concealed, wide and combining cells. The
  installed iOS Simulator fixture selects a real PTY, verifies two
  separately released output updates in order, and observes the viewport
  clear when a second admitted client removes the active panel. Device and
  Simulator builds pass. Physical-device acceptance remains pending.
  [Mobile shared controller suite](../reports/rewrite-mobile-terminal-mobile-rust.log)
  [Candidate app and Simulator run](../reports/rewrite-mobile-terminal-ios.log)
  [Installed viewport result](../reports/mobile-app-target.3UWm1swq/direct-app-result.txt)

- The iOS terminal accepts explicit committed text and terminal keys through
  the shared ordered control lane. Input is scoped to a live, trusted view's
  exact screen cursor. The installed Simulator fixture verifies exact
  UTF-8 text, a separate carriage return for Enter, and removal of input
  controls when the terminal retires. The Rust tests also cover a stale
  cursor, an atomic Kitty key tap, and a late Busy reply after view retirement.
  Native Tab and Escape share that cursor and input lane. The installed
  Simulator checks exact legacy bytes and Kitty press and release sequences
  on the private PTY. The controls preserve the draft and refuse input
  during scrollback and marked IME composition.
  Keys expands a keypad for arrows, Home, End, Page Up, Page Down,
  Backspace, Delete, and Control-C. The installed simulator verifies
  legacy navigation bytes, application-cursor Home and End, and Kitty
  press and release. The keypad collapses when input loses authority.
  [Mobile input controller suite](../reports/rewrite-terminal-input-mobile-rust.log)
  [Candidate app and Simulator run](../reports/rewrite-terminal-input-ios.log)
  [Installed terminal input result](../reports/mobile-app-target.ueufQcKR/direct-app-result.txt)
  [Installed Tab and Escape regression](../reports/mobile-app-target.vH3obWJj/direct-app-result.txt)
  [Installed navigation keypad regression](../reports/mobile-app-target.7ZraX63X/direct-app-result.txt)

- The iOS terminal exposes Older, Newer, and Return Live through the
  shared bounded viewport. The last confirmed frame stays visible while
  a new viewport loads. The installed Simulator test reads a retained PTY
  line that has left the live grid, verifies input is disabled with a
  local draft intact, and returns to a confirmed live frame before sending
  exact text and Enter.
  Wide rows pan horizontally without resizing the runtime grid. The
  installed UIKit replay reaches the trailing glyph, preserves the horizontal
  offset across a real PTY frame, and returns to the leading edge when the
  rows fit. The standalone fixture stops and joins its private exporter
  on exit.
  [Mobile scrollback controller tests](../reports/rewrite-terminal-history-mobile-rust.log)
  [Installed scrollback result](../reports/mobile-app-target.DTf6u0wg/direct-app-result.txt)
  [Installed horizontal panning result](../reports/mobile-pan-direct.Mr1XeTA8/direct-app-result.txt)
  [Simulator replay](../reports/rewrite-update-selection-ios-verified.log)

- Compatibility 168 adds Copy Visible Output on iOS. The runtime captures
  the exact settled viewport revision with concealed cells masked. The
  installed Simulator fixture checks all six historical rows, including
  leading spaces, a tab, and the blank positions occupied by concealed
  text. Its private named pasteboard changes only after explicit Copy
  while that view remains current.
  [Native terminal copy tests](../reports/rewrite-terminal-copy-engine.log)
  [Installed iOS copy result](../reports/mobile-app-target.UgrLGXJd/direct-app-result.txt)
  [Pinned terminal parser patch replay](../reports/rewrite-terminal-copy-parser-replay.log)

- iOS exposes a native Paste control for the focused live terminal.
  The installed Simulator fixture uses an isolated text item provider and
  checks exact multiline UTF-8 with normalized carriage returns and one
  bracketed-paste pair. A provider completion from a viewport displaced by
  scrollback cannot submit text. History and retired views refuse paste.
  [Installed iOS paste result](../reports/mobile-app-target.alDu4ruP/direct-app-result.txt)
  [Mobile paste input tests](../reports/rewrite-terminal-paste-mobile-rust.log)

- iOS Terminal Find uses the shared retained-grid search. The installed
  Simulator fixture navigates between two literal `[x]` matches in retained
  and live PTY output, skips a bare `x`, and checks backward wrap. Closing
  Find restores the live viewport and exact UTF-8 input. The fixture checks
  the exact highlighted range in both viewports and verifies that editing
  the query or closing Find clears that highlight. The Rust projection test
  covers wrapped rows, wide and combining characters, and concealed cells.
  Explicit capacity refusals retry the same read-only search after 100,
  200, and 400 ms, with fresh request IDs and the original query, direction,
  cursor, and match origin. Viewport changes, query changes, closure, and
  disconnection retire those retries. The focused Rust tests exercise the
  capacity responses directly, and the installed Simulator passes the
  ordinary Find flow.
  **Cancel Search** retires the exact active or deferred search and keeps
  the displayed output and query. The installed UIKit fixture presses the
  control during Search, verifies that no late highlight or navigation
  appears, and then submits the same literal query again.
  [Installed iOS Find result](../reports/mobile-app-target.ygGb8Xit/direct-app-result.txt)
  [Mobile Find and range tests](../reports/rewrite-find-highlight-mobile-rust.log)
  [Mobile retry tests](../reports/rewrite-rename-pdf-mobile-final.log)
  [Installed Find regression run](../reports/mobile-app-target.YvT3hICp/direct-app-result.txt)
  [Installed Cancel Search regression](../reports/mobile-app-target.PumNAab8/direct-app-result.txt)

- iOS opens Conversation for the exact selected terminal in a
  trusted workspace. The installed Simulator fixture uses a private Kiro
  PTY with an authenticated hook and a verified title. It loads 32 recent
  messages and prepends four older ones while preserving the visible row
  and its offset. Back to Terminal restores live output. Reopening fetches
  a fresh page, and removing the panel clears the conversation and terminal.
  Physical-device acceptance remains pending.
  [Installed iOS Conversation result](../reports/mobile-app-target.NnmOrP6m/direct-app-result.txt)
  [Mobile conversation controller tests](../reports/rewrite-mobile-conversation-final-mobile-rust.log)

- Queue Prompt in iOS Conversation uses the selected terminal's existing
  prompt queue. The installed fixture preserves the exact multiline UTF-8
  draft while the request is pending and clears it after acknowledgment.
  The private Kiro PTY remains busy while the host verifies one queued
  item with byte-identical text. Rust tests cover busy read backoff,
  rejected and uncertain outcomes, and retirement on generation change.
  [Installed iOS prompt result](../reports/mobile-app-target.Q8tZDFUN/direct-app-result.txt)
  [Mobile prompt controller tests](../reports/rewrite-mobile-prompt-final-mobile-rust.log)

  Conversation also lists the confirmed queue and withdraws a queued or
  failed item by its displayed revision and ID. The installed Simulator
  fixture queues two prompts while the authenticated Kiro terminal is busy,
  then withdraws the first from UIKit. The host verifies a one-revision
  advance on the same terminal and the exact remaining ID, text, state,
  and files. UIKit verifies the separate draft survives. Rust tests also
  cover full queues, stale generations and revisions, and in-flight items.
  [Installed iOS withdrawal result](../reports/mobile-app-target.lk0YGOrk/direct-app-result.txt)
  [Mobile queue tests](../reports/rewrite-screen-pacing-mobile.log)

  The installed Simulator also cancels a local edit and then saves an exact
  multiline UTF-8 change to the first queued prompt. A second admitted
  connection verifies one revision advance, the same terminal and item ID,
  and the same state, position, file count, and sibling. UIKit retains the
  separate composer draft. Rust tests cover existing attachment counts,
  stale observations, and ineligible sending or failed items.
  [Installed iOS edit result](../reports/mobile-app-target.DCM0AnMt/direct-app-result.txt)
  [Mobile prompt editing tests](../reports/rewrite-next-batch-mobile-final.log)

  Conversation can request an interrupt for its confirmed active terminal.
  The installed Simulator fixture presses Interrupt for the authenticated
  Kiro PTY. The PTY reads exactly one Ctrl-C byte. UIKit reports the runtime
  acknowledgement, and the runtime confirms the queued sibling is intact.
  Unit tests cover stale observations, duplicate requests, retirement, and
  uncertain outcomes.
  [Installed iOS interrupt result](../reports/mobile-app-target.ntMNEF80/direct-app-result.txt)
  [Mobile interrupt tests](../reports/rewrite-native-file-actions-mobile.log)

- iOS Resume Agent uses the exact exited terminal and displayed screen in a
  trusted workspace. The installed Simulator fixture authenticates a private
  Codex transcript, preserves the final screen during resume, and shows the
  retained output alongside output from the replacement PTY. An admitted
  host checks the unchanged session, new terminal ID, exact resume arguments,
  and receipt of the exact new input. Physical-device acceptance remains pending.
  [Installed iOS resume result](../reports/mobile-app-target.t1HNrLl4/direct-app-result.txt)
  [Mobile Rust tests](../reports/rewrite-resume-address-mobile.log)

- iOS Continue in Shell uses the selected attachment and final command
  frame at the live position. It retains the output while a request is
  pending and checks the replacement terminal against the current
  session catalog. The same selected exit permits an explicit retry of
  an uncertain request. Rust tests verify the exact receipt, replacement,
  duplicate suppression, and retirement.
  The candidate app links for the iOS device and Simulator. The installed
  UIKit replay checks that an exited command keeps its output while one
  continuation is pending, then confirms old and new output and exact input
  to the replacement PTY. Physical-device acceptance remains pending.
  [Mobile terminal and retry tests](../reports/rewrite-shell-parity-mobile.log)
  [Candidate iOS device build](../reports/mobile-app-target.xobaZLZ1/device-build.log)
  [Installed shell continuation result](../reports/mobile-shell-direct.fPFcCv6B/direct-app-result.txt)
  [Installed Simulator replay](../reports/rewrite-shell-parity-ios-verified.log)

- On iOS, scene activation checks the existing Direct connection and
  reconnects through the saved pairing after a loss. The installed
  Simulator fixture backgrounds the app, closes its private connection,
  and foregrounds the same app process. It verifies one reconnect, panel
  catch-up, and unchanged pairing and history. A second foreground
  transition leaves a retired scene closed with no new connection attempt.
  Physical-device acceptance remains pending.
  [App target device build](../reports/mobile-app-target.ozSnBzrG/device-build.log)
  [Installed foreground and retirement result](../reports/mobile-foreground.gHs1IsqP/direct-app-result.txt)

- A changed available network path also rechecks the current iOS Direct
  attachment. The installed fixture supplies scoped path observations and
  verifies that a healthy attachment keeps its terminal output and input,
  duplicate and unavailable paths do not start a new connection, and a
  disconnected scene reconnects once through the saved pairing. A retired
  scene ignores later observations. Native network handover on a physical
  device remains pending.
  [App target device build](../reports/mobile-app-target.7VqkDEYC/device-build.log)
  [Installed network-path result](../reports/mobile-network-path.Rf3aU297/direct-app-result.txt)

- iOS retries catalog discovery when the selected terminal is still starting.
  The Simulator fixture selects the confirmed panel before starting Kiro,
  then verifies the same selection becomes live with input and Conversation
  enabled. Rust tests cover the backoff, timeout, and retirement of the view.
  [Installed terminal readiness result](../reports/mobile-app-target.LwL5z6Ed/direct-app-result.txt)
  [Mobile readiness tests](../reports/rewrite-terminal-readiness-mobile-rust.log)

- The UIKit workspace controller runs in an installed candidate app on
  iOS Simulator. The fixture drives Open, Cancel, Decline, Reconnect, and
  Close against a fresh authenticated Direct runtime. Cancellation retires
  the exact pending open. Reopening a closed workspace uses its existing
  trust decision and preserves one recent entry. This fixture uses an
  injected paired endpoint. Production identity storage, app packaging,
  physical-device acceptance, and binding approval remain pending.
  [Installed app lifecycle](../reports/rewrite-ios-app-simulator.log)
  [Workspace screenshot](../reports/mobile-candidate-navigation.gewAK1tY/direct-app.png)

- Mobile Close and Forget withdraw matching opens across scenes even when the
  history or sidebar entry is already absent. The Rust fixture verifies late
  completion, repeated requests, and the same folder on another host.
  [Mobile navigation tests](../reports/rewrite-runtime-poll-mobile.log)

- Mobile navigation exports a bounded, versioned history checkpoint that
  preserves recents and sidebar order. Restore validates paths, membership,
  and schema and creates no scenes or attachments. The Swift pairing
  store checks workspace and device binding and rejects a conflicting
  runtime pin. The Swift identity store generates Ed25519 PKCS#8 keys with
  OS entropy and verifies the public pin and exact key bytes on reload.
  Create-only writes preserve the winning key when two owners compete.
  An explicit retry can finish publication when the staged key matches
  both its recorded pin and digest. A freshly generated key is reserved
  with its pin and digest in the same private preparation record. A retry
  can publish that exact key even if the separate key write never completed.
  Completing publication removes the temporary copy. The injected Swift
  fixture verifies no new entropy is drawn and rejects corrupt staged bytes.
  The installed simulator fixture stops before the key write, then relaunches
  to establish the same public pin in Keychain and clear the provisional key.
  The private engine issues a portable invitation for that public pin. The app enters
  it in the secure UIKit field and presses Confirm Pairing. The enrollment
  owner compares any saved runtime pin before redemption and publishes
  only the exact binding acknowledged by the runtime. The app authenticates
  to the workspace. Another relaunch restores the identity, pairing, and
  history after the runner removes the original connection file.
  A native loopback fixture rejects a wrong device and an altered workspace
  scope without consuming the invitation, verifies a single successful
  redemption, and denies workspace access after host revocation. Local
  cleanup also preserves a pairing refreshed after the caller selected it.
  Injected tests verify that duplicate admissions, canceled callbacks, or
  changed saved pairings cannot overwrite the current record. Physical-device
  acceptance and shipping binding policy remain pending.
  [Rust history tests](../reports/rewrite-ios-persistence-core.log)
  [Injected Swift store tests](../reports/rewrite-ios-paired-workspace-store.log)
  [Swift identity creation, recovery, and SDK checks](../reports/rewrite-ios-device-bootstrap-final.log)
  [Swift recovery before the generated key write](../reports/rewrite-ios-device-bootstrap-reservation.log)
  [Installed simulator Keychain recovery](../reports/mobile-app-target.HzSayGB6/direct-app-bootstrap-result.txt)
  [UIKit confirmation, authenticated workspace, and relaunch](../reports/rewrite-mobile-enroll-simulator.log)
  [UIKit SDK checks](../reports/rewrite-mobile-enroll-uikit-types.log)
  [Swift enrollment owner tests](../reports/rewrite-ios-direct-enrollment-owner.log)
  [Native Direct suite](../reports/rewrite-mobile-enroll-direct.log)
  [Swift pairing publication and cleanup tests](../reports/rewrite-ios-pairing-forget.log)
  The secure UIKit invitation field now accepts text from the native Paste
  control. The installed simulator fixture supplies a private item provider,
  checks the exact pasted text and unchanged Keychain, then confirms the
  invitation and verifies the saved Direct binding.
  [Installed iOS Paste and pairing fixture](../reports/rewrite-match-case-ios.log)

- Compatibility 155 adds an admitted workspace location request. It
  returns the runtime's canonical portable folder before the trust
  decision, or an empty result when the path cannot be represented.
  The native Direct fixture verifies the exact configured folder and
  confirms that reading it leaves trust undecided. The UIKit scene owner
  uses that authenticated result with the exact saved pairing for Open
  and Reconnect. The installed app opens and restores through that owner
  without an injected workspace path, and a stale scene handle cannot
  close its replacement. Hosted tests fence same-tuple re-pairing during
  lookup and close any peer returned after the pairing changes.
  [Direct runtime location test](../reports/rewrite-mobile-scene-direct.log)
  [UIKit authenticated location and relaunch](../reports/rewrite-mobile-scene-simulator.log)
  [Swift scene and pairing race tests](../reports/rewrite-ios-app-composition-route-host.log)

- The Cate iOS Xcode target links against generated Native Direct bindings
  for the arm64 device and simulator SDKs. In a disposable simulator the
  installed app initializes its device identity and opens Welcome. The app
  offers the public device code, invitation pairing, and a chooser for saved
  Direct workspaces on the current device. It uses scene history to order the
  choices and preserves the legacy history slot. The injected Swift fixture
  covers multiple saved pairings and exact identity matching. A separate
  installed UIKit fixture uses the same bindings to pair with a private
  engine and open the authenticated workspace location. It enumerates and
  verifies the exact Keychain publication before opening and after relaunch.
  Physical-device execution, notification delivery,
  distribution signing, and shipping binding approval remain pending.
  [Saved-pairing chooser and legacy history fixtures](../reports/rewrite-native-batch-ios-pairings.log)
  [Native app target and Direct fixture](../reports/rewrite-native-recovery-ios.log)
  [Simulator Welcome](../reports/mobile-app-target.HzSayGB6/welcome.png)
  [Simulator Keychain relaunch](../reports/mobile-app-target.HzSayGB6/direct-app-restore-result.txt)

- `cargo xtask coverage` runs instrumented headless tests with pinned LLVM
  tools and retains annotated HTML, a JSON summary and test logs. The
  package selector uses the same pipeline. The test workspace and native
  fixture builds are isolated per run and removed on success. Branch
  instrumentation on the stable pin and doctest coverage remain pending.

- The hermetic provider contract registry drives real workspace runtime and
  PTY launches for all seven configured providers, checks isolated arguments
  and working directories, and verifies authenticated hook activity and
  cleanup. OpenCode and Pi publish their extension assets and use simulated
  extension events in this suite. Resume argument declarations are covered.
  The Codex fixture writes its own transcript. The suite verifies the
  authenticated binding and the same transcript identity after an observer
  reconnect. An unterminated record stays hidden from direct reads and the
  live feed. Its completing newline produces exactly one append, and a
  replayed SessionStart hook preserves the conversation and its generation.
  The installed Codex preflight requires an explicit executable digest and
  a loopback endpoint. A pinned stand-in verifies private home and config
  paths and absence of inherited credentials. A bounded loopback Responses
  fixture checks the synthetic request and serves a complete streaming turn
  with stable event identifiers and usage. The macOS execution gate verifies
  the activity of signed Codex 0.156.1 against that fixture. It checks that the
  allowed loopback TCP port accepts a connection and that connections to
  another port and reads of an unrelated temporary file are denied.
  Codex 0.170.0 requires managed-preferences synchronization in this
  environment, so that version
  exits before the turn under the restricted profile. Process resume,
  additional provider versions and live-account suites remain pending.
  [Provider contract evidence](../reports/rewrite-next-provider.log)
  [Installed-provider preflight evidence](../reports/rewrite-recovery-provider.log)
  [Synthetic Responses evidence](../reports/rewrite-controls-provider.log)
  [Installed Codex 0.156.1 execution](../reports/rewrite-parallel-provider-01561.log)
  [Installed Codex 0.170.0 startup failure](../reports/rewrite-parallel-provider-native.log)

- The installed Claude Code gate pins the official arm64 macOS 2.1.311 binary
  and verifies its signature. The private PTY fixture exercises a streaming
  model turn over loopback, authenticated Running and Idle, rejection of an
  unrelated hook peer presenting the same credential, and a clean terminal
  exit. Conversation traversal follows internal attachment links on the
  selected branch and returns the visible user and assistant messages.
  The reader also follows links that Claude writes after their visible
  child within the same bounded transcript window. The regression verifies
  the active branch across two pages and rejects ambiguous, cyclic,
  foreign-session, and sidechain links.
  The installed resume gate restarts the runtime, reopens the same
  Claude Code conversation in a new owned terminal, and verifies that its
  model request and transcript retain the original exchange.
  The interactive interruption gate verifies that Cate cancels the held model
  request, keeps the owned PTY alive, and leaves the follow-up queued until a
  manually submitted turn completes. The fixture disconnects its only
  workspace client before releasing that turn's model response. Its
  authenticated completion advances the queue on the same PTY while the
  client is disconnected. After reconnecting, the fixture verifies
  consumption of the queued prompt, release of the attachment snapshot,
  and continuity of the provider conversation. Escape alone produced no
  completion hook or new transcript record during a 65-second probe.
  An independent native hook observer verifies the same session, workspace,
  and transcript. In the installed interruption run it observed only
  SessionStart and UserPromptSubmit during the held cancellation window,
  followed by the two real Stop hooks from recovery and the queued turn.
  Automatic queue advancement immediately after cancellation remains pending.
  [Installed Claude Code gate](../reports/rewrite-claude-installed-final.log)
  [Installed Claude Code resume gate](../reports/rewrite-claude-resume-installed.log)
  [Installed Claude Code interruption gate](../reports/rewrite-claude-interrupt-installed.log)
  [Signed interruption and queue recovery](../reports/rewrite-claude-interruption-queue.log)
  [Queue advancement with the workspace client disconnected](../reports/rewrite-headless-claude-disconnected-queue.log)
  [Provider cancellation signal probe](../reports/rewrite-claude-interruption-evidence.log)
  [Verified native interruption hooks and installed title](../reports/rewrite-path-editor-claude-branch-installed.log)
  [Claude Code Stop hook reference](https://code.claude.com/docs/en/hooks#stop)
  [Active transcript branch regression](../reports/rewrite-claude-attachment-regression.log)
  [Forward attachment and pagination tests](../reports/rewrite-path-editor-claude-branch-unit-final.log)
  [Admitted runtime branch and cursor verification](../reports/rewrite-path-editor-claude-branch-runtime.log)

- The isolated Grok Build 1.0.83 gate verifies the official Apple Silicon
  archive, bundled notices, executable digest and Apple signature. It
  completes a loopback model turn, checks the native submit and Stop hook
  payloads against the exact checkout and session, and reads the original
  transcript through Cate's history reader. The fixture requires a host
  without system-managed Grok configuration. The signed CLI runs both
  single-turn and interactive sessions. In the interactive session, Cate
  types the prompt, observes the displayed response, and exits through
  `/quit`. The fixture verifies live
  tokens while the terminal is open and checks the exact historical cost
  after the terminal exits and finishes writing the transcript.
  The Interrupt scenario closes the held loopback request without an
  authenticated turn completion and leaves the queued prompt held. The
  fixture withdraws that prompt and verifies a new, manually submitted
  turn on the same PTY. A later unbound shutdown hook is checked separately
  from the prompt-bound recovery Stop.
  [Reproducible probe](../fixtures/agents/installed-grok-macos-arm64.md)
  [Installed gate evidence](../reports/rewrite-mobile-sync-grok-rerun.log)
  [Installed Grok interrupt and recovery gate](../reports/rewrite-browser-tabs-grok.log)

- The installed OpenCode gate pins official arm64 macOS OpenCode 1.19.3 by
  archive and executable digest and verifies its macOS code signature.
  The real runtime launches the provider in an owned PTY with private state
  and a sandbox restricted to the loopback model and runtime socket. The
  workspace extension reports authenticated Running while the model reply
  is held. The fixture streams a reply, reads the exact user and assistant
  messages from OpenCode's SQLite store through the workspace conversation
  RPC, and checks the terminal exits cleanly. The first scenario uses
  OpenCode's noninteractive run command.
  [Installed OpenCode evidence](../reports/rewrite-installed-opencode.log)
  The interactive scenario holds a live turn, queues two prompts against
  the exact terminal, edits the second and withdraws the first. OpenCode
  carries the first exchange and only the edited follow-up into the
  second model request.
  The SQLite conversation retains the provider session, generation and
  four messages, then Ctrl+D exits the PTY.
  [Installed OpenCode exact queue evidence](../reports/rewrite-opencode-exact-queue.log)
  The interruption scenario holds a live model request, invokes the normal
  Cate Interrupt action, and verifies that OpenCode cancels the request and
  reports authenticated Idle. The next queued prompt runs in the same provider
  session. Its transcript retains the interrupted user message and records the
  follow-up exchange.
  [Pinned OpenCode interruption gate](../reports/rewrite-opencode-interruption-installed.log)
  The pinned resume scenario exits the original PTY, starts a fresh runtime
  epoch, and uses Resume Agent to reopen the authenticated SQLite session.
  The new PTY renders the old response and carries its context into a live
  follow-up request. The evidence test rejects other workspaces, nested
  sessions, changed creation times, and replaced databases.
  [Pinned OpenCode resume gate](../reports/rewrite-opencode-resume-installed.log)
  [SQLite resume evidence test](../reports/rewrite-opencode-resume-evidence.log)

- The pinned Codex 0.156.1 contract resumes a synthetic thread in a second
  confined process. The loopback fixture checks that the next request carries
  the prior user and assistant messages before the new prompt. Both processes
  report the same thread ID, and the resumed turn reports cumulative usage.
  [Installed Codex resume evidence](../reports/rewrite-parallel-provider-lanes-installed-final.log)

- `cargo xtask test-installed-agents --agent codex --release 0.155.0
  --executable <path>` uses a checked-in official arm64 macOS release pin.
  The gate verifies the executable digest, Developer ID and version and runs
  the controlled loopback launch and resume contract. The native test passed
  both turns in the same thread. Separately, confined Claude Code 2.1.311
  stalled during initialization before any provider request. The Claude
  execution contract remains pending.
  [Installed Codex 0.155.0 test](../reports/rewrite-provider-codex-01550.log)
  [Claude startup evidence](../reports/rewrite-provider-claude-probe.log)

- The installed Codex 0.155.0 gate launches the reviewed SessionStart hook
  from the real pinned executable in an owned macOS PTY. Cate binds the Unix
  socket to the connecting process incarnation and verifies live ancestry for
  the detached hook. The test authenticates it on the exact terminal, rejects
  an unrelated process with the copied fixture credential, and observes the
  matching transcript during the controlled Responses turn. Other platforms
  use the existing same-session authorization path.
  [Installed authenticated hook](../reports/rewrite-installed-hook-final.log)

- The pinned Codex 0.155.0 contract now also uses the production Resume Agent
  RPC after a runtime restart. It verifies the same authenticated provider
  thread on the replacement PTY, an exact retry receipt, and the prior
  exchange in the second loopback Responses request. The installed fixture
  uses noninteractive Codex turns.
  [Installed Codex production resume test](../reports/rewrite-installed-codex-product-resume.log)

- An isolated interactive Codex 0.155.0 PTY verifies the live workspace
  interrupt path. The submitted turn reports authenticated Running while
  the loopback model holds its Responses request. The workspace RPC cancels
  that connection, the provider hook reports Idle, and Ctrl-D exits the
  same terminal cleanly.
  [Installed Codex interactive interrupt test](../reports/rewrite-installed-codex-interactive.log)

- The same installed Codex terminal queues a follow-up while its first
  model request is held. The workspace interrupt releases the queued turn
  after the first connection closes. The real provider consumes the queued
  prompt on its authenticated hook, receives the streamed response, and
  reports Idle with the final user and assistant exchange in the same
  provider session and conversation generation.
  [Installed Codex queued follow-up test](../reports/rewrite-installed-codex-follow-up.log)

- The installed Pi 1.6.0 gate verifies the official Node v22.23.5 executable
  and license and the complete pinned npm module tree. The real Pi extension
  launches the Cate CLI relay from its owned arm64 macOS PTY. Cate accepts the
  session start on that terminal and rejects a separate process using the
  fixture credential. The child sandbox denies unrelated files and outbound
  TCP apart from the fixture model port. The real Pi process receives a
  prompt through the owned PTY and sends a streamed Chat Completions request
  to the loopback model. Holding the response lets the test observe Running
  first. Cate then sees Idle and reads the exact user and assistant messages
  from that terminal's Pi conversation. The first process exits before the
  runtime restarts under a fresh epoch. The fixture supplies the verified
  Pi session ID to a second process through Pi's explicit `--session`
  argument. It verifies the previous exchange in the follow-up model
  request and the exact four retained messages on the new PTY. The
  fixture uses no real account.
  [Pi fixture pins](../fixtures/agents/installed-pi-macos-arm64.json)
  [Installed Pi hook and model turn test](../reports/rewrite-installed-pi-loopback-native.log)
  [Installed Pi continuation across restart](../reports/rewrite-installed-pi-resume-native.log)

- Compatibility 126 adds Resume Agent for an exited Codex PTY in a trusted
  running workspace. The runtime derives the session ID from an authenticated
  hook and verifies the pinned transcript identity, workspace, and exact
  terminal cursor at launch. Resume and Continue Shell share one operation
  sequence and receipt. Signed macOS Cate verifies a second real PTY uses the
  exact fixture session and preserves the first process's output. Live
  installed-provider interactive acceptance remains pending.
  [Signed interactive resume evidence](../reports/native-window/run-85c6ffad90f2c72c/agent-resumed.png)
  [Runtime provider evidence](../reports/rewrite-resume-runtime-verified.log)

- Claude Code also uses Resume Agent for an authenticated turn whose
  workspace and session match verified transcript evidence. SessionStart alone
  leaves the terminal without a resume stamp. The native PTY stand-in verifies
  restart, rejection of edited or replaced transcript files, and the exact
  resume argument. Installed Claude Code execution remains pending.
  [Claude resume contract](../reports/rewrite-claude-resume-contract.log)
  [Claude transcript evidence test](../reports/rewrite-claude-resume-evidence.log)

- The production Resume Agent path also supports Pi. It pins the exact
  conversation file and requires its last entry to match the authenticated
  active leaf. The installed Pi gate restarts the engine, verifies rejection
  of a byte-identical replacement and an altered branch tail, then uses
  Resume Agent to reopen the same session in a new PTY. It verifies that
  retries return the same receipts and that the follow-up model request
  contains the prior exchange. The signed macOS probe presses Resume Agent
  through Accessibility after a runtime restart and captures the live
  terminal. Its independent provider fixture verifies the replacement
  PTY, same session, prior request context, and four retained messages.
  [Installed Pi production resume test](../reports/rewrite-installed-pi-product-resume.log)
  [Signed Pi resume proof](../reports/native-window/run-142675b50b1144b1/pi-resume-proof.json)

- The pinned Pi gate holds a real running turn at the loopback model, queues
  a follow-up, and reconnects a client to verify the same prompt and revision.
  The runtime delivers it through the owned PTY after the first turn finishes
  and consumes it on Pi's authenticated turn-start hook. The fixture verifies
  one follow-up request with the prior exchange, the retained messages, and
  production resume with both exchanges in a fresh runtime epoch.
  The same fixture interrupts a held Pi turn through the workspace RPC,
  observes the model connection close and authenticated Idle, then sends
  `/quit` through the still-live owned PTY.
  A real Pi local command also exercises a failed queue head. A different
  manual turn preserves the failed prompt, queue revision, and successor.
  Withdrawing the exact failed prompt unblocks its successor on the same PTY,
  while repeating the withdrawal returns the typed Gone result.
  Sending `/new` on the owned PTY advances the observed conversation
  generation and clears its messages. The next authenticated model request
  uses a fresh conversation with only the new exchange.
  [Installed Pi queued prompt test](../reports/rewrite-installed-pi-queued-prompt.log)
  [Installed Pi interrupt test](../reports/rewrite-installed-pi-interrupt.log)
  [Installed Pi failed queue head test](../reports/rewrite-installed-pi-failed-head.log)
  [Installed Pi manual-turn regression](../reports/rewrite-editor-actions-pi-installed.log)
  [Installed Pi native reset test](../reports/rewrite-installed-pi-reset.log)

- The pinned Pi 1.6.0 attachment contract runs through Cate's installed
  provider suite. The standalone fixture supplies an independent native
  `context` extension reproduction.
  [Cate queue fixture](../crates/cate-engine/tests/provider_contracts/installed_pi/attachments.rs)
  [Standalone fixture](../fixtures/agents/probe-installed-pi-attachment.py)

- The signed Pi resume fixture observes the Power panel before, during,
  and after a real held Pi turn. With the other automatic triggers off,
  the authenticated turn activates automatic keep-awake. Finishing the
  turn clears it while the replacement PTY remains live and manual power
  mode stays unchanged.
  [Signed Pi automatic power proof](../reports/native-window/run-c22c845244f675ee/pi-resume-proof.json)

- The private document owner now assigns a durable terminal incarnation to a
  newly created or replaced terminal. Ordinary restart and rename preserve it.
  Same-ID recreation, replacement, checkout rebinding and historical backup
  repair retire the old identity. The owner exposes only committed incarnations.
  [Document owner tests](../reports/rewrite-lifecycle-direct-runtime.log)

- A verified exited Codex PTY can resume in a new runtime epoch. Recovery
  revalidates the durable terminal incarnation, active workspace trust grant,
  native directory, configured Codex transcript location and exact session
  file. The runtime fixture covers a successful explicit resume and exact retry,
  then rejects changed transcripts, replaced terminals and revoked and
  regranted trust. The signed desktop probe reopens the same workspace in a
  fresh engine epoch and shows an empty recovered screen. Resume Agent starts
  the exact fixture session once and displays its new terminal output.
  [Restart recovery evidence](../reports/rewrite-codex-restart-resume.log)
  [Signed restart resume](../reports/native-window/run-f0abb45d40af8614/agent-resumed.png)

- On Xcode 27.2 the downloaded Metal toolchain compiled and linked a macOS
  shader with its module cache inside the workspace. `cargo xtask doctor
  --native` now runs that compile-and-link check. The earlier signed GPUI audit
  bundle registered an on-screen window with WindowServer. The native
  inspection bridge failed to start, so pixels, input and AppDriver remain
  unverified. Probe evidence is in `reports/native-window-metal-verification.log`
  and `reports/native-window-verification.log`.

- The Unix desktop E2E runner receives a typed workspace startup report over
  its private fixture socket. The runner verifies a per-launch nonce, bounds
  the report size and wait time, and compares the epoch and peer version with
  the fixture engine. On failure, the Unix runner retains bounded stdout and
  stderr tails with exit status under `reports/native-e2e/`. Window readiness,
  frame capture and AppDriver integration remain pending.

- The Unix browser host takes its private workspace profile lock before it
  acknowledges the version 2 launch challenge. A second host for the same
  profile reports contention while a different profile can launch normally.
  A partial bootstrap cannot claim the profile. After a control failure, the
  desktop reaps the failed host before returning the error. The native E2E
  fixture checks reap before reopening, followed by profile reacquisition and
  desktop shutdown. An isolated process fixture also verifies reacquisition
  when the host rejects an unsupported request. Status calls have a bounded
  wait for their workspace's control slot.
  [Browser recovery evidence](../reports/rewrite-parallel-browser-e2e-final.log)

- The agent model declares the provider IDs and direct launch and resume
  arguments for Claude Code, Codex, Cursor, Grok, Kiro, OpenCode and Pi.
  Lifecycle fixtures exercise the providers' event names, session and turn
  correlation fields, permission evidence, and conversation reset markers.
  The pure activity model distinguishes running turns, idle prompts, and
  approval waits. It handles same-session reset boundaries, guards the most
  recently replaced turn and session, and clears activity on process exit.
  Protocol compatibility 78 adds hook reports for directly launched provider
  processes. The terminal credential and Unix socket peer identity bind
  reports to the owned agent session. The native fixture covers in-process
  reports and the `cate agent-hook` stdin bridge in a separate job group,
  including use with the general CLI API disabled and rejection of an
  out-of-session caller with the same credential. A running turn retains
  the runtime and macOS keep-awake. The trusted native hook settings operation
  installs and removes hooks for all seven providers. It preserves other
  settings and refuses unowned or aliased dedicated paths. The Codex-shaped
  PTY fixture runs the generated command. OpenCode and Pi extension smoke
  tests use a local mock bridge and synthetic provider events. Compatibility 79
  adds shared, durable Auto, On, and Off preferences. Explicit native provider
  launches apply the saved choice before spawn using the injected bridge.
  Compatibility 80 adds snapshots and bounded observation of the agent
  activity per terminal session. Native coverage checks running, settled, and
  exited states. A controlled clock covers the heartbeat and shutdown.
  Compatibility 81 adds provider catalog and launch methods. The native
  fixture verifies catalog selection, direct prompt arguments, and replay of
  launch receipts across clients. The engine serve command accepts an explicit
  host catalog with `--agent-profiles`.
  Compatibility 82 adds the live agent's bounded text prompt queue. Clients
  can enqueue while a turn is running, reconnect, edit, and withdraw queued
  prompts. Compatibility 83 adds automatic PTY delivery when the agent is idle
  and confirms consumption through an authenticated turn-start hook. Failed
  heads block later prompts until resolved. Attachments remain pending.
  Compatibility 84 adds cancellable, revision-based queue observation. A
  native workspace client receives consumption and session-exit updates.
  Compatibility 133 binds the desktop queue's reads and mutations to the
  exact native terminal. Resume Agent invalidates requests for the retired
  terminal even if its replacement has the same session slot and revision.
  The native Prompt Queue view displays delivery states and supports enqueue,
  edit and withdraw. It clears the composer only on a matching receipt.
  The desktop connection fixture exercises all three changes on a live agent.
  Native on-screen controls remain unverified on the locked Mac console.
  [Prompt queue client tests](../reports/rewrite-prompt-queue-client.log)
  [Desktop prompt queue transport fixture](../reports/rewrite-prompt-queue-transport.log)
  [Retired terminal request fixture](../reports/rewrite-prompt-queue-resume-fence.log)
  Compatibility 85 adds `cate agent send` behind the Agent control grant.
  The CLI returns the prompt ID, and the workspace client sees and can edit
  that same queued prompt.
  Compatibility 86 adds `cate agent prompts` and `cate agent withdraw`.
  The Agent read and control grants apply independently. CLI prompt IDs are
  tied to the runtime and terminal process so old IDs expire on replacement.
  Compatibility 87 adds active-turn interruption through the workspace API
  and `cate agent interrupt` with Agent control access. The runtime sends
  the provider's keys and owns OpenCode's delayed confirmation. Activity
  settles through authenticated hooks.
  Compatibility 88 adds `cate agent list` with the Agent read grant. The
  command reports the live panel ID, provider, activity and queue counts.
  Compatibility 89 adds `cate agent wait` with Agent read access. It
  waits for all live agents or selected panel IDs and prefixes, reports failed
  prompts that block delivery, and returns the latest state on timeout.
  Compatibility 90 adds `cate agent read` and workspace conversation pages
  for Codex rollouts identified by authenticated hooks. The host profile
  supplies a canonical `CODEX_HOME`. Active reads use its `sessions`
  directory, verify the rollout session header, and expose the user-visible
  event stream. Older-page cursors reject a replaced rollout.
  A PTY fixture verifies that the fixed Codex `session_index.jsonl` supplies
  the Conversation heading and terminal caption for the authenticated rollout.
  A complete rename row updates both surfaces and preserves older-page cursors.
  [Native title fixture](../reports/rewrite-terminal-find-codex.log)
  The extended PTY fixture also verifies normalized UTC timestamps for
  paginated user, commentary and final messages. It omits records for the
  injected model channel, reasoning and commands. Completing one partial
  record appends it once while older cursors remain usable. A missing index
  leaves the authenticated conversation readable without a title.
  [Paginated Codex transcript fixture](../reports/rewrite-find-highlight-codex.log)
  Conversation can follow the original rollout when Codex moves it to
  `archived_sessions`. The private PTY fixture checks that the same-file
  move preserves the title, message page, and older cursor. It refuses a
  copy, a symlink, and the original file under a different basename.
  Resume, live usage, and automatic caption publication use the active path.
  A read that loses its selected path during the move rechecks the source
  once. The regression moves the file after selection and verifies the
  authenticated older cursor still works.
  [Archived rollout fixture](../reports/rewrite-mobile-conversation-final-provider.log)
  [Rename race regression](../reports/rewrite-mobile-conversation-archive-race-verified.log)
  A new authenticated Codex terminal can report the exact two-UUID rollout
  written by `thread/revert`. The PTY fixture verifies the stable thread
  title, messages physically present in that rollout, and pagination through
  a same-file archive move. The scope test rejects malformed or mismatched
  UUIDs, aliased files, and foreign headers. An admitted PTY fixture now
  pages through three same-thread rollouts, excludes both discarded tails,
  and preserves the cursor across an ancestor archive move and a current
  append. Replacing the pinned ancestor retires its cursor. A second fixture
  verifies one explicitly declared same-workspace fork parent and its
  retained cutoff, with the child title and cursor preserved after an archive
  move and a new append. Compressed predecessors, further cross-thread
  edges, Resume, usage, and automatic captions for reverted rollouts remain
  pending.
  [Reverted rollout scope tests](../reports/rewrite-terminal-readiness-provider-unit.log)
  [Admitted provider conversations](../reports/rewrite-terminal-readiness-provider.log)
  [Inherited rollout verification](../reports/rewrite-mobile-prompt-final-provider.log)
  [Explicit fork parent fixture](../reports/rewrite-screen-pacing-provider.log)
  Compatibility 91 adds Claude Code transcript pages from the host-configured
  `CLAUDE_CONFIG_DIR/projects` directory. The reader follows parent links
  when present, merges assistant text blocks, and omits sidechain and internal
  records. Invisible API errors keep their parent link and preserve grouping
  for neighboring blocks of the same reply. Cursor authentication binds each
  page to its conversation branch.
  A verified `/clear` retires the old generation even if the session ID and
  transcript remain the same.
  An authenticated SessionEnd for the active Claude session now holds queued
  PTY input. Reopening the same ID after `/clear` requires SessionStart with
  `source: clear`. The private PTY regression verifies that delayed startup
  and Stop hooks cannot deliver the queued prompt or claim completion, and
  that the authenticated clear can reopen the conversation.
  [Claude branch and reply fixture](../reports/rewrite-history-clear-claude.log)
  [Claude Code hook reference](https://code.claude.com/docs/en/hooks#sessionend)
  [Claude and Kiro activity model](../reports/rewrite-host-composition-model.log)
  [Claude private PTY clear regression](../reports/rewrite-host-composition-claude.log)
  [Kiro private PTY regression](../reports/rewrite-host-composition-kiro.log)
  Verified Claude `ai-title` records now supply the Conversation heading
  and automatic terminal caption. The owned PTY fixture checks that a
  title-only append keeps the page, generation and history cursor, that
  invalid and partial records are ignored, and that an explicit panel
  caption stays pinned. Two legacy title scenarios now reference the
  passing fixture. Installed Claude Code 2.1.311 also persisted a native
  `ai-title` for its authenticated private PTY session. Cate published the
  same text in the terminal caption and Conversation heading with the
  same page and generation. The fixture uses a loopback model endpoint.
  [Claude title fixture](../reports/rewrite-terminal-paste-claude.log)
  [Claude transcript authority test](../reports/rewrite-terminal-paste-claude-authority.log)
  [Installed Claude title result](../reports/rewrite-next-batch-installed-claude.log)
  Compatibility 92 adds cancellable conversation polling for the desktop
  connection. The recent page is sent once, followed by bounded message
  changes. Transcript metadata avoids reparsing unchanged files between
  hooks. Reset and reconnect deliver fresh snapshots.
  Compatibility 93 adds Pi conversation pages from the host-configured
  `PI_CODING_AGENT_DIR/sessions` directory. The extension reports the exact
  transcript and selected leaf. The reader follows that branch across older
  pages, preserves explicit empty roots, and ignores retired turn hooks.
  It searches up to four 2 MiB windows per request and returns a cursor to
  continue through larger gaps. It prefers the native message timestamp
  and falls back to the transcript entry time. Pi and Kiro share the UTC
  normalization for epoch seconds, epoch milliseconds, and offset strings.
  [Pi transcript pages and timestamps](../reports/rewrite-whole-word-pi.log)
  The Pi runtime now observes the newest complete native session name
  from its authenticated transcript for the Conversation heading and
  automatic terminal caption. The PTY fixture verifies global title
  metadata across branches, a partial append, a title-only rename with
  the same page and history cursor, and explicit clearing of the
  Conversation title.
  [Pi native name protocol](https://raw.githubusercontent.com/earendil-works/pi/v1.6.0/packages/coding-agent/src/core/session-manager.ts)
  [Pi transcript and caption fixture](../reports/rewrite-terminal-copy-pi.log)
  [Kiro normalization regression](../reports/rewrite-whole-word-kiro.log)
  Compatibility 94 adds Grok Build conversation pages from the
  host-configured `GROK_HOME/sessions` directory. Authenticated hooks bind
  the exact update stream. Consecutive chunks of the same message are joined
  across read windows, tool updates delimit replies, and incomplete records
  stay out of the live feed until the append completes. Foreign-session text
  and tool updates leave the authenticated reply intact. A native sessionless
  completion still closes that reply.
  The real PTY fixture uses the verified session's `generated_title` for
  the Conversation heading and durable automatic terminal caption. It
  verifies a title-only rename with a stable page and cursor, and rejects
  unauthenticated title reads and aliased summary files.
  [Grok authenticated reply boundaries](../reports/rewrite-match-case-grok.log)
  [Grok title, caption, and pagination fixture](../reports/rewrite-warning-delivery-grok-final.log)
  Compatibility 95 adds Cursor Agent transcript pages and live updates from
  the host-configured `CURSOR_DATA_DIR/projects` directory. The reader
  requires the authenticated conversation ID to match the transcript path,
  strips prompt wrappers and redaction markers, and preserves reply
  boundaries and prompt timestamps across pages. The native PTY fixture
  also verifies that unmatched prompt and timestamp tags remain literal
  in history pages and live updates. The fixture covers the two mapped legacy
  scenarios for wrapped prompts, assistant grouping, tool filtering and UTC
  timestamps, and checks that a partial record stays hidden until its newline.
  [Cursor transcript regression](../reports/rewrite-library-open-cursor.log)
  [Expanded Cursor fixture](../reports/rewrite-native-library-cursor.log)
  [Legacy scenario inventory](../reports/rewrite-native-library-inventory.log)
  Compatibility 96 adds Kiro conversation pages and live updates from the
  host-configured `KIRO_HOME/sessions` directory. The runtime derives the
  session path from the canonical workspace and authenticated session ID,
  verifies Kiro's session metadata, and joins visible reply chunks by
  execution ID. The native PTY fixture exercises paging and live invalidation
  when the metadata changes. Kiro timestamps in epoch seconds, epoch
  milliseconds and offset date-time strings are normalized to UTC. The
  fixture checks that messages with malformed timestamps remain visible.
  [Kiro transcript regression](../reports/rewrite-library-open-kiro.log)
  If the canonical session directory is absent, the Kiro reader can
  discover a unique transcript in a bounded scan of the configured store.
  The native PTY fixture proves paging and live updates from that bucket,
  canonical precedence, rejection of foreign or missing metadata and aliases,
  ambiguous match refusal, and cursor invalidation on file replacement.
  The inventory now maps reading prompts and Say replies in canonical file
  order. The legacy fallback without workspace metadata remains pending.
  [Admitted Kiro PTY fixture](../reports/rewrite-parallel-next-kiro.log)
  Compatibility 166 adds Kiro's verified title to the desktop Conversation
  heading. The native PTY fixture proves title-only metadata in canonical
  and unique opaque buckets, ambiguity refusal, and a metadata rename with
  the same messages and usable older cursor. The client fixture keeps loaded
  history on the title update and rejects malformed titles. The inventory
  maps reading a native title from workspace-bound schema-1 metadata.
  The desktop suite and the pinned workspace check across all eight release
  targets pass. The signed on-screen Conversation heading remains pending.
  [Kiro title and cursor fixture](../reports/rewrite-mobile-terminal-kiro.log)
  [Conversation client tests](../reports/rewrite-mobile-terminal-conversation-client.log)
  [Desktop suite](../reports/rewrite-mobile-terminal-desktop.log)
  [Workspace and inventory check](../reports/rewrite-mobile-terminal-check.log)
  Compatibility 167 publishes a verified Kiro title as the current terminal
  panel caption. The private PTY fixture proves title changes without a
  Conversation client, refusal of caller-authored automatic titles, and
  persistence of a user title across runtime restart. Previously stored
  custom captions without author metadata are protected.
  Desktop terminal headers offer a Rename action. The worker checks the
  current session generation and canvas placement before committing an
  explicit caption edit. The 156-test desktop suite passed, including
  stale-session refusal and caption validation. The signed on-screen
  Fit Terminal probe now edits and confirms a caption beside the unchanged
  PTY output. The helper compiled. The locked Mac console prevented the
  signed on-screen run.
  [Kiro runtime caption fixture](../reports/rewrite-terminal-input-kiro.log)
  [Document title ownership suite](../reports/rewrite-terminal-input-model.log)
  [Retired caption authority fixture](../reports/rewrite-terminal-input-caption-owner.log)
  [Desktop caption tests](../reports/rewrite-terminal-input-desktop-final.log)
  [Signed console preflight](../reports/rewrite-terminal-history-console.log)
  [Workspace and pinned dependency audit](../reports/rewrite-terminal-input-check.log)
  Authenticated Kiro tool-completion reports can now add successful
  `str_replace` fragments to durable Review history. The fixture checks
  multiline deletion, duplicate reports, failed replacements, symlink
  confinement, copied credentials, and retained history after restart.
  The two legacy parser scenarios reference the passing Rust unit test.
  Installed Kiro acceptance remains pending.
  [Kiro fragment tests](../reports/rewrite-selection-kiro-model-final.log)
  [PTY Review history fixture](../reports/rewrite-selection-kiro-pty-final.log)

  The Kiro V3 SessionEnd hook retires prompt delivery for its exact
  authenticated session. The private PTY fixture keeps the provider process
  alive and verifies that a foreign end, a late Stop, and a same-session
  start cannot consume the queued prompt. A distinct authenticated start
  restores delivery. The hook installer upgrades the previous exact Cate
  document and preserves edited files. Installed CLI acceptance remains
  pending, including compatibility with versions before the hook was added.
  Current and older-casing Kiro tool hooks without a provider turn ID can
  still record an authenticated edit after Stop. The private PTY confirms
  Idle and the existing completion sequence stay fixed until a new prompt
  starts activity.
  [Kiro CLI 2.25.0 hook contract](https://kiro.dev/changelog/cli/2-25/)
  [Kiro lifecycle model tests](../reports/rewrite-rename-pdf-kiro-model.log)
  [Kiro hook upgrade test](../reports/rewrite-rename-pdf-kiro-hooks-final.log)
  [Private PTY lifecycle test](../reports/rewrite-rename-pdf-kiro-pty-final.log)
  [Kiro transcript, caption, and lifecycle regressions](../reports/rewrite-rename-pdf-kiro-regression.log)
  [Late tool hook model test](../reports/rewrite-find-package-kiro-model.log)
  [Late tool hook PTY regression](../reports/rewrite-find-package-kiro-pty.log)
  Compatibility 97 adds OpenCode conversation pages and live updates from the
  absolute `OPENCODE_DB` supplied by the host launch profile. The runtime
  queries both OpenCode SQLite message layouts in read-only transactions,
  binds the top-level session to the workspace, and watches the database and
  write-ahead log for changes.
  The same binding now supplies OpenCode titles for the Conversation heading
  and automatic terminal caption. The native PTY fixture observes the
  caption without a Conversation client, rejects foreign title data, and
  verifies that an in-place WAL title change preserves the conversation
  generation, page and history cursor. Older schemas without a title
  column continue to serve messages.
  [OpenCode WAL and caption fixture](../reports/rewrite-terminal-history-opencode.log)
  [OpenCode session authority test](../reports/rewrite-terminal-history-opencode-authority.log)
  [Workspace check and legacy title mappings](../reports/rewrite-terminal-history-check.log)
  The OpenCode hook now forwards completed built-in text replacements with
  their native tool identity. The runtime records the exact fragment for
  the already-bound session without changing terminal activity. The owned
  PTY verifies that failed, foreign, and replayed reports do not create
  extra Review records. The pinned OpenCode 1.19.3 executable advertises
  and runs its built-in edit tool against an isolated file. The installed
  fixture verifies the success response, file bytes, and one authenticated
  Review record with the exact before and after text after PTY exit.
  [OpenCode hook forwarding](../reports/rewrite-library-live-opencode-plugin.log)
  [OpenCode edit parser](../reports/rewrite-library-live-opencode-unit.log)
  [OpenCode runtime fixture](../reports/rewrite-library-live-opencode-pty.log)
  [Installed OpenCode edit fixture](../reports/rewrite-power-opencode-edit.log)
  [Pinned installed OpenCode suite](../reports/rewrite-power-opencode-suite.log)
  [Verified release archive and executable digests](../reports/rewrite-power-opencode-pins.json)
  OpenCode's built-in edit tool also records a creation when the native
  success and file metadata establish the matching confined destination.
  The PTY fixture reads the durable added fragment back with a missing old
  side. A formatter-induced line count mismatch preserves the addition
  while leaving the text unavailable.
  [OpenCode creation hook](../reports/rewrite-workspace-scrollback-opencode-plugin.log)
  [OpenCode creation parser](../reports/rewrite-workspace-scrollback-opencode-unit.log)
  [OpenCode creation and history fixture](../reports/rewrite-workspace-scrollback-opencode-pty-final.log)
  A cleanly checkpointed database serves the same older page after OpenCode
  closes the WAL. The fixture verifies that the query creates no sidecar,
  leaves the database unchanged, and refuses an unresolved journal.
  [OpenCode checkpoint paging evidence](../reports/rewrite-opencode-checkpoint-conversation.log)
  The shared client feed joins up to 16 explicitly loaded older pages with
  the live page. Patches that retain the page boundary and title-only
  snapshots preserve loaded history. Other replacement snapshots and
  moved boundaries clear it. The native
  terminal's Conversation action opens that feed and can load an older page
  by cancelling its live poll. Switching terminals retires the old request.
  The native desktop build and the OpenCode fixture's request and paging
  assertions passed. Signed on-screen verification remains pending.
  [Desktop conversation request tests](../reports/rewrite-conversation-ui-client.log)
  [Live runtime conversation fixture](../reports/rewrite-conversation-ui-transport.log)
  [Native desktop build](../reports/rewrite-conversation-ui-build.log)
  Ordinary shell discovery, installed-provider validation, and extension
  prompt-context and tool-detail forwarding remain pending.

- Protocol compatibility 77 persists separate selections for terminal command
  retention and attentive-client keep-awake. Existing workspace settings
  default to both enabled. Native coverage checks publication, restart, and
  disabling each trigger during qualifying activity. The native foreground
  shell fixture also covers keep-awake, retention after disconnect, and idle
  shutdown after the shell returns to its prompt.
  The signed Power panel verifies keeping a workspace available across
  panel reopen and changing the two activity preferences independently.
  [Signed lifetime settings evidence](../reports/native-window/run-4d048f8c53b86d8b/workspace-lifetime.png)

- Protocol compatibility 76 includes the runtime machine's scheduled expiry
  in timed keep-awake snapshots. The native fixture checks the published time,
  exact retries, a newly connected observer, cancellation, and timer expiry.

- Protocol compatibility 75 adds bounded observation of the workspace power
  snapshot. The desktop can wait for changes from another connection or timer
  expiry and can cancel a dropped observation. A controlled clock covers the
  heartbeat and changes to the automatic assertion at the same manual revision.

- Protocol compatibility 74 adds automatic macOS idle-sleep assertions for
  one-shot terminal commands. The native integration test covers an idle shell,
  two overlapping commands, a separate manual request, and release after the
  last command exits. The runtime also accepts foreground attention and recent
  interaction through existing presence reports. Native coverage checks awake
  status across multiple admitted clients, switching away and disconnecting.
  A controlled clock verifies the ten-minute deadline and retry handling.
  The shared Always Available setting also requests an automatic assertion on
  macOS. The native lifetime fixture covers enabling it, deliberately stopping
  the runtime, restoring the saved setting in a new epoch, and disabling it.
  Native window reporting, production agent hook setup and shell activity without a distinct
  foreground process group remain pending.

- Protocol compatibility 73 adds explicit keep-awake controls to the Unix
  workspace connection. The macOS engine owns a real `caffeinate` idle-sleep
  assertion for timed and until-stopped requests, and the request retains the
  runtime until canceled or expired. Native tests observe the owned assertion
  and verify that it disappears after cancellation, OS timeout, and abrupt
  parent exit. Desktop calls expose typed status and changes. Automatic
  work classification for other triggers, other host adapters, and rendered
  power controls remain pending.

- Protocol compatibility 72 adds bounded observation of the shared lifetime
  policy. The desktop can wait for a peer's durable change and cancel its wait
  before issuing another runtime command on the same connection.

- Protocol compatibility 71 adds the shared workspace `always available`
  setting. The Unix runtime loads it from private `settings.json`, publishes
  updates after durable writes and uses it to suppress idle shutdown. The
  desktop session exposes typed reads and changes, and deliberate stop still
  applies. A settings UI and machine wake controls remain pending.

- The runtime validates external edits to private lifetime settings while
  running and before idle shutdown. An accepted edit advances the policy
  revision and wakes pending polls. The native fixture verifies retention
  before the first periodic check, a later live update, stale-command
  rejection, and idle shutdown after availability is disabled.
  [Native lifetime policy fixture](../reports/rewrite-runtime-poll-lifetime.log)
  [Invalid, missing, and equivalent settings](../reports/rewrite-runtime-poll-lifetime-unit.log)

- Protocol compatibility 70 requires a current page lease for a tab-attributed
  download grant. The native desktop fixture checks stale leases, attempts
  from a second connection, and successful completion after the tab closes.
  Browser-host delivery remains pending.

- The desktop canvas and dock can create Browser panels and edit their
  persisted tabs. Opening, closing, pinning and changing an address use the
  workspace document session. Personal selection survives another client's
  new tab. The address editor binds the observed navigation generation.
  The native boot suite verifies restoration and stale-navigation rejection.
  The signed Browser fixture sends Return to the focused address editor and
  verifies that `tabs.fixture.invalid/edited` becomes
  `https://tabs.fixture.invalid/edited` on the same pinned tab, advancing
  its navigation generation once. The fixture also verifies opening,
  pinning, and closing tabs against the confirmed workspace document.
  Live rendering remains pending.
  [Desktop browser tests](../reports/rewrite-browser-tabs-native.log)
  [Typed address tests](../reports/rewrite-resume-address-browser-unit-final.log)
  [Signed tab control evidence](../reports/native-window/run-9cf3cbccc337b49b/browser-tabs.json)
  [Native engine boot tests](../reports/rewrite-browser-tabs-engine.log)

- Protocol compatibility 69 requires the current browser page lease to change a
  tab title. A desktop driver can report a title through the workspace document
  session. Native fixtures verify that an unowned or retired lease cannot change
  the title and that an authorized title persists across restart. Live renderer
  integration remains pending.

- The desktop workspace session can claim and release a browser page lease
  and send a driven visit on its admitted control connection. It uses the
  confirmed tab revision and drops queued commands when disconnected. A native
  engine fixture verifies the visit appears in history and that a released
  lease cannot record another visit. Live renderer wiring remains pending.

- Protocol compatibility 68 adds connection-owned browser page leases for
  admitted clients declaring `pageDriver`. The runtime uses the lease and
  current logical tab to authorize driven history records. Native socket
  coverage checks competing claims, release and reclaim, navigation, and
  disconnect. Browser-host reporting and page action dispatch remain pending.

- Protocol compatibility 67 persists optional browser tab titles. Title edits
  target the tab's current navigation generation. Navigation clears the old
  title, and delayed edits from older generations are rejected. The native
  runtime fixture verifies title restoration and rejection after restart.
  Renderer title events remain pending.

- Protocol compatibility 66 records an optional logical browser tab origin for
  completed downloads. The runtime checks the observed workspace revision,
  tab ID and navigation generation before issuing a grant. An issued grant
  retains historical attribution after the tab closes. Native coverage
  exercises stale-origin rejection and tracked publication across a tab close.
  Browser-host authorization and delivery remain pending.

- Protocol compatibility 65 adds durable logical browser tabs to workspace
  documents. The engine advertises the browser panel for document mutations.
  Clients can open, select, pin, close and navigate tabs by stable ID.
  Navigation checks the expected generation. A native engine restart fixture
  verifies tab restoration and rejection of stale navigation. Renderer
  integration and native browser views remain pending.

- Desktop workspace sessions expose coalesced progress for browser download
  reads, saves and uploads. Reads and saves count flushed staging bytes.
  Uploads count bytes acknowledged by the runtime. Native fixtures observe
  progress through a 16 MiB upload and save and verify that cancellation
  clears the active transfer.

- The desktop can cancel browser download reads, saves and uploads before
  publication begins. Cancellation preserves the workspace connection. The
  client releases active tickets and retires tickets from late grants.
  Native fixtures cover cancellation after a save grant and after upload
  verification but before commit.

- Protocol compatibility 64 supports browser download files up to 16 MiB.
  The desktop can publish a completed download from an owned open file. It computes its manifest on a native worker, streams bounded chunks
  through the workspace bulk channel, and commits after verification. The
  native fixture rejects a changed source and verifies that replacing the
  source pathname leaves the prepared file handle bound to the original data.
  The same fixture verifies a 16 MiB publication and direct-to-file save.
  Buffered desktop APIs accept files up to 2 MiB.

- A desktop workspace session can stream a selected browser download directly
  to its local save destination. The transfer uses bounded chunks and a private
  staging file. The desktop verifies the staged file before atomic publication
  at a vacant destination and releases the runtime ticket. Native coverage
  exercises successful export, interruption and an occupied destination.

- The runtime stages incoming browser download bytes in private, unlinked
  files. The authenticated bulk channel verifies the transfer before the
  session can commit it. Commit copies the staged bytes into the durable
  package and verifies the copy. Native fixtures exercise digest rejection,
  ticket ownership, commit retry and durable retrieval.

- The runtime backs browser download read tickets with private, unlinked
  snapshots on disk. Verified snapshots use the existing ticket quotas and
  stream in bounded chunks. The native fixture verifies that an issued ticket
  can still read the original bytes after the stored package is changed and
  removed. The desktop also offers separate buffered transfer APIs.

- The desktop can save a retrieved browser download to an explicit local path.
  It verifies the payload, stages it privately, and publishes it atomically
  when the destination is vacant. It rechecks the selected directory's
  identity before publication and after finalization. The fixture displaces
  the destination while bytes are staged, verifies that neither directory
  receives the download, and exercises a stable symlinked destination.
  Native fixtures also cover an engine round trip,
  competing saves, existing symlinks, and a digest mismatch. Browser Library
  lists completed downloads and offers a native destination picker with save
  progress and cancellation. View-state tests cover stale records, progress,
  and cancellation. Additional state tests keep the native dialog owned
  through callback delivery and retire the save permanently when a snapshot
  omits the selected record. Reappearance requires a fresh selection.
  The signed test verifies the populated view, native Save
  panel, visible completion, and exact saved bytes at an isolated destination.
  The real-engine view fixture and signed macOS gate cancel a partially staged
  save and check cleanup before retry. The signed gate pauses the first
  transfer after 65,536 bytes, verifies the client closes that transfer,
  and checks the retried save against the original bytes.
  [Signed cancellation evidence](../reports/native-window/run-2e230248ba6b100e/desktop-browser-library.err)
  [Saved download evidence](../reports/native-window/run-2e230248ba6b100e/saved-download.bin)
  [Cancellation evidence](../reports/rewrite-root-desktop-tests.log)
  [Destination identity regression](../reports/rewrite-portable-recovery-download.log)
  [Picker ownership and retirement tests](../reports/rewrite-lifecycle-library.log)
  Download publication checks that the staged name still identifies the
  verified payload. A private filesystem test displaces that payload,
  preserves the substitute and original, and leaves the destination vacant.
  [Verified payload identity tests](../reports/rewrite-warning-delivery-download.log)

- Protocol compatibility 63 lets desktop sessions follow completed downloads.
  A single cursor poll observes publications and removals from other admitted
  sessions. The desktop resumes watching on same-workspace reconnect and
  discards older poll responses when it acknowledges a local change.
  Native fixtures exercise publication, removal and reconnect against the
  built runtime.

- Protocol compatibility 62 adds explicit removal of a completed browser
  download. The runtime removes the package and its workspace copy, reclaims
  the collection slot, and finishes interrupted cleanup on the first listing,
  removal, or publication. The desktop updates its completed list after
  acknowledgement.
  Native fixtures cover admission, path validation, interrupted cleanup,
  restart, and removal across desktop sessions. A restart fixture persists
  a package's detached rename, then verifies the first listing reclaims it.
  [Admitted download cleanup and restart](../reports/rewrite-confined-operations-downloads.log)

- The desktop workspace session publishes completed browser download bytes and
  lists and reads committed records over the existing control and bulk
  transports. It verifies upload grants, commit receipts and read tickets.
  Disconnect clears cached records and payloads without replaying an unresolved
  publication. A native fixture publishes a file from one desktop session and
  reads it from another against the built engine. It also exercises interruption
  before upload and during retrieval. Browser-host delivery remains pending.

- Protocol compatibility 61 adds workspace RPCs to stage, commit, list and
  read completed browser downloads. Packages pair verified bytes with metadata
  and survive a runtime restart. The native
  `downloads_verify_bytes_and_survive_workspace_restart` fixture covers
  admission, grant ownership, digest rejection, commit retries, abandoned
  staging recovery and restart. Browser-host delivery, progress and
  cancellation, desktop UI and larger transfers remain pending.

- Protocol compatibility 60 lets a history search follow runtime commits and
  manual edits of the history file. The desktop opens one change poll alongside
  its short history operations and refreshes the current search when the cursor
  changes. Native runtime and desktop tests exercise both update paths.

- Browser Library offers a confirmed Clear History action. It clears the full
  workspace history even when the current search finds nothing. The admitted
  runtime fixture rejects a clear before the History page is available, clears
  a visit hidden by a filter, and verifies that the bookmark feed is preserved.
  The signed-app helper compiles with Cancel and Confirm steps and two verified
  runtime seeds. The locked console prevented the graphical run.
  [Desktop Browser Library tests](../reports/rewrite-history-clear-desktop.log)
  [Signed-probe history seeds](../reports/rewrite-history-clear-seed.log)
  [Native console preflight](../reports/rewrite-history-clear-console.log)

- Bundled-engine startup waits briefly for a busy device pin lock before
  checking the installation identity and reading the committed selection.
  Browser-host launch also retries short contention on its workspace profile
  lock. Persistent contention remains an explicit error.

- The desktop workspace session searches and edits browser history on its
  existing control connection. It discards results from superseded searches,
  refreshes the active search after a mutation and restores it on same-workspace
  reconnect. Switching workspace endpoints or device identity discards the
  search. Native coverage exercises recording, searching, removing and
  reconnecting against the built engine.

- The Browser Library History field now sends a search after 150 milliseconds
  without another edit. Enter and Search submit the current input immediately.
  Switching sections cancels a pending submit. The client fixture verifies
  that rapid successive intents discard older results and a closed History
  view ignores a late reply. The signed helper compiles with native typing
  checks for URL and title filters. Graphical acceptance awaits the unlocked
  Mac console.
  [History client tests](../reports/rewrite-library-live-client-final.log)
  [Connected history and reconnect fixture](../reports/rewrite-library-live-connected.log)
  [Console preflight](../reports/rewrite-library-live-console-final.log)

- The desktop Browser Library keeps bookmark and history mutation results
  independent. A failed bookmark change remains visible when a simultaneous
  history change succeeds, including when bookmarking from the History view.
  [Desktop browser library regression](../reports/rewrite-independent-browser-library.log)
  [Bookmark and history runtime fixtures](../reports/rewrite-independent-browser-runtime.log)

- Browser Library bookmark and history rows can open a page in the workspace.
  An admitted runtime fixture checks exact row membership, rejects a different
  URL in the proposed edit, and confirms both creating a Browser panel and
  opening a tab in an existing panel. The Library stays open until the workspace
  confirms the edit. The signed-app probe now presses both row actions and
  checks the exact canvas addresses. Its Swift helper compiles, and the runtime
  fixture proves it can seed the history entry. The locked console prevented
  the graphical run. Live page loading remains pending.
  [Browser Library runtime fixture](../reports/rewrite-library-open-desktop.log)
  [Native probe history seed](../reports/rewrite-native-library-seed.log)
  [Native console preflight](../reports/rewrite-native-library-console.log)

- Protocol compatibility 59 adds workspace browser history recording, search,
  removal and clearing. The native fixture verifies shared visit counts,
  newest-first queries, title and URL filtering, and restoration after restart.
  Clearing history preserves the separate bookmark store. Automatic recording
  from live pages remains pending.

- The desktop history worker retries short filesystem lock contention before
  re-reading sidebar membership. A native lock fixture verifies that stale
  reorders still fail and that a persistently held lock returns a bounded
  error.

- The desktop workspace session can subscribe to bookmarks and submit explicit
  add and remove requests over its existing control connection. Reconnect
  discards the old snapshot, starts a fresh poll and reports any unresolved
  mutation without replaying it. A native desktop session fixture verifies
  the round trip against the built engine.

- Engine installation and startup verification use the workspace's pinned
  AWS-LC SHA-256 implementation. The digest format, signed manifests and
  byte-count checks are unchanged. The hash vectors and native installation
  tests cover digest identity, read limits and tampering.

- Protocol compatibility 58 adds a bookmark change feed for admitted clients.
  Pending polls share a disk recheck and receive validated snapshots after
  runtime mutations or manual edits. The macOS fixture verifies both paths
  and rejects a second pending poll on the same connection.

- Protocol compatibility 57 adds shared workspace bookmark list, add and remove.
  The Unix runtime persists bookmarks under its private browser data directory.
  The native `bookmarks_are_shared_durable_and_admitted` fixture verifies
  admission, sharing, idempotent updates, restart restoration and preservation
  of malformed data.

- An idle workspace trust change no longer wakes the native process reaper or
  competes with subsequent trust requests for the worker. Process-count
  changes and explicit cleanup requests still wake the driver. A regression
  checks that granting and revoking trust with zero processes publishes no
  activity change. The admitted trust tests verify external edits and durable
  publication conflicts.

- A browser status deadline invalidates the private control channel. The next
  explicit open terminates and reaps the failed host before launching a
  replacement. A stalled-child test checks the deadline and reaping. The
  native macOS E2E scenario
  `native_workspace_recovers_after_browser_host_crash` kills the real browser
  host, checks that status fails, then verifies that the replacement answers
  and that workspace close and device exit still reap their children.
  [Browser crash and reap smoke](../reports/rewrite-lifecycle-queues-browser-e2e.log)

- The browser control channel reports renderer availability separately from
  launch. Status replies survive a cancelled caller, and a workspace with a
  held browser operation leaves other workspace launch slots available. The
  Unix E2E fixture checks two native replies and confirms that a status query
  after close leaves the host closed. The host reports the renderer unavailable.
  Retrying a cancelled status request uses its original deadline. A stalled
  child is reaped at that deadline, while a timely unread reply remains usable.
  Retrying a cancelled workspace close also keeps the original graceful
  shutdown deadline and reaps the exact stalled child when that deadline expires.
  [Browser deadline tests](../reports/rewrite-browser-status-deadline.log)
  [Browser host process tests](../reports/rewrite-browser-status-host-process.log)
  [Browser workspace close and native subprocess tests](../reports/rewrite-lifecycle-queues-browser-desktop.log)

- The Unix desktop device owns one lazily launched browser host per workspace
  and the child keeps its private profile lock. Repeated requests reuse
  the host, and a cancelled caller leaves an in-flight launch owned by the
  device. Explicit workspace close and device exit reap the child. The
  native E2E fixture verifies reuse and both teardown paths.
  If a resource request observes a failed startup, it retires the startup
  task. A subprocess fixture cancels the first open, reads the failed
  handshake through the resource request, and reopens the same workspace
  slot with a replacement child.
  [Browser host startup recovery](../reports/rewrite-native-recovery-browser.log)

- The Unix desktop can launch the browser-host executable on private inherited
  pipes with an empty environment and an explicit working directory. A bounded
  launch challenge verifies the response, and closing the pipe releases the
  host for reaping. The E2E fixture exercises the actual browser executable.
  Servo, page operations and the platform sandbox remain pending.

- `cargo xtask test-e2e` builds the opt-in native test harness and resolves the
  engine and browser-host executables from Cargo's artifact output. On Unix,
  the fixture launches its own engine, checks the desktop's synchronized epoch
  and peer version, then reaps both children and verifies endpoint removal.
  Exact filters must match a compiled scenario. The native window gate fails
  after workspace startup and browser control shutdown. Presentation and native
  input remain pending.

- Protocol compatibility 56 allows confirmed Stop for shared workspaces. The
  window receives the client count and busy state. The runtime checks the
  membership revision at admission freeze and pauses document edits before
  flushing. A native engine fixture rejects confirmation after a client is
  replaced at the same count and verifies both admitted clients receive the
  durable Stop notice after fresh confirmation.

- Protocol compatibility 55 carries a terminal Stop frame for admitted
  workspace control connections. The runtime publishes it after the durable
  record and the commit reply. Reconnect accepts the notice for the live
  epoch and retains the document projection. The transport tests cover
  multiple observers.

- A desktop window can Start its selected stopped workspace using the
  displayed epoch. Switching selection, closing the window or removing the
  workspace from the sidebar withdraws the action. Local and SSH fixtures
  drive Start through synchronization and history recording.

- Local and selected machine reconnect drivers surface the durable stopped
  epoch when a later dial finds that the runtime has deliberately stopped.
  This covers disconnected observers and lost acknowledgements. The
  document projection remains available and wake hints leave it stopped.

- Native runtimes persist deliberate stop intent before acknowledging it.
  Ordinary local and selected machine reopen report the stopped epoch across desktop restarts.
  Explicit Start matches that epoch and clears the record after restoring
  workspace services. The macOS fixture exercises replay rejection and
  admission rollback when a stop record cannot be stored. The macOS SSH fixture
  exercises machine Stop, saved reopen and explicit Start with the verified build.
  Native WSL and graphical presentation remain pending.

- Unix desktop Stop uses an explicit runtime request. Shared and busy
  workspaces require approval tied to the displayed window
  and runtime epoch. The requester stops reconnecting after an acknowledged
  commit. The macOS fixtures exercise decline, window withdrawal, idle stop,
  approved stop with an active terminal and process reaping.

- The native local workspace exposes Stop under Power, shows the observed
  client count and busy state, and offers Start for a saved stopped workspace.
  A desktop worker test drives cancellation, confirmed Stop and explicit Start
  against a real engine and verifies the replacement's fresh epoch. The signed
  window probe drives those controls with a busy terminal, captures the stopped
  and reopened workspace, then verifies the original engine exited cleanly and
  the replacement removed its socket after a second deliberate Stop.
  [Desktop worker lifecycle evidence](../reports/rewrite-lifecycle-worker-test.log)
  [Signed lifecycle evidence](../reports/native-window/run-b1cf3c365e2189df/runtime-restarted.png)

- Selected machine startup reports an active overlapping workspace from the
  remote registry. The macOS SSH launcher fixture exercises the native bridge
  and read-only diagnostic and verifies a nested open leaves the remote
  runtime namespace and picker history intact. Native WSL and graphical
  presentation remain pending.

- Unix desktop startup reports the active workspace when a selected local
  folder overlaps its root. The runtime still owns registration and endpoint
  admission. The macOS fixture verifies typed refusal before a second process or
  recovery directory and a successful open after the active runtime exits.

- A Unix desktop window can own a pending workspace open before it appears in
  history. First-open trust answers are bound to that open, its connection
  attempt and its observed trust snapshot. The macOS fixture verifies withdrawal,
  replay rejection and continued untrusted use after declining.

- The Unix desktop binds busy-runtime update decisions to the displayed
  workspace window and the runtime's exact pending prompt. The macOS fixture
  verifies that a withdrawn or replayed answer cannot authorize a restart
  and that a fresh approval still upgrades the workspace.
  The native workspace and opening views show the requested build and
  offer Update Workspace Runtime or Not Now. The native worker holds the
  prompt to its owning window, verifies decline and withdrawal, and shows
  restart progress. The two-build worker fixture verifies the actual
  replacement build and new runtime epoch, then stops the owned process.
  Signed on-screen interaction remains pending.
  [Native desktop worker](../reports/rewrite-busy-update-native-worker.log)
  [Two-build feed recovery](../reports/rewrite-busy-update-two-build.log)

- Unix desktop window navigation follows committed sidebar membership,
  preserves valid selections and falls back to a listed workspace or Welcome.
  Request scopes are withdrawn on selection change, workspace removal, window
  close and device exit. The macOS fixtures exercise the device history and
  window owner.

- The Unix desktop workspace owner reopens saved local and prepared machine
  entries and restores sidebar membership after synchronization. It refuses
  forgotten entries, folders that resolve to a different workspace and
  mismatched prepared machines. The macOS fixtures exercise both launch
  paths. At publication it rechecks saved membership under the history lock.
  A real-engine fixture forgets the entry while opening and verifies that
  the withdrawn driver cannot recreate its history or sidebar. The reconnect
  owner keeps document state out of the startup futures by boxing it. The
  saved-open and bundled cold-start fixtures pass on the default test stack.
  Graphical machine-picker wiring remains pending.
  [Saved-open withdrawal](../reports/rewrite-portable-recovery-saved-open-final.log)
  [Bundled cold-start regression](../reports/rewrite-portable-recovery-cold-start-final.log)

- Unix desktop machine opens through the device owner share local recents and
  sidebar order. The native macOS SSH launcher fixture verifies canonical remote
  folders, migration of local-only history and reuse of the history on reopen.
  WSL entries have storage coverage. Native Windows WSL execution and the
  graphical picker remain pending.

- Unix desktop local workspace history records synchronized opens, preserves
  manual sidebar order, and supports closing, restoring and forgetting listed
  workspaces. The macOS composition fixture verifies persisted order, alias
  deduplication and invalid history preservation. The signed macOS picker
  shows open and recently closed local workspaces, and verifies close, reopen,
  and forget while preserving project bytes. A stale Forget cannot remove a
  concurrently reopened row.
  [Signed workspace history evidence](../reports/native-window/run-9a5d84a2e5aef4f2/recent-workspace.png)

- An unreadable workspace history leaves Welcome and fresh local connection
  available. The desktop reports the history error and preserves malformed
  bytes. Saved entries and sidebar-scoped operations require readable
  history. A native test verifies both screens against the signed engine
  fixture.
  [History failure isolation](../reports/rewrite-export-handoff-history.log)

- Unix desktop cold startup can install a bundled signed archive when the device
  has no current selection. The native fixture checks corrupt signature refusal,
  concurrent offline starts, and reuse of the durable selection after the
  original bundle is unavailable. Packaging it in a graphical app remains
  pending.

- Unix desktop device composition loads the durable shell identity and engine
  selection under injected roots. It derives one recovery location per local
  workspace and shares the runtime job host and configured release feed.
  The macOS fixture covers feed-driven upgrade, offline startup, recovery
  identity and reopening the device. The graphical entry point remains pending.

- A Unix desktop feed poller periodically checks a configured signed feed.
  Local workspaces can react to a newly selected build on their existing
  connection through the guarded runtime update path. Production feed
  configuration and graphical application wiring remain pending.

- Unix release tooling prepares an offline signing input for a development,
  beta or stable feed from a fully verified native archive. It verifies the
  resulting signed feed against the exact archive manifest and expected
  channel. Release CI publication and key distribution remain pending.

- Unix desktop release selection can verify a caller-configured development,
  beta or stable feed for its native target. It checks the signed archive
  manifest digest on download and cache reuse. The native fixture exercises
  signature, channel and digest failures, stale selection and guarded upgrade.
  Production endpoints, signing configuration and graphical application wiring
  remain pending.

- Unix desktop archive selection verifies both native artifacts, publishes
  the package and saves the device selection under its pin lock while
  retaining a build-use lease. The native workspace fixture starts with an
  older runtime and exercises shared refusal before upgrading from the
  selected archive. Production feed configuration remains pending.

- Unix desktop cache provisioning authenticates release metadata before
  streaming an archive over HTTPS with a signed size bound. It verifies the
  complete package against pinned assets and publishes it atomically.
  The macOS fixture uses an injected transfer executable. A production
  release feed and application scheduling remain pending.

- Unix desktop archive pruning uses a caller-supplied local package cache.
  It reads the saved current build and pins under the device lock and shares
  archive validation and retirement with the release tooling. The native
  desktop can schedule this maintenance with an injected cache.

- Unix prune tooling can discover archive-installed builds and resume
  interrupted archive cleanup using a local signed package cache. The
  fixture exercises binary-only and archive builds together, including
  current selection, pins, active leases and missing or invalid references.

- Unix archive retirement matches the complete installation against its
  signed package. The operation protects the current build and live leases,
  then unpublishes the build and verifies any remaining files on retry.

- Unix archive installation publishes the complete verified payload in the
  managed installation root. It uses the existing installation lock and
  preserves active build leases. The macOS fixture verifies native probes,
  exact reuse and conflict preservation.

- Unix archive verification checks an externally signed manifest and the
  compressed bytes before decoding. It validates the expected layout,
  pinned assets and embedded engine signature, then probes both executable
  identities in private scratch space.

- Unix engine archive assembly verifies the signed engine, matches the CLI
  build and validates the pinned skill catalog. The macOS fixture checks the
  archived executable bytes, skill licenses, reproducibility and refusal to
  package incomplete or tampered inputs. The production skill catalog
  remains pending.

- Build orchestration can derive a release build ID from a clean committed
  Git tree, Cargo.lock and the bundled asset manifest. Engine and desktop
  build commands can embed this same identity and verify it after compilation.

- Unix engine release preparation stages a native engine, validates its
  compiled artifact and build metadata, and atomically publishes the exact
  manifest and detached signing input. The macOS round trip signs with a
  generated fixture key and installs through native release verification.
  Production signing and publication remain pending.

- Unix headless development runs build and supervise a real engine under a
  fresh private `target/dev/<id>` root. The manifest records the executable,
  runtime metadata and owned child PID. The macOS smoke verifies two native
  runs, targeted stop, refusal to clean a live run, Ctrl-C shutdown and
  per-run cleanup.

- The macOS native development launcher builds and ad-hoc signs Cate inside
  a fresh development run. The supervisor verifies the engine's readiness
  and waits for the desktop to reach the fixture workspace or its trust
  prompt. Stop closes the owned desktop's control pipe so it can quit before
  engine shutdown. The signed fixture checks that targeted stop reaps both
  processes without stopping a separate headless run, Ctrl-C reaps another
  native pair, and clean removes each verified run.
  [Signed development fixture](../reports/rewrite-lifecycle-native-dev.log)

- `cargo xtask dev --native --fresh --watch` uses macOS FSEvents to coalesce
  desktop source changes and prepare a signed replacement. It defers restart
  while the editor reports pending work or an unsaved draft. The supervisor
  keeps a pending restart request and its candidate after a delayed reply
  warning. A native socket-pair fixture verifies that a late acknowledgement
  still authorizes the replacement. The signed smoke
  verifies that a compile failure preserves the running desktop, a successful
  build replaces it on the same engine PID, epoch and socket, and failed
  replacement readiness restores the previous signed app. The probe stops and
  cleans its run. The signed draft fixture renders the unsaved edit after the
  candidate has passed signature verification. The first desktop stays open
  and the file retains its original bytes until Save. The replacement desktop
  then opens on the same live engine and the saved bytes are present.
  [Watch tests](../reports/rewrite-native-watch-unit.log)
  [Delayed restart acknowledgement](../reports/rewrite-owned-transitions-dev.log)
  [Signed watch evidence](../reports/rewrite-native-watch-smoke.log)
  [Signed unsaved draft](../reports/native-watch-draft-lytrftmi/blocked-draft.png)
  [Save and restart evidence](../reports/native-watch-draft-lytrftmi/result.json)

- The Unix picker backend carries the installed bootstrap, SSH prompt scope
  and signed release through folder browsing and remote workspace startup.
  The macOS fixture opens and synchronizes a workspace after the fixture
  feed becomes unavailable.

- The macOS Workspaces view opens an SSH folder picker for an explicit target
  or a saved machine. Same-target hosts use the selected signed engine for
  preparation. The picker opens the displayed canonical folder through a
  window-scoped trust decision. A native worker fixture with an isolated SSH
  command verifies cancellation during browsing, stale picker requests, trust,
  saved reopen and runtime Stop. The signed macOS probe drives a manually
  entered target, canceled browse, saved machine selection, canonical folder
  opening, the restricted trust decision and deliberate socket shutdown.
  The worker also creates a single named child of the displayed directory,
  browses the canonical result, and waits for an explicit choice to open
  it. The worker fixture opens, reopens and stops the exact new child. The
  signed macOS probe creates a child, verifies its canonical path and
  presence in the parent listing, and then explicitly opens and stops the
  original workspace through the same SSH fixture. WSL and cross-platform
  host acceptance remain pending. The machine adapter rejects dot segments,
  repeated separators, and trailing slashes in folder replies for list and
  create operations.
  [Native desktop tests](../reports/rewrite-remote-picker-worker.log)
  [Folder creation worker tests](../reports/rewrite-managed-remote-picker-worker.log)
  [Signed picker evidence](../reports/native-window/run-5c3b29e0eedee124/desktop-remote-picker.json)
  [Canonical machine folder replies](../reports/rewrite-export-handoff-bridge.log)

- The picker can select an exact cross-target engine release from the injected
  `CATE_DESKTOP_SSH_RELEASE_CATALOG`. The existing bootstrap verifies the
  release with the pinned device key and delays fetching the binary until the
  host requests it. The worker fixture simulates a different target and checks
  refusal of an unconfigured target and a wrong signed manifest, successful
  installation and folder listing, and reuse without another binary download.
  Real cross-platform host acceptance and release catalog publication remain
  pending.
  [Cross-target picker tests](../reports/rewrite-cross-target-picker.log)

- First-time Unix machine setup can retrieve signed engine assets through an
  injected HTTPS release source. The desktop verifies the signed metadata
  before provisioning and downloads the binary only when the host requests it.
  The native shell fixture uses a local curl substitute. Production release
  feed configuration and live HTTPS validation remain pending.

- First-time Unix machine setup can identify the native target and provision
  a caller-selected signed engine before browsing or starting a workspace.
  The macOS shell fixture verifies rejected sources, pinned-key enforcement,
  atomic publication, reuse, folder browsing and a real workspace bridge.
  Live SSH authentication and native Windows WSL verification remain pending.

- Unix SSH machine commands reuse an OpenSSH control socket within one
  desktop prompt scope. The owner can close its local master explicitly,
  and OpenSSH retires idle masters after 60 seconds. macOS verification
  covers scope isolation and system OpenSSH control requests against a
  private fixture socket. Live server authentication remains pending.

- The Unix desktop exposes a private SSH askpass port for folder and workspace
  commands. The native helper forwards bounded prompts and replies, and
  withdraws unanswered prompts when its owning SSH process exits. Native
  macOS tests cover confirmation, input and cancellation with synthetic
  answers. System OpenSSH also used the helper to unlock a disposable
  encrypted key. The signed macOS picker now handles host confirmation and
  masked input through the helper. It cancels one scope, authenticates in
  two fresh scopes through an isolated SSH launcher, opens the selected
  folder, and closes all three private scope directories. Live SSH host
  acceptance remains pending.
  [Signed SSH picker gate](../reports/native-window/run-507fb272b2275b07/desktop-remote-picker.json)
  [Prompt scope cleanup](../reports/native-window/run-507fb272b2275b07/remote-ssh-prompt-proof.txt)

- The Unix desktop keeps saved SSH targets and their last synchronized
  workspace folders in private device state. The picker backend remembers
  answering hosts, falls back to machine home for a missing saved folder,
  and explicitly forgets entries. WSL browsing stays outside the saved SSH
  list. Native macOS verification uses signed engine and machine command
  fixtures. Live SSH and WSL verification remain pending.

- The machine adapter accepts a typed SSH alias, user and host, or SSH command
  with the supported port, identity, jump and login options. Parsed targets
  use the same command validation as discovered aliases. Live SSH authentication
  remains pending.

- Machine discovery reads concrete SSH aliases and included config files from
  an injected home and queries an injected WSL executable for distributions.
  Discovered entries feed the machine command builder directly. SSH applies
  the alias configuration when connecting. macOS tests use isolated SSH
  config files and a WSL command fixture. Native picker wiring, Windows
  path verification and the actual WSL executable remain pending.

- The Unix desktop machine folder adapter lists folders and explicitly creates
  folders through the host bootstrap. Native macOS tests cover literal paths,
  canonical aliases, bounded listings, invalid replies and command deadlines
  through a POSIX shell fixture. Native picker wiring and live SSH and WSL
  verification remain pending.

- The Unix desktop can repair an older incompatible machine engine through
  the authenticated bridge. The workspace stays blocked while repair checks
  runtime readiness, stages a signed compatible build, and verifies its fresh
  epoch after restart. Compatible peers block repair. Retaining work requires
  approval bound to the failed connection, observed epoch and signed build.
  Native prompt rendering and live SSH and Windows WSL verification remain pending.

- The Unix machine workspace can automatically update an older compatible
  engine after connecting. Startup loads the signed artifact selection only
  when no runtime is listening. Each older live connection checks the selection
  once. A busy engine offers a one-use approval tied to the connection, epoch
  and requested build. Approval rechecks readiness before staging. Native
  prompts and live SSH and WSL verification remain pending.

- A Unix machine workspace can replace an older idle runtime over its existing
  admitted session. The desktop checks readiness before staging the signed
  replacement and uses the runtime's epoch-bound commit to recheck live
  clients and work. It keeps the recovery journal and confirms the selected
  build in a fresh epoch after restart. Live SSH and Windows WSL verification
  remain pending.

- The Unix desktop machine launcher opens a workspace in the shared document
  session and reconnect driver. Control, document uploads and resource
  downloads use the same framed protocol as a local session. Bulk streams
  and reconnects use an existing-runtime bridge and cannot start or install an
  engine. A native macOS fixture covers a signed start, bulk snapshot download,
  durable edit upload and same-epoch reconnect. The workspace picker and live
  SSH and Windows WSL verification remain pending.

- Desktop machine startup now tries the selected bridge before uploading.
  A dedicated missing-build exit signal triggers one authenticated installer
  command and a fresh bridge under the same startup deadline. Machine command
  construction covers SSH and WSL. Verification uses a real POSIX shell and
  native engine pipes on macOS. Live SSH host authentication and native Windows
  WSL process integration remain pending.

- The Unix desktop can send an exact signed engine to a caller-configured
  machine installer over native pipes. It verifies the local source before
  transmission, checks the reported version and command exit, and owns
  cancellation of the installer. A verified remote install can be reused
  without the local binary. Native credential prompts and Windows WSL runtime
  integration remain pending.

- The Unix machine host can receive a signed engine over stdin and launch that
  selected build through the stdio bridge. The install command verifies the
  signature, native target, digest, and actual build metadata. Reuse skips the
  binary upload, and the bridge reuses a live workspace before resolving its
  selected installation. Native credential prompts and Windows WSL runtime
  integration remain pending.

- Native compatibility 53 adds confirmed repair for a busy incompatible local
  engine. Approval is one-use and bound to the failed connection attempt, the
  observed runtime epoch, and the selected signed build. A compatible client
  joining the runtime still prevents repair. Native tests cover decline,
  approval, child shutdown, and recovery of an unsaved draft.

- Native compatibility 52 adds an idle-only local repair channel. The Unix
  desktop keeps incompatible workspaces blocked, verifies the selected signed
  replacement, and only reports a restart after observing the exact build and
  a fresh epoch. Live compatible clients and retaining work refuse repair.
  Engines without the repair endpoint still require manual recovery.

- Native compatibility 51 adds an explicit confirmed update for a sole busy
  workspace. The Unix desktop session exposes an epoch- and connection-bound
  one-use prompt and validates the same signed target before restart. Native
  tests exercise decline, shared refusal, native child cleanup and dirty-draft
  recovery. Wiring the prompt into a native view remains pending.

- The Unix desktop workspace loop automatically attempts the device-selected
  signed upgrade once per older compatible connection. Shared and busy results
  return the workspace session. Native verification uses an older and a current
  engine with matching protocol compatibility. Native view wiring remains
  pending.

- The Unix desktop startup owner can complete an explicit idle replacement with
  a signed installed engine, retaining the document driver across reconnect and
  checking the requested build and a fresh epoch. Native verification uses two
  real Cargo-built engines with distinct build identities.

- Native compatibility 50 adds an epoch-bound idle update commit. The engine
  rechecks sole admission and active work before ordered shutdown. A native
  test receives the commit reply and reopens the durable workspace at a fresh
  epoch.

- Native compatibility 49 exposes epoch-bound runtime update readiness to
  admitted workspace clients. Native tests observe idle, busy and shared
  states with real sockets, a child process and an open text buffer.

- The Unix workspace startup owner can launch the engine selected in device
  state. It authenticates and verifies the selected installation before a
  cold launch. A ready runtime can be reused without opening the pin store.

- The Unix device store durably records a current engine after verifying the
  native artifact. It can prune using that selection and its pins from one
  locked snapshot. Native tests reject a signed CLI as the current engine
  and verify the valid selection survives reopening.

- The Unix desktop has a device-owned engine pin store with explicit creation,
  atomic updates and a pruning port that holds the pin lock through removal.
  The store rejects corrupt, missing and rebound installation state. Application
  scheduling and settings UI remain pending.

- The Unix `prune-engine-releases` task discovers signed installed builds
  under an injected lease-managed root. It keeps the verified selected build,
  caller-supplied pins and builds with live leases. It reports unverified
  candidates and per-build failures.

- An installed Unix bridge can hold its build-use lease and transfer it to a
  detached engine it starts. Native tests cover retirement while the bridge
  is connected, after bridge exit, and after the engine becomes idle. Remote
  machine orchestration remains pending.

- A verified engine release can retire its unused build from an injected
  lease-managed Unix installation root. Retirement refuses active leases and
  unrecognized installation content, and resumes cleanup after an interrupted
  atomic rename.
  The `retire-engine-release` maintenance command verifies the requested signed
  metadata before applying that operation.

- Managed Unix desktop startup holds a build-use lease through verification
  and transfers it to the detached engine at spawn. A native test checks that
  an independent exclusive acquisition is refused after the launcher hands off
  the running child and succeeds after the engine exits.

- Detached Unix workspace engines log readiness and shutdown by runtime epoch.
  On startup, an active log at or above 5 MiB is moved to one previous
  generation in the owner-private runtime directory. Reconnecting to a live
  runtime leaves its log in place.

- Native compatibility 48 reports expired terminal close receipts separately
  from other document guard failures. The client drops the expired layout
  inverse and can still undo older edits. The native PTY test evicts a closed
  two-terminal window as a group and checks that the rejected undo leaves no
  partial window or consumed edit counter.

- Native compatibility 47 adds recoverable close for detached windows containing
  stateless panels and finished terminals. Undo restores the layout and every
  retained screen together. The four-screen limit applies across closes, and
  eviction removes all screens associated with the oldest close.
  The native reconnect owner can submit undo and redo after a same-runtime
  snapshot fallback caused by peer-only edits.

- Native compatibility 46 adds in-memory undo for explicit recoverable closes
  of finished terminals. Up to four final screens can be reopened under fresh
  session generations. Existing views remain retired. Eligible restored commands
  can explicitly continue into the configured shell. Durable retention and
  rendered controls remain pending.

- Closing a terminal panel now retires its screen views at the session boundary.
  Discovery and new captures stop, and a repeated screen request cannot replay
  its cached update after the close. A new native screen view starts without
  a frame from its predecessor. Loading another scrollback viewport on the
  same screen view can retain its own frame.
  [Native terminal attachment tests](../reports/rewrite-native-export-terminal.log)

- Native compatibility 45 adds undo and redo for closes involving only
  stateless Surface and Canvas panels. History restores detached windows,
  canvas children and available relations without starting work. Session-bearing
  panels and rendered close controls remain pending.

- Native compatibility 44 records panel title changes and relation additions
  and removals in document history. Newer titles and relation records are
  preserved, and an inverse skips a relation whose endpoint was removed.

- Native compatibility 43 records split sizing, panel moves and canvas
  geometry in one layout undo entry. It restores independent fields when
  a peer resize blocks an affected dock and records redo from the actual
  result. Resource lifecycle undo and rendered controls remain pending.

- Native compatibility 42 extends layout undo and redo to batches of panel
  moves. A peer change to any affected dock skips the entire inverse. The
  runtime validates that unselected panels retain their dock layout.

- Native compatibility 41 extends desktop layout history to single-panel
  moves. Undo restores a collapsed split or detached window atomically, checks
  both affected dock roots, and retains peer geometry on surviving canvas nodes.
  Resource lifecycle undo and rendered controls remain pending.

- Native compatibility 40 adds canvas geometry undo and redo to the document
  session. Ordered confirmations identify the fields the client changed.
  The runtime preserves mismatched coordinates and dimensions, and redo is
  based on what undo actually changed. Placement undo and rendered controls
  remain pending.

- The desktop editor session exposes bounded per-buffer undo and redo history.
  It keeps acknowledged entries across reconnects for the same device and
  endpoint, clears redo after a new edit, and drops a buffer's history after
  an uncertain text mutation. Rendered commands and keyboard bindings remain pending.

- Native compatibility 39 lets a connected participant reverse its confirmed
  change and redo by reversing the inverse. Independent peer text survives.
  Inverses require the current revision, reject competing deletion or an
  ambiguous restoration, and survive runtime restart. Editor binding and
  undo-stack presentation remain pending.

- Native compatibility 38 adds case-sensitive literal find and replace to the
  connected editor session. Find returns draft byte ranges. Replace applies one
  or all observed matches in one CRDT change and refuses stale revisions and
  over-budget edits. Rendered find controls and additional search modes remain pending.

- Native compatibility 37 adds runtime three-way text merge. It uses the
  accepted disk base, the observed draft, and a verified current disk capture.
  Independent line edits can merge after restart. Overlap leaves the conflict
  open, and a successful merge changes the draft without writing the file.
  Native Merge Changes submits the displayed conflict version and disk
  digest. It rejects stale retries and refreshes from a new capture after
  acknowledgement. The signed Files gate merges disjoint local and external
  edits into the draft and verifies the external disk bytes remain intact.
  A runtime regression verifies that rewriting an unterminated final line
  merges with an independent append while preserving the accepted external
  file. Seven clean-merge legacy cases now reference verified Rust tests.
  [Signed merge evidence](../reports/native-window/run-fae98a1c2d95f4e3/file-merged.png)
  [Runtime append merge evidence](../reports/rewrite-followup-merge-engine.log)

- Native compatibility 36 lets connected editor sessions overwrite an existing
  Save As destination using the length and digest returned by file preview. The
  runtime checks the destination before publication, protects open buffers at
  the same path or inode, and retains the confirmation in the recovery receipt.
  Native Save As offers a separate review and confirmation for existing
  destinations. The signed Files gate verifies cancellation, refusal after
  an external destination edit, and a successful overwrite after fresh review.
  Compatibility 143 adds the separate create-parents action.
  [Signed overwrite evidence](../reports/native-window/run-c0e2c1e3e3478911/desktop-files.err)

- Editor save reservations cover the currently observed destination inode.
  The native fixture retargets a second buffer through a hard link, verifies
  that both reservation orders block overlapping saves, and checks that
  releasing the reservation leaves the draft available to save.
  [Hard-link save regression](../reports/rewrite-confined-operations-editor-unit.log)
  [Native editor integration tests](../reports/rewrite-confined-operations-editor.log)

- Native compatibility 35 lets connected editor sessions Save As to a new
  workspace path. The receipt binds the destination for exact retries. The
  original buffer keeps its path, draft, and history. The client can open the
  saved file as a distinct buffer after publication or restart reconciliation.
  Create-only saves require an absent destination and an existing parent.

- Native compatibility 34 adds create-only saves for retained text buffers
  whose original path is missing. The client explicitly selects recreation.
  A durable, observed save intent binds the mode, and the staged inode lets
  recovery establish which file was actually published. An existing file or
  symlink is preserved. An open editor now offers Recreate File for an
  observed missing source. The signed Files gate deletes the fixture source,
  verifies that the draft is retained, explicitly recreates it, and
  verifies the accepted receipt and exact saved bytes.
  [Signed recreation evidence](../reports/native-window/run-50dc48734f71d014/file-recreated.png)

- Native compatibility 33 gives admitted desktop sessions paginated discovery
  of retained text buffers. Pages identify dirty and conflicted drafts and
  pending saves by their retained path and buffer ID. A restored draft can be
  captured even when the source file is missing. Continuations are scoped to
  the current runtime epoch. Files exposes these buffers through Recovered
  Drafts. The signed fixture reopens the exact retained Unicode text after a
  runtime restart and confirms the source stays missing until explicit action.
  [Signed recovered draft evidence](../reports/native-window/run-a726710de9cb3fbe/file-recovered-draft.png)

- Native compatibility 32 reconciles open text buffers with disk in bounded
  rotation. Clean buffers adopt file changes, while dirty buffers retain the
  draft and expose the captured conflict. Missing or unavailable files are
  reported through the live head without discarding text. Unchanged reads
  skip checkpoint publication and pending saves retain their write authority.
  A native fixture verifies that a true deletion reports Missing, a dangling
  symlink at the same path reports Unavailable, and a returning regular file
  can be reconciled. The dirty draft and its causal history survive all three
  observations.
  A late participant can open the exact retained draft while a saved intent
  is pending, including after runtime restart. Opening preserves the head,
  pending receipt, and on-disk checkpoint. A peer edit remains fenced until
  reconciliation. The native tests cover an external disk change while the
  save is pending and reopening the persisted draft after restart.
  Desktop Check Save binds the displayed buffer, save operation, and file
  attachment. Replacing the pending save or reconnecting retires queued
  checks. The editor-session tests verify that a delayed capacity response
  cannot revive a retired check or retarget it to another operation.
  Offline sync and additional editor controls remain pending.
  [Native text buffer tests](../reports/rewrite-native-library-editor.log)
  [Pending save participation and recovery](../reports/rewrite-editor-acceptance-buffers.log)
  [Desktop Check Save regressions](../reports/rewrite-update-selection-editor.log)
  [Native pending-save companion test](../reports/rewrite-update-selection-buffer.log)

- Native compatibility 31 adds one live text head watch per admitted desktop
  session. It coalesces metadata, can wait alongside editor work, and ends on
  buffer close or disconnection. A capacity refusal keeps the exact observed
  head and resumes the read-only watch after an exponential delay capped at
  800 ms. A native socket fixture verifies the timer and the retried request.
  An admitted runtime fixture verifies peer edits, metadata-only changes, and
  closure. Verified text bytes still use explicit bulk capture. Offline sync
  remains pending.
  [Editor watch tests](../reports/rewrite-path-editor-unit.log)
  [Native control timer](../reports/rewrite-path-editor-timer.log)
  [Admitted runtime watch](../reports/rewrite-path-editor-runtime.log)

- Native compatibility 30 exposes connected shared-buffer commands over the
  workspace file protocol. Two admitted peers can open the same buffer, edit
  against exact heads, download verified current/external text, resolve a disk
  conflict, and prepare, commit or reconcile a native save across reconnect.
  Version-only peers cannot use the commands. The client core verifies capture
  identity, sizes, hashes and UTF-8. The desktop and reconnect sessions drive
  typed editor commands on their existing control connection, including
  verified bulk captures beside other file reads. Unsent and uncertain writes
  retain the original intent for explicit reconciliation. Participant replica sync, offline edits, and rendered controls remain pending.

- Native save for existing text files binds the current CRDT heads and disk
  baseline to a durable operation. A confined atomic exchange preserves the
  actual preimage until the new baseline is committed. Reconciliation can
  finish a verified exchange after restart, retire uncommitted staging, or
  report that evidence needs review. Receipts prevent a repeated exchange.
  Pending saves freeze owned mutations without discarding participant edits.
  On restart, an admitted identical-byte save with its original inode and
  digest is acknowledged without rewriting the destination. A prepared-only
  intent is abandoned, and an identical-byte replacement inode still requires
  reconciliation.
  Nine new tests exercise native replacement, conflicts, quotas, receipts and
  restart reconciliation. This native save implementation was introduced at compatibility 29.
  Rendered editor controls remain pending.
  [Identical-byte save recovery](../reports/rewrite-owned-transitions-save.log)

- Native file buffers now publish owner-private authenticated full checkpoints
  before state adoption. A lazily created private workspace checkpoint key signs
  the entire registry and each generated CRDT checkpoint. Recovery verifies the
  selected key/context and history/byte admission before CRDT loading; no generic
  wire decoder is introduced. Resource IDs, complete history, active actor,
  disk baseline and captured conflicts survive restart, including deleted files.
  Native discovery/join exposes recovered drafts. Conflicting or uncertain
  publication blocks further writes while snapshots and caller proposals remain
  available. Missing/malformed/tampered registry/key evidence fails startup
  without replacement or fresh defaults. The existing atomic JSON store supplies
  publication sync and external-edit checks. A real child process is killed after
  acknowledged publication and its unsaved text recovers under a fresh runtime.
  Canceled publication waiters retain actual commit/worker ownership. Ten new
  passing tests cover authentication, limits, restart/actor continuity, missing
  files, tampering, blocked publication, cancellation and real process death; one
  ignored child fixture is invoked by its mandatory parent test. Compatibility
  stays 29, with no dependency changes. Full checkpoint cost/RSS, post-rename
  sync fault injection, append journals, client offline journals, key rotation,
  Offline replica synchronization and editor UI remain pending. Authentication
  does not detect rollback by an actor controlling all private files and keys.

- Native file text ownership is composed once by the existing file owner and
  exposed through `LocalRuntime::text_buffers`. Canonical symlink aliases and
  hard links join one buffer; retargeting never redirects existing participants.
  Bounded metadata/link traversal avoids blocking on FIFO canonicalization.
  Explicit participant branches retain current history. Clean external refresh
  edits the same CRDT; dirty conflicts retain current/external text. Resolution
  checks exact current heads and a fresh disk capture before reload, keep or
  supplied merged text. No command writes a file. Per-buffer and aggregate
  limits preserve previous state on rejection; immutable proposals preserve
  caller edits. One actual blocking worker holds endpoint/permit ownership
  through waiter cancellation. Open buffers retain idle runtime work; owner
  shutdown drains native work and surviving handles cannot retain/revive the
  endpoint. Eleven new tests cover these native lifecycle/admission/file semantics,
  including owner closure before an admitted worker acquires its registry lock.
  This foundation was introduced at compatibility 29. Replica synchronization,
  arbitrary wire byte decoding, client offline drafts, new-file save publication,
  watches, selective undo and editing UI remain pending. The private native
  checkpoint path above now preserves accepted drafts across runtime restart.

- Initial collaborative text foundation: pure model identities, causal versions
  and UTF-8 byte splices; a private native Automerge adapter with narrow exports
  handles trusted seeds, local edits, in-memory convergence and immutable generated
  checkpoint recovery with exact actor sequence. Independent visible/edit/history/
  actor/checkpoint limits reject changes without replacing owned state. Ten tests
  cover text contracts, concurrent deletion/insertion, duplicate delivery, actor
  collisions, recovery, admission bounds, compression interoperability and the
  workspace SHA-2 migration. These are foundation tests, not completed legacy
  shared-editor scenarios. Replica synchronization, arbitrary byte admission,
  durable journals/drafts, selective undo and editing UI remain pending. Model and
  client core do not link the native CRDT adapter.
  Automerge's manifest-only backend patch avoids Zlib-only code; its separately
  pinned upstream project MIT notice records the archive's missing notice.
  filedescriptor aligns thiserror/Syn without changing native runtime behavior.
  All five source forks retain strict inventories and exact replay evidence.
  See `reports/text-replica-dependency-inventory.json` and
  `reports/automerge-source-replay.json`.

- Native compatibility 29 exposes command-to-shell continuation through the caller
  API and `cate terminal continue`. Shared metadata requires terminal control;
  read permission alone cannot execute or recover a receipt. Preparation now
  returns a scoped native cursor alongside generation-bound session metadata, so
  control-only callers can construct an observed continuation without reading
  terminal contents. Admission and actual native spawn reauthorize the current
  caller. CLI intent freezes the source and next operation; bounded retries and
  `--request-json` recovery retain the original body without fresh target selection
  or reconnect replay. Unknown results include the original non-secret request
  JSON for review, and typed rejection produces failure status. Source/generation
  changes cannot redirect execution. Ordinary shell launch and continuation share
  startup login readiness; both workspace/caller continuation retry an opt-in
  probe refused before trust, wait for capture and freeze the resulting profile.
  Exact recovery does not run that probe again. Six new tests cover strict source/
  metadata contracts, CLI parsing, native caller reauthorization without RPC
  admission, real control-only API recovery/revocation, actual CLI prepare/
  continue/retry/stop/refusal, and workspace/caller startup capture sequencing.
  Retained history and original command run count remain intact. CTS2 is unchanged;
  no new dependency, worker or socket is added. Broader platform and
  signed continuation interaction remain pending.
  All 627 workspace tests pass with three intentional subprocess ignores. Root
  check/security and normal workspace/engine builds pass. Normal binaries report
  product 2.1.0 / compatibility 29 without a fixture build ID. Builds use two jobs,
  tests use two threads and incremental caches are disabled. Superseded test
  outputs were removed after the suite and the normal binaries were rebuilt.
  Evidence: reports/caller-continuation-summary.json.


- Native compatibility 28 adds explicit continuation from a joined command exit
  into the frozen configured shell. Session generation, source resource/revision,
  eligibility, trust/root/admission and shell availability are checked. Successful
  spawn transfers the owned grid and history to a fresh native terminal ID and
  caller credential; command arguments/environment are never reused. Failed spawn
  leaves the old source untouched, and eight managed screens can transfer without
  needing a ninth slot. The continued shell uses the retained primary grid and
  a fresh escape parser. The real PTY fixture closes and reopens an exited TUI,
  observes its saved modes, then verifies that the new shell displays its first
  output after an unfinished OSC, keeps the old primary history, and starts
  with normal keyboard, mouse and paste modes.
  [Restored TUI continuation](../reports/rewrite-lifecycle-restored-final.log)
  [Continuation and real CLI fixtures](../reports/rewrite-lifecycle-terminal-final.log)
  [Continuation worker fixtures](../reports/rewrite-lifecycle-worker-final.log)
  [Workspace check and pinned dependency audits](../reports/rewrite-lifecycle-check.log)
  Regular configured shell exits and the continued shell's
  exit remain ineligible. Session-scoped exact receipts survive observer cancellation;
  pending continuation participates in stop/removal guards and actual worker
  completion adopts or stops the child. Separate checked operation heads and shared
  client lifecycle retry/recovery preserve the exact source without automatic replay
  after reconnect. Desktop/reconnect ports use existing connections. Seven new tests
  cover strict contracts, pure retries/recovery, real worker cancellation/stop/
  retirement, real shared-client history preservation/fresh credentials/no rerun,
  trust/stale/spawn failures, full managed-screen capacity and normal shell exit.
  CTS2 remains unchanged; no new dependency, worker or command wrapper is added.
  The desktop offers Continue in Shell for a settled final frame from an
  eligible command. The worker checks the selected panel, attachment,
  displayed cursor, and operation. On an uncertain result the view offers
  an explicit retry through the shared receipt. Native canvas tests
  reject retired attachments and unsettled or displaced frames. Real PTY
  tests verify retained history and fresh shell output after a TUI exit.
  Signed macOS interaction remains pending.
  [Desktop continuation guard](../reports/rewrite-shell-continue-canvas-final.log)
  [Restored command and fresh shell](../reports/rewrite-shell-continue-pty.log)
  [Shared client continuation](../reports/rewrite-shell-continue-shared.log)
  The desktop terminal view fixture drives the existing guarded action
  through a private engine. It refuses a stale revision, observes the new
  terminal and old output, and verifies the initial command ran once.
  [Desktop view and real PTY](../reports/rewrite-shell-parity-desktop-verified.log)
  The new `cargo xtask test-native --desktop-terminal-continue <app>`
  fixture seeds an exited command through the production engine and uses
  signed Accessibility actions for continuation and input. The production
  producer reached a continuable exit after one command execution. The
  Swift helper compiled with warnings denied and passed its sampler.
  Console preflight reported a locked screen and asleep display, so the
  full signed interaction remains pending.
  [Private command producer](../reports/rewrite-continue-producer-native.log)
  [Swift sampler](../reports/rewrite-continue-swift-sampler.log)
  [Console preflight](../reports/rewrite-continue-swift-console.log)
  All 621 workspace tests pass with three intentional subprocess ignores. Root
  check/security and normal workspace/engine builds pass. Normal binaries report
  product 2.1.0 / compatibility 28 without a fixture build ID. Builds use two jobs,
  tests use two threads and incremental caches are disabled. Superseded test
  outputs were removed after the suite and the normal binaries were rebuilt.
  Evidence: reports/terminal-continuation-summary.json.


- Native compatibility 27 adds literal search across all retained terminal cells
  on the existing native worker. A bounded streaming prefix matcher preserves
  combining/wide-cell coordinates, joins soft wraps, stops at hard breaks and
  finds next/previous matches with wraparound. Queries are case insensitive by
  default through Unicode scalar lowercase, with explicit case-sensitive mode;
  Unicode normalization and regex interpretation are not applied. Replies contain
  revision-bound inclusive cell coordinates, not copied history. One scoped busy
  guard/latest receipt survives async cancellation and preserves exact retries
  after output. Fresh stale observations fail. The pure client owns one explicit
  search/result, bounded cancellation, deadline completion and no reconnect replay.
  Shared desktop/reconnect ports route it on existing control connections; helpers
  reject stale highlights/navigation and compute a history offset only for the
  current native revision and actual retained bounds. Eight new tests cover strict
  contracts, cancellation/scope, Unicode/wrap/eviction/alternate-screen semantics,
  real history search-to-copy/navigation with independent file traffic, exact
  receipts and joined-exit search without restarting a child. CTS2 is unchanged;
  no new dependency, worker or second history text buffer is introduced. Graphical
  search controls/highlights, selection/clipboard UI, stable anchors during output
  and native rendered verification remain pending.
  All 614 workspace tests pass with three intentional subprocess ignores. Root
  check/security and normal workspace/engine builds pass. Normal binaries report
  product 2.1.0 / compatibility 27 without a fixture build ID. Builds use two jobs,
  tests use two threads, and incremental caches are disabled. Superseded test
  outputs were removed after the suite and the normal binaries were rebuilt.
  Evidence: reports/terminal-search-summary.json.


- Native compatibility 26 adds explicit terminal text copying over retained grid
  rows. Source epoch/revision/resource and actual row/column bounds are checked
  on the existing native worker; pinned parser conversion preserves wide and
  combining text, tabs, wrapped lines, rectangles and whole-line selection.
  A bounded 2 MiB UTF-8 capture uses the existing scoped bulk registry, with
  exact request/descriptor replies, one latest receipt and explicit release.
  Successful captures remain immutable after later output; stale fresh requests
  fail, and copying joined-exit history does not restart the child. The pure
  client owns timed exact retries, digest/length/UTF-8 verification, cancellation
  drain and release cleanup; it never replays copying after reconnect. Shared
  session/reconnect ports route requests and transfers beside document/file/
  screen traffic on the existing connection. Anchors can span viewports only at
  the same native revision. No runtime/core clipboard access, global terminal
  selection state, new worker or dependency is introduced. Ten new tests cover
  strict contracts, anchors, verification/cancellation, parser selection semantics
  and real PTY history/scope/receipt/exit paths. CTS2 remains unchanged. The
  desktop now supports drag selection and explicit Copy Selection or Command-C,
  with Shift-drag available when the application requests mouse reports. Four
  shell state tests verify selection and stale-copy fencing without using the
  system clipboard. A real PTY fixture verifies revision-bound text capture.
  Double-click selects words across visible soft wraps, and dragging from a
  double-click extends by whole words. The selection fixture exercises wide
  glyphs, combining text, separator cells, hard row breaks, and reverse drag.
  Triple-click selects logical lines and drag extends in whole-line units.
  The native adapter tests cover visible wraps, viewport boundaries and
  reverse line selection. Copy uses the revision-bound terminal line intent.
  Physical clipboard verification and stable anchors during output remain
  pending.
  [Terminal copy evidence](../reports/rewrite-interaction-terminal-copy-engine.log)
  [Terminal word selection tests](../reports/rewrite-terminal-word-selection.log)
  [Native terminal line selection](../reports/rewrite-lifecycle-queues-terminal.log)
  [Retained row copying](../reports/rewrite-lifecycle-queues-terminal-copy.log)
  [Signed PTY input, Fit Terminal, scrollback and Find regression](../reports/native-window/run-c6f80ddcf2d23856/desktop-terminal.json)

- The macOS terminal uses Command-click to open a visible OSC 8 HTTP or
  HTTPS link. It checks the current screen revision and the link under both
  pointer endpoints. Adapter tests cover wide-glyph cells, mismatched links,
  and blocked URL forms, including credentials and local file links. Literal
  loopback, mapped IPv6, localhost names and lookups with a loopback answer
  go to the workspace Browser panel. One resolver slot per desktop view
  stays charged until the native lookup returns. Timeout, resolver failure
  and a replaced terminal suppress dispatch. The system browser opens other
  destinations using the original address. The on-screen click path still
  needs acceptance.
  [Terminal hyperlink tests](../reports/rewrite-native-terminal-links.log)
  [Workspace link routing and paired key releases](../reports/rewrite-browser-tabs-terminal-native.log)
  [Terminal DNS limits and source retirement](../reports/rewrite-link-routing-desktop.log)
  Kitty releases use the press modifiers to determine whether a release is
  due and the current modifiers for its encoded bytes. Tests cover releasing
  Ctrl before the character and adding Ctrl after a plain press.
  [Terminal encoder tests](../reports/rewrite-browser-tabs-terminal-client.log)
  The regression also exposed upstream wide-character input overrunning a valid
  one-column grid. A minimal pinned alacritty_terminal 0.26.0 source patch keeps
  the scalar in the sole cell without a second spacer; narrowing existing wide
  cells collapses spacer footprints before reflow and remaps the cursor. Original
  Unicode survives shrinking and growing the grid.
  Exact archive/patch replay and all 210 retained source/license files are verified.
  Root setup/check now verify three source forks, without new dependency versions
  or security/license exceptions. Evidence: reports/terminal-copy-parser-source-replay.json.
  The existing real CLI shell fixture now waits for its complete output before
  requesting stop, so joined-stop assertions do not race a partially written file.
  All 606 workspace tests pass with three intentional subprocess ignores. Root
  check/security and normal workspace/engine builds pass; normal binaries report
  product 2.1.0 / compatibility 26 without a fixture build ID. Builds use two jobs,
  tests use two threads and incremental caches are disabled. Old intermediate
  caches and superseded development outputs were removed after the tests; the
  normal binaries were rebuilt afterwards.
  Evidence: reports/terminal-copy-summary.json.


- Native compatibility 25 adds per-view terminal scrollback on the existing screen
  feed. Requests bind an immutable bounded history offset to a remote view; the
  existing worker copies one authoritative viewport without changing the shared
  grid, size or cursor. Effective offsets clamp to retained history and zero on
  alternate screens. Format 2 / CTS2 cursors include the effective offset; deltas
  remain within one viewport, and old-format decoding is rejected. History carets
  are hidden; history mouse cells cannot become live application coordinates.
  The shared client keeps a stable local view while canceling old work, closing
  its remote feed and opening the latest coalesced offset under a fresh remote ID.
  Downloads also bind that remote ID, including when descriptors/bytes coincide.
  Eight views can scroll without a ninth client slot. Shared desktop session and
  reconnect ports carry changes on the existing connection; retained exit history
  can be read without restarting a child. Eight new tests cover schema/binary
  bounds, projection isolation, stale downloads, coalescing/capacity, cursor/input
  scope, actual eight-view scrolling and joined-exit history, plus native immutable
  feed receipts. Physical scroll/selection UI, full-history search, content anchoring
  under eviction and shipping performance/native rendered gates remain pending.
  All 596 workspace tests pass with three intentional subprocess ignores; root
  check/security and normal builds pass. Normal binaries report product 2.1.0 /
  compatibility 25 without a fixture build ID. Builds use two jobs and no
  incremental cache entries remain.
  Evidence: reports/scrollback-summary.json.

- An admitted PTY fixture verifies that the requested launch history cap
  evicts the oldest rows in order. It closes the only view, adds output
  while detached, and reopens the same live child with the exact bounded
  history.
  [Configured scrollback and remount fixture](../reports/rewrite-library-live-scrollback.log)

- Compatibility 162 adds the durable workspace scrollback override and its
  desktop reconnect port. The runtime applies it to existing and new
  terminal screens within each viewport's cell and wire budgets. The
  admitted PTY test grows and clears the override from two clients, checks
  exact retained rows and the same child, and reads back the saved value
  after restart. Screen tests cover resize and the alternate screen.
  [Workspace scrollback PTY and restart fixture](../reports/rewrite-workspace-scrollback-pty-final.log)
  [Terminal screen tests](../reports/rewrite-workspace-scrollback-screen-final.log)
  [Terminal continuation tests](../reports/rewrite-workspace-scrollback-continuation.log)

- Desktop Terminal Settings reads and updates the shared workspace
  scrollback override, with an explicit reset to each terminal's launch
  default. The worker fixture verifies apply, reset, and isolation from
  requests addressed to another workspace. A two-client fixture verifies
  conflicts on stale revisions and epochs, and confirms persistence of the
  override and reset across restarts. The signed terminal helper compiles
  with apply, reset, and same-shell assertions. The graphical run remains
  pending on the locked Mac console.
  [Desktop suite](../reports/rewrite-scrollback-control-desktop-final.log)
  [Two-client scrollback settings fixture](../reports/rewrite-scrollback-control-connected.log)
  [Console preflight](../reports/rewrite-scrollback-control-console.log)


- Shared terminal mouse input now uses the existing explicit view-input boundary.
  Normal click, drag and any-motion modes encode press/release, cell motion and
  normalized wheel steps using legacy bytes, UTF-8 or SGR. Grid coordinates are
  checked against the exact observed frame before queue admission, with explicit
  legacy/UTF-8 range failures and no wrapping or clamping. SGR identifies the
  released button; extra buttons 8..11 and xterm modifiers have bounded encodings.
  Disabled mouse/unsupported motion emits no intent. Alternate-screen vertical
  wheel steps can reuse cursor/keyboard modes when alternate scroll is enabled.
  Encoded bytes retain existing accepted-prefix, stale/closed-view and reconnect
  rules. Eight new tests cover format/range/mode behavior, modifiers, grid bounds,
  queue stability, parser mode projection and actual received bytes on four real
  PTYs through the shared desktop connection. No new protocol, dependencies,
  workers or sockets are added; compatibility remains 24. Physical pointer/
  gesture adapters, rendered selection/scrollback, pixel/highlight/X10-only
  tracking and native rendered mouse verification remain pending.
  All 588 workspace tests pass with three intentional subprocess ignores; root
  check/security and normal builds pass. Normal binaries retain product 2.1.0 /
  compatibility 24 without a fixture build ID. Builds use two jobs and disable
  incremental caches for this run after the requested cleanup.
  Evidence: reports/mouse-input-summary.json.


- Shared terminal input now encodes explicit key/text/paste/focus events in the
  UI-free client. It uses authoritative xterm cursor/keypad/bracketed-paste/focus
  modes and all five Kitty keyboard enhancements, including modifiers, alternate
  identities, repeat/release and associated Unicode text. Committed text remains
  distinct from sanitized, CR-normalized paste; no clipboard/native state is read.
  Every encoded intent fits the existing 16 KiB input bound. Desktop session and
  reconnect routing require a live screen and its exact observed cursor, then use
  the existing accepted-prefix queue so retries never re-encode changed modes.
  Closing a view preserves its frame for display but immediately refuses input.
  The macOS shell routes Command-V from the focused writable terminal into
  the bounded paste encoder. Adapter tests cover text extraction, control
  removal, CR normalization, and bracketed paste using the active mode.
  [Terminal paste tests](../reports/rewrite-terminal-paste.log)
  The native desktop adapter queues negotiated Kitty releases for matched
  presses in the same live terminal. Focus loss, mode change, and terminal
  replacement retire held press state. Adapter tests cover this routing.
  Native key-down, key-up, and paste share the same focused terminal check.
  The canvas fixture rejects a replacement frame and an open prompt queue
  and verifies exact Kitty press and release bytes in settled scrollback.
  The shared connection fixture verifies the exact encoded press and release
  bytes on a real PTY. The signed macOS keyboard fixture posts a native
  Control-C key-down and key-up and verifies the negotiated pair on its PTY.
  [Native key adapter tests](../reports/rewrite-scoped-terminal-ui.log)
  [PTY input bytes](../reports/rewrite-scoped-terminal-pty.log)
  [Signed OS keyboard delivery](../reports/native-window/run-475d93565e17a3ae/desktop-terminal-keyboard.json)
  [Native canvas keyboard authority](../reports/rewrite-native-boundaries-terminal.log)
  Focused macOS terminals in legacy keyboard mode recognize seven
  Command and Option line-editing chords. The desktop adapter tests check
  their exact shell bytes, focus and modifier boundaries, and negotiated
  Kitty physical key handling. On-screen chord verification remains pending.
  [Terminal line-editing tests](../reports/rewrite-parallel-desktop-fixture.log)
  Applications that enable xterm focus reporting now receive focused canvas
  transitions through the same terminal input path. The canvas tests verify
  exact focus-in and focus-out bytes, pane switching, scrollback cursor
  changes, and replacement sessions. On-screen focus delivery to a PTY
  remains pending.
  [Canvas focus tests](../reports/rewrite-independent-terminal-focus.log)
  Kitty negotiation is enabled in the existing parser, with engine-owned queries
  and independent main/alternate mode stacks. Nine new tests cover legacy and
  negotiated encoding, flag combinations, bounds, stale/closed views, exact queue
  retries and actual legacy/Kitty child PTYs on the shared desktop connection.
  Wire compatibility remains 24. Physical key/IME adapters, native rendered input,
  selection/search and complete terminal UI remain pending.
  All 580 workspace tests pass with three intentional subprocess ignores;
  root/security checks and normal builds pass. Normal metadata stays at product
  2.1.0 / compatibility 24 without a fixture build ID.
  Evidence: reports/input-encoding-summary.json.


- Native compatibility 24 adds metadata-only login status/capture through workspace
  and caller RPCs, CLI `terminal login-status` / `capture-login`, and final capture
  summaries on configured shell receipts. Strict commands accept an injected
  absolute UTF-8 environment dumper and bounded timeout, never environment values.
  Read or control permits status; capture rechecks control for every receipt and
  again on the actual native worker. CLI polls one exact request without reconnect
  replay. Standalone `--login-environment-program` admits startup capture without
  waiting behind login scripts for readiness. If initially untrusted, capture
  retries only on explicit shell intent after trust grant; trust grant alone
  executes nothing. The shared desktop lifecycle waits for capture before shell
  mapping and validates the final summary; failures preserve the explicit profile.
  Nine new tests cover strict metadata, shared-client validation, worker caller
  reauthorization, real API/CLI receipts, shared desktop sequencing and standalone
  startup with injected HOME/login files. Evidence: reports/login-wire-summary.json.
  Root check/security and normal builds pass; all 571 tests pass, with three
  intentional subprocess entry-point ignores. Normal artifacts retain product
  2.1.0, compatibility 24 and no fixture build ID.
  General settings/capture UI, account discovery, fish/Windows adapters, wider
  contributors, installed launchers and rendered terminal flows remain pending.


- Native login-environment capture now uses a bounded nonblocking stdout pipe
  in the existing trusted process registry. Pipe setup occurs before fork; one
  worker pumps bounded reads, keeps activity through child and pipe completion,
  and commits callbacks only after joined exit. Eight-second / 64 KiB limits,
  overflow, cancellation, shutdown and trust revocation retain actual cleanup.
  Explicit terminal capture owns one checked head/latest request-summary and the
  probe lease across canceled observers. Pre-admission capacity restores the head;
  pending capture blocks shell mapping, and any mapped shell intent seals the
  profile environment against later capture. Framed NUL parsing excludes login
  banners, validates UTF-8/unique names/nonempty PATH and merges atomically while
  preserving runtime HOME/SHELL/TERM and credential names. Values stay private in
  memory; neither metadata, persistence nor the service environment receives them.
  Eight new tests cover parsing/merge, cancellation/adoption, admission rollback,
  inherited-output lifetime, injected login files, distinct failure limits and
  joined revocation.
  This is a native owner port, with wire compatibility unchanged at 23. Capture
  RPC/API/CLI, startup sequencing, fish/Windows adapters, account discovery and
  wider environment contributors remain pending. Root check/security and normal
  builds pass; all 562 tests pass with three intentional subprocess entry-point
  ignores. Normal binaries retain compatibility 23 and no fixture build ID.
  Evidence: reports/login-capture-summary.json.

- Native compatibility 23 exposes frozen shell metadata and session-owned launch
  through workspace `terminal.shellProfile` / `terminal.shell`, caller
  `api.terminal.shell.profile` / `api.terminal.shell`, and `cate terminal
  shell-profile` / `shell`. Requests cannot override profile command/environment;
  metadata omits HOME, arguments and environment. Read and control grants remain
  independent, including current authorization for cached shell receipts and
  actual native spawn reauthorization. CLI prepares once and retains its bound
  request without reconnect replay. Standalone `serve` accepts explicit `--shell`,
  `--shell-home`, repeated `--shell-arg` / `--shell-env` and optional terminal type;
  HOME is required and no service/account environment is consulted or changed.
  The shared pure session client and native desktop routing carry shell intent,
  validate scope and metadata, and retain uncertain work for explicit recovery on
  the existing bounded lifecycle lane. Ten new tests cover strict protocol,
  client retry/recovery, real API/CLI and shared desktop connections, and actual
  standalone engine startup/launch/stop. Existing direct native authorization
  coverage also exercises configured shells, and unconfigured workspace metadata
  is explicit. Evidence: reports/shell-wire-summary.json. Settings/profile mutation,
  account discovery, login capture, continuation, installed launchers and rendered
  shell/profile flows remain pending. Root check/security and normal builds pass;
  all 554 tests pass with three intentional subprocess entry-point ignores.
  Normal artifacts report compatibility 23 and no fixture build ID.

- The native runtime can compose an explicitly injected terminal shell profile.
  It checks bounded preferred/fallback candidates against actual regular-file
  and effective-execute access, reports fallback/rejection metadata and freezes
  selection before session ownership starts. HOME, SHELL and TERM derive from
  explicit input; no ambient shell, account or login environment is consulted.
  Foreign Electron/npm/login-capture variables are removed and reserved runtime
  names cannot be overridden. Shell launch reuses the existing generation/head,
  receipt, trust/root, native adoption and joined-stop owners. Restore and profile
  inspection start no resource; missing configuration fails explicitly. Three
  resolver tests and two native runtime tests cover candidate access, bounded and
  private input, frozen selection, isolated real shell environment/input/exit and
  unconfigured refusal. This is a native composition port; shell profile API/UI
  settings, default-account discovery, login capture, continuation, worktree cwd
  and installed launchers remain pending. Root check/security and normal builds
  pass; all 544 tests pass with three intentional subprocess entry-point ignores.
  Normal binaries retain compatibility 22 and no fixture build ID.
  Evidence: reports/shell-profile-summary.json.

- Native compatibility 22 adds `api.terminal.prepare`, `api.terminal.launch` and
  `api.terminal.stop`, composed as `cate terminal prepare`, `launch` and `stop`.
  Control-only preparation returns a bound session generation and lifecycle
  operation heads without exposing titles, screen contents or environment.
  Launch/stop reuse the actual session owner and its existing exact receipts;
  explicit absolute commands, arguments, environment and initial dimensions are
  bounded and inherit no service/account environment. Native spawn reauthorizes
  the initiating live credential and terminal control policy before execution;
  canceled observers keep resource adoption and receipts on the native worker.
  Stop authorizes and applies its operation on that worker using actual status,
  refuses live work without discard, and distinguishes pending from joined exit.
  Exact requests remain generation-bound across retries; policy denial applies
  even to cached launches. CLI launch accepts repeated `--arg` / `--env`, explicit
  initial dimensions and bounded history; stop polls the exact accepted operation
  with a deadline and never reconnects to replay unknown work. A stopped launch
  fence resumes its existing stop receipt without advancing the head. Six new tests
  cover preparation/catalog contracts, native spawn authority independent of RPC,
  real caller/API launch/stop and the Cargo CLI launching/stopping another PTY.
  Root check/security and normal builds pass; all 539 tests pass with three
  intentional subprocess entry-point ignores. Both normal binaries report
  compatibility 22 and no fixture build ID. Evidence is recorded in
  reports/caller-lifecycle-summary.json. Shell/login and
  worktree cwd resolution, continuation, installed launchers, agent/provider TUIs
  and rendered lifecycle/settings flows remain pending.

- Native compatibility 21 adds `api.terminal.inspect`, `api.terminal.cursor` and
  `api.terminal.control`, composed as `cate terminal inspect`, `cursor`, `send`
  and `resize`. Terminal-only resolution binds the actual epoch/panel/generation
  and native terminal ID before admission. All input and resize uses the existing
  native worker and PTY; the actual worker rechecks live caller/target gates,
  trust/root/policy, sticky revision and current child state. A caller-owned
  sequence and latest exact request/result survive socket replacement, including
  typed target rejections. Capacity failures before admission consume no sequence.
  Input receipts report actual accepted byte prefixes. The CLI owns any suffix,
  pins it to the first resource generation, bounds zero-progress/retries/deadlines
  and reports confirmed progress plus uncertainty without replay on reconnect.
  Inspection returns bounded session and native metadata, without granting a
  screen/bulk session or changing dimensions. Independent terminal read/control
  permissions apply, including authorization of cached mutations. Four new tests
  cover wire bounds and receipt scopes, actual PTY Unicode input/reconnect/
  replacement/resize/policy, and the Cargo CLI controlling another owned PTY,
  including a 16 KiB Unicode send. Validation evidence is recorded in
  reports/caller-terminal-summary.json. Root check/security and normal builds
  pass; all 533 tests pass with three intentional subprocess entry-point ignores.
  Normal metadata reports compatibility 21 and no fixture build ID.
  Caller launch/stop is covered above. Shell resolution, wider APIs, settings UI
  and rendered terminal flows remain pending.

- Native compatibility 20 adds `api.panel`, `api.target` and `api.target.change`,
  composed as `cate panels get`, `current` and `target`. Explicit exact ID/prefix,
  caller sticky state, containing dock stack, recent active focus and unique
  eligibility resolve deterministically with optional kind filtering. Missing,
  wrong-kind and ambiguous intent is explicit and bounded; stale sticky state
  never redirects silently. Real presence owns focus order/30-second recency,
  ignores focus transfers without activity and removes disconnected observations.
  Each real credential entry owns one transient sticky logical ID, revision and
  latest exact receipt. CAS updates survive socket loss and completed rejections
  consume a receipt while preserving selection. Per-area read OR control observes
  own cursor, content requires read, and writes require control. No selection is
  persisted or client focus changed. CLI arguments/formats use shared metadata,
  mutation retries retain the exact body on the current connection, and uncertain
  changes require inspection of current state. Nine new pure/owner/native tests
  cover the rules; actual PTY CLI and separate-engine tests now set, inspect,
  override, reject and clear selections. Terminal input/resize generation binding
  is covered above; broader APIs and rendered selection/UI remain pending.
  Root check/security and normal builds pass; all 529 tests pass with three
  intentional subprocess entry-point ignores. Evidence: reports/panel-targeting-summary.json.

- Native compatibility 19 adds distinct per-PTY caller hellos and API-only local
  admission, with live token/trust/root/policy checks on every external request.
  Caller connections register no device or workspace/bulk session and cannot call
  document, terminal or CLI-policy workspace methods. Durable `cli.snapshot` /
  `cli.change` settings default to disabled master access, independent area read/
  control settings and password/skill opt-ins. Epoch/revision compare-and-set,
  exact last-change retry, real worker ownership across cancellation, strict
  storage evidence and fail-closed exhaustion are implemented. Corrupt CLI policy
  blocks caller access without granting trust, repairing files or stopping PTYs.
  The shared external catalog drives `cate panels list` help/parsing and declares
  its area/read access, no target, timeout and output format. It reads real document
  pages with visible cursors and validates bounded typed replies; it starts no
  runtime. Actual CLI processes run inside isolated session PTYs using inherited
  fresh credentials. Host version remains path-free and `serve` refuses Cate PTY
  context. Eight new tests cover pure contracts, stream negotiation, native policy
  ownership, live authorization, persistence and actual CLI use; the separate
  engine executable test also invokes the real Cargo CLI before input/screen/stop.
  Panel targeting is covered above. Additional API areas/resource mutations,
  rendered policy UI, general settings
  registry, stable launchers and sharing remain pending. No external package or
  security exception was added. Root check/security and normal builds pass; the
  full suite passes 520 tests with three intentional subprocess entry-point ignores.
  Evidence: reports/caller-api-summary.json.

- Session-owned PTYs now receive the actual injected CATE_SOCKET and fresh
  256-bit CATE_TOKEN values from the serialized native worker. Stale native-port
  values are replaced; wire launch requests still reject caller-supplied values.
  The actual child entry retains only a domain-separated digest and its live
  epoch/panel/generation gate. Native caller authentication rechecks trust storage,
  root identity and actual child exit; stopping, removal, revocation and shutdown
  fail closed. Tokens are absent from receipts/catalogs, never persisted by production
  code, and redacted in the portable secret type's debug/error output. The owned
  token string clears on drop; OS/environment copies are not covered by that claim.
  Four real PTY tests cover fresh/scoped tokens, stale environment replacement,
  isolation, exit/stop/removal/restart, trust/root/storage refusal, raw-port absence
  and failed start/environment cleanup. The separate-executable lifecycle child
  verifies a canonical token and exact endpoint without publishing the token.
  One pure token contract test covers bounded canonical encoding and redaction.
  No wire version or new external package was introduced; the pure token value
  reuses pinned Zeroize 1.9.2. External caller hello/admission, CLI master/area/extra
  policy settings, API router and panel-list dispatch are covered above; other
  external operations remain pending. The credential phase alone did not enable
  external CLI calls. Evidence: reports/pty-credentials-summary.json.
  Failed-start coverage also exposed and fixed the pinned PTY adapter closing
  Rust's exec-error pipe. Non-stdio descriptors are now marked close-on-exec;
  missing and non-executable commands return real spawn errors. A direct native
  regression and exact vendor patch replay cover the fix, with the MIT notice
  unchanged. Replay: reports/pty-credentials-source-replay.json. Root check/security
  and normal builds pass; the full suite passes 512 tests with three intentional
  subprocess entry-point ignores.

- Portable terminal session lifecycle ownership is composed through the public
  native session and reconnect driver. One explicit launch/stop intent or unread
  result, one catalog and one retry timer stay bounded. Exact retries preserve
  operation identity; pending stops poll to real joined exit. Cancellation and
  disconnect preserve uncertain outcomes and one in-memory recovery body.
  Reconnect never replays mutations automatically: explicit recovery first checks
  a fresh epoch/panel/generation catalog and refuses superseded operations. Busy
  replies preserve uncertainty because a shared operation may already be running.
  Eight pure tests cover scope, retries, cancellation, bounded results, malformed
  replies and exhaustion. Two socket fixtures verify absolute timers through
  canceled steps and distinct lifecycle deadlines. A real PTY test launches through
  the desktop adapter, delivers Unicode input, reads screen/file traffic, then
  disconnects and explicitly recovers an accepted stop to joined exit proof and
  retained final screen. Rendered confirmations, shell/login resolution and CLI
  credentials remain pending. Root check/security and normal builds pass; all
  506 tests pass (three intentional subprocess entry-point ignores). Evidence:
  reports/session-client-summary.json.

- Native compatibility 18 adds admitted `terminal.sessions`, `terminal.launch`
  and `terminal.stop`. Session catalogs expose generation keys and completed
  launch/accepted stop operation heads without command or environment data.
  Explicit absolute commands use bounded arguments/environment, initial size,
  history and palette; they inherit no environment and reject supplied stale
  CATE_SOCKET/CATE_TOKEN values. Session-owned latest receipts survive canceled
  observers and socket disconnects. Busy native admission restores the prior
  launch receipt/head; completed rejection consumes an operation. Stop distinguishes
  pending, no-process, discard-required and actual joined exit, retaining the final
  screen until document close. Native tests cover exact retries, trust, scope,
  cancellation, pre-admission fences, late work and rollback. A separate engine
  executable test launches a bounded real controlling-PTY child, verifies Unicode
  input and binary screen reconstruction, then polls joined stop proof. Unimplemented
  checkout bindings fail explicitly rather than launching in the wrong root. No new
  dependency was added. Client lifecycle composition is covered above; shell/login resolution,
  per-PTY CLI credentials, rendered UI and shipping acceptance remain pending.
  Root check/security and normal builds pass; the full suite passes 495 tests
  (three intentional subprocess entry-point ignores). Evidence:
  reports/session-rpc-summary.json.


- Actual terminal panel ownership is now composed into normal engine boot.
  Terminal definitions are registered with a bounded 64-session runtime owner;
  restore creates idle metadata and never launches programs. Explicit native
  launches adopt process leases on the actual serialized worker, independently
  of canceled observers. Document resource preparation follows all candidate
  validation/size checks and returns abortable reservations; accepted commit
  preserves unchanged sessions and fences/retire removed or replaced sessions.
  Starting/uncompleted terminals require discard; fully joined/drained terminals
  can close without it. Generation keys fence stale starts, and canceled work
  keeps native accounting through actual cleanup. A separate cleanup flag avoids
  losing retirement when a zero-activity watch update was already consumed.
  Oversized restored session sets remain explicitly unavailable and support
  staged reduction without truncation. Native tests cover reservation abort,
  late adoption, discard/replacement, final screen cleanup, limits and restore.
  A separate root lifetime token fences surviving handles and releases the
  endpoint on emergency unserved-runtime drop.
  Separate-executable coverage verifies advertised terminal guards, terminal
  document creation and restart without execution. Session mapping/start/stop
  RPCs are covered above; shell resolution, CLI tokens, restore policy and UI
  remain pending.
  Root check/security and normal builds pass; 488 tests pass with two intentional
  ignores. Evidence: reports/terminal-sessions-summary.json.


- The portable terminal controller and native shared session now compose explicit
  discovery, input and resize with the admitted runtime ports. Nine core tests
  cover prefix/sequence correctness, exact retry/cancel, bounded zero acceptance,
  64 KiB input and sixteen reserved intent/result slots, typed rejection,
  discovery isolation, malformed data and reconnect fencing. Two native transport
  fixtures prove absolute busy/backpressure timers across canceled steps and
  independent command deadlines with retained document evidence. A real runtime
  and controlling PTY test discovers the terminal, sends Unicode input, resizes,
  consumes its screen, shares file/document/presence/trust traffic and reconnects
  without replay. Results retain confirmed prefixes and unknown-outcome status;
  queued or confirmed-not-admitted intent can be canceled without another write.
  No wire version or dependency change was required. Engine session/panel
  ownership and remote lifecycle commands are covered above; CLI tokens, shell
  resolution and rendered input/UI remain pending. Root check/security and normal builds pass; the full workspace
  suite passes 479 tests (two intentional ignores). Evidence:
  reports/client-terminal-summary.json.

- Native compatibility 17 adds admitted `terminal.list` and `terminal.control`.
  Discovery is bounded to eight managed screens and exposes no raw process handle
  or command/path metadata. Explicit byte input and resize use one ordered command
  and one exact receipt per control connection. The serialized native worker
  commits accepted-prefix/resize results and typed rejection receipts before
  observers can lose them, preserving
  retries across cancellation without repeating input or overriding a later peer's
  resize. Input backpressure reports zero/partial acceptance; reconnect retains no
  command intent. Mutation re-verifies trust/root before acting, and version-only
  controls cannot use these ports. A real canceled-worker test and two actual
  runtime/PTY tests cover receipt ownership, saturation, cross-client changes,
  admission, reconnect, root replacement and joined trust revocation. A protocol
  test covers bounds, response matching and strict schemas. No external dependency
  was added. Client control composition is covered above. Terminal panel/session
  ownership, execution/stop, CLI tokens, shell resolution and rendered terminal UI
  remain pending.
  Root check/security and normal builds passed; that layer passed 467 tests
  (two intentional ignores). Evidence: reports/terminal-control-summary.json.

- The pure screen feed controller and native shared session now consume at most
  eight views through one fair, cancellation-safe bulk download. Length, SHA-256,
  canonical binary records, scope and cursor are checked before install/ACK.
  Bounded absolute retry timers, close fences, retained final frames and reconnect
  cleanup compose with existing document/file/directory/presence/trust ownership.
  The 16-route control map now has bounded logical backpressure (48 queued effects).
  Six core tests and a queue regression cover failures and lifecycle; a real PTY
  and runtime test drives eight desktop session views, rich state, resize, file,
  presence/trust readiness, canceled steps, close and reconnect. The engine test
  composition uses desktop only as a dev-dependency; desktop never links engine.
  Client discovery/control composition is covered above; resource/panel guards,
  tokens, rendering and
  shipping performance/native-window acceptance remain pending. Root check, all
  eight target security policies and normal builds pass; the full workspace suite
  passed 463 tests at that layer (two intentional ignores). Evidence: reports/screen-client-summary.json.

- Native compatibility 16 adds admitted read-only `screen.next`/`screen.close`
  feeds on the shared workspace connection. Binary payloads use existing scoped
  bulk streams and quotas; exact cursor ACKs advance a single retained baseline.
  Viewer IDs and close fences prevent late re-opening, disconnect revokes tickets,
  idle waits use no capture worker, and final exit follows actual reaping/drain.
  Limits are eight views per control, 64 globally, 128 MiB retained capacity and
  one 64 MiB scratch preparation allowance, with allocator/RSS acceptance still
  unverified. Five native, two accounting and one protocol tests verify scopes,
  retries, limits, cancellation, close, final exit and document concurrency.
  Client feed composition is covered above; terminal discovery/panel guards, tokens,
  input/fit, UI and full platform/performance coverage remain pending.

- Bounded binary screen codec version 1 now preserves the same portable records
  with canonical LEB128, field masks, explicit scope and strict tags/lengths.
  Publisher size selection follows its fixed encoding, and real PTY state/resize
  round-trips through both JSON and binary into the pure client. Five new protocol
  and publisher tests cover boundary/mutation cases, canonicality and codec-aware
  fallback. Binary reduces the synthetic redraw/echo/scroll screen payloads by
  about 91–95% versus JSON, while raw echo/scroll payload remains smaller. No new
  dependencies, admitted methods or compatibility changes were introduced.
  Admitted feed composition and budgets are now covered above; terminal UI and
  shipping acceptance remain pending. Binary is used by admitted feeds.
  `cargo xtask perf --terminal-screen` records the release-profile screen
  projection workload. This Apple Silicon run verified 100 frames each
  for redraw, echo, and scroll with both encodings and retained the timing
  and payload byte counts. Native PTY, transport, rendering, and total
  process memory remain separate acceptance workloads.
  [Release screen measurements](../reports/terminal-screen-performance-1052dcbfdcedeadd.json)
  The release `cargo xtask perf --terminal-pty` workload verified a real
  native PTY and eight views on one admitted local session. Opening and
  resizing all views each took about 12.7 seconds with the fixture's
  two-millisecond cancel-and-resume observation loop. Closing all views
  and reconnecting each took about one millisecond. These four timings
  include the fixture's phase-specific verification.
  [Release PTY measurements](../reports/terminal-pty-performance-aa5bcf7427573613.json)

  The shared client now staggers retries when several terminal views
  encounter screen capacity limits. The same release workload opened the
  eight views while reading a workspace file in 224 ms and resized them
  in 242 ms. Closing and reconnecting each remained near one millisecond.
  The client fixture also verifies that an idle poll does not delay the
  other views. The signed Mac probe reacquires its owned window after the
  readiness capture and verifies native PTY input, Fit Terminal, scrollback
  settings, and keyboard Find.
  [Release PTY retest](../reports/terminal-pty-performance-e93687f71e810849.json)
  [Screen client regressions](../reports/rewrite-screen-pacing-client.log)
  [Signed Mac terminal regression](../reports/native-window/run-54f56e26009de906/desktop-terminal.json)

- Portable bounded screen records, atomic client projection and acknowledged
  snapshot/delta publication now compose with real managed PTYs. Records preserve
  Unicode/style/color/link/cursor/mode metadata without client-side byte parsing;
  updates can scroll the viewport and patch changed cells. The sender retains one
  baseline and one unacknowledged packet, compares encoded sizes and coalesces
  through exact cursor acknowledgements. Eleven new tests cover bounds, failures,
  retries, reconnect, reconstruction and payload measurements. The real native
  scenario now round-trips rich screen state and resize into the pure client.
  Terminal panels/tokens/UI and
  shipping performance acceptance remain pending. JSON redraw payload improves
  about 84% in the debug workload; echo/scroll overhead still needs reduction.

- Engine-owned terminal screens now parse real PTY output once with the pinned
  Alacritty core. The runtime owns read/parse, bounded query replies and final
  output drain across caller cancellation and child exit. Native snapshots retain
  cells, styles, Unicode, links, cursor, modes, palette, title and history. Eight
  new parser/native tests verify behavior and resource bounds. VTE std OSC storage
  is bounded by a pinned, replay-verified source patch. Clipboard escape requests
  are denied without accessing any clipboard. Screen deltas/subscriptions and RPCs
  are covered above; tokens, terminal panels/UI and real agent TUI validation remain
  pending.

- Real Unix PTY engine ports now use the shared trusted process registry for
  atomic starts, bounded nonblocking input/output, explicit kernel resize and
  joined direct-child cleanup. Three native tests prove controlling terminals,
  Unicode I/O, exit drain and revocation under output backpressure. Cleanup closes
  masters before waiting to avoid a reproduced macOS exit-drain hang. The pinned
  portable-pty source patch avoids ambient account/shell/environment discovery;
  setup/check verify its source inventory, and exact upstream patch replay passed.
  Admitted screen streams are covered above. Terminal panels, tokens, shell/login
  resolution, restore and non-Unix execution remain pending. This PTY layer
  introduced no compatibility change.

- Registered trusted native children now share the serialized trust authority for
  atomic start/revoke ordering. Actual child handles remain owned until reaped;
  revocation joins direct children before acknowledging, and active jobs retain an
  idle runtime. Explicit commands have bounded arguments/environment and no
  inherited account environment. Eight native tests cover cancellation, exit
  receipts, capacity, shutdown, idle retention, root/trust changes and admitted
  revocation. There is no new process RPC or compatibility change. Terminal/agent resources,
  API token invalidation, full descendant containment, engine-crash cleanup and
  non-Unix execution remain pending. Emergency owner drop may block during cleanup.

- Portable trust observation/explicit-choice controller and shared native session
  composition. Actual workspace boot enables trust observation, and workspace
  readiness requires an epoch-matching resolved decision after the initial
  document. Explicit refusal resolves an untrusted workspace; conflicts/reconnect
  never rebase or replay a grant. Eight new pure/native/actual-engine tests cover
  readiness, shared decisions, retry timers and stale data. Native prompts and
  terminal/agent integration remain pending; registered child enforcement is above.

- Native compatibility 15 adds a durable shared workspace trust decision owner
  and admitted snapshot/change/poll methods. Missing state is unresolved and
  untrusted; explicit positive and negative decisions survive restart. Strict
  storage, compare-and-set cursors, exact retries and blocked/stopped states
  prevent false grant acknowledgements. Eight new protocol/native/worker tests
  verify persistence, scopes, conflicts, invalid evidence and cancellation.
  Native prompts and broader resource/token enforcement remain pending; status
  is not an execution permit. Registered child enforcement is covered above.

- Native compatibility 14 adds queued-listing retirement fences and portable
  directory client composition on the shared document/file/presence connection.
  Views receive one validated page at a time, request continuation explicitly,
  and close old IDs before latest navigation starts. Stale pages and reconnect
  replay are rejected. Four pure, two native adapter, one actual-engine client
  and one close-regression tests verify the behavior. Native browsing views,
  dialogs, grants, watches and shared editor buffers remain pending.

- Native compatibility 13 adds admitted `files.list`/`files.closeListing` pages:
  one cursor per control session, 128 entries/32 KiB names per page, exact-retry
  cache and explicit close. Large directories are iterated without a total-size
  cap. Native names and symlink types are preserved; changed root/directory
  authority rejects continuation. Shared bounded workers retain actual leases
  after cancellation. Native RPC and foundation tests cover pagination, scope,
  stale authority and cancellation recovery. Native browsing views,
  grants, watches and write/buffer semantics remain pending.

- Portable bounded file read controller and native document/presence/file control
  composition. Content is installed only after descriptor/length/hash checks;
  captures are released before another read starts. Canceling a transport step
  preserves the actual download; reconnect does not replay file read intent.
  Pure, native socket and actual engine-process tests cover retries, cancellation,
  stale callbacks and shared-session operation. Native file views and editor
  buffers remain pending.

- Native compatibility 12 composes workspace-scoped `files.read`/`files.release`
  with document and presence methods. Captures return raw immutable bulk bytes,
  with native path encoding, 8 MiB read limits, exact-retry IDs and common control
  session ownership/budgets. Real native socket tests verify admission, binary
  transfer, private-path rejection and disconnect revocation. Bounded workers
  retain runtime leases after cancellation and are drained at shutdown. Grants,
  native browsing views, writes and shared editor buffers are pending.

- One root Cargo workspace with eleven product/support crates and xtask.
- Pinned stable toolchain, shared package metadata, dependency pins, lockfile,
  lint policy, release/profiling profiles and command alias.
- Target directory layout, fixtures/assets manifests and release-target list.
- Core doctor/setup/build/check/test/build-engine tasks.
- Resolved production dependency and feature checks, including normal/build
  transitive paths, headless UI isolation and opt-in E2E target checks.
- cargo-deny advisory/source policy over the full locked graph and license/bans
  checks for every advertised release target, host and selected build target.
  The dated pinned RustSec snapshot and missing target configuration fail closed.
- Unix confined-directory read primitive with bounded regular-file reads, native
  paths, relative symlinks and root identity checks. Eight native macOS tests cover
  escape regressions, replacement races, limits, special files and canonical
  capture. Canonical capture reopens the resolved path without following new
  aliases and checks that the original alias still resolves to it. Paths with
  directory suffixes fail when they resolve to regular files. The Linux-only
  search-only directory regression is pending native execution. The admitted
  runtime uses the primitive for file reads. Patched cap-std 3.4.6 is pinned
  with MIT notices.
  [macOS confinement tests](../reports/rewrite-library-open-confinement.log)
- Explicit injected data paths, unique test fixtures and engine/CLI process smoke tests.
- Asset digest/source/license checks and a legacy inventory with 3,267 static
  scenario declarations from 535 digest-matched source files. SemVer ordering
  and diff pagination have verified replacements for all eight of their source
  scenarios. Two provider launch scenarios also gained verified references.
  The inventory has 197 mapped declarations, including cases for draft
  recovery, skills, repository invalidation and comparisons, provider
  declarations, OpenCode transcripts, shell selection, login environment
  capture, Direct pairing and revocation, connection compatibility, and
  shared workspace trust, Direct and relay runtime identity pins, retired agent
  queues, relation geometry, grid snapping, reconnect reconciliation, document mutation
  deduplication, conditional undo and native
  daemon lifecycle. There are 533 workflows still
  pending. Parameterized and computed cases need source review before mapping.
  [Inventory verification](../reports/rewrite-shared-border-check.log)
- Cross-platform core CI, explicit manual pending gates, logs and task summaries.
- Contributor, agent, setup and debugging documentation.
- Pure typed hello/request/response/cancel envelopes and bounded incremental
  control/binary framing, including fragmented/coalesced input, malformed frames,
  terminal decode failures and EOF checks. Binary payloads use Bytes.
- Tokio byte-stream frame reader/writer with cancellation-safe buffered progress,
  one-frame outbound backpressure, terminal I/O errors and clean/truncated EOF
  handling. Duplex-stream tests exercise partial reads/writes and cancellation.
- Unix local endpoint binding and dialing in an injected mode-0700 directory,
  mode-0600 sockets, OS peer-user validation and inode-aware endpoint cleanup.
  Real macOS socket tests cover framed round trips, concurrent bind exclusion,
  stale socket retention, unsafe paths/permissions and replacement cleanup.
  Fixtures use isolated owner-private directories; no account state is used.
- Canonical workspace identities and runtime-directory/status/socket path
  derivation from explicit data roots. Path discovery is read-only, preserves
  distinct native path encodings, resolves data-path aliases and refuses runtime
  data inside the project or through dangling links. Engine inspection reports
  the derived identity and locations without creating state. CLI text paths stay
  strings when representable and become null otherwise; tagged native-byte/UTF-16
  records preserve exact identity instead of panicking or using lossy aliases.
  Unix inspection tests cover a non-UTF-8 future data root without creating it;
  native readiness tests also verify the exact socket-byte record.
- Explicit Unix engine endpoint acquisition: validate configured paths again,
  prepare owner-private data/workspaces/runtime directories and hold the socket
  lock in a lease. Unsafe existing directories fail without chmod or state
  replacement. Real macOS tests cover competing acquisitions, framed traffic,
  changed data-path aliases and reacquisition without losing retained data.
- Unix parent/child workspace exclusion within each injected data namespace.
  A short-lived private registry lock serializes startup; kernel-held activity
  leases identify live registrations independently of socket files or PIDs.
  Native-byte root records preserve path identity. Active records are inspected
  without quarantine or repair, and invalid records fail closed. Real macOS tests
  cover concurrent startups, sibling roots, namespace isolation, corrupt records,
  generated-directory aliases and process exit with a retained stale socket.
  Startup lock contention returns WouldBlock; the client retry policy is described
  below, while installation/trust prompts and full native app boot remain pending.
  A startup guard verifies that the current registry lock still identifies its
  held inode before checking, registering, or recovering. The private-root
  regression holds both the old and replacement guards and verifies that the
  old guard cannot touch the replacement registration or endpoint.
  [Native socket recovery tests](../reports/rewrite-editor-search-registry.log)
- Unix stale-socket recovery under the startup registry lock. Recovery requires
  an exclusive probe on the existing activity lease and a matching native root,
  device/inode/ctime registration. It removes only the recorded private socket;
  legacy/unproven endpoints and replacement files remain untouched. Real macOS
  tests cover a killed runtime restarting without lost workspace data, concurrent
  recoveries, missing/corrupt proof and replacement files/symlinks/sockets.
  Concurrent first creation of persistent lock files uses exclusive creation
  followed by opening existing files; a native regression covers the macOS
  concurrent O_CREAT/O_NOFOLLOW NotFound race.
- `cate-engine prune-workspace-staging` reclaims reserved abandoned writes
  for one inactive registration under its startup and activity locks. It
  refuses a live holder, namespace aliases, and an endpoint replacement.
  Native fixtures verify the removed count, a repeat returning zero, and
  preservation of workspace contents, committed and quarantined state, both
  persistent lock inodes, and a verified stale endpoint. The bounded scan
  has a 4,096-entry limit. Retained runtime-directory capacity remains open.
  [Native registry and offline pruning](../reports/rewrite-next-parallel-registry.log)
  [State staging scan bounds](../reports/rewrite-next-parallel-state.log)
- `cate-engine prune-empty-workspace-runtime` reclaims the exact empty
  runtime directory left before registration under the startup registry lock.
  The macOS socket recovery suite verifies contention, unsafe modes, symlink
  refusal, repeat runs, and preservation of populated directories, live
  sockets, and persistent lock inodes. Registry lookup also fails closed
  beyond 8,192 total entries, including unrelated names. Before an activity
  lock exists, an interrupted runtime directory uses the total scan budget
  alone. The macOS socket fixture verifies startup and nested rejection with
  4,097 such directories, and checks the separate 4,096-lock limit.
  Populated directory retention and native Linux and Windows verification
  remain pending.
  [Socket recovery and registry maintenance](../reports/rewrite-headless-registry.log)
  [Registry capacity and nesting](../reports/rewrite-parallel-acceptance-registry.log)
- Deadline-bounded dialer/acceptor version negotiation on framed streams. Equal
  integer versions interoperate independently of product release; native version
  mismatches produce recovery-only metadata and foreign protocols fail. Tests
  exercise tiny buffers, malformed/partial hellos, cancellation, deadline caps,
  coalesced frames and a real acquired macOS endpoint. Version exchange does not
  grant device admission.
- `cate-transport` now sends workspace control frames over direct Quinn QUIC
  with Rustls TLS 1.3 and pinned Ed25519 keys on both ends. The acceptor checks
  that the application hello names the authenticated device. It limits pending
  handshakes and stream buffers and disables early data and resumption. Real
  UDP loopback tests verify RPC, repeated request rejection, wrong keys, a
  mismatched declaration, and recovery after a stalled handshake.
  [Direct transport evidence](../reports/rewrite-resume-direct-transport-nix-alignment.log)
- A runtime explicitly configured with a QUIC endpoint can serve workspace RPCs
  alongside the local socket. Host approvals and revocations are durably stored
  in a private registry bound to the workspace and runtime TLS key. The loopback
  fixture verifies live revocation, acceptance of retained grants after restart,
  continued rejection of revoked and local-only keys, and rejection of a record
  copied to another workspace. Observed record corruption suspends direct
  access and leaves the local service available. Direct control connections
  support two independently flow-controlled bulk streams. Resource tickets
  bind to the issuing control connection. The engine loopback suite stalls
  a download while a sibling document upload and control RPC complete,
  then verifies revocation closes the active transfers and reapproval
  leaves old tickets invalid. Relay and desktop connection setup remain
  pending.
  [Direct runtime evidence](../reports/rewrite-lifecycle-direct-runtime.log)
- The transport can forward already-admitted relay pairs. TCP loopback tests
  exchange negotiated workspace RPC over inner pinned TLS 1.3 and reject a
  wrong peer pin in either direction. A bounded I/O fixture verifies that
  backpressure preserves reverse traffic and half-close, and that cancellation
  closes both streams. The transport endpoint adapters negotiate workspace
  control with a bounded TLS and hello deadline and reject a declaration
  naming another approved device.
  [Relay forwarding evidence](../reports/rewrite-relay-forwarding.log)
  [Relay endpoint evidence](../reports/rewrite-relay-endpoints.log)

- The network-enabled engine accepts injected relay streams and admits their
  inner TLS peers against the same live workspace grant registry as Direct.
  The relay control session counts for runtime readiness. A loopback test
  applies and flushes a document change by relay, reads it over Direct and
  the local socket, and verifies revocation closes both network connections
  for that device while the local client and another approved relay stay
  connected.
  [Relay runtime evidence](../reports/rewrite-relay-runtime.log)

- The relay codec enforces per-stream credits for one control stream and
  two concurrent resource streams. The pinned TLS fixture exhausts one
  stream's window, then verifies that control and the sibling resource can
  continue and that reset discards in-flight data. The multiplexed endpoints
  negotiate a distinct ALPN and run an async connection driver. Their pinned
  TLS test carries workspace RPC and a sibling transfer while a resource
  stalls, then resets that stream and opens its replacement.
  [Relay multiplexing tests](../reports/rewrite-relay-mux.log)
  [Relay mux driver tests](../reports/rewrite-relay-mux-driver.log)

- The engine's explicit multiplexed relay attachment uses the existing
  bulk registry. The loopback test pauses a file stream while workspace
  control and a sibling document upload complete. A separate connection
  using the same device key cannot claim the issuing connection's ticket.
  Revocation closes control and resources. Reapproval admits a fresh
  connection with fresh tickets.
  [Engine relay bulk tests](../reports/rewrite-relay-mux-runtime.log)

- Headless desktop reconnect now accepts explicit pinned Direct and
  injected relay routes, including a Direct-first route that falls back
  only on a classified pre-authentication reachability timeout. The
  engine loopback suite verifies workspace synchronization and file bulk
  over both routes, rejects a wrong runtime pin without dialing relay,
  and confirms retry opens a fresh relay. The native desktop still needs
  pairing and endpoint controls.
  [Desktop network runtime evidence](../reports/rewrite-desktop-network-runtime.log)

- The outer relay uses pinned TLS and a bounded table of expiring routes.
  It accepts one connection from each authorized key, retires parked routes
  after disconnect or timeout, and starts forwarding after both peers join.
  The loopback tests reject a wrong relay pin, a peer authorized for a
  different route, duplicate joins and an incorrect inner workspace pin.
  The engine and desktop fixture reads the file over a fresh outer route
  on each fallback retry. Production rendezvous and relay deployment remain
  pending.
  [Relay admission transport tests](../reports/rewrite-relay-admission-transport.log)
  [Desktop fallback and engine tests](../reports/rewrite-relay-admission-runtime.log)

- The rendezvous client registers and resolves expiring QUIC endpoints over
  pinned mutual TLS and bounded HTTPS messages. The loopback Hyper service
  binds registration to the authenticated runtime and grants lookup to a
  specific device, runtime and workspace scope. The fixture verifies refresh,
  expiry, wrong pin and scope rejection, malformed responses, and a real
  pinned QUIC handshake to the resolved endpoint.
  [Rendezvous transport tests](../reports/rewrite-rendezvous-transport.log)

- The real runtime publishes its bound endpoint after opt-in and refreshes
  it while serving. A scheduler test covers first publication, retry, and
  refresh. The Unix desktop reconnect session tries a saved address first,
  then uses the service to discover and authenticate a replacement. The
  engine fixture reads a file after discovery, reuses the authenticated
  address on retry, refuses relay after a wrong workspace pin, and reads the
  same file over an injected relay after Direct reachability expires.
  [Advertisement scheduler test](../reports/rewrite-discovery-scheduler.log)
  [Discovery and engine regression tests](../reports/rewrite-discovery-runtime.log)

- The opt-in desktop and runtime exchange service-issued relay offers
  after Direct reachability expires. Both open pinned outer TLS and negotiate
  workspace TLS independently. The desktop reads a file through the relay and
  retries with a fresh offer. A wrong runtime pin produces no offer, and a
  stale signaling grant after local revocation produces no runtime relay leg.
  Native pairing and production service deployment remain pending.
  [Offer ownership tests](../reports/rewrite-relay-offers-engine-unit.log)
  [Service-issued relay integration](../reports/rewrite-relay-offers-runtime.log)

- The opted-in direct runtime can offer one host-issued pairing invitation
  for 120 seconds on a temporary UDP endpoint. Mutual TLS pins both keys.
  The guest proves the invitation secret against the current TLS connection,
  and the runtime commits the workspace approval before acknowledging it.
  The authenticated attempt deadline also bounds the wait for the durable
  grant writer. An expired attempt leaves the invitation available for a new
  connection and writes no grant.
  [Deadline regression](../reports/rewrite-host-lifecycle-pairing.log)
  [Native QUIC pairing](../reports/rewrite-host-lifecycle-direct.log)
  Loopback tests cover a wrong key, proof replay, expiry, revocation, a failed
  durable write and an offer presented to the wrong workspace under the same
  host key. The host API still needs desktop and mobile pairing flows.
  [Pairing runtime tests](../reports/rewrite-direct-pairing-runtime.log)
  [Direct transport tests](../reports/rewrite-direct-pairing-transport.log)

- The portable Direct invitation binds the workspace scope, both pins and
  both endpoint ports to its TLS proof. The headless desktop join writes an
  owner-private record after the host acknowledges its approval. The real
  engine fixture rejects a changed scope and the wrong device, recovers a
  missing client record with a fresh invitation, and reads the same file
  after restarting the runtime on the saved address. Restore rejects a
  different scope or device.
  [Portable pairing runtime test](../reports/rewrite-pairing-runtime.log)
  [Portable invitation codec tests](../reports/rewrite-pairing-protocol.log)

- A Direct-only host keeps its opaque pairing scope in a private workspace
  record. The runtime fixture restarts the host on a different port and
  refreshes the existing desktop record with a fresh invitation for the same
  scope and device. Host approval stays a single unchanged durable grant.
  Local Forget removes the selected record while preserving host approval.
  The focused desktop test covers busy, malformed, and foreign records.
  [Durable pairing runtime test](../reports/rewrite-durable-pairing-runtime.log)
  [Desktop Forget test](../reports/rewrite-direct-pairing-forget-desktop.log)

- The desktop Join screen accepts a portable code after explicit confirmation.
  The application fixture verifies the same opening owner saves a closed recent
  after pairing, selects the workspace after document and trust synchronization,
  reads a file from the real host, and reopens from the saved pin after the desktop
  restarts. Forget removes the closed history and pin, and the host grant stays
  intact. No local engine is needed. Signed on-screen verification remains
  pending because the macOS console was locked.
  Pending Direct opens hold the exact pairing record through the trust answer
  and sidebar publication. A separate desktop process forgets a closed entry
  while another process displays its trust prompt. The real runtime fixture
  verifies prompt withdrawal and rejection of a stale answer even when a new
  pairing writes the same bytes.
  [Desktop Join runtime test](../reports/rewrite-native-join-app-runtime.log)
  [Cross-process Direct reopen test](../reports/rewrite-native-device-runtime.log)

- Join Workspace can explicitly copy the device's public key for the host.
  On Unix, `cate-engine serve` can opt in with `--direct-bind`,
  `--direct-guest-key`, and `--direct-invitation-dir`. The engine exports a
  short-lived `invitation.txt` to that owner-private directory without exposing
  the code in its readiness output. The actual engine process fixture joins
  and reads a file, checks the private mode and occupied-file refusal, and
  repeats with the same host pin after process restart. Automatic relaunch
  and signed on-screen Join remain pending.
  [Manual Direct host and Join runtime tests](../reports/rewrite-native-device-runtime.log)
  [Native desktop build](../reports/rewrite-native-device-desktop.log)
  [Console state](../reports/rewrite-native-device-console-state.log)
- Compatibility 129 exposes public Direct access status to admitted
  workspace clients. Host-local sessions can issue an invitation or revoke
  a device against the current runtime epoch. A host can start with
  `--direct-bind` and use `cate-engine direct-access` to inspect status, export
  an invitation, and revoke the guest. The real process fixture covers the
  disabled listener, stale epoch, in-flight invitation, network inspection,
  denied guest administration, revoked connection shutdown, and continued
  local service.
  [Host administration and network fixtures](../reports/rewrite-direct-host-rpc-runtime.log)
- Compatibility 130 supplies the Share panel with per-session management
  capability and public Direct state. Connected hosts can explicitly create
  and copy an invitation and confirm device revocation. The worker keeps
  the invitation code out of view snapshots and fences stale replies across
  panel closure, selection change, or reconnect. The native worker fixture
  pairs the guest against a real engine, cancels a revocation, confirms the
  next revocation, and observes the guest connection close.
  The listener still needs explicit host configuration. Signed on-screen
  verification remains pending because the macOS console was locked.
  [Native Share worker](../reports/rewrite-native-share-worker.log)
  [Native desktop build](../reports/rewrite-native-share-desktop.log)
  [Console state](../reports/rewrite-native-share-console.log)
- Compatibility 131 gives an invitation a non-secret identifier scoped to the
  runtime epoch. A host can cancel that exact invitation through Share or
  `cate-engine direct-access`. The runtime fixture checks stale cancellation,
  proof refusal after cancellation, and preservation of an approved guest.
  Expiry and revocation release the slot while the previous listener winds
  down. A loopback fixture retains the old listener state through both cases
  and verifies that stale cancellation leaves the new invitation intact.
  [Direct cancellation runtime tests](../reports/rewrite-desktop-update-live-direct.log)
  [Desktop Share worker tests](../reports/rewrite-desktop-update-live-worker.log)
  [Expired and revoked invitation slot recovery](../reports/rewrite-owned-transitions-pairing.log)
  [Portable pairing regression](../reports/rewrite-owned-transitions-direct.log)
- Compatibility 132 adds persistent Direct policy for ordinary runtime
  launches. An admitted owner-local session can enable or disable a specified
  bind using the runtime epoch and policy revision. A real runtime fixture
  covers occupied ports, stale requests, denial of remote mutation, restart
  restoration, and shutdown of live Direct control and resource streams when
  disabled. Local clients remain connected and approved Direct devices
  reconnect after re-enable. A stale invitation ID cannot cancel its
  replacement after the listener restarts.
  Share shows the bound address and provides owner-local controls to turn
  Direct on or off. The native worker fixture opens the workspace through the
  desktop launcher, pairs and revokes a guest, and turns Direct off again.
  Signed on-screen verification requires an unlocked macOS console.
  Managed Direct checks the peer's source against the bound interface prefix
  before TLS on both workspace and pairing listeners. It pins the QUIC peer
  address and checks the interface periodically. The prefix tests cover IPv4,
  IPv6, loopback, and an invalidated interface observation. The transport
  fixture rejects both workspace and pairing traffic before TLS. Cross-host
  LAN verification and deployed Cate Connect remain pending.
  [Managed Direct runtime and regression tests](../reports/rewrite-managed-direct-engine.log)
  [Scoped Direct runtime](../reports/rewrite-managed-direct-link-runtime.log)
  [Interface prefix tests](../reports/rewrite-managed-direct-link-unit.log)
  [QUIC admission fixture](../reports/rewrite-managed-direct-link-transport.log)
  [Native Share worker](../reports/rewrite-managed-direct-share.log)
  [Share worker with scoped Direct](../reports/rewrite-managed-direct-link-share.log)
- Bounded asynchronous RPC dispatch with method scope/timeout declarations,
  compatibility-scope enforcement, pending/client/API-caller access decisions,
  16 in-flight tasks, four queued responses and bounded writes. Cancellation,
  deadlines, disconnect and session disposal drop owned handler futures. Oversized
  responses fail explicitly; control serialization stops at the frame limit.
  The engine version recovery service is exercised through a real macOS endpoint
  by an incompatible peer. Admission results are injected by trusted composition;
  network-device/token authentication and native-job cancellation ports remain pending.
- Unix local recovery RPC supervisor with at most 64 negotiating/active peers,
  immediate excess-peer close, five-second negotiation deadlines, isolated peer
  failures and bounded aggregate diagnostics. In the recovery variant all peers remain pending; only
  recovery methods are dispatched. Cooperative shutdown interrupts response
  backpressure and joins handlers, writers and peer tasks. Service wrappers
  retain endpoint exclusion until cancelled tasks actually drop. Real macOS
  tests cover version RPC, bad/stalled peers, capacity, workspace-scope denial,
  active handlers and supervisor cancellation/reacquisition. A paused-clock RPC
  regression proves shutdown interrupts a blocked response queue immediately.
  Domain flush/resource shutdown still requires application composition.
- Versioned hello declarations preserve the outer version-recovery
  envelope and carry bounded opaque public-key bytes, a name and declared client
  features. Unknown feature names are ignored. Unix local admission records a
  compatible declared device durably before workspace dispatch; public recovery
  remains available to undeclared or incompatible peers. Device identity/name
  survive restart; features remain connection-local. The single-owner private
  registry has 128-device/4-MiB bounds, strict non-quarantining security loads,
  external-edit/failure blocking and at most eight native persistence jobs whose
  permits/endpoint leases outlive cancelled waiters. Registry/server shutdown
  freezes new admissions and drains submitted native jobs. Real macOS tests cover
  admission, restart, features, retained evidence, ownership, limits and cancelled
  native work. Network key-format/possession verification, pairing/revocation,
  network and token admission remain pending. Native device generation/storage
  is implemented as described below.
- Native Ed25519 signing identities through the pinned AWS-LC provider. Unix
  desktop startup accepts only an injected private directory; a creation lock
  serializes generation and the atomic JSON store publishes PKCS#8/public-key
  state durably before returning a key. Canonical DER public identities feed the
  unchanged shared device-ID hash and stable document ClientId. Strict loads
  verify private/public consistency and refuse corruption, unsupported formats,
  unsafe paths, or a missing key after its persistent creation marker; they do
  not quarantine or rotate identities. Signing/secret Debug output is redacted,
  and owned serialized private bytes are cleared on drop. RFC 8032 and native
  storage/reload/refusal tests exercise interoperability and failure behavior.
  The AWS-LC audit passes with exact-version ISC/BSD-3-Clause license allowances
  and retained upstream notices; no advisory or duplicate-version ignores were
  added. This is not network authentication, FIPS validation, OS keychain support,
  Windows ACL storage or full application boot; those remain pending.
- Native compatibility-3 finite bulk transfer on explicitly assigned dedicated
  resource channels: expected ID/length/SHA-256, 64-KiB chunks, at most 256 KiB of
  byte credit, concurrent acknowledgement reads, exact offsets and verified
  completion. Lower frame limits reject oversized headers before payload
  allocation and preserve bytes prefetched during negotiation. Cancellation,
  mismatch, early EOF and stalled progress fail without returning successful
  staging. Tests cover flow bounds and independent-resource progress; a real
  private macOS socket transfers a multi-window file to private staging with an
  explicit caller sync and byte comparison. Application binding of resource tickets,
  document bulk upload routing, native job lease ownership and continuous streams still
  require application/resource composition.
- Unix immutable memory-resource owner with one registry per endpoint, runtime-
  bound local proofs, live session owners and weak publishers. OS-random opaque
  tickets bind the device and exact descriptor; typed debug output redacts the
  secret. Bounds cover payload/session/global bytes, sessions, ticket counts and
  lifetime. Released/expired payloads remain charged through active reads; leases
  retain endpoint exclusion. Session close/release cancels active streams, and a
  delayed publication cannot commit after close. Native admission tests cover
  binding, accounting, limits, entropy failure/collisions and stalled-worker
  isolation, with explicit fixture lease cleanup. Document subscriptions use
  this owner through the compatibility-5 integration below; upload staging is pending.
- Native compatibility-4 hello selection and opt-in local resource routing.
  Dedicated streams pass OS-user/device admission and exact live-ticket claims
  before an offer, bypassing RPC dispatch/control-service creation. The resource
  mode has a 128-stream combined bound and 64 live resource-session-owner limit;
  RPC-only modes retain 64 streams and reject resource routing. Control close and
  server stop interrupt active downloads, and idle expiry is driven by the server.
  Real macOS sockets test multi-window downloads, denial before offers, wrong
  device/ticket/descriptor, incompatible/undeclared peers, mode refusal, revocation
  and shutdown. Expiry scheduling uses an explicit simulated-clock test after
  native setup. Bounded JSON capture workers now retain their four-job shared
  permits and endpoint leases through actual completion after cancellation;
  publication owners revoke late or discarded tickets. Capture output is capped
  at 20 MiB, with explicit encoding/worker errors and native cancellation tests.
- Native compatibility-5 document subscription bulk delivery. The opt-in service
  reserves a bounded worker before attaching the atomic snapshot/event receiver,
  retains a revocable publication with the cached response, and offers idempotent
  explicit release. The pure client emits a generation-tagged fetch, verifies
  length/hash/JSON/subscription/projection before installation, and releases the
  ticket before polling or mutating. Native macOS tests transfer a snapshot larger
  than the control limit and converge subsequent ordered changes; pure tests
  cover corruption, cleanup, retries and obsolete callbacks. Unary snapshots
  and mutation uploads remain control-only; generated adapters and
  full application boot remain pending.
- Native compatibility-6 bulk document events in the resource-enabled service.
  Oversized polls retain the consumed event before worker awaits and cache the
  ticket/cursor for retries. Cancellation cannot lose the event; release/expiry
  requires resubscription for old cursors. The pure client validates the fetched
  poll payload before advancing its projection, then releases before further
  sends. Real macOS sockets test a stalled native capture, cancelled poll, same
  cursor retry, verified download, durability and handle replay/release; pure
  tests reject mismatched cursors, subscriptions, kinds and hashes.
- Unix single-owner bounded JSON storage with schema/domain validation, explicit
  missing/value/quarantine outcomes, private staging, atomic replacement, file
  and directory sync, and content-based external-edit detection before publish.
  Invalid/oversized state is quarantined without replacement or silent defaults.
  Native macOS tests cover open-reader atomicity, failed-write cleanup, external
  edits during serialization, corrupt evidence and refusal of symlinks, hardlinks,
  FIFOs and unsafe permissions. Sync failures after publication are reported as
  uncertain durability and require reload; crash/fault-injection gates are pending.
- Pure shared document model with validated typed IDs, six panel kinds, window
  and canvas mini-dock trees, relations and worktree metadata. Atomic batches
  create/move/remove/replace panels, split/tab/resize docks, close detached
  windows, update titles/geometry/worktree references and edit relations. Placement indexes are derived. Structural
  validation rejects duplicates, orphan/nested canvases, invalid geometry and
  dangling references; empty containers normalize. Resource guards see the whole
  proposed removal/replacement/discard sets once before commit. These are model contracts,
  not implemented panel sessions, resource close guards or native views.
- Unix runtime document owner consuming the endpoint lease, with a 32-command
  queue, revision/epoch checks, bounded per-client counters and 256 retry receipts,
  read-only injected guards, atomic snapshot/subscription attachment and explicit
  lag/resync. Accepted revisions and durable watermarks are separate. Writes
  coalesce for up to 50 ms, use the native JSON store off the async executor and
  retain the lease during native I/O. Restart tests prove persisted retry
  deduplication. External changes/failures block further writes without a false
  durable acknowledgement; quarantine warnings remain in late snapshots.
- Per-connection workspace document RPC for snapshot, typed apply/flush results
  and an explicit snapshot/feed lifecycle. One feed retains increasing
  caller-supplied IDs and delivery cursors, caching retries across lost/cancelled
  poll responses. Concurrent reads conflict; unsubscribe/replacement stops old
  reads. Idle polls preserve cursors, while lag/closed/oversized output requires
  resync. Response preflight enforces the 1-MiB control limit without replacing
  a feed on snapshot-size failure. Real admitted macOS socket clients exercise
  projection convergence, durable events, typed errors, replay, cancellation,
  lag, unsubscribe and size failure. The opt-in bulk constructor delivers larger
  subscription snapshots; generated client bindings/full application boot remain pending.
- UI-free client document projection with separate confirmed/optimistic state,
  one in-flight mutation, stable operation counters, bounded pending/recovery
  journal, visible rejection/rebase issues and snapshot resynchronization. It
  retains accepted edits until durable proof and replays lost non-durable edits
  after a changed-epoch snapshot without changing their operation keys. Tests
  cover receipt/event ordering and a native runtime-owner convergence scenario.
  Shared JSON parsing enables exact float round trips so geometry and operation
  identity do not drift during serialization.
- Pure client document connection controller with generation-tagged RPC effects,
  validated subscription snapshots, one poll/one mutation, retry cursors and
  injected deadline/loss notifications. Optimistic edits survive disconnects;
  uncertain writes resynchronize and keep their operation keys. Typed rejection
  remains visible, while authorization/protocol/size/persistence limits stop
  automatic sends. Control-size preflight retains oversized edits. Native macOS
  tests exercise the controller against actual admitted document RPC, recovering
  an accepted mutation whose acknowledgement was lost, then sending offline edits
  after reconnect. Windows device-key adapters and full shell boot remain pending.
- Unix desktop document transport adapter owns negotiated native sockets, protocol
  deadline timers and bounded verified bulk downloads around the pure controller.
  Cancelling an owner-loop step retains partial frames and transfer progress;
  disconnect/resync disposes abandoned streams and preserves the edit journal.
  Six isolated native socket contract tests cover inline updates, bulk step
  cancellation/disposal, timeout retries, incompatibility/EOF and early rejection
  of binary control headers. These fixtures do not replace engine admission,
  persistence or native-window tests. The native retry driver below composes this
  adapter; runtime launch, complete device boot and UI composition remain pending.
- UI-free reconnect controller with monotonic injected time/jitter, unique
  attempt IDs, eight-failure episodes, bounded exponential backoff and a verified
  snapshot readiness gate. Brief handshakes/live flaps retain failure history;
  30 seconds live resets it. Hints are throttled and cannot undo a stop or a
  permanent failure; exhausted episodes need explicit retry or a later eligible
  wake. Four pure tests cover bounds, stop behavior, stale completions, permanent
  failures, clock rejection and hint storms.
- Unix `LocalReconnectSession` owns one cancellation-safe dial around the
  existing document/storage owner, which remains readable/editable while offline.
  RPC liveness expiry reconnects; unsafe endpoints, incompatible peers, malformed
  replies and storage failures block automatic retry. Three actual socket tests
  cover cancellation/disposal, readiness, permission refusal, explicit retry and
  typed stopped-owner recovery.
  The real process scenario now keeps this owner alive across another engine
  crash, retains a saved third edit through backoff, reconnects to the fresh epoch
  and commits that edit exactly once. Client stop ignores wake hints while leaving
  the runtime available. This driver leaves engine launches to workspace
  startup. Endpoint discovery, full shell boot and
  network transport integration remain pending.
- Version-1 pure document recovery checkpoints bind saved projections to the
  exact client and caller-selected workspace scope. They preserve uncertain
  operation keys, once-accepted recovery edits, rejection provenance, local IDs
  and offline intent across a client restart. Restore validates snapshot/journal
  invariants and bounded input, requires a fresh runtime snapshot before sends,
  and resets all connection/feed/bulk state. Ten pure tests cover restart
  reconciliation, lost acknowledgements, rollback/rejection, corruption/schema/
  identity refusal and file/batch/journal limits. Counter-only snapshots cannot
  erase a definitively rejected batch; exact matching events clear its rejection.
  Observed durable sequence/counter floors survive checkpoint restore and cannot
  be rolled back by a new runtime epoch.
- Unix recoverable document sessions use an injected private directory and exact
  workspace scope, with one kernel-held writer lease and strict non-quarantining
  loads. Atomic compact checkpoint publication completes before mutation frames
  are enqueued. One blocking write survives step cancellation; newer edits need
  a subsequent publication before sends resume. Disk/conflict failures stop sends
  and preserve evidence. Explicit persistence supports offline edits and shutdown;
  optimistic submit alone is not a durability acknowledgement. Actual writes
  retain the lease through completion even if their waiter/owner disappears.
  Four additional native contract tests verify file contents at peer receipt,
  cancellation/newer edits, locks, corrupt/identity refusal, external-edit failure
  and active RPC deadlines during a queued save. Windows device keys and full shell boot
  remain pending.
- A mandatory Unix desktop integration test now launches the actual engine and
  four separate client fixture processes. SIGKILL checkpoints cover persisted
  keys before submission, a committed mutation with an unread acknowledgement,
  and a durably saved offline edit. The initial RPC snapshots/flush prove one surface
  and exactly two committed operations; an abrupt engine restart changes epoch
  while preserving that document/counter state, and the restored client reconnects
  successfully. Client fixtures now create/reload native device signing identities
  and derive their operation-client ID from the same public-key fingerprint used
  by engine registration; the identity remains stable through every client crash.
  This tests process/protocol recovery, not a native window or
  mid-publication/power-loss durability. `cargo xtask test` builds the current
  engine and injects its Cargo-reported executable path; missing fixture paths
  fail explicitly. The ignored child entry point is explicitly executed four
  times by the mandatory parent, not a pending/waived integration gate. Generic
  dev-only process ownership bounds status output and kills/reaps fixture children
  on failure. No product crate links engine implementations for this coverage.
- Native runtime epochs: normal Unix endpoint acquisition generates a fresh
  128-bit OS-random hex identifier, inherited by its document owner. A declared
  epoch-source port supports deterministic fixtures and explicit failure tests.
  Entropy failure occurs before directory creation or binding; there is no
  clock/PID/path fallback. Native restart tests verify fresh epochs, stale-epoch
  rejection and persisted operation deduplication across those epochs.

- Unix foreground `cate-engine serve ROOT --data-root PATH` composes document
  restoration, strict local devices, local RPC and bulk resources. SIGINT/SIGTERM
  stop/join peers and device jobs, drain actual capture workers, then flush/join
  the document owner. Owner failure stops the server; failed security startup
  releases the endpoint without replacing invalid evidence or announcing readiness.
  The executable now accepts registered stateless Surface/Canvas edits; other
  resource-backed kinds remain unavailable until actual guards are registered. One stdout readiness record declares
  local-only service and mutation unavailability; it is not full workspace status.
  Native macOS subprocess tests cover durable restoration, scopes, downloads,
  rejected resource-backed writes, duplicate start, both signals and immediate endpoint reuse.
  Library tests cover guarded writes/flush and owner failure; a blocked native
  capture proves shutdown waits after waiter cancellation. Full domain boot,
  runtime.json status and other platforms remain pending.

- Unix stdio bridge with connect-first, bounded local auto-launch and a
  declaration-free readiness probe. New engine children enter their own OS
  session with private stdio; exact child handles survive startup cancellation.
  Unsafe endpoints are refused without launch or replacement. Concurrent
  starters share one runtime. Opaque forwarding uses bounded 64-KiB chunks,
  five-second write/flush bounds and process-contained stdio workers; EOF cannot
  hang on a blocked stdin worker. Auto-started engines use a configurable
  client-free grace (30 seconds by default), with atomic idle/admission exclusion.
  Native macOS tests use real child processes/pipes for admission, multi-window
  bulk data, blocked stdout/upstream, remote close, detached sessions, candidate
  cancellation, failed startup, unusual paths, reuse and idle exit. Actual panel
  job retention, deliberate-stop policy, client-driven machine installation and
  updates, and SSH/WSL host prompts and cancellation remain pending.

- Shared Unix connect-first launcher and explicit native engine command builder
  now serve both the bridge and desktop ports without an engine implementation
  dependency in desktop/transport. The command preserves OS arguments, uses
  detached-child startup/private stdio and revalidates configured workspace/data
  aliases before launch. A caller-owned candidate slot survives cancellation and
  must be reaped independently of connection lifetime; the endpoint probe grants
  no device scope and an unsafe endpoint never triggers a spawn or repair.
- Desktop `open_local_workspace` composes strict recovery storage, local runtime
  readiness, declared-client negotiation and the reconnect driver. Recovery paths
  are canonicalized outside the project, including through aliases, and invalid
  client state fails before workspace runtime start. It returns synchronization, not
  document readiness. Native boot tests cover first launch, detached OS
  session, reuse without an available executable, client-independent idle exit,
  corrupt/project-owned recovery refusal and changed namespace refusal. Existing
  bridge concurrency/cancellation/stdio scenarios exercise the shared launcher.
  Desktop `LocalRuntimeJobs` adds 128 bounded, endpoint-bound startup leases and
  retains exact child handles across cancellation and connection closure. Its
  application-driven reaper reports exits once, preserves poll deadlines across
  cancelled waits and exposes explicit final ownership handoff without killing
  live runtimes. Four native lifecycle tests cover cancellation, exit/reaping,
  capacity/endpoint refusal and handoff; the real-engine first-launch test uses
  the registry through independent runtime idle exit. Native application
  event-loop/final-process-exit binding, automatic local
  relaunch policy, trust/SSH/WSL prompts and the actual native window remain pending.
- Unix signed engine installation and `open_installed_local_workspace`: a bounded
  strict manifest pins build/target, exact binary length and SHA-256 digest under
  the caller's trusted Ed25519 release key. The installer holds an exclusive lease,
  hashes/copies with bounded memory, syncs files and directories and atomically
  publishes without replacing builds. Reuse verifies existing evidence; invalid
  builds remain intact, and post-publication sync failures report uncertainty.
  The desktop port probes existing service readiness first without declaring a
  device. A ready runtime remains usable even if the selected local build is
  absent or has a different identity. When startup is needed, it refuses
  project-owned installation roots and checks bytes, engine identity and exact
  signed metadata before recovery creation or runtime start. Release tooling and
  desktop share the pure protocol verifier and typed metadata failures.
  `InstalledEngineVerifier` supplies an application-owned four-worker budget;
  cancelled callers cannot release admitted native work or its short-lived child
  until actual cleanup. Native tests reject false signed metadata and the real
  CLI before workspace state, prove existing-runtime reuse with a missing selected
  build, and cancel four live probes while confirming budget retention, cancelled
  queued admission and exact OS reaping. Native crypto/filesystem
  tests cover verification, bounds, publication/reuse, failed input cleanup,
  tampering and unsafe filesystem/lease evidence. The real-engine boot test now
  installs the Cargo-built artifact using a generated fixture signing key before
  actual launch/negotiation/idle exit; another test verifies pre-boot refusals.
  Production key distribution, release sets/archives, platform signing,
  pruning/in-use build pins, abrupt-crash staging cleanup, remote installation and
  app-root wiring remain pending.
- Desktop `LocalWorkspaceHost` now composes the job registry and shared verifier
  for application startup/reaping. Workspace-bound leases open installed engines
  and return caller-owned document drivers; the host's step drives child reaping.
  Committed exit freezes both admission paths, drains actual admitted verification
  work and transfers remaining child ownership only after startup leases close.
  Synchronous handoff refuses pending workers/leases, and cancelling a drain does
  not reopen admission or invent cleanup. Drop freezes surviving leases without
  stopping workspace runtimes. Real-engine tests cover composed first launch,
  reuse, natural idle reaping and a live-child handoff followed by another client
  reading the same epoch without a launchable executable. Probe lifecycle tests
  cover closed queued admission, cancelled/multiple drain waiters and exact child
  reaping, including host shutdown after startup cancellation. Document/device/
  browser flush integration, native window/event-loop boot and actual process-exit
  binding remain pending.
- Unix listeners atomically publish an already-private socket without replacing
  existing endpoints. This closes a bind/chmod race exposed by concurrent bridge
  starters while retaining strict dial permissions. Publication uses 62 bounded
  one-byte staging names, preserves collision evidence and refuses exhaustion.
  Native tests observe first-visible permissions and retained staging collisions.
- Native version/hello metadata now reports Cargo's actual target and an optional
  compiled build ID. `build`/`build-engine` accept `--release` and an explicit
  `--build-id`; unselected xtask builds clear ambient IDs and remain unidentified.
  The protocol build script rejects unsafe IDs without runtime I/O or new
  dependencies. Optional metadata preserves older version recovery, and build
  differences do not change protocol compatibility. Transport validates bounded
  fields; the desktop exposes the currently negotiated peer version and clears
  it on disconnect. Signed engine manifests now include compatibility. Pure
  metadata/build-option tests and native inspect/boot assertions exercise these
  paths. Two actual headless builds proved explicit identity, return to unknown
  development identity despite an ambient ID, and exact host target; a direct
  invalid compiler input was rejected (`reports/build-identity-native.json`).
  Release ID allocation and full release/update
  orchestration remain pending.
- `cargo xtask verify-engine-release` now verifies the signed selected binary,
  installs it in an injected private root, and compares the actual engine's
  path-free `version --json` output with product/protocol/compatibility/build/
  target declarations. Input files are bounded regular files with no symlink
  leaves. Probe output is capped at 4 KiB with a five-second deadline and exact
  child cleanup. Success returns the reverified installed copy's native path,
  scoped to the engine binary. Native tests use the real Cargo-built identified
  engine and generated keys; false signed metadata and corrupt inputs fail,
  including corrupt selection over a previous good install. Separate subprocess
  tests exercise oversized/failed/timed-out probes and actual OS reaping; pure
  checks reject unidentified/foreign metadata and retain native path arguments.
  An explicit engine artifact marker rejects the real CLI even with matching
  version fields; an invalid signature cannot execute a marker-writing candidate.
  `xtask test` explicitly identifies both its engine fixture and test builds as
  `cate-test-fixture`. Complete release sets, archives/skills/CLI, platform signing,
  Windows native verification and release/update publication remain pending.

- Native compatibility-7 placement-preserving panel replacement and an initial
  pure panel-definition registry. Surface/Canvas metadata and empty field schemas
  are registered with their stateless owners; missing types never acquire a
  permissive fallback. One whole-batch owner check includes removed/replaced IDs,
  with explicit discard validation and shared-owner deduplication. The executable
  accepts stateless edits and advertises their kinds; unsupported restored records
  remain readable, while worktree/native-resource changes fail explicitly.
  Native macOS tests create a picker, replace it with a Canvas, add/remove a child,
  reject unsafe/unsupported edits, replace it back and verify signal-flushed
  persistence after restart. Pure tests cover replacement identity/placement/edges,
  canvas constraints, field/registry validation and optimistic restart replay.
  Native session factories, buffer close guards, schema/API generation and views
  remain pending; no legacy workflow is marked replaced by these narrow tests.

- Native compatibility-8 layout operations: normalized split-weight updates in
  windows and mini docks, split placement beside whole groups, and detached-window
  closure with recursive canvas contents/edge cleanup. Main-window closure fails;
  the whole removal/discard set reaches guards before atomic commit. Pure tests
  cover extreme/tiny weights, invalid inputs, group identity/weight preservation,
  guarded closure and optimistic restart replay. Native macOS RPC/process tests
  persist a resized three-child mini dock, restart, close its window and verify
  durable cleanup. This covers shared document layout, not native window surfaces,
  viewport/device bounds or terminal-resource resizing.

- Native UI prerequisite/dependency evaluation (2026-11-18): full Xcode 26.5 and
  its SDK are available through per-command selection; the offline Metal compiler
  component is missing. Doctor now executes the compiler instead of mistaking a
  launcher path for readiness. An isolated GPUI Kit 0.10.0 / GPUI snapshot 0.3.12
  Syntect-only dependency build compiled with runtime shaders, with no forbidden
  parser in its macOS closure. Adoption failed the unchanged cargo-deny gates:
  five maintenance advisories, 22 duplicate-version errors and 14 license-policy
  failures. Findings/pins are in Rust design and `reports/native-audit-*`; no UI
  dependency, audit suppression or root lockfile change was added. Architecture
  checks/tests now cover renamed GPUI/platform packages, native test hooks and
  unrelated script/webview runtimes. No native window or AppDriver was certified.
- Native UI maintenance repair (2026-11-19), isolated under target: Base/Component
  now use their existing `web-time` API consistently, and explicit palette method
  identifiers remove `paste`. The repaired native graph compiles; all 242 fixed
  palette functions and 22 fallback checks match the unmodified package output.
  Archive pins, replayed source patches and an upstream-layout patch are retained
  with provenance in `reports/native-remediation-*` and `target/native-remediation/`.
  The unchanged native deny gate still fails: advisories drop from five to three,
  duplicate-version failures stay at 22, and license failures drop from 14 to 13.
  Bincode/Syntect assets and the SVG/font stack still need maintenance repairs;
  dependency adoption and licensing remain incomplete. The offline Metal compiler
  is still missing. A runtime-shader window probe compiled, but app-bundle launch
  was originally rejected by automatic approval review. A later signed-bundle
  launch request succeeded, and the native inspection bridge failed to start.
  Actual observed rendering/input remains pending. No native surface was certified
  and no shipping dependency or audit suppression was added.
- Native SVG/font repair (2026-11-19), isolated under target: GPUI and Component's
  Windows-only SVG dependency now compile in the macOS experiment with Resvg/Usvg
  0.50.0; GPUI's direct glyph lookup uses Skrifa. The actual 413-package compilation
  excludes ttf-parser and rustybuzz as well as the prior removed dependencies.
  The unchanged native audit still fails: one Bincode advisory, 20 duplicate-version
  errors and 13 license failures. Seven pinned font fixtures exercise 7,784,448
  Unicode scalar/font comparisons and 21,803 exact-source helper lookups. The
  seven expected differences all reject U+FFFF's `.notdef` glyph as missing;
  a two-face collection, invalid inputs and missing database IDs are also checked.
  GPUI's public SVG renderer passes dimensions, aspect ratio, BGRA pixel and invalid
  XML checks; injected Arabic/Hebrew/combining-mark text rasterizes. Typography,
  native windows/input and Windows/Linux remain unverified. The combined 29-file
  patch replays against pinned archives, with retained source/font licenses and
  results in `reports/native-font-remediation-*`. No shipping dependency or policy
  exception was added; Syntect's codec/assets and the other adoption gates remain.
- Native syntax-codec repair (2026-11-19), isolated under target: explicit JSON
  codec features and seven regenerated nested syntax/theme assets remove Bincode
  from the actual 412-package macOS candidate compilation. Existing legacy
  features/data remain available and tested; selecting both codecs fails. The
  unchanged advisory gate passes, while the full native audit still fails on
  20 duplicate-version errors and 13 license requirements. Four catalogs, 6,028
  sampled line parses, rebuilt contexts, 36 themes and 70 license acknowledgements
  match the original; write-error and malformed-data probes pass. A combined
  45-file source patch replays and asset reconversion reproduces all seven digests.
  Pins, retained notices and results are in `reports/native-codec-remediation-*`
  and `target/native-codec-remediation/`. JSON syntax assets are about 3.2 times
  larger; startup/size, upstream feature design and other platforms still need
  review. Metadata/YAML/HTML combinations with JSON remain unsupported. No shipping
  dependency or security exception was added, and no native surface was certified.
- Native utility/build dependency alignment (2026-11-19), isolated under target:
  Itertools, Spin, Dirs and TOML versions are consolidated, with Cbindgen updated
  to 0.29.4. The actual 400-package macOS compilation passes; unchanged policy
  reports zero advisory failures, 10 duplicate-version errors (down from 20) and
  the same 13 license failures. Generated shader declarations match apart from
  independent enum ordering; this is not rendering evidence. Baseline/candidate
  probes agree on 9,000 sync/async messages, rendezvous/disconnect and injected
  TOML/JSON/YAML locale/configuration handling. Palette, SVG and codec-error probes
  pass, and the seven codec assets remain identical. The complete syntax/theme/
  acknowledgement regression also passes. A combined 55-file source patch
  replays against pinned sources; provenance and results are in
  `reports/native-duplicate-remediation-*`. Native surfaces, other platforms,
  remaining dependency/license issues and upstream acceptance remain pending.
- Native common dependency alignment (2026-11-19), isolated under target:
  Bitflags, Hashbrown and Miniz Oxide are consolidated, including both Rust-i18n
  Globwalk paths. The actual 397-package macOS compilation passes. Unchanged
  policy reports zero advisory failures, seven duplicate-version errors and
  13 license failures. All 205 AccessKit consumer tests pass; native AX/cache
  behavior remains unverified. Old/new PNG and EXR versions cross-decode six
  synthetic images to exact pixels. All 256 watch-flag values and 12 URI cases
  match, and palette/SVG/codec/channel/locale probes pass. The combined 71-file
  patch replays with original line endings and retained source/asset provenance
  under `reports/native-graph-remediation-*` and `target/native-graph-remediation/`.
  No shipping dependency or policy exception was added; native surfaces and the
  remaining adoption gates stay pending.
- Native dependency license review (2026-11-19), candidate only: the thirteen
  rejected versions now have digest-verified archives/current source, 16 license
  files and 21 source-attribution blocks in `target/native-license-review/`.
  Encoding/Skia notices and both MPL covered-source trees are retained; modified
  Cbindgen/EXR manifests have explicit patches. The verifier checks 2,063 files
  and rejects five integrity failures. A separate exact-version policy passes
  licenses/advisories/sources and still fails seven duplicate-version bans;
  a version-drift probe restores its license rejection. Root shipping policy and
  dependency graph are unchanged. Including notices/source with releases, the
  complete product/asset inventory and native verification remain pending.
- Native random dependency alignment (2026-11-19), isolated under target:
  the PHF generator uses the existing Rand 0.9.5 line and Rand Core uses Getrandom
  0.4.3. GPUI's runtime Rand stays unchanged. The actual 394-package macOS build
  passes; reviewed policy still passes advisories/licenses/sources and fails
  four duplicate-version classes: objc2, objc2-app-kit, objc2-foundation and syn.
  All 9,854 entity-table entries, eight HTML parses and 320 seeded runtime draws
  match; 1,319 synthetic PHF lookups and repeated generation pass despite changed
  generated layouts. Thirteen Rand Core tests and four macOS entropy operations
  pass. Provider failure/other-platform tests, concrete error-type and MSRV review
  remain pending. A combined 76-file patch replays with pins/notices/results in
  `reports/native-random-remediation-*`. Root shipping policy and dependencies
  are unchanged; real native surfaces and upstream adoption remain unverified.
- Native Syn migration stage (2026-11-19), isolated under target: fourteen
  macro/build callers move to Syn 3 with explicit AST/receiver/safety handling.
  The composed macOS candidate compiles; Cbindgen remains the sole direct Syn 2
  caller, so the same four duplicate-version gates still fail. Reviewed
  advisories/licenses/sources pass. Upstream tracing (74 tests) and Pin Project
  behavior (37 tests) pass, with pinned unchanged test/support Rust sources.
  Derive fixtures and rejected-input comparisons match the original; palette,
  SVG, codec and channel/locale probes pass. The combined 115-file patch replays,
  with pins, retained licenses and results in `reports/native-syn-remediation-*`.
  Cbindgen AST work, diagnostic snapshots, other features/platforms, upstream
  acceptance, packaging and real native integration remain unverified.

- Native Cbindgen migration (2026-11-19), isolated under target: the final
  compiled Syn 2 caller now uses Syn 3. The complete macOS candidate builds with
  393 package identities; reviewed policy passes advisories/licenses/sources and
  still fails three Objective-C duplicate-version classes. All 278 generated
  C/C++ headers from 139 archived root fixtures match the prior generator byte
  for byte. Four unit tests pass; focused receiver/pointer/callback declarations
  match and pass Clang type/layout assertions. Native shader declaration tokens
  match with independent enum order allowed. The 121-file source patch replays;
  the refreshed thirteen-package source/license bundle verifies current Cbindgen
  and enum-iterator derive modifications. Results are in
  `reports/native-cbindgen-*`. Full upstream configurations/tests, other
  platforms, upstream adoption, release packaging and real native integration
  remain unverified; shipping dependencies and policy are unchanged.

- Native Objective-C alignment (2026-11-19), isolated under target: AccessKit's
  macOS adapter uses the existing objc2 0.6.5/AppKit/Foundation 0.3.2 lines. The
  389-package macOS candidate builds and its scoped reviewed dependency audit
  passes all four categories. Source review exposed omitted Chromium BSD terms;
  the candidate declares them and a refreshed fourteen-package bundle retains
  the exact upstream notices and source provenance. Strict policy reports
  fourteen license requirements; the previous scoped policy rejects AccessKit's
  newly declared terms, and a version-drift audit still fails. Five real native
  accessibility objects and five actions match the original, including styled
  UTF-16 attributes/colors, cache identity and lifetime checks, without an NSView
  or window. The 128-file source patch and source/notice verifier pass. Evidence
  is in `reports/native-objc-*`. Actual view/subclass/screen-reader/window/input
  integration, other platforms, upstream adoption, full inventory and release
  packaging remain pending; shipping dependencies and policy are unchanged.

- Native control icon inputs (2026-11-19): the asset manifest pins 94 Lucide
  source SVGs and their complete Lucide/Feather notice, verified against both
  digest-pinned upstream and GPUI Kit archives. Schema 2 checks asset and notice
  digests and checkout confinement. Four isolated verifier tests pass. A public
  asset-source/SVG probe loads all 106 default control icons from static embedded
  bytes and renders each visibly; the retained 94 match exactly and the generated
  contact sheet was inspected. Twelve custom defaults and application/provider/
  platform icons remain pending, along with the other asset groups; the release
  asset gate still fails. Sources and provenance are under `assets/`, outputs
  under `target/native-icon-review/`, and results under `reports/native-icon-*`.
  Native window/render-surface verification and shipping GPUI adoption remain
  pending.

- Custom control icon provenance (2026-11-19): eleven more exact GPUI Kit
  inputs are pinned, for 105 retained icons. Geometry comparisons identify five
  Lucide variants and the Feather filled star; the other five retain GPUI Kit's
  declared Apache terms. Original notices and archive/source hashes are retained.
  The GitHub glyph matches Simple Icons, whose project license does not establish
  the individual brand's terms; intended-use/permitted-asset review remains
  explicit. All 105 inputs match embedded bytes, all 106 defaults render visibly,
  and the contact sheet is byte-identical to the earlier inspected output. The
  release asset gate still fails for pending product assets. Evidence is under
  `reports/native-custom-icon-*`; real native UI and shipping adoption remain
  unverified.

- Incoming bulk commit ordering (2026-11-19): transport now offers an explicit
  owner-commit callback after length/digest verification and staging flush,
  before sending Complete. Existing staging/download APIs remain available.
  Four new deterministic tests cover commit ordering, bad digests, callback
  failure/timeout/cancellation and publication surviving a lost acknowledgement.
  A real private Unix-socket fixture verifies file/parent-directory sync and
  publication before sender completion. Root checks and the full workspace test
  task pass; results are in `reports/bulk-commit-*`. This is a prerequisite for
  uploads, not their completed integration: upload allocation/budgets, admission,
  document RPCs and client composition remain pending. An error after commit
  leaves an ambiguous outcome; callers retain the original operation key.

- Incoming runtime resource ownership (2026-11-19): uploads reserve the existing
  20-MiB resource / 24-MiB session / 64-MiB runtime quotas before staging allocation.
  Tickets bind exact length/hash, runtime, device and control owner; transfers
  are exclusive and completed bytes immutable. Staging and returned-byte guards
  retain quota and endpoint ownership through cancellation/release/expiry/close.
  Native resource routing installs verified bytes before sending Complete.
  Three owner fixtures and an admitted real Unix routing fixture pass, including
  immediate owner retrieval after sender success and denial to another control
  owner. Root checks and the full workspace test task pass; results are in
  `reports/bulk-upload-owner-*`. Document upload reservation/apply RPCs, bounded
  decode workers, client retries/cleanup and other-platform verification remain
  pending. Fixture-only methods do not claim production document integration.

- Native compatibility-9 document uploads (2026-11-19): production
  `document.prepareUpload` and `document.applyUpload` reserve bounded incoming
  grants and apply verified strict-JSON mutations through the ordinary document
  owner. Reservation IDs are retryable and monotonic per control owner; the
  service retains one live grant and preserves it on failed replacement. Input
  is capped at 2 MiB while the canonical batch cap stays 1 MiB. The shared
  four-worker budget covers decoding/submission/owner acknowledgement and
  remains charged after caller cancellation until actual work finishes. Native
  RPC tests apply a mutation beyond the control frame, lose the response and
  prove replay after reconnect; strict parsing, release/replacement/conflict and
  access checks pass. Worker lifetime and late unobserved-grant cleanup tests
  pass. Root checks and the full workspace test task pass; evidence is in
  `reports/document-upload-*`. Pure-client/session upload composition and other
  platforms remain pending.

- Client/local-session document uploads (2026-11-19): the pure controller
  selects bounded upload when the complete apply envelope exceeds the control
  limit, retains the original journal operation key across retries and reconnect,
  and releases retired upload/download handles in order. The local session
  checkpoints that key before prepare and retains its actual transfer future
  across cancelled steps. Controller and native adapter tests cover stale
  callbacks, malformed grants, retries, checkpoint ordering and cancellation. A
  real engine-process test applies a large supported stateless batch and proves
  durable convergence and recovery reopening. Final Unix socket addresses are
  now validated before staging/publication, including a native length-boundary
  regression test. All 321 workspace tests pass (one subprocess entry is ignored
  when run directly); root checks, security checks and normal builds pass.
  Evidence is in `reports/client-upload-*`; native windows,
  generated bindings and other-platform verification remain pending.

- Native compatibility-10 document history resume (2026-11-19): the owner
  retains up to 64 Applied changes and 8 MiB of serialized event data, including
  when no client is connected. `document.resume` atomically attaches catch-up and
  live events, with current durability/health and snapshot fallback after epoch
  changes, future revisions or history eviction. Exact retries share the existing
  initial-response cache; changed resume metadata cannot reuse its ID. The pure
  client resumes cached and restored projections, validates an entire candidate
  before installation and preserves uncertain operation keys. Explicit recovery
  after invalid stream state still requests a full snapshot. Native output uses
  existing bounded capture workers and resource transfer/cleanup. Verification
  passes all 331 workspace tests (one subprocess entry is ignored when run
  directly), root/security checks and normal builds. Engine/CLI metadata reports
  compatibility 10 with the fixture build identity cleared. One earlier existing
  installation-conflict test failed without an actual-error diagnostic; its
  isolated suite, 40 focused repetitions and final workspace run passed. The
  failure log is retained and the assertion now reports its actual result; no
  installer behavior was changed or a root cause claimed. Evidence is recorded
  in `reports/document-resume-*`. Other-platform verification,
  generated bindings and full native application composition remain pending.

- Native Rust typed RPC contracts (2026-11-19): one protocol declaration list
  generates each existing recovery/document method's name, parameters, output,
  scope, deadline, catalog and typed dispatch input. The pure document controller
  constructs requests and decodes replies through those contracts. Recovery and
  document services handle generated calls exhaustively and bind ordinary
  outputs to their declared type. Shared snapshot/resume captures reuse protocol
  record shapes with private Serialize adapters. Wire shapes and native
  compatibility 10 are unchanged. Compile-fail examples reject wrong argument
  and reply types; codec/catalog tests cover wire preservation, null-only
  parameters, dispatch isolation and borrowed-to-owned capture decoding. All
  338 workspace tests pass, including two compile-fail examples (one subprocess
  entry is ignored when run directly). Root/security checks and normal builds
  pass; normal engine/CLI metadata retains compatibility 10 and clears fixture
  build identity. Evidence is in `reports/typed-rpc-*`. Cross-language export,
  resource-stream contracts and full capability composition remain pending.

- Strict protocol JSON (2026-11-19): a wire-level regression reproduced nested
  duplicate RPC members silently selecting the last value before typed dispatch.
  The shared protocol codec now validates unique decoded member names throughout
  bounded JSON before decoding the original bytes into the declared type. It
  keeps the existing nesting limit and retains only active object keys during
  validation. Control frames fail terminally; verified document downloads and
  uploads reject ambiguity before projection installation/owner submission;
  bounded engine metadata probes reject duplicate identity fields. A native test
  first proves workspace admission, then sends malformed and valid coalesced
  mutations: the connection closes without applying either, and another client
  remains usable. Upload tests reject ambiguous bytes without consuming an
  operation key; a hash-valid ambiguous snapshot cannot install a projection.
  All 345 workspace tests, root/security checks and normal builds pass. Normal
  engine/CLI metadata remains compatibility 10 with fixture identity cleared.
  Canonical output is unchanged. Evidence is in `reports/strict-json-*`; this
  does not complete domain/application integration.

- Native compatibility-11 presence (2026-11-19): the local runtime now composes
  typed `presence.update` and `presence.poll` with document contracts. Published
  identity, name and recognized features come from native admission; caller
  reports contain only bounded view/focus/attention/activity data and a positive
  increasing report ID. Exact retries return the original cursor without
  refreshing activity; changed/retired reports conflict. One authority per
  runtime epoch retains at most 64 published connections and 32 viewed panels
  each. Polls coalesce replaceable revisions, refresh observation time when idle,
  consume no update on cancellation and stop at shutdown. Polling alone does not
  publish an online entry. Disconnect removes published state; restart begins
  empty under a fresh epoch. The pure client validates snapshots atomically,
  rejects stale attachment callbacks and clears ephemeral state on disconnect.
  All 354 workspace tests, root/security checks and normal builds pass. Engine
  and CLI metadata reports compatibility 11 with fixture build identity cleared.
  Evidence is in `reports/presence-*`. Native shell polling, collaborator UI,
  feature-broker targeting, activity lifetime policy and other platforms remain
  pending; this does not establish a usable native application.

- Native client presence composition (2026-11-19): a pure controller gates
  reports on a validated snapshot, allocates report IDs, retries exact payloads
  and coalesces newer views/activity without a recovery journal. The Unix document
  session optionally composes it on the existing admitted control socket. A
  bounded logical-to-wire request map routes each controller's responses,
  cancellation and deadlines through one increasing wire sequence; retired
  replies cannot reach another controller. Native step cancellation retains
  framing/bulk work and document checkpoint barriers remain intact. Disconnect
  clears online state and queued activity; reconnect reannounces only the latest
  view. Enabled presence participates in reconnect readiness, and document and
  presence snapshots must agree on runtime epoch. All 363 workspace tests,
  root/security checks and normal builds pass. Actual engine-process coverage
  interleaves presence with a beyond-control-size document upload, proves one
  control connection per client and verifies activity is not replayed after
  reconnect. Native deadline/cancellation and epoch/readiness fixtures also pass.
  Compatibility remains 11. Evidence is in `reports/presence-client-*`. Native
  application boot/event wiring, collaborator UI, feature-broker targeting and
  activity lifetime policy remain pending.

- Workspace document snapshots retain the quarantine warning across Unix runtime
  restarts while a private quarantine artifact exists. The native document RPC
  test verifies a later saved edit survives restart alongside the warning, and
  verifies that replacing the quarantine name with a symlink clears the warning
  on the next startup without touching the symlink or its target. The desktop
  reconnect driver reports missing durable history as a storage conflict. A
  native test verifies the offline checkpoint survives the conflict and the
  queued edit commits after the durable state is restored and retry is requested.
  The shared client now retires a rejected subscription across explicit
  resync. Its connection fixture keeps the restored checkpoint byte for byte
  through a quarantined rollback and a snapshot with a matching total but
  missing client counter proof. A verified retry sends the original key and
  batch once. Reconnecting after durability sends no second apply. The
  connection also preserves an unsubscribe already in flight if its
  replacement subscription fails first.
  [Document connection recovery](../reports/rewrite-next-batch-sync-final.log)
  The Unix `cate-engine restore-document` command exercises this repair path
  with a validated private backup and offline locks. The test also verifies
  refusal while the runtime is active, backup and quarantine preservation, and
  refusal to overwrite an existing document.
- Unix `cate-engine backup-document` exports a validated offline document to a
  private file bound to the workspace. The native recovery test exercises
  backup through the actual CLI, rejection of a different workspace identity,
  no-replace publication, and desktop replay after restore. Existing private
  plain document copies still load as explicit restore inputs. Backup, restore
  and staging cleanup all refuse a replacement socket under their offline
  lease. The native fixture verifies that rejection preserves the socket,
  document, backup and quarantine and allows retry after removal.
  [Offline recovery ownership tests](../reports/rewrite-link-routing-recovery.log)
  [Document and socket recovery suites](../reports/rewrite-link-routing-recovery-full.log)

- The scenario inventory adds four verified mappings for the IPv6-only tunnel,
  canonical Kiro message ordering, stale Files search batches, and invalid file
  entry names. The pinned source declarations and digests match. The workspace
  check reports 332 declarations with replacement tests and 527 workflows
  pending review. The pinned dependency audit passed for all eight release
  targets.
  [Pinned legacy source check](../reports/rewrite-parallel-next-inventory-sources.log)
  [Workspace and inventory check](../reports/rewrite-parallel-next-check.log)

- Three macOS terminal key declarations now map to Rust tests for exact
  line-editing bytes and the forward-delete fallback. The extractor
  verifies all 3,267 declarations across 535 pinned source files. The
  inventory has 353 declarations with verified replacements and 527
  workflows still pending review. The workspace check passed after fetching
  the locked all-target graph. Advisory and source checks and the bans and
  licenses audits passed for all eight release targets.
  [Legacy source extraction](../reports/rewrite-find-package-scenario-extraction.log)
  [Inventory verification](../reports/rewrite-find-package-inventory.log)
  [Workspace check and pinned dependency audits](../reports/rewrite-find-package-check-final.log)

- The inventory pins the legacy terminal unit test to the rewrite base.
  Source replay now verifies 3,268 declarations across 535 files. The
  newly extracted TUI input-mode reset scenario covers both retained
  scrollback and log input and remains pending replacement evidence.
  All 11 existing mappings in that file still point to their original
  declarations. The overall replacement count remains 353.
  The workspace check passed with the pinned advisory snapshot and
  dependency audits for all eight release targets.
  [Source replay](../reports/rewrite-legacy-terminal-restore-sources.log)
  [Existing mapping anchors](../reports/rewrite-legacy-terminal-restore-anchors.log)
  [Workspace inventory verifier](../reports/rewrite-parallel-workstreams-inventory.log)
  [Workspace and pinned dependency checks](../reports/rewrite-parallel-workstreams-check.log)

- Eight previously omitted files from the pinned rewrite base contribute
  11 declarations. The extractor verifies 3,279 declarations across 543
  files, with 353 replacement mappings and 535 workflows pending. The new
  declarations remain pending. Eighteen previously inventoried files
  retain older pinned source content until their declaration deltas are
  reviewed.
  [Pinned source extraction](../reports/rewrite-base-coverage-refresh.log)
  [Workspace inventory](../reports/rewrite-warning-delivery-inventory.log)
  [Workspace and pinned dependency audits](../reports/rewrite-warning-delivery-check.log)

- Eight changed legacy inventory files now use the pinned rewrite base.
  Twelve existing replacement references survive, with four moved source
  locations verified. Four newly extracted declarations remain pending.
  The inventory now tracks 3,283 declarations across 543 files. Ten
  previously inventoried files retain their older source pins.
  [Pinned declaration and replacement review](../reports/rewrite-inventory-pinned-deltas.log)
  [Workspace inventory and pinned dependency audits](../reports/rewrite-shell-continue-check.log)

- Nine more legacy source pins now refer to the immutable rewrite base.
  The refreshed files retain their six verified replacement references.
  The inventory records 3,284 declarations across 543 files. One startup
  file keeps its earlier pin because the revised scenario also requires a
  missing-command PTY exit and evidence that the same runtime survives.
  The Rust production engine now has a native regression for this launch
  failure. It rejects the absent executable, accepts a fresh connection
  at the same epoch with the original process still live, then launches
  a valid PTY in the same session and verifies exact input and joined
  stop. The revised legacy scenario remains pending because it requires
  a child exit after an accepted launch.
  [Source and replacement review](../reports/rewrite-inventory-last-pins.log)
  [Native executable launch failure and recovery](../reports/rewrite-power-runtime-absent-executable.log)
  [Workspace inventory and pinned dependency audits](../reports/rewrite-shell-parity-check.log)

- The complete desktop binary suite ran twice with a current private
  fixture engine. Each run passed 158 of 159 tests. The first timed out
  in the Skills catalog worker and the second in directory creation. Both
  cases passed in isolation, and all 159 tests passed across the two runs.
  [First serial suite](../reports/rewrite-find-package-desktop-verified.log)
  [Second serial suite](../reports/rewrite-find-package-desktop-suite-replay.log)
  [Isolated Skills catalog](../reports/rewrite-find-package-desktop-skills-isolated.log)
  [Isolated directory creation](../reports/rewrite-find-package-desktop-directory-isolated.log)

- The Windows private-pipe and Linux engine archive evidence verifiers ran
  on macOS. All 10 Windows replay tests and 15 Linux replay tests passed.
  Native runner evidence remains pending for both lanes.
  [Windows replay](../reports/rewrite-find-package-windows-replay.log)
  [Linux replay](../reports/rewrite-find-package-linux-replay.log)

<details>
<summary>Earlier Servo dependency experiments</summary>

These experiments preceded the passing pinned audit and Apple Silicon
offscreen frame recorded above.

- The Apple Silicon Servo embedding evaluation verified the published
  [Servo 0.8.0](https://crates.io/crates/servo/0.8.0) and
  [rendering API 0.8.0](https://crates.io/crates/servo-paint-api/0.8.0) archive
  checksums. The release identifies upstream revision
  `4e136d8ef31b7c4748fbfac606ca463f3efd7537`. The minimal in-process probe used
  baked-in resources and resolved 749 packages with Rust 1.100.0. Cargo-deny
  passed source validation against the pinned policy and rejected advisories,
  licenses and duplicate versions. The advisory failures include
  [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html) in
  the SQLite dependency used by Servo networking and storage. The build was
  stopped after the audit. A verified offscreen frame and a dependency graph
  eligible for the Cate workspace are still pending. Evidence is in
  `reports/servo-embedding-probe/`.
  The published-index check found no newer Servo or paint API release. An
  isolated Cargo resolution also rejected Servo's published SeaQuery SQLite
  binder with Cate's `rusqlite 0.42`. The two transitive SQLite providers
  declare the same native link target. Disabling Servo's default features
  still includes its networking, storage, script, and rendering dependencies.
  The full browser host gate needs an eligible dependency graph before an
  offscreen WebView frame can count as release evidence.
  A resolver-only candidate aligns Servo's SQLite consumers with Cate's
  pinned version and removes Bincode and the advised UNIC dependencies from
  its lock. Applying that candidate to the workspace advances resolution to
  a FreeType native link conflict between GPUI and Servo. The candidate's
  full policy audit still needs its offline source cache. A shipping browser
  build and offscreen frame remain open.
  A second resolver experiment aligns FreeType and reaches an ICU conflict.
  Servo's SpiderMonkey bindings require ICU 2.1 while GPUI needs at least
  ICU 2.3. The tested newer SpiderMonkey bindings retain the ICU
  2.1 dependency when built with internationalization. The FreeType change
  also changes native library selection and still needs a build review.
  An isolated workspace lock resolves with browser internationalization
  enabled by aligning GPUI and IDNA to the older ICU dependency family.
  The pinned advisory and source checks pass on that lock. Dependency bans
  and licenses fail on all eight release targets. Each macOS target reports
  48 duplicate-package errors and 94 license rejections. Changes to Unicode
  and URL behavior and native rendering remain unverified.
  Selecting ICU 2.4 also requires aligning Mozilla's separate Intl glue
  crates and validating their generated bindings.
  [Published dependency evidence](../reports/servo-embedding-probe/published-index-witness.json)
  [SQLite resolver evidence](../reports/servo-embedding-probe/sqlite-resolution-witness.log)
  [Candidate resolution and policy prerequisites](../reports/servo-embedding-probe/compatibility-candidate.json)
  [Workspace FreeType conflict](../reports/servo-embedding-probe/compatibility-workspace-freetype.log)
  [Workspace ICU conflict](../reports/servo-embedding-probe/compatibility-workspace-icu.log)
  [FreeType alignment and package evidence](../reports/servo-embedding-probe/compatibility-freetype-icu.json)
  [Intl-preserving workspace resolver replay](../reports/servo-embedding-probe/compatibility-workspace-icu21-resolution.log)
  [ICU alignment and ABI evidence](../reports/servo-embedding-probe/compatibility-icu-workspace-control.json)
  [Pinned policy audit and package matrix](../reports/servo-embedding-probe/compatibility-pinned-workspace-audit.json)
  A focused WebRender glyph probe aligns three Apple SDK dependencies and
  removes five duplicate package groups from its isolated graph. Both
  variants linked CoreText and rasterized the same glyph on Apple Silicon.
  A separate source review aligns the four Servo SVG consumers with Resvg
  0.50.0. A fresh Cargo resolution and locked offline replay verify the
  removal of Resvg 0.48.1, Usvg 0.48.1, and Harfrust 0.12.0. An additional
  isolated lock aligns Vello CPU 0.4.0 and Glifo 0.5.0 and removes the older
  Skrifa and Read Fonts versions. That resolution replays unchanged offline.
  The isolated Servo Canvas port adapts the new pixmap, image-source, and
  glyph error APIs. The patch applies and reverses with zero fuzz, and the
  pinned formatter parses the patched source. The updated pinned audit
  verified all 977 registry archives against the lock. Advisory and source
  checks pass. Dependency bans and licenses fail on all eight release
  targets. Each macOS target reports 43 duplicate-package diagnostics and
  94 license rejections. Replaying the raw audit logs confirms that the
  direct Servo 0.8.0 dependency is denied for MPL-2.0 on all eight targets.
  The targets share 25 duplicate dependency groups and 94 license
  rejections. Compilation and an offscreen frame remain pending.
  In a separate focused resolver, a verified `ipc-channel 0.23.1`
  manifest patch uses UUID 1.29.3 with `v4` and removes the only
  UUID 0.8.2 edge in the retained candidate. Locked offline metadata
  confirms the focused result on all eight release targets.
  The patched dependency now passes two Apple Silicon IPC smoke tests.
  Real Mach IPC transfers 8,192 bytes and a reply channel across processes.
  The forced in-process backend transfers separate payloads through distinct
  UUID v4 channels. Windows IPC acceptance and the full graph audit remain
  pending.
  A separate Mach2 candidate aligns Servo Base and Servo Profile with
  the existing 0.6.0 release. The exact clock and task-memory call sites
  pass with both Mach2 versions on Apple Silicon. The clock comparison
  uses two processes. The source review verifies pinned archives and
  refuses a tampered input. Removing Mach2 0.7.0 is a lock projection.
  Full graph resolution, iOS, licensing, and rendered output remain pending.
  A focused `env_logger` manifest candidate preserves its enabled features and
  aligns timestamps to Jiff 0.2.46. Locked offline metadata replays on all eight
  release targets and removes three Jiff 1.x packages from the isolated graph.
  The published formatter passes the epoch and precision tests with both Jiff
  versions. The full patched Servo graph still needs its own audit.
  A focused Petgraph 0.8.3 manifest patch selects HashBrown 0.17.2 while
  retaining the existing graph features. Locked offline metadata across all
  eight release target filters removes HashBrown 0.15.5 and FoldHash 0.1.5
  from the isolated graph. Both versions pass the native audio graph smoke
  with cycle detection, traversal order, and shortest paths.
  [Mach2 call-site comparisons](../reports/servo-embedding-probe/compatibility-mach2-native-smoke.json)
  [Focused Jiff resolver replay](../reports/servo-embedding-probe/compatibility-jiff-resolver.json)
  [Jiff timestamp tests](../reports/servo-embedding-probe/compatibility-jiff-native-smoke.log)
  [Focused Petgraph resolver replay](../reports/servo-embedding-probe/compatibility-hashbrown-resolver.json)
  [Native Petgraph tests](../reports/servo-embedding-probe/compatibility-hashbrown-native-smoke.log)
  [Patch replay and tamper rejection](../reports/servo-embedding-probe/compatibility-mach2-verification.log)
  [IPC UUID source review](../reports/servo-embedding-probe/compatibility-ipc-uuid-source-review.json)
  [Focused resolver replay](../reports/servo-embedding-probe/compatibility-ipc-uuid-resolver.log)
  [Native macOS and in-process IPC smoke](../reports/servo-embedding-probe/compatibility-ipc-uuid-native-smoke.log)
  [Focused native glyph comparison](../reports/servo-embedding-probe/compatibility-coretext-glyph.json)
  [Servo SVG source review](../fixtures/servo-svg-alignment/README.md)
  [SVG patch verification](../reports/servo-embedding-probe/compatibility-svg-alignment-verification.log)
  [SVG lock replay](../reports/servo-embedding-probe/compatibility-svg-lock-replay.json)
  [Font lock replay](../reports/servo-embedding-probe/compatibility-font-lock-replay.json)
  [Canvas source port verification](../reports/servo-embedding-probe/compatibility-canvas-source-port.log)
  [Canvas candidate policy audit](../reports/servo-embedding-probe/compatibility-canvas-pinned-audit.json)
  [Cross-target findings](../reports/servo-embedding-probe/compatibility-canvas-policy-findings.json)
  [Replay and invalid-input verification](../reports/servo-embedding-probe/compatibility-canvas-policy-assessment-verification.log)
  [Eligibility summary](../reports/servo-embedding-probe/eligibility-summary.json)

</details>

- Browser resource hosts (PDF and diagram assets) launched directly by the
  desktop run under a macOS Seatbelt policy through `sandbox-exec`. The
  policy denies by default and adds the system baseline, the host
  executable, read access to the pinned stages and read/write access to the
  private profile. The host's diagnostics reach the desktop through a pipe.
  The policy test confirms stage reads and profile writes and denies other
  reads and writes. The real host bootstraps and locks its profile under
  the policy (`browser_host_sandbox`, run with `CATE_TEST_BROWSER_HOST`).
  The brokered Servo page host is not confined yet.

- Custom theme import: Settings > Appearance "Import…" reads a theme JSON
  file (one theme or a list), renames taken ids with `-2`, `-3` and stores
  the themes as `customThemes` in appearance-settings.json. Imported themes
  join the catalog and the System menus, resolve before built-ins and can be
  removed (`design::theme::tests::an_imported_custom_theme_is_listed_selected_and_removed`,
  `importing_renames_taken_ids_and_reports_invalid_entries`,
  `appearance_preferences::tests::imported_custom_themes_persist_and_a_malformed_list_keeps_the_rest`).

- Settings > Terminal edits the workspace default shell (legacy
  `WorkspaceTerminalPage`): the "Default shell path" row sits under This
  workspace and applies `defaultShellPath` through the workspace settings
  service, which new terminals launch with; the device row is gone
  (`workspace_settings::tests::the_default_shell_edit_targets_the_workspace_setting`).

- SSH machines tolerate login output and explain refusals: the machine
  probe and every engine bridge print a marker before their output, so a
  banner, MOTD or profile output before it is skipped; SSH failures of the
  probe and folder browser read like legacy (`refused the login`, host key,
  unknown host, unreachable) instead of `exit status 255`
  (`machine_workspace::tests`, `machine_folders::tests`,
  `machine_bootstrap::tests`, `bridge.rs` banner and refusal tests).

- Runtime, connection and CLI parity (lane F): `--json` options explain
  themselves and `agent start` takes options after the prompt (a4f86ed1);
  start timeouts hide socket diagnostics (aeddaa0e) and a dial's network
  explanation is the main status (35cf6934); curated skills rank by stars and
  search every term across name and description (504cc279); Direct sessions
  send QUIC keepalives (0b08c669); a forbidden rendezvous registration is not
  retried (ed87bb87); `serve` publishes a private runtime.json (7e298871).

- `cargo xtask perf --resources` (50150670) measures release runtimes on isolated
  /tmp roots: one idle runtime 13.4 MiB RSS, 0.8 idle wakeups/s; four 53.2
  MiB, 4.4/s; 0% CPU. Desktop, browser and panel workloads remain pending
  (signed graphical run). [Baselines](../reports/perf/runtime-baselines-2026-12-04.md)

## Pending before a usable application

- App shell: two main windows can show one workspace (commit 4fa4f0ef). Each
  window is its own client with a per-window document recovery slot and
  identity (`<device>.window-n`, at most 8); the browser host stays up until
  the last attached window releases it. Pending: a Browser shown in two
  windows renders through the page host the first window launched (7addae54);
  when that window closes, the other window's page reloads in a new host
  launched with its own connector, because loopback routing belongs to the
  launching window's connector. A shared per-profile connector would remove
  the reload. No signed probe renders one Browser in two windows yet.
- Recovery of unproven/legacy endpoints, retained registry directory capacity,
  network/token admission, cross-platform SSH host acceptance and remaining
  domain services. Unix endpoint bind
  supplies the lock primitive; Windows named pipes and native Linux/Windows
  verification remain pending.
- A Windows named-pipe prototype type-checked and passed Clippy for
  `x86_64-pc-windows-msvc` in an isolated graph. The candidate wrappers fail
  maintenance and license review. Native process and ACL acceptance needs
  an eligible adapter and a Windows runner.
  [Windows named-pipe review](../reports/rewrite-windows-pipe-probe/README.md)
  A separate candidate uses the Windows bindings already in the pinned Tokio
  graph. It creates a pipe with a protected owner-only ACL and verifies the
  ACL on the connected handle. The Windows target check and Clippy passed.
  The checked-in probe verifies the upstream archive digest and runs the
  isolated fixture on a Windows runner. Native results and shipping
  integration remain pending.
  The probe resets a client that closes before accept while retaining its
  first-instance lease. The regression fixture checks competing ownership and
  that a subsequent client can exchange bytes. Windows-target Clippy passes
  with warnings denied.
  A reproducible source review verifies the patched Tokio archive and four
  changed files, the retained license, and all 20 registry package pins.
  The native runner performs the same review on its compile directory and
  requires one complete libtest suite with all five native cases passing,
  the owner subprocess helper ignored, and a matching aggregate result.
  Offline replay validates the retained suite again. Host-independent checks
  exercised missing, ignored, duplicate, malformed, and failed Cargo results.
  The workflow also runs on relevant changes pushed to the rewrite branch.
  The runner checks the native Windows machine type to reject emulation
  and emits a report only after all five cases pass. Offline replay checks
  the reported cases, pinned toolchain, current fixture fingerprints, and
  the patched archive. The runner resolves the exact compiled library test
  executable from Cargo metadata, verifies its AMD64 PE32+ headers, and
  launches it directly. Replay checks the retained executable against the
  recorded size and SHA-256. The extended fixture covers busy-dial cancellation,
  overlapping connections, and exclusive ownership while either stream is
  live. It typechecks for x86_64 Windows with the pinned Rust toolchain.
  All ten host-independent replay tests pass. The native job has no
  retained result.
  [Windows suite output replay](../reports/rewrite-whole-word-windows-replay.log)
  [Abandoned client regression check](../reports/rewrite-owner-private-pipe/abandoned-client-clippy.log)
  [Native runner evidence checks](../reports/rewrite-windows-pipe-native-gate-verification.log)
  [Current source review](../reports/rewrite-windows-pipe-current-source-review.json)
  [Windows probe source evidence](../reports/rewrite-windows-pipe-source-review.json)
  [Extended Windows fixture typecheck](../reports/rewrite-native-boundaries-windows-check.log)
  [Native report verification and rejection cases](../reports/rewrite-windows-pipe-evidence-replay.log)
  [Executable evidence replay and rejection cases](../reports/rewrite-selection-windows.log)
  [Windows replay suite](../reports/rewrite-workstream-windows-replay.log)
  [Current Windows replay suite](../reports/rewrite-parallel-workstreams-windows.log)
  [Pinned Tokio source review](../reports/rewrite-selection-windows-source.json)
  [Windows probe](../fixtures/windows-local-pipe/README.md)
  [Cross-target results](../reports/rewrite-owner-private-pipe/README.md)
- The portable engine archive has a dedicated x86_64 Ubuntu 24.04
  workflow. It builds the pinned release binaries, signs a disposable
  archive, verifies and installs it, and exercises runtime startup and
  shutdown through a private Unix socket. The job records the installed
  executable digests and ELF, kernel, and glibc diagnostics. The installer
  check requires rejection of a one-byte payload change before it can
  leave an installation, then retries after restoring the signed bytes.
  Evidence schema 5 retains the byte observations and payload digests, the
  refusal result, the install-root entries, and the successful retry receipt.
  Offline replay joins that receipt to the later reuse directory. All 18
  host-independent tests pass, including refusal with leftover files.
  [Archive install evidence tests](../reports/rewrite-linux-archive-install-witness.log)
  A private copy of the installed skill catalog also verifies that the
  runtime rejects a changed skill before opening its socket.
  The archive runtime gate now requires a competing start to preserve the
  live socket and registration. After a forced exit it requires the same
  workspace identity, a fresh epoch, the retained activity lock and data,
  and clean shutdown. Both starts negotiate the exact build identity and
  answer the version RPC on the private socket. The unadmitted probe is
  refused a workspace document read. The current protocol and lifecycle
  assertions passed on a freshly built macOS engine. The earlier macOS
  run also used the pinned bundled skills.
  The archive gate checks GNU loader and library references before executing
  the release inputs. It records the highest numeric glibc symbol requirement
  and the effective loader floor. Schema 6 requires a complete relocation
  tag set and the libc ABI marker for packed relative relocations. It
  rejects private glibc ABI dependencies. Installed digests must match the
  inspected binaries. Twenty-one replay tests pass. Cross-linked x86_64 ELF
  files exercise the glibc 2.36 floor and missing-marker rejection with
  LLVM's GNU-style diagnostics on macOS.
  Schema 7 also retains the mandatory x86 ISA notes from the inspected ELF
  files. The gate rejects requirements above x86-64-baseline and unknown
  mandatory bits. All 23 replay tests passed. Cross-linked ELF probes
  exercised the baseline, v2, v3, v4, and unknown-bit cases using LLVM's
  GNU-style diagnostics on macOS.
  [ISA replay](../reports/rewrite-linux-archive-x86-isa-replay.log)
  [Cross-linked ISA checks](../reports/rewrite-linux-archive-x86-isa-linker.log)
  [Archive loader replay](../reports/rewrite-linux-archive-relr-replay.log)
  [Cross-linked ELF checks](../reports/rewrite-linux-archive-relr-linker.log)
  [glibc 2.36 release notes](https://sourceware.org/pipermail/libc-alpha/2022-August/141193.html)
  Schema 8 pins the portable x86-64 archive to Ubuntu 24.04 and glibc 2.39.
  The fixture checks the native runner's OS and libc before executing the
  archive. Replay verifies the captured OS release and compares each ELF
  glibc requirement to the configured baseline. All 26 off-host tests
  passed. A native run on the declared baseline remains pending.
  [Baseline replay](../reports/rewrite-416-linux-baseline-replay.log)
  [Baseline configuration](../config/linux-engine-archive.json)
  Evidence schema 4 also verifies the three recorded exit outcomes, socket
  continuity until recovery, socket removal after clean exit, and the exact
  retained activity lock and data digest. Fifteen replay tests passed. The
  lifecycle collector ran against a freshly built macOS engine with private
  paths and produced matching process and socket observations.
  [Replay witness tests](../reports/rewrite-resume-address-linux-replay.log)
  [macOS lifecycle witness](../reports/rewrite-resume-address-darwin-lifecycle/runtime-protocol.json)
  The archive job verifies its retained evidence against the exact source build,
  current fixture and lock pins, installed binaries, GNU ELF diagnostics, and
  runtime lifecycle logs. The same verifier can replay downloaded evidence
  offline. The receipt binds the raw readiness and control replies from
  both boots. Replay also checks each retained ELF header for the expected
  64-bit little-endian x86_64 executable architecture and type. Native
  preflight and offline replay require the protocol compatibility declared
  by the exact checkout. Offline replay also verifies that both boot
  registrations match the exact workspace and their independently observed
  socket identities. Ten host-independent tests cover valid replay, changed
  provenance, ELF diagnostics, notices, lifecycle, and stale or malformed
  protocol or registration evidence. The lifecycle probe also passed with a
  fresh macOS fixture engine.
  The archive fixture now expects exact reinstall to reuse the signed
  installation and refuses to overwrite a disposable installation with
  modified notices. Offline replay checks both outcomes, the installed file
  identities, and the notice digests. All 13 host-independent tests pass.
  [Portable archive fixture](../fixtures/releases/linux-engine-archive.md)
  [Host-independent fixture checks](../reports/rewrite-linux-archive-host-independent.log)
  [Tamper and retry harness checks](../reports/rewrite-linux-archive-tamper-host-independent.log)
  [Bundled skill rejection harness checks](../reports/rewrite-linux-archive-skill-host-independent.log)
  [Runtime lifecycle on macOS](../reports/rewrite-native-batch-darwin-lifecycle/result.json)
  [Recovery and protocol admission on macOS](../reports/rewrite-native-boundaries-darwin/result.json)
  [ELF loader and glibc checks](../reports/rewrite-portable-recovery-elf-final.log)
  [Retained Linux archive evidence replay](../reports/rewrite-linux-archive-evidence-replay.log)
  [Both boots' protocol evidence replay](../reports/rewrite-linux-archive-protocol-replay.log)
  [ELF header evidence replay](../reports/rewrite-linux-archive-elf-header-replay.log)
  [Checkout protocol compatibility regression](../reports/rewrite-editor-actions-linux-replay.log)
  [Registration evidence replay](../reports/rewrite-history-clear-linux-replay.log)
  [Fresh macOS runtime lifecycle](../reports/rewrite-history-clear-archive-runtime.log)
  [Installation retry evidence replay](../reports/rewrite-parallel-linux-replay.log)
  [Current Linux replay suite](../reports/rewrite-parallel-workstreams-linux.log)
- Cross-language capability/client generation, Windows device keys and network/caller
  admission, resource ticket/channel lifecycle and continuous binary streams,
  registries, other durable state and client connections. Full domain boot
  and native machine prompting remain pending.
- Other state-owner integration, a real power-cut durability run and Windows
  private-file/atomic-replacement durability verification. Runtime documents use
  the JSON primitive, and local device records use its strict loading mode;
  other security state and shell-owned settings/runtime pins remain pending.
  The runtime document owner now watches its file: an external edit or
  replacement moves aside as quarantine evidence with the retained warning
  and the owner republishes its state. Startup keeps at most eight
  quarantine artifacts, none older than 30 days. Other owners load strictly
  and never quarantine, so they publish no quarantine warning.
  An explicit flush or shutdown retries a document write that failed with
  an I/O error; success withdraws the blocked warning and reports durability.
- Cross-language RPC bindings, other-platform document upload verification,
  stable client identity, client recovery
  journal application composition, recovery-conflict UI/edits, conditional undo,
  complete panel definition metadata and actual session guard/resource lifecycle
  integration. Additional document/layout operations remain pending.
- Adoption of the evaluated GPUI/GPUI Kit source changes after real window and
  AppDriver verification and the complete dependency/asset inventory.
- Servo builds and native surfaces on the remaining desktop targets,
  sandboxing of the brokered Servo page host, production-signed release acceptance, and native
  diagram presentation.
  Browser marked-text composition and native input-method acceptance remain
  pending. The Servo 0.8.0 source replay verified the original archives and
  relevant staged code. The current composition handler resolves DOM focus
  for each event and has no rollback of the selection replaced by marked
  text. [Source replay](../fixtures/servo-svg-alignment/ime-source-replay.md)
- Diagnose the intermittent first-frame timeout in the graphical Browser
  fixture. One run on the rebuilt host reached the origin for the page and
  its repaint request, then timed out before it displayed the first frame.
  The final app passed through scroll. The graphical probe now covers the
  host exchange deadline, verifies its own foreground window, and reports
  the origin request counts. Shared initial-frame failures were observed
  with both the previous and title-capable stages. In one traced run the
  canvas admitted the frame with its window occluded and inactive.
  Foreground runs also needed retries. The title, redirect, and scroll
  witnesses eventually passed with the title-capable stage.
  In a later trusted dev run, both the scroll and reload probes initially lost
  the owned window during capture. The PDF probe initially timed out at
  “Opening PDF.” All three passed on retry against the same app bundle.
  The compatibility 215 and 216 runs with frame tracing recorded an
  accepted copy and paint, then repaint and scroll. The 216 Editor wheel,
  title-drag, concurrent Browser, and reload probes also painted.
  Three fresh signed v4 runs with the historical wheel fixture and frame
  tracing passed on their first product attempt. Each recorded one page
  request, one repaint request, an active and visible window at frame
  admission and paint, and a 959-pixel wheel change. No new timeout or
  cause was observed.
  Three more traced wheel runs on 2026-12-03 also passed
  ([1](../reports/native-window/run-a52ad7b99712de51/probe.log),
  [2](../reports/native-window/run-f26e41b5de84a3b6/probe.log),
  [3](../reports/native-window/run-8748a493c4394ba6/probe.log)).
  The retained failure captures show two different end states. The
  wheel timeout (`run-afa55331848cfe0c`) shows "Live page rendering is
  unavailable" in an inactive window, so the desktop worker ended its pull
  with an unavailable outcome after the script had issued its repaint
  request. The foreground timeout (`run-0f9bb57bb419381a`) shows "Loading
  page…" in an active window with no repaint request, so no frame reached
  the canvas and the page script's fetch never reached the origin. The
  occluded run admitted a frame but its capture still showed "Loading page…",
  because the occluded window did not redraw. The broker now returns the
  page host's error output on a private pipe, and the desktop copies a
  bounded 64 KiB prefix into its own diagnostics, so host publication
  errors appear in the probe log beside the frame trace. A traced Servo host
  can be rebuilt with `fixtures/servo-svg-alignment/rebuild-host.py`; its
  composition matched the v4 stage, and the full build has not been run.
  Four traced wheel runs with host diagnostics on 2026-12-03 reproduced
  neither failure kind. One painted the first frame and repaint while active
  and then lost focus and Canvas tool state to foreign input before the
  scroll capture. Three stopped before the Browser panel existed, under load
  from concurrent builds. No host diagnostic line appeared.
  [Lane D round 2 runs](../reports/browser-lane-r2/first-frame.md)
  [v4 reproduction details](../reports/browser-pdf-lane/2026-12-03-v4-first-frame-reproduction.md)
  [Compatibility 215 frame trace](../reports/native-window/run-462d4ae55dc78b15/probe.log)
  [Compatibility 216 frame trace](../reports/native-window/run-4aebcb2550f9b4a3/probe.log)
  [Scroll capture failure](../reports/native-window/run-996094de62b28f17/desktop-browser-panel-dev.err)
  [Reload capture failure](../reports/native-window/run-c5064897e9833ae0/desktop-browser-panel-dev.err)
  [PDF timeout](../reports/native-window/run-b00575627c2356e5/desktop-pdf.err)
  [First-frame timeout](../reports/native-window/run-afa55331848cfe0c/desktop-browser-panel-dev.err)
  [Final graphical run](../reports/native-window/run-08fd791cc6cb4958/desktop-browser-panel-dev.json)
  [Occluded window trace](../reports/native-window/run-2934b068b743d4e8/probe.log)
  [Foreground first-frame timeout](../reports/native-window/run-0f9bb57bb419381a/desktop-browser-panel-dev.err)
- Complete graphical terminal interaction, collaborative editing and other product workflows.
- Review of generated legacy cases, replacement ownership and tests.
- Real provider CLI fixture registry, versioned installations and contract suites.
- Asset provenance for Mermaid (ELK corresponding-source review) and
  MathJax (STIX2 glyph source review), still pending in
  `assets/manifest.json`, Windows/Linux icon formats and reproducible
  viewer/binding generation.
- Custom theme import (legacy Settings > Appearance import of a theme JSON);
  only the 19 built-in themes load, editor syntax colors included.
- Development watch, restart and graphical launch on other platforms.
- Coverage for branches and doctests, fuzz targets and controlled performance
  baselines.
- UniFFI/Swift project, simulator/native tests and graphical permission probes.
- Release distribution: Developer ID signing and notarization (needs the
  team's credentials), an Apple provisioning profile approving browser
  passkeys, Developer ID signing of the archived engine binaries (their
  notices bind the unsigned hashes), the production engine/feed keys,
  entitlement review,
  publication of feeds and artifacts, Windows/Linux packaging, and a
  `welcome-restart` run between two independently built product versions.

The reserved xtask commands for these integrations return nonzero. Native test
entry points are opt-in and fail until implemented. Release asset and coverage
inventory completeness checks fail while pending work remains. No ignored passing
test, placeholder window, empty release publisher or migration layer is included.
