# Rust rewrite status

The Rust rewrite includes the workspace runtime (`cate-engine`), the `cate`
CLI, a native macOS desktop shell built on GPUI, an isolated Servo browser
host that the desktop launches, and a mobile client core with an iOS app.
The source base is origin/main at 4ccb5120. The legacy source is available
in Git history and the sibling checkout.

## Implemented

### Runtime and transports

- Typed envelopes with bounded control and binary framing and strict JSON
  (duplicate members rejected). RPC contracts come from one declaration
  list. Negotiation is deadline bounded; equal protocol versions
  interoperate across releases and a mismatch returns recovery-only
  metadata. Version exchange does not grant admission.
- Unix endpoints use a private directory and mode-0600 sockets with
  peer-user checks. Over-long socket paths connect through a private /tmp
  link. A registry lock and kernel-held activity leases allow one runtime
  per workspace per data namespace, with bounded capacity and identity
  checked stale-socket recovery. `cate-engine prune-workspace-staging` and
  `prune-empty-workspace-runtime` reclaim abandoned state. Each runtime
  gets a fresh random epoch.
- `cate-engine serve ROOT --data-root PATH` composes the runtime, drains on
  SIGINT or SIGTERM, prints one readiness record and publishes a private
  runtime.json. The stdio bridge connects first and auto-launches the
  engine. Closing a workspace or quitting leaves it on purpose: by default it
  stops two seconds after its last client left, and the app asks first when
  work runs. After a dropped connection it waits five minutes.
- A runtime stuck in shutdown is taken over. An unwritable log does not
  block readiness. The log uses single-line records with severity and
  scope and rotates. Desktop-started runtimes get the account shell and
  login environment.
- Bulk transfer uses resource channels with SHA-256 checks. Files up to
  16 MiB stream; buffered APIs take 2 MiB. Uploads reserve quotas and stage
  in private unlinked files.
- Direct uses QUIC with TLS 1.3 and pinned Ed25519 keys on both ends, with
  keepalives. Relay routes use inner pinned TLS. The desktop tries Direct
  first, falls back to relay on a pre-auth timeout, and tries the saved
  address before rendezvous discovery. A managed macOS listener can
  publish through Bonjour with an explicit helper.
- Single-use loopback tunnels work over Unix, the stdio bridge, Direct,
  relay and SSH. Browser loopback routing keeps the original origin and
  port and refuses other destinations.
- Machines (SSH and WSL) use the same framed protocol. Discovery reads SSH
  aliases and WSL distributions from injected sources. Commands share an
  OpenSSH control socket per prompt scope and a private askpass port.
  First-time setup provisions a signed engine. Banners and MOTD are
  skipped, and SSH failures read like legacy.
- Stop is persisted before it is acknowledged. Shared or busy workspaces
  need approval bound to the window and epoch, every client gets a Stop
  notice, and Start restores a stopped workspace. Opening a folder that
  overlaps an active workspace reports that workspace.
- Folder Not Found is shown only for a folder that is gone, on this computer
  or a machine. A workspace without a rendezvous entry, socket, engine or
  saved pairing shows Workspace Runtime Unavailable.
- Updates and repair: idle runtimes update in place, a busy sole workspace
  updates after confirmation, and older compatible engines upgrade once
  per connection. Incompatible engines are repaired when idle or after
  confirmation, locally and on machines. Startup verifies the engine
  selected in device state.
- Releasing a private file lock frees it at once, also while another thread
  starts a process. The engine's build lease stays with the started runtime.
- Lifetime and power: `always available` suppresses idle shutdown. The
  agents, commands and clients triggers each hold the runtime and the
  automatic keep-awake while set. Manual keep-awake holds a macOS
  `caffeinate` assertion.
  An expired idle grace waits for the runtime's own settings poll and short
  jobs, up to a second, instead of starting again.
- Foreground repository, search and skill work waits for the serialized
  trust worker (16 queued slots). Retained warnings reach admitted clients
  through a notification poll. Presence supports 64 connections.
- Direct pairing invites warn when the network keeps devices apart and
  explain "Anywhere" when unreachable.

### Security, admission and durability

- Device identities are Ed25519 keys in a strict atomic JSON store. Hello
  carries a key, name and declared client features.
- Direct pairing works like Electron's join codes: the host creates a
  single-use 120-second invitation without knowing the guest, after
  confirming that whoever joins can use the machine as its user. The code
  pins the runtime key; the runtime binds the device key that proves the
  secret on its TLS connection. A wrong code consumes nothing.
  `cate-engine direct-access` manages status, invitations and revocation.
  Managed Direct checks the peer's interface prefix.
- Workspace trust is a durable shared decision; missing state is
  untrusted, and first-open answers bind to the pending open.
- Each Cate PTY gets `CATE_SOCKET` and a fresh 256-bit `CATE_TOKEN`. Only
  a digest is kept, and it fails closed on stop, revocation and shutdown.
- PTY callers get API-only admission checked per request. CLI policy has
  Electron's `cliEnabled` and `cliControlEnabled`, both on in a fresh
  workspace, and refuses browser passwords until they are turned on. Settings
  has the CLI page for them, with Reinstall skill for the workspace's
  installed copies of the Cate CLI skill. A corrupt
  `workspace-settings.json` is quarantined, shows `SettingsQuarantined`
  and refuses the CLI until a valid file exists.
- Agent hook reports bind to the session by terminal credential and Unix
  peer identity, and on macOS Codex hooks also bind to process ancestry.
- File access is confined (patched cap-std). Escaped symlinks return
  `Unauthorized`.
- JSON storage validates, quarantines, replaces atomically with sync and
  detects external edits. Fault tests recover torn, empty and lost-rename
  images, and a killed runtime keeps every acknowledged change.
- The document owner quarantines external edits with a warning and keeps
  at most eight artifacts for 30 days. A valid offline hand edit is
  adopted at next start. Flush retries a failed write. Other owners load
  strictly.
- Text buffers publish signed checkpoints; unsaved text survives a killed
  process.
- Release builds ignore desktop path overrides except the data root and
  never enable dev control, dev trust or test probes. Engine installs
  verify a signed manifest under a pinned release key.
- PDF and diagram hosts run under a deny-by-default Seatbelt policy.
  Browser routes deny private addresses and DNS rebinding.
- Saved Browser passwords live in the Keychain. Only host clients read
  or save them; agents and `cate` never see them. The Passwords tab lists
  origins and usernames and never shows a password, as in Electron.
- A repository-scoped GitHub credential file is used only for its trusted
  origin.

### Workspace document and Canvas

- The pure document model has typed IDs, six panel kinds, window and
  canvas mini-dock trees, relations and worktree metadata, with atomic
  batches and resource guards. The runtime owner queues commands, keeps
  retry receipts, coalesces writes and uploads large batches.
  `cate-engine backup-document` and `restore-document` work offline.
- Clients keep confirmed and optimistic state with a recovery journal and
  durable checkpoints.
- Undo and redo cover geometry, moves, split sizing, titles, relations,
  closes of panels and detached windows of any kind (a running terminal
  comes back as a new one), and recoverable close of finished terminals
  (up to four final screens). A runtime-rejected
  edit is withdrawn without a message.
- Dock: split stacks, tab bars, dividers, Electron's panel menu, "+" and
  split buttons that open the "Open a surface" picker, an empty-window
  chooser, edge drop strips, detached windows and per-client maximize of
  a window stack. Canvas nodes have no Maximize, and there is no Split
  Down or detached Move to Main Window button, as in Electron.
- The canvas zooms between 30% and 300%; its buttons, menu items and keys step
  by 10% around the middle of the view.
- Canvas nodes draw a mini dock and carry a creation index. The placement
  picker ports legacy `placement.ts`, with the "Recommend where new panels
  go" setting on by default.
- Nodes move by title drag and resize from edges, corners and shared
  borders. Snap to grid is a device preference in Settings > Canvas, off
  by default. Auto Layout Canvas (Shift-Command-L) and Tidy Grid
  (Command-G) are single guarded edits; Auto Layout ends with Zoom to Fit. Reveal centres a panel at the
  current zoom, and Command-Backspace closes only a panel the user works in.
- Select and Hand tools, marquee selection, minimap, bottom toolbar with
  Keep Awake and a zoom percent that resets zoom, the agents in a menu over
  New terminal (by pointer and keyboard), Electron's right-click
  menu, node lock, stacking order and the legacy keyboard set. Wheel, pinch and camera easing follow legacy. Nodes fade in
  and out, and off-screen nodes unmount after the camera rests.
- Relations draw as neutral curves with one midpoint control. The node
  grip connects by drag or by its "Connect to…" menu, and the midpoint
  control removes the connection.
- Relations are untyped connections with no kind, label or saved-label
  library. A pair connected in either direction is refused again, loops
  are allowed, and mobile creates and removes connections.
- OS file drops open Files panels at the drop point, copying outside files
  to `.cate/tmp`.
- With two or more ready worktrees, tabs take the worktree color and "New
  Terminal" offers a worktree list.
- Terminal, Review and Files tabs switch to another worktree. A file missing
  there becomes a draft with its text. Unsaved edits ask first.
- Browser viewport settings persist per panel (Mobile, Desktop or Custom
  up to 4096 px). Presence groups collaborators by device.
- Save-blocking and quarantine warnings post a system notification and
  disable layout edits.

### Terminal

- The runtime owns up to 64 sessions. Restore never launches programs.
  PTYs come from the trusted process registry and output is parsed by a
  patched Alacritty core.
- Shell profiles are frozen before start and login environment capture is
  bounded. Each launch reads the workspace `defaultShellPath`, which
  Settings > Terminal edits. A shell reopens in its last directory after a
  restart, and shells can bind to a Ready worktree.
- Continue in Shell (iOS) moves a finished command's grid into the
  configured shell.
- Input encoding is shared with iOS: xterm modes, Kitty keyboard
  enhancements, legacy CSI u, bracketed paste, focus reporting and
  line-editing chords. Mouse reporting supports the common encodings.
  macOS IME commits through the shared encoder.
- The native view paints from the app theme and running shells answer OSC
  color queries with it.
- Scrollback, drag, word and line selection, copy, a one-row Find bar and
  a durable scrollback override work.
- Command-click opens OSC 8, plain web and `path:line:col` links;
  loopback goes to the workspace Browser.
- Fit Terminal, in-place rename, "Starting terminal…", "Failed to start
  terminal" with Retry, and close confirmation only for running programs.
  Dropping a Files row pastes its path.
- An agent's tab shows its logo, a pulsing title while it works and the
  attention color while it waits. The line under the output shows its
  status, missing hooks, changed lines (opens Review), and the connected
  panels: whether their context goes with the next message, was just sent or
  is off, with a preview that opens as an Editor draft. Editors connected to a
  terminal save by themselves. The desktop terminal has no agent chat, prompt queue, live usage,
  Resume agent or status notices, as in Electron.

### Editor, Files and Search

- Every Editor of a file, in one window, in several windows or on several
  devices, shows the same text. Several people can type at once: nobody's text
  is lost and nothing is asked. Text typed while the connection or the runtime
  is gone joins what others wrote meanwhile. Undo and Redo take back only what
  was typed in the same Editor.
- Saves are durable transactions. Save As writes a file with optional
  folders and reviewed overwrite, and the Editor changes over to it. The
  source's unsaved text goes away unless another Editor shows it. Missing
  files can be recreated.
- Clean buffers adopt disk changes. Dirty buffers offer Reload, Keep Draft
  and Merge Changes. Recovered drafts reopen after restart.
- Non-UTF-8 files open read-only.
- Find and Replace support Match Case, Whole Word and regex. Control-G goes
  to a line. Every close asks about running programs and unsaved files
  first, and nothing closes until the runtime accepted the answers.
- Files lives only in canvas Files panels. The header's Files and Search
  toggles show the tree and search, as do Toggle File Explorer
  (Shift-Command-X) and Find in Files (Shift-Command-F) while it is focused. Repository's Open File and workspace handoffs
  open the file in a Files panel.
- Files: watched listings that refresh cached expanded folders, an
  expandable tree, multi-selection, New File, New Folder, Rename, drag
  Move, permanent Delete and Copy Path. A folder loads up to 80 runtime
  pages (10,240 entries) at a time. More files continues the same listing,
  and entries beyond the first group support normal file actions. Row
  menus offer Open on Canvas, Copy, Paste, Rename, Copy Path, Copy Relative
  Path, Copy Name and Delete.
  Linked and adopted worktree files open through their own owners.
- OS drops of up to 16 files (8 MiB each), Copy N Items and Paste across
  workspaces, and Open on Canvas. Option-drag copies within a workspace.
  Dragging files between workspaces copies them and preserves the source
  and clipboard. Clicking a PDF opens the PDF preview.
  Office documents, and PDFs without the browser host, open a local copy
  in the default app (Electron renders DOCX in the editor; Rust has no
  DOCX renderer).
- Image previews decode PNG, JPEG, static WebP and SVG.
- Search covers names and content with regex, whole words and include
  globs, and respects ignore rules. Restricted workspaces search names
  only.

### Repository, Worktrees and Review

- Git reads use pinned Gitoxide, and repository watches follow refs.
- The Repository overlay (sidebar button, Command-Shift-G, palette) has
  Source Control and Pull Requests tabs over the canvas. Pull Requests
  lists the `gh` account's authored and review-requested pull requests with
  search, sort, filters and device-code sign-in, and checks one out from its
  row or by URL. "Open in Cate" shows the pull request's own changes against
  its merge base and opens a terminal in its worktree. The header picks the Git remote and links to its GitHub
  pages. Settings › GitHub shows the account and signs in. Tested only
  against a fixture `gh`.
- Repository Source Control shows Changes, Staged, Working Tree, the latest
  30 commits and branch comparisons in a virtualized diff viewer. Like
  Electron, the diff header has Collapse all and a Display menu (Split
  diff, Word differences, Wrap lines, Ignore whitespace, Full file
  context), with image comparisons.
- Stage, Unstage (per file, all files and paired renames) and confirmed
  Discard of every kind of tracked change. Untracked files go to the trash.
  Commits run hooks and can sign with SSH, OpenPGP or X.509 keys from
  host-private files.
- Branch create, switch, track, delete and merged cleanup. Fetch,
  Pull and Push through the user's own Git. The commit card has Electron's Stash changes
  and Pop latest stash icon buttons.
- Worktrees is Electron's read-only list: the primary checkout and each
  ready linked checkout, tagged "changes" for the current scope. A row
  click switches the Changes scope; a checkout Cate does not own yet is
  adopted first. The canvas worktree menu updates and merges checkouts and
  discards them with their branch and panels after one confirmation; Settings >
  Worktrees can keep the panels. PR checkout from a GitHub link. Colors follow legacy
  `pickWorktreeColor`, with green reserved for the primary.
- Review shows authenticated agent edits from all seven providers per
  terminal source, grouped by conversation, commit and PR, with live
  updates, search and saved display options.
- Review and the Skills catalog match Electron: a Review scope chip, options
  menu with Collapse all files, inline Retry and Pagination pagers; Skills
  search as you type with per-skill Install for, Update and GitHub actions.

### Agents and providers

- Claude Code, Codex, OpenCode and Pi have launch and resume arguments, an
  activity model and hooks with Auto, On and Off modes.
- On iOS, agent terminals open a Conversation with transcript, tool
  steps, queued and failed prompts, and a composer. Conversations page
  from each provider's own store, and session titles become captions.
- The prompt queue delivers text when idle and confirms through hooks. A
  started agent gets its first prompt through it. `cate agent start` can
  run in an idle terminal or a new worktree.
  All of them accept up to 20 files with a queued prompt. Interrupt
  and Resume Agent work on iOS, including after a runtime restart.
- Settings > Providers shows each CLI, version, sign-in and hook mode and
  opens install or sign-in terminals.
- Pinned installed-provider gates run Claude Code, Codex, OpenCode and Pi
  against loopback fixtures in confined sandboxes.
- Permission and needs-input alerts, sidebar threads of every open
  workspace, and a Usage view (cost, tokens and Claude Code
  and Codex limits).
- Skills: bundled, curated and registered GitHub skills can be previewed,
  installed, updated and removed; mirrors follow linked worktrees.

### Browser and PDF

- One browser host per workspace profile, shared by windows showing that
  workspace. The Servo renderer in `cate-browser` renders, repaints and
  scrolls pages in the dev app on Apple Silicon. Desktop pauses frame pulls
  for pages outside its visible views.
- A page with the keyboard gets the keys with Command, Control or Option, the
  named keys and Cut, Copy, Paste, Delete and Select All from the Edit menu. It
  gets the clipboard text only with the person's own paste. Most app shortcuts
  run only if the page did not use the key. Text only. Fixtures check it with
  the real host; a signed run is pending.
- Tabs are durable in the document. The toolbar has Back, Forward, Reload,
  Force Reload, page zoom (25% to 500%), viewport presets and bookmarks.
  History records visits and feeds address suggestions.
- The Browser panel holds its data as in Electron: a Bookmarks submenu,
  History and Passwords tabs, a Downloads popover and a bookmark star. The
  address bar is always a field, it takes the keyboard when the user goes back
  to a Browser on the start page, and custom size sits in the menu. Settings
  has a Browser page.
- `cate browser` page operations: snapshot, find, click, fill, wait,
  screenshot, hover, check, select, drag, dialog, console, network,
  viewport and tab commands.
- Signed fixtures verified isolated IndexedDB persistence, authenticated
  loopback WebSocket routing, and the exact Browser upload bytes. The
  native tab showed its favicon from a same-origin redirect.
- Desktop handles AppKit marked text and sends committed text to the focused
  Browser. A development-only saved-login fixture supports one-use fill
  at a literal loopback origin with an injected data root and local runtime.
- PDFs open in the isolated host with pinned PDF.js and a 32 MiB quota,
  with navigation, zoom, find, links and text copy.

### Markdown, images and diagrams

- The Markdown preview takes the source's place, as in Electron (Preview
  and Source toggle). It follows unsaved edits, renders local images
  (PNG, JPEG, WebP within bounds), keeps long code lines scrollable and
  copies fenced code exactly.
- Markdown links open workspace files through Files and web links in a
  Browser tab.
- Diagram fences can render through the browser host with pinned Mermaid
  12.3.0 and MathJax 4.1.3 stages.

### CLI

- `cate serve [PATH] [--connect] [--json]` reaches or starts the runtime
  through the adjacent engine.
- Panels: `cate panels list|get|current|target` and `cate panel create`.
- Terminal: `inspect`, `cursor`, `send`, `resize`, `read`, `prepare`,
  `launch`, `stop`, `shell-profile`, `shell`, `login-status`,
  `capture-login` and `continue`.
- Agents: `start`, `types`, `send`, `prompts`, `withdraw`, `interrupt`,
  `list`, `wait` and `read`.
- Browser: navigation, tab, input and page-operation commands.
- Editor: `cate editor open`.
- An unreachable socket, unknown token or missing `CATE_SOCKET` or
  `CATE_TOKEN` exits 3. Help wraps to the terminal width.

### App shell, windows and settings

- Questions and errors are drawn in the window instead of as native alerts,
  one at a time. There are no toasts: agent and workspace alerts are system
  notifications for every workspace the window has open, and success and
  progress show no message. The system notifications and the click on one are
  not checked on screen.
  VoiceOver reading them and a question over a live Browser panel are not
  checked on screen.
- An app that stops responding for 15 seconds asks in a native alert to keep
  waiting or reload. An uncommitted commit message is lost; the alert
  says so only while the Repository overlay shows it.
- After a reload or a crash the app starts again with every main window at its
  place, the workspace each one showed and its connections to other local
  workspaces. SSH and paired workspaces a window did not show stay under Not
  open. After three crashes within 30 seconds it asks first. Force Quit and a
  kill end the app. Not checked on screen.
- The legacy shell: theme tokens, sidebar, settings overlay and
  Welcome. No header bar: Show Sidebar sits beside the window controls, and
  a workspace that cannot be used shows Electron's ConnectionBlocker card
  (Try again, Close Workspace, Update and Stop Work…) over its main area. All 19 legacy themes load,
  with System light and dark mapping. Custom themes import from a theme
  JSON and are stored as `customThemes`; an imported theme's card has
  Remove theme with a second-click confirmation. Every theme card has Export
  theme, which writes the theme's JSON.
- Before a workspace shows, the window has Electron's opening surface: the
  Cate logo, and after a 400 ms grace an Opening workspace card. One card
  shows the trust question ("Don't open" / "Trust and open"; declining is
  not remembered), a runtime update, why the open failed (Try again, Close
  Workspace, Open {name} for an enclosing workspace) or Workspace stopped
  (Open Workspace).
- Menu bar in legacy order, command palette (Command-K) listing menu,
  canvas and panel commands, recent files and file search.
- Several main windows, each with its own navigation and runtime
  connection; two windows can show one workspace. Detached windows,
  window frame restore and "Other windows" in the panel tree.
- Sidebar: workspaces (those on another computer with its glyph, name and a
  tinted card), panel tree grouped by worktree, a search field,
  agents that need attention in every open workspace as Electron's cards
  (resting the pointer on one of the shown workspace shows its panel for the
  moment), collaborator avatars on the shown
  workspace's row, the collapsible sections Workspaces, Shared with you, Not
  open (after a minute without a connection) and Running in background (open or
  stop what still runs on this machine, read again every 15 seconds while the
  app is in front), What's New and Electron's update icon button (Check for
  updates, Restart to update, Update failed. Click to retry.). Restart to
  update opens the update dialog. The plus button and Command-O
  open the workspace picker over the workspace. Tab stays inside an open
  overlay, and closing it gives the keyboard back. Multi-select, reorder, rename, close,
  resize (220 to 400) and right-click menus.
- Settings pages: General, Appearance, Notifications, Canvas, Editor,
  Terminal, Browser, Agents, Skills (skill sources), Availability,
  Shortcuts (53 custom shortcuts, with the canvas zoom, navigation, selection and tool keys; one recorded over another action's says "Also bound to" and can clear it there) and Sidebar. Skills (Option-Command-S) is its own overlay. Availability
  (Power) has Electron's After closing choice (Stop it by default, Finish running work,
  Keep available, or Custom for any other trigger list), Include terminal
  commands for Finish, the paired devices that cannot connect once the
  workspace stops (with Stay available), the computer it runs on and wording
  for one that sleeps or a server, who is connected, the Cate version,
  and Stop Workspace…, whose question names the running work and which stops
  at once when none runs. Device
  UI scale applies to text, chrome, terminal, Files, palette, toolbar, tab
  bars and minimap. The canvas world itself does not scale with it.
  Workspace settings are a generic service over the full legacy catalog.
- Help > Show Tutorial, Check for Updates, What's New and Warn before quit
  work. Join pairs devices over Direct and the Workspaces view opens SSH
  folders. File > Share Workspace… opens Electron's Share dialog: Host
  computer only or Nearby access, Invite a device with a QR code, the code and
  the link to copy, and Devices with access with names, last seen and a confirmed
  Remove. Narrowing access asks first. Scanning the QR code with a phone and the
  dialog's look are not checked on screen.
- `cate-desktop` accepts repeated `--workspace`.
- A lost connection is retried without end. Sleep and network changes are
  simulated in tests; neither was tried on a real Mac.

### Mobile

- The Rust mobile bridge shares history, navigation and document rules
  with the desktop. UniFFI Swift bindings run on the iOS simulator and
  macOS, and the iOS Xcode target links them.
- iOS pairs with invitations, saves workspace history to the Keychain and
  reconnects on network changes.
- iOS shows panels, a terminal with input, scrollback, copy, paste and
  find, a conversation with prompt queue and interrupt, Resume Agent,
  relations, worktrees, presence, storage warnings, keep-awake controls,
  read-only Editor files and agent edit diffs.
- Pushes are sealed per device and registered with each open workspace.

### Performance

- `cargo xtask perf --terminal-screen`, `--terminal-pty` and `--resources
  [--desktop]` measure release builds. One idle runtime uses 13.4 MiB RSS
  and four use 53.2 MiB, at 0% CPU. Idle native footprint is about 47 MiB
  against 270 to 345 MiB for Electron.
- The isolated PDF host peaked near 207 MiB RSS for 25 MiB and 64 MiB
  files.

### Release, packaging and updates

- One root workspace with pinned toolchain, lockfile and lint policy.
  cargo-deny checks advisories, sources, licenses and bans on every release
  target against a pinned snapshot.
- Build IDs derive from a clean tree. Builds report exact dependency
  inventories and notices.
- `cargo xtask package` builds engine, CLI and desktop with notices, signs
  the engine archive, ad-hoc signs the app with hardened runtime, and
  writes an update archive, `release-candidate.json` and `SHA256SUMS`.
  The macOS minimum is 12.0. `cargo xtask release-gate` rechecks a
  candidate; CI runs it on arm64 and x86_64.
- The packaged desktop starts on its own with the bundled engine and data
  root `~/.cate/native`. The app bundles the PDF host, PDF.js and its
  notices.
- Engine releases: signed feeds, verified archive install, a signed
  package cache with pruning and retirement, and device pins with leases.
- Desktop updates: signed feed fetch, staging, journaled activation with
  rollback, and Restart to Update. `test-update` scenarios
  `packaged-app-recovery`, `welcome-restart`, `engine-feed-recovery` and
  `engine-activation-recovery` pass.
- The Servo candidate passes the pinned dependency checks on eight targets
  with reviewed exceptions. The GPUI graph is enabled on macOS with
  reviewed exact-version allowances.

### Testing, coverage and xtask

- `cargo xtask` provides setup, doctor, check, test, build, build-engine,
  coverage, dev, perf, package, release-gate, test-native, test-e2e,
  test-update and test-installed-agents.
- `cargo xtask dev --native --fresh` builds and ad-hoc signs a dev app
  with isolated data; `--watch` restarts safely and `--trust` pre-trusts
  the disposable project.
- Native probes and the desktop E2E runner share one lock and keep
  diagnostics under `reports/`.
- fixtures/coverage/workflows.json maps legacy workflows and scenarios to
  replacement tests; `cargo xtask inventory` validates it and prints the
  current covered, excluded and pending counts.

## Pending before a usable application

### Runtime and transports

- Recovery of unproven or legacy endpoints, retained runtime-directory
  capacity, network and token admission, cross-platform SSH host
  acceptance and remaining domain services.
- Windows named pipes. A candidate built on Tokio's Windows bindings
  creates an owner-only pipe and type-checks for Windows, but the native
  runner has no retained result and shipping integration is pending. See
  the [Windows named-pipe review](../reports/rewrite-windows-pipe-probe/README.md).
- Native Linux and Windows verification of registry maintenance, staging
  cleanup and the search-only confinement regression.
- Live SSH host authentication and native Windows WSL integration for
  machine startup, install, repair, updates, folder browsing, askpass and
  discovery. Production release feed for first-time machine setup.
  Remote orchestration of bridge lease transfer. Bridge panel job
  retention and SSH/WSL host prompts.
- The Cate Connect service (`crates/cate-connect`: rendezvous, relay, APNs
  delivery) is tested on loopback only. It is not deployed, has no deployment
  files, no request has gone to Apple, and no app uses it. Pairing over the
  relay, withdrawal and push sending are missing in the runtime.
- Engines without the repair endpoint need manual recovery.
- An upload error after commit leaves an ambiguous outcome. Client
  retries and cleanup are pending.
- Cross-language capability and client generation, resource ticket and
  channel lifecycle, continuous binary streams and full domain boot.
- Keep-awake from native window reporting, production agent hook setup and
  shell activity without a distinct foreground process group. Keep-awake
  on hosts other than macOS.
- "directory listing cursor does not match" did not reproduce but is
  still open.

### Security, admission and durability

- Windows device keys, network and caller admission, and native machine
  prompting.
- A real power-cut durability run and Windows private-file and atomic
  replacement verification. Other security state and shell-owned settings
  and runtime pins are not on the strict JSON primitive yet.
- Checkpoints: cost and RSS of full checkpoints, sync fault injection
  after rename, append journals, client offline journals and key rotation.
  Authentication cannot detect rollback by someone who controls all
  private files and keys.
- Token clearing does not cover OS or environment copies.
- Terminal and agent resource tokens, full descendant containment,
  engine-crash cleanup and non-Unix execution.
- The brokered Servo page host is not sandboxed yet.
- Saved passwords answer unavailable in development and test runs, and no
  packaged launch has reached the Keychain yet. SSH and Direct profiles
  have no vault. Saving and filling passwords from pages need form
  observation in the Servo host.
- Rename, Move and capture refuse symlinks.
- Live private GitHub verification and desktop account enrollment for
  credentials.
- The recovery conflict has no discard action.

### Workspace document and Canvas

- Cross-language RPC bindings, other-platform upload verification, stable
  client identity, recovery journal application, recovery-conflict edits,
  conditional undo, complete panel definition metadata and real session
  guard and resource lifecycle integration. Additional document and layout
  operations.
- Durable retention of terminal close undo, close undo for session-bearing
  panels and resource lifecycle undo.
- Dragging a connection's midpoint control to bend its curve, as in
  Electron.
- Legacy 85% node scale-in, worktree wash setting,
  screenshot toolbar item, grid style setting, New Canvas.
- The desktop does not use the `toolbar`, `inWorktree`, `opens` or
  `onPullRequest` panel definition fields.
- OS notification presentation for document warnings.

### Terminal

- Complete graphical terminal interaction.
- Control-C bytes are sometimes lost between the client intent queue and
  the engine reply in the signed keyboard probe; the cause is unknown. An
  earlier startup stall also has no known cause.
- A terminal created after the last discovery has no pane until the next
  refresh.
- `linkOpenTarget` is still stored in terminal-settings.json.
- Real input methods on a live PTY, physical clipboard and pointer
  checks, and stable anchors during output and eviction.
- Windows shell adapters; fish ran only as a stand-in program; account discovery and wider
  environment contributors.
- Screen limits lack allocator and RSS acceptance, and echo and scroll
  payloads still need reduction.
- A missing-command scenario that needs child exit after an accepted
  launch.

### Editor, Files and Search

- Text that no runtime has received yet is lost when the app itself ends
  before it reconnects.
- Each Files panel owns its tree, search and open file; up to eight Files
  panels per workspace are live at once, and PDF preview shows in one panel
  per workspace.
- A restricted workspace cannot create Files panels (document edits need
  trust); its existing Files panels still open.
- `cate editor open` does not reveal the line yet.
- Electron's Files row menu also has Open, New File and New Folder.
- Folder copy in Copy N Items. Legacy Shift-arrow selection and multi-path
  copy are intentionally left out.
- Paired workspaces have no Copy Path and no folder text for terminal
  drops.
- A canvas Files panel from Open on Canvas can be titled "Untitled".
- A disconnect during return to Welcome can leave a read-only preview
  retained.
- A Files panel bound to a checkout outside the workspace shows it as
  unavailable; browsing it needs a separate admitted connection.

### Repository, Worktrees and Review

- A merge is aborted and a rebase is continued or aborted in a terminal, as in
  Electron. Commit hooks need Git 2.36. A host without a login shell refuses to
  stage links and files over 16 MiB.
- While Git runs for one change, other changes to the same repository wait up to
  8 seconds and then say that Git is still running. No terminal starts in a
  worktree that is being discarded. A merge or a new worktree that withdrawn
  trust or the end of the runtime stopped stays unfinished on disk, because no
  Git may run there then.
- More Git mutations in the Repository overlay and descriptor-bound Git
  metadata access. The worktree menu starts a worktree on a new branch from
  any branch or open pull request. Discard, Remove and Clean up ask about each
  running program and unsaved file first.
- Work started in a worktree's panels while Git removes it is not blocked, as in
  Electron. Such a panel stays open, but its files are gone.
- A worktree that Git removes is offered in no menu meanwhile. The Worktrees
  menu keeps its row, marked "Working…". A runtime that stopped during the
  removal offers it again.
- The worktree toolbar menu has no primary row in a direct workspace. The
  menu's rows, cleanup and dragged launch buttons have no native acceptance test
  yet.
- Live GitHub verification of PR link inspection.

### Agents and providers

- Real provider CLI fixture registry, versioned installations and contract
  suites. More provider versions and live-account
  suites; Codex 0.170.0 exits before the turn under the restricted
  profile.
- Prompt files: no composer offers them, and a new agent's first prompt
  cannot carry them.
- Hovering an agent thread does not show its panel when it belongs to another
  workspace, and does not raise a detached window. Electron does both. No
  native test drives the hover or the sidebar search yet.
- Usage leaves out a session started outside the workspace that moved into it
  later; Electron counts the part recorded inside.
- Skills: automated index publication and hosted runs, unsupported filename
  collation in mirror digests and the 2 MiB mirror member limit.
- Ordinary shell discovery, extension prompt context and tool-detail
  forwarding.

### Browser and PDF

- Servo builds and native surfaces on the remaining desktop targets,
  sandboxing of the page host, and production-signed release acceptance.
  Release-signed XPC authentication needs the Apple signing team.
- Signed AppKit composition, cancellation and saved-login fill. Production
  autofill and passkeys remain pending.
- An intermittent first-frame timeout in the graphical Browser fixture is
  not diagnosed; the host now reports its errors into the probe log. See
  the [reproduction notes](../reports/browser-pdf-lane/2026-12-03-v4-first-frame-reproduction.md).
- Signed acceptance that a Browser shown in two windows keeps its page
  when the first window closes, and that offscreen pages stop drawing
  inside Servo.
- The native file picker, human-facing page dialogs and CLI `eval`.
- Undo and Redo in page fields. Servo 0.8.0 has none, so Command-Z changes
  nothing there.
- Editing in `contenteditable`, which many web editors use: an element with
  it takes no typed text, paste, cut or deletion. Its page sees the key and the
  paste event. Servo 0.8.0 types and deletes there only with its preference
  `dom_exec_command_enabled`, which the host leaves off: text typed over a
  selection gets `<font size="7">`, Backspace cuts an emoji in half, and one key
  can end or hang the page. The clipboard rule holds with it. Paste and cut are
  missing in Servo. `browser_key_presses` and the live probe
  `an_editable_element_keeps_a_persons_text_whole_in_a_live_page` hold the tests.
- Rich text, images or files on the clipboard.
- Remaining favicon formats and favicon display in Browser library rows.
- Whole-document PDF Command-A and Command-C.
- Public routing and system proxy acceptance, including authenticated
  upstream proxies and PAC. A reusable producer pool remains pending.
- A failed page shows "Failed to load page" without the reason: the host
  protocol carries no load error string to the desktop.
- Legacy parity still to compare: screenshot with drag preview, related
  tabs from page-created windows, agent pointer and takeover, credential
  autofill and passkeys, public-page downloads and uploads, native
  clipboard, accessibility and drag.
- The WebDriver crate's recorded Git hash is not in the checked mirrors.

### Markdown and diagrams

- Native diagram presentation. Mermaid production navigation.
- Asset provenance for Mermaid (ELK corresponding-source review) and
  MathJax (STIX2 glyph source review), still pending in
  `assets/manifest.json`, and reproducible viewer and binding generation.
- Exact historical regeneration of the PDF fonts (three raw tables
  differ).

### App shell, windows and settings

- Adoption of the evaluated GPUI and GPUI Kit source changes after real
  window and AppDriver verification and a complete dependency and asset
  inventory.
- Electron's Updates page (Receive beta builds, Disable GPU rasterization) has
  no Rust implementation, so Settings has no Updates page.
- The sidebar is opaque on macOS. Electron draws it on the native `sidebar`
  material, which GPUI does not offer.
- The workspace picker does not list WSL distributions.
- With Warn before quit on, logout or shutdown is cancelled while the
  question is open (as in legacy).
- The native picker exposes no cancel action.
- Share: Anywhere access (Cate Connect relay) says it is not available yet.
- The update dialog has no version text and no Install on next quit; the
  desktop updater has no install-on-quit path.
- The opening logo does not bounce.
- Development watch, restart and graphical launch on other platforms.
- Remaining differences are recorded only in
  [app shell parity](../reports/rewrite-round/app-shell-parity.md).

### Mobile

- UniFFI and Swift project, physical-device tests and graphical
  permission probes. Shipping bindings need their license review
  (duplicate Syn versions, denied MPL-2.0 packages, an unmaintained TOML
  parser).
- No Cate Connect sender is composed, and real APNs delivery needs a
  signed build and Cate Connect credentials.
- Shared-buffer Editor editing, a WebKit Browser, notices while
  backgrounded, and Editor files in linked checkouts.
- Production identity storage, native transport composition, app
  packaging and distribution signing.

### Performance

- Panel, desktop and browser workloads are not valid yet; no panel drew in
  the last run. See [runtime baselines](../reports/perf/runtime-baselines-2026-12-04.md)
  and [native vs Electron](../reports/perf/native-vs-electron-2026-12-04.md).
- Controlled performance baselines.

### Release, packaging and toolchain

- Release distribution: Developer ID signing and notarization (needs the
  team's credentials), an Apple provisioning profile approving browser
  passkeys, Developer ID signing of the archived engine binaries, the
  production engine and feed keys, entitlement review, publication of
  feeds and artifacts, Windows and Linux packaging, and a `welcome-restart`
  run between two independently built versions.
- The release gate fails until the build ID, assets, signing,
  notarization, Gatekeeper, production key, publication and passkey
  provisioning are in place.
- There is no release publisher, so publication always fails.
- Automatic update discovery and LaunchServices integration for the
  packaged updater. Release staging scripts accept only the v4 lock.
- Windows verification is not implemented.
- The portable Linux engine archive has a dedicated Ubuntu 24.04 workflow
  and off-host replay checks, but no native run on the declared baseline.
  See the [archive fixture](../fixtures/releases/linux-engine-archive.md).
- Windows and Linux icon formats. The default GitHub glyph still needs an
  intended-use review.

### Testing and coverage

- Review of generated legacy cases, replacement ownership and tests; most
  legacy workflows remain pending review.
- Branch and doctest coverage and fuzz targets.
- Native window readiness, frame capture and AppDriver integration in the
  E2E runner.
- Flaky tests: the desktop binary suite (timeouts in the Skills catalog
  worker and directory creation), one workspace worker test about 1 in 6,
  and `local_workspace` as a single target (19 of 20).

The reserved xtask commands for these integrations return nonzero. Native test
entry points are opt-in and fail until implemented. Release asset and coverage
inventory completeness checks fail while pending work remains. No ignored passing
test, placeholder window, empty release publisher or migration layer is included.
