# Cate architecture

This document says where things belong in Cate and which rules always hold.
What Cate does is defined by its tests (section 8). Exact methods, fields,
settings and limits are in `cate-protocol` and `cate-model`. When this document
may change, and how, is section 9.

## 1. What Cate is

Cate is a workspace for people and coding agents: terminals, agents, editors,
browsers and reviews on a shared canvas. Three ideas shape everything:

1. **The runtime is the application.** Everything that is not rendering, input
   or a native OS primitive runs in the runtime daemon of its machine. A
   desktop window or a phone is a client: it renders what the runtime holds
   and forwards input.
2. **One path.** Every concern has one home and one code path. A person, an
   agent and the CLI doing the same thing run the same code. Generic code
   never branches on a panel type, a platform, or local versus remote.
3. **Workspaces are shared.** Several people and devices work in one live
   workspace: the application is in the runtime, so each is just a client.

**Decisions**

- One daemon per machine serves all its workspaces. Workspaces share no
  state; a new one starts from defaults.
- Every client is the same to the runtime: no roles, no per-client
  permissions. Sharing a workspace means trusting the person with it.
- Every network connection is mutually authenticated and encrypted with
  pinned keys, and only known devices connect.
- Workspace state lives on the runtime's machine, outside the repository.
- Clients share one core, not a UI: the desktop draws it with GPUI, iOS in
  SwiftUI.
- Web pages run in a separate browser host with Chromium, never in the desktop
  process.
- In a browser panel, `localhost` is the runtime's machine on every client.
- Agents run as their own CLIs in terminals, and every CLI behaves the same:
  adapters hold the differences. Cate writes no agent files into projects or
  user settings. Its code in each CLI and records say what it does, no screen.
- Language servers, project indexing, debuggers and IDE extensions are not
  part of Cate.
- Clean cuts: no migration code, no old formats, no compatibility shims. A
  stored document of another format is set aside unchanged.

## 2. Vocabulary

| Term | Meaning |
|---|---|
| **Workspace** | A project folder with its worktrees, panels and layout, served by its machine's runtime |
| **Runtime**, engine, daemon | The daemon serving a machine's workspaces; the same program everywhere |
| **Client** | A running Cate app: the client core plus its shell's UI |
| **Shell** | A platform app around the client core: desktop (GPUI) or iOS |
| **Browser host** | The process that runs web pages and web based previews for a client |
| **Device** | The machine a client runs on, known by its key |
| **Document** | The shared structure of a workspace; changed only through **operations** |
| **Panel** | A record in the document, drawn by each shell's own view; an area or note lies on a canvas beside panels |
| **Session** | The live state and behaviour behind a panel, in the runtime |
| **Relation** | A line a person drew, along which context flows between panels, notes and areas |
| **RPC method** | A typed runtime call or stream, declared once in the protocol |
| **Client feature** | Something only some clients can do, from one closed list |
| **Transport** | How a client reaches a runtime: local socket, machine (SSH, WSL) or network |
| **Cate Connect** | Our coordination service and relay; never trusted with content |
| **Agent session** | One conversation of an agent CLI in a terminal panel |
| **Caller** | Whoever uses the `cate` API from a terminal, known by its token |

## 3. Where code goes

Code is one Cargo workspace. The crates are the sides of every boundary:

| Crate | Holds | May depend on |
|---|---|---|
| `cate-model` | The document, its operations, geometry, settings and other pure logic | nothing of Cate |
| `cate-protocol` | Messages, methods, limits and versions | model |
| `cate-foundation` | State files, confined file access, keys, signing, installs, PTY primitives | model |
| `cate-transport` | Framing, local, machine and network transports, relay | model, protocol, foundation |
| `cate-engine` | The runtime daemon | model, protocol, foundation, transport |
| `cate-client` | The client core: no UI and no native I/O | model, protocol |
| `cate-desktop` | The desktop shell | model, protocol, foundation, transport, client |
| `cate-browser` | The browser host | model, protocol, foundation, transport |
| `cate-mobile` | The Rust side of the iOS app | model, protocol, foundation, transport, client |
| `cate-cli` | The `cate` command | model, protocol, foundation, transport |
| `cate-connect` | The Cate Connect service | protocol, foundation, transport |
| `cate-test-support` | Fixtures and test ports; a dev-dependency only | model, protocol, foundation, transport, client |
| `xtask` | Build, check, test and release tasks; never a dependency | model, protocol, foundation |

- **Model and protocol are pure.** They hold data, validation and
  deterministic logic: no I/O, no clock, no randomness, no UI.
- **No client links the runtime.** Shells, the CLI and the browser host reach
  it only through the protocol. The desktop starts the browser host as a
  process and never links Chromium, whose own sandbox holds page processes.
- **Features are modules** inside these crates. Do not create a crate per
  feature.
- **Public entries only.** Keep modules private and export little. A lower
  module that needs a higher one owns a port the higher one fills.
- **One composition root per program** wires explicit dependencies:
  `local_runtime.rs` in the engine, `app/` and `native_ui/worker.rs` in the
  desktop. There is no global application singleton.
- **UI lives in shells.** GPUI is used only in `cate-desktop`, SwiftUI only in
  `ios/`.
- **Services point one way.** Terminals never depend on agents; agents plug
  into terminals.
- **One set of pins.** Dependencies, lints, the version, `Cargo.lock` and the
  toolchain are kept at the root. Assets and vendored sources are pinned with
  their source, digest and licence.
- `cargo xtask architecture` enforces the crate directions, the pure crates
  and the forbidden packages from `config/architecture.json`.

Four questions place new code:

1. Is it rendering, input or a native OS primitive? If not, it runs in the
   runtime.
2. Would it ask whether the runtime is local or remote? Then it belongs in
   the transport or connection, which hides the difference.
3. Would two shells need it? Then it is in `cate-client`, not in a view.
4. Would it ask which platform it is on? Then it asks for a client feature.

Outside the crates: `ios/` (the iOS app), `native/` (small native helpers),
`assets/` (shipped themes, skills, agent and browser assets), `config/` (tool
pins and policies), `fixtures/` and `fuzz/` (test inputs), `third_party/`
(patched sources), `licenses/` (retained licence texts) and `scripts/`.
Generated output goes to `target/`, diagnostics to `reports/`.

## 4. State

Every piece of state belongs to exactly one class. Decide the class first;
the sync comes with it.

| Class | Owner | Examples | Shared |
|---|---|---|---|
| **Document** | runtime | windows and their panels, canvases and what is on them, relations, worktrees | every client |
| **Session** | runtime | terminal screen, text buffer, agent status, prompt queue | every viewer |
| **Resource** | runtime | processes, files, git | through the runtime |
| **Workspace data** | runtime | passwords, trust, history | every client |
| **Machine** | runtime | settings, devices, keep awake | every client |
| **Device** | one device | client settings, workspace list, window layouts and geometry, website storage | never |
| **Client** | one client, in memory | focus, selection, camera, undo, view options | never |

- **State has one owner.** Code that only copies state between processes or
  windows means the state is in the wrong place.
- **Records are state, never commands.** A document change never starts,
  kills or restarts anything. Work on a resource is an explicit operation.
- **What is shared is what things are and where they are.** The canvas, with
  the docks in its nodes, is everyone's table; which window holds a panel too.
  A window is each person's desk: how it is split and looked at is their own.
- **Derived facts are never stored.**
- **The runtime is the only writer** and orders every change. Clients apply
  their own operations at once and rebuild from what the runtime confirms. No
  client holds a lock.
- **Writes say what they are based on.** A stale save fails as a conflict.
  Open files merge; document fields and settings are last write wins.
- **Nothing is lost silently.** An operation that would discard unsaved work
  or running work fails unless it says so explicitly.
- **Undo** is per client, covers only its own changes, and is sent as a new
  operation.

**On disk.** Workspace state is in `workspaces/<runtimeId>/` below the data
root, outside the repository, because a cloned repository must not ship trust,
credentials or commands that run. The project's own `.cate/` holds only
skills, temporary files and worktree checkouts. State files are written
through `JsonStore` in `cate-foundation`, each by one process. Saved passwords
are in the system's credential store, never in a state file.

**Paths are injected.** Production code receives its data roots and endpoints
from its composition root. Nothing changes `HOME`.

**Settings.** A setting is declared once, in the catalog of
`cate-model/src/settings`. What is about a person's screen, keyboard or device
is a device setting; anything else is a setting of its machine, the same for
every workspace there. Prefer a good default to a setting.

## 5. Runtime and clients

**Protocol.** There is one way to talk to the runtime: the typed methods and
streams of `cate-protocol`. Every change has an id, so sending it again is
safe. State a client watches across reconnects is a resumable stream. Large
data is fetched, never pushed. Peers work together only with equal
compatibility versions; otherwise they may only read the version and update.

**Transports.** A transport decides who is admitted, never how a client is
served. Behind the door every client is the same. The local socket is
protected by the OS user, a machine bridge by SSH or the Windows user, the
network by pinned keys.

**Security.** Network traffic is TLS 1.3 between pinned Ed25519 keys: over
QUIC when the peers reach each other directly, over TCP through Cate Connect,
which can refuse service but never read or change anything. A device joins
once with a short-lived code and then by its key, until it is removed. Before
admission the runtime limits what a peer can send and tells it nothing about
the workspace. Secrets are never logged and never added to the repository.

**Trust.** Until a person trusts a workspace, its runtime runs no process from
it and applies nothing from the repository. The gate sits inside the runtime,
in `workspace/trust`, so no caller can go around it.

**Lifetime.** A workspace stays open while a client uses it, its agents work,
the machine is kept awake, or a program runs on a machine that never sleeps;
nobody stops one by hand. Leaving asks first. Workspaces never nest. Old
per-folder runtimes are only attached to; `serve <folder>` is for tests, to go.

**The `cate` API.** Everything outside the UI drives Cate through one service.
A command is declared once, as an `ApiCommand` with its access, target and
help; the CLI and the permissions read that declaration. Its handler uses the
same sessions and operations clients use. A caller's token reaches only this
API. The access settings keep agents to what a person allows; they are no
boundary against programs of the same OS user.

**Clients.** A client declares its features when it connects. Work that needs
a feature, such as driving a web page, goes to a client that has it. What a
client cannot show stays in the document and keeps running.

**Unfinished work fails.** An integration that is not built says so. It never
reports success, and a gate that is not implemented fails.

## 6. Modules

**Model** (`cate-model`) knows every rule and performs nothing.

| Module | Owns |
|---|---|
| `document` | The schema, operations, validation, placement, closing history and what an area holds, by position alone |
| `canvas` | Geometry: placement, drops, docks, the minimap |
| `panels`, `review`, `browser` | Panel definitions, their hooks, what some show |
| `relations`, `skills` | What context flows where, and what a skill is |
| `agents` | The agent registry and what an agent is doing |
| `interaction`, `theme` | Canvas actions and their shortcuts; which shipped theme shows |
| `settings` | Every setting, its scope, default and check |
| `text`, `files`, `file_path` | Text edits, positions, search and file paths |

**Foundation and transport** know no feature.

| Module | Owns |
|---|---|
| `state`, `confined_directory` | Atomic state files; file access that cannot leave its root |
| `workspace_registry` | One process per folder |
| `signing`, `engine_install`, `engine_feed` | Verified programs and updates |
| `text_replica` | The mergeable text behind an open file |
| `native_pty`, `process_session` | Processes and their terminals |
| `local`, `machine` | The local socket; SSH and WSL bridges |
| `direct`, `tls`, `relay`, `rendezvous` | Network connections and meeting through Cate Connect |
| `rpc`, `bulk`, `tunnel`, `negotiation` | Calls, large data, loopback ports, versions |

**Runtime** (`cate-engine`) hosts a workspace.

| Module | Owns |
|---|---|
| `local_runtime`, `machine_daemon`, `runtime`, `server` | Composition, the machine's workspaces, endpoints and connections |
| `workspace/document` | Order, checks and persistence of the document |
| `workspace/trust` | The trust gate, agent processes, prompts, recorded edits |
| `workspace/files`, `text_buffers`, `file_rpc` | Files, search, and one shared buffer per open file |
| `workspace/lifetime`, `power`, `presence` | What keeps it running, keeping awake, who is there |
| `repository` | Git, worktrees, pull requests |
| `terminal_sessions`, `terminal_screen` | One PTY and one screen, for every viewer |
| `services` | Cate's code in the agent CLIs and its endpoint, usage |
| `browser_data_rpc`, `browser_passwords` | Browser data, page operations, saved passwords |
| `skills` | The skills of a project in `.cate/skills`, their catalog and copies in worktrees |
| `caller_rpc` | The `cate` API |
| `devices`, `push`, `direct_access_rpc` | Known devices, sealed notifications, network access |
| `panels` | What each panel type checks before a document change |

- A web page lives in a client's browser host; its tabs, addresses and history
  live in the runtime. Agent control never takes a person's input or focus.
- Every prompt to an agent takes one path, whoever sends it. Once sent, the
  runtime owns it and its outcome is state.
- A prompt's context is compiled as it goes, from what relations lead to the
  panel. A relation carries only that; position and agents pass nothing on.
- The canvas world is laid out as at 100% and scaled as a whole (`in_world`).
- What an agent edited comes from snapshots of its checkout during its tool
  calls. What Cate cannot know is marked as such, never guessed.

**Client core** (`cate-client`) is everything a client needs that is not
drawing: the document projection and undo, reconnecting, one connection type
for each kind of session, the workspace list, attention and notifications.
Native work, clocks and dialling come in through ports.

**Shells.** `cate-desktop` has `app` (device, preferences and windows' state),
`browser` (the link to the browser host), `layout`, the workspace connections,
and `native_ui` (views, with `canvas`, `design` and `worker`). `cate-mobile`
turns the client core into snapshots that the app in `ios/` draws.

**Browser host.** `cate-browser` runs one isolated process per workspace
profile. It draws pages, PDFs and diagrams, and routes loopback addresses to
the runtime's machine.

**Panels.** Terminal, editor, browser, review, canvas, surface. Each has:

- a definition in `cate-model/src/panels.rs`: what the type is, and the hooks
  generic code asks instead of naming it;
- a session in the runtime that owns its behaviour and keeps working with no
  client;
- a view in each shell that renders the session's state and sends operations.

The UI, other sessions and the API use the same operations. **Views ask,
sessions act:** a session never asks the person anything; a view asks first and
puts the answer in the operation. A session ends only when its panel is removed
or replaced.

**Terminals.** One grid, sized by one view: its holder, until it leaves the
screen or another takes it over. Zooming and scrolling never change it. A
terminal goes on after its command ends, with a shell on the same screen. An
agent Cate started continues its own session when the runtime restarts.

## 7. One path per concern

Before adding a rule, look for the one that exists. If two places need the
same answer, one of them owns it and the other asks. Write the least code that
solves the problem, and touch only what the change needs. A feature, setting
or option Cate does not need goes, and dead code goes with it.

| Concern | Home |
|---|---|
| Creating a panel | `create_panel`, `place_panel` (desktop `canvas/panel_creation`) |
| Where a new panel goes | `plan_placement` (`cate-model/canvas/placement`) |
| Opening a file or a link | `open_file_panel`, `open_web_link` (desktop `canvas/terminal_navigation`) |
| Whether a panel has work in it | `prepare_close` (`cate-engine/workspace/document`) |
| Closing panels | `close_panels` (desktop `canvas/menu_commands`) |
| What a canvas key or menu entry does | `CanvasAction` (`cate-model/interaction`) |
| What a palette entry does | `ShellCommand` (desktop `palette`) |
| Which key does it | `REBINDABLE` (desktop `shortcuts`) |
| Asking the person | `message_dialog` (desktop) |
| Menus | `show_menu` (desktop `design/menu`) |
| Labels of controls | `.tip(...)` (desktop `design/tip`) |
| Cards that open on hover | `HoverIntent`, `attached`, `beside` (desktop `design`) |
| Who is connected to whom, in one direction | `Document::relation_between` (`cate-model/document`) |
| What an agent gets through relations | `context_flow` (`cate-model/relations`) |
| How a client splits its windows | `window_layouts` (`cate-client/document`) |
| Sending an agent a prompt | the prompt queue (`cate-engine/workspace/trust/processes/prompts`) |
| What an agent is doing | `AgentActivity::status` (`cate-model/agents`) |
| Whether to notify, and when | `NotificationGate` (`cate-client/notification`) |
| Where a branch starts and is pushed, and what its worktree's state is | `default_base`, `Upstream` (`cate-engine/repository/upstream`), `CheckoutSummary` (`cate-protocol/repository_rpc`) |
| Which worktrees a panel can use | `worktree_choices` (desktop `canvas/worktree_tint`) |
| Where a drag lands | `resolve_dock_drop`, `drop_placement` (`cate-model/canvas/drop`) |
| Moving the canvas camera | `canvas/camera` (desktop) |
| Bringing a panel into view | `reveal_panel` (desktop `canvas/reveal`) |
| Colours and visual states | theme tokens, `cx.cate()` (desktop `design/theme`) |
| A command of the `cate` API | `ApiCommand` (`cate-protocol/external_api`) |
| Whether a workspace may run something | `TrustHandle` (`cate-engine/workspace/trust`) |
| Reading and writing a state file | `JsonStore` (`cate-foundation/state`) |

## 8. Tests define behaviour

Tests are the specification of what Cate can do and how it behaves.

- **Behaviour without a test is not guaranteed.** Anyone may change it.
- **Every new or changed behaviour comes with a test that fails without it.**
  A bug fix starts with a test that reproduces the bug.
- **Names state the behaviour** in plain words, so the list of tests reads as
  the specification.
- **Every behaviour is pinned at the lowest level that proves it:**

  | Level | Proves |
  |---|---|
  | Pure logic in model, protocol and client | Rules and decisions |
  | A shell over an in-memory or fixture workspace | What a click, key, drag or operation does |
  | A real engine, real git, the real CLI | Processes, files, agents, several clients |

- **No test needs input focus.** Every test, also one of the real app, runs
  while a person works on the same computer: it never takes the focus, pointer,
  keyboard or clipboard. Tests of the real app use a real native surface behind
  the person's windows and send input inside their own process.
- **Tests are isolated.** They use their own data roots and endpoints, never a
  person's workspace, accounts, installed release or credentials.
- **Tests go through public entries**, not internals, so a refactor that
  keeps the behaviour keeps the tests.
- **Tests wait for a state, never for a time.** A flaky test is fixed or
  deleted, never retried until it passes.
- **Measurements are not tests.** A profile or a reproduction is not merged.
- `fixtures/coverage/workflows.json` lists the workflows of the Electron app
  and the test that covers each here. A pending entry stays until a real test
  replaces it or the workflow is excluded.

When a test and this document disagree about behaviour, the test wins. When
code and this document disagree about structure, this document wins: fix the
code, or change the document first.

Before a pull request: `cargo fmt --all`, `cargo xtask check` and
`cargo xtask test`. Check and test run in CI.

## 9. Changing this document

This is the only document about how Cate is built. The rest is in the code,
its types and its tests.

**Change it when**

- a crate, module or state class is added, removed or given a new purpose;
- a rule that always holds changes, or a shared concern gets a new home.

**Do not change it for** a feature, a bug fix, a setting, a limit or an edge
case. Those belong in a test, or in a comment beside the code.

**How**

1. Ask whether a test could say it. If so, write the test instead.
2. Edit the sentence that is there before adding one. Say each thing once.
3. State the rule, not its history, exceptions, examples or implementation.
4. Change it in the pull request that changes the structure.
5. Code never cites section numbers.

A test keeps this file under 400 lines and the repository free of others.
