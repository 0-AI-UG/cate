# Cate architecture

This document says where things belong in Cate and which rules always hold.
What Cate does is defined by its tests (section 8). Exact methods, fields,
settings and limits are in each module's `contract/`. When this document may
change, and how, is section 9.

## 1. What Cate is

Cate is a workspace for people and coding agents: terminals, agents, editors,
browsers and reviews on a shared canvas. Three ideas shape everything:

1. **The runtime is the application.** Everything that is not rendering, input
   or a native OS primitive runs in the runtime, the one daemon of a machine.
   A desktop window or a phone is a client: it renders what the runtime holds
   and forwards input.
2. **One path.** Every concern has one home and one code path. A person, an
   agent and the CLI doing the same thing run the same code. Generic code
   never branches on a panel type, a platform, or local versus remote.
3. **A machine runs Cate, workspaces are open on it, clients connect to it.**
   Another person or device in a live workspace is only another client.

**Decisions**

- One daemon per machine and OS user. Workspaces are modules inside it that
  share no state and never reach each other.
- Every client is the same to the runtime: no roles, no per-client
  permissions. Connecting a device trusts it with every workspace there.
- Every network connection is mutually authenticated and encrypted with
  pinned keys, and only known devices connect.
- Clients share one core, not a UI: desktop draws in React, iOS in SwiftUI.
- In a browser panel, `localhost` is the runtime's machine on every client.
- Agents run as their own CLIs in terminals. Cate never writes user-global
  agent files. An agent's state comes from Cate's code inside its CLI (for
  Codex, beside it), its processes, records and declared status, never from the screen.
- Clean cuts: no migration code, no old formats, no compatibility shims.

## 2. Vocabulary

| Term | Meaning |
|---|---|
| **Machine** | A computer, as one OS user, that runs Cate; what clients connect to |
| **Workspace** | A project folder with its worktrees, panels and layout, on one machine |
| **Runtime**, daemon | The process serving a machine and its workspaces; the same build everywhere |
| **Client** | A running Cate app: the client core plus its shell's UI |
| **Shell** | A platform app around the client core: desktop (Electron) or iOS |
| **Device** | The machine a client runs on, known by its key |
| **Document** | The shared structure of a workspace; changed only through **ops** |
| **Panel** | A session in the runtime, drawn by each shell's own view |
| **Panel session** | A panel's live state and behaviour, in the runtime |
| **Window layout** | How one client arranges the panels of a window; device state |
| **Canvas item** | An area, note or skill on a canvas; not a panel. Both are selected, moved, connected and highlighted alike; focus, docking, locking and stacking are a panel's |
| **Relation** | A line a person drew, along which context flows to a panel |
| **Capability** | A typed group of runtime methods and streams, declared once |
| **Client feature** | Something only some clients can do, from one closed list |
| **Transport** | How a client reaches a machine: local socket, command (SSH, WSL) or network |
| **Channel** | One workspace, or the machine itself, inside a client's connection |
| **Cate Connect** | Our coordination service and relay; never trusted with content |
| **Agent session** | One conversation of an agent CLI in a terminal panel |
| **Caller** | Whoever uses the `cate` API: the CLI in a terminal, or a client |

## 3. Where code goes

Code has a **layer** and a **side**. Layers, from top to bottom:

| Layer | Contains |
|---|---|
| `shells` | desktop, mobile |
| `panels` | framework, terminal, editor, browser, review, canvas, surface |
| `client` | core, connections, machines, document, host |
| `services` | terminal, browser, agents |
| `workspace` | document, lifecycle, canvas, files, repository, skills, relations, notifications |
| `runtime` | daemon, workspaces, data, transports, security, pairing, connect, push, tunnel, power |
| `kernel` | rpc, api, settings, lifecycle, state, log, interaction |

Every module has the same shape, with only the sides it needs:

| Side | Holds | May import |
|---|---|---|
| `contract` | Types and pure logic for both ends of a boundary; no I/O | contracts |
| `runtime` | The daemon's side | contracts, `runtime`, `node` |
| `node` | Node code shared by the daemon and the desktop | contracts, `node` |
| `client` | The client core's side: no React, DOM, Node or Electron | contracts, `client` |
| `desktop` | Desktop code that is not UI | anything but `runtime` |

- **Sides first, layers second.** A module imports its own layer or lower. A
  lower layer that needs a higher one owns a slot the higher one fills.
- **Public entries only.** Across modules, import a contract or a side's
  index, never internals.
- **One composition root**, `src/runtime/daemon/`, wires the runtime sides:
  the machine once, and a workspace each time one opens. A runtime side exports
  a factory with explicit dependencies; it never reaches for globals.
- **UI lives in shells.** A module's desktop UI is in
  `shells/desktop/ui/<layer>/<module>/`, its iOS UI in `ios/`. React, the DOM,
  xterm and Monaco are imported nowhere else.
- **Services point one way.** Terminal never imports agents; agents plug into
  its extension points.
- Dependency-cruiser enforces these rules, and a test proves that it does.

Four questions place new code:

1. Is it rendering, input or a native OS primitive? If not, it runs in the
   runtime.
2. Would it ask whether the runtime is local or remote? Then it belongs in
   the connection, which hides the difference.
3. Would two shells need it? Then it is in the client core, not in a view.
4. Would it ask which platform it is on? Then it asks for a client feature.

Beside the layers, `src/cli/` is the `cate` command, which imports only
contracts and what it needs to reach the socket, and `src/test/` is test support.

Outside `src/`: `ios/` (the iOS app), `native/` (native addons), `skills/`
(skills shipped with Cate), `registry/` (the skills index), `scripts/`
(builds and packaging), `e2e/` (section 8) and `test/` (fixtures). Unit tests
sit beside the code they cover. The Cate Connect service has its own
repository.

## 4. State

Every piece of state belongs to exactly one class. Decide the class first;
the sync comes with it.

| Class | Owner | Examples | Shared |
|---|---|---|---|
| **Document** | runtime | panels, windows, canvases, areas, notes, relations, worktrees | every client |
| **Session** | panel session | terminal screen, editor buffer, browser tabs, agent status | every viewer |
| **Resource** | runtime capability | processes, files, git | through the runtime |
| **Workspace data** | runtime | secrets, trust, history | every client |
| **Machine** | runtime | workspace list, machine settings, agent CLIs and accounts, keys, devices | every client |
| **Device** | one device | client settings, machine list, sidebar order, window layouts, viewports, cookies | never |
| **Client** | one client, in memory | focus, selection, active tab, undo, view options | never |

- **State has one owner:** the workspace for what is true of the project, the
  machine for the computer, the device for a person's screen. Code that only
  copies state between processes or windows means the state is in the wrong
  place.
- **Records are state, never commands.** A document change never starts,
  kills or restarts anything. Work on a resource is an explicit operation.
- **What is shared is what things are and where they are.** Which window or
  canvas node holds a panel, and where a node sits, is shared. How a client
  arranges a window's panels and looks at them is its own. The canvas,
  including the docks inside its nodes, is the shared table; a window is each
  person's desk.
- **Derived facts are never stored.** What is in an area, for example,
  follows from position.
- **The runtime is the only writer** and orders every change. Clients apply
  their own ops at once and rebuild from what the runtime confirms. No client
  holds a lock.
- **Writes say what they are based on.** A stale save fails as a conflict.
  Document fields and settings are last write wins.
- **Nothing is lost silently.** An op that would discard unsaved work or
  running work fails unless it says so explicitly.
- **Undo** is per client, covers only its own document ops, and is sent as a
  new op.

**On disk.** Machine state is in `~/.cate/machine/`, workspace state in
`~/.cate/workspaces/<workspaceId>/`, outside the repository, because a cloned
repository must not ship trust, credentials or commands that run. The project's
own `.cate/` holds only skills, temporary files and worktree checkouts. Device
state goes through the `DeviceStore` each shell implements. State files are
written through `kernel/state`, each by one process; secrets have a file of
their own.

**Settings.** A module declares its settings in its contract. What is about a
person's screen or keyboard is a client setting; what the runtime needs is a
machine setting. A workspace has none. Prefer a good default to a setting.

## 5. Runtime and clients

**Protocol.** There is one way to talk to the runtime: typed capabilities,
and session channels that carry a snapshot, its changes and ops. Every change
has an id, so sending it again is safe. State a client watches across
reconnects is a resumable stream. Large data is fetched, never pushed. Peers
connect only with equal compatibility versions; there is no negotiation.

**Connections.** A client has one connection to each machine. In it, one
channel serves the machine, which lists and opens its workspaces, and one each
open workspace. All speak the same protocol.

**Transports.** A transport decides who is admitted, never how a client is
served. Behind the door every client is the same. The local socket is
protected by the OS user, a command bridge by SSH or the Windows user, the
network by pinned keys. All of them lead to the same machine.

**Security.** Network traffic runs inside a Noise handshake, also through
Cate Connect, which can refuse service but never read or change anything. A
device joins once with a short-lived code and then by its key, until it is
removed. Before admission the runtime limits what a peer can send and tells
it nothing.

**Trust.** Until a person trusts a workspace, the runtime runs no process in it
and applies nothing from the repository. The gate sits inside each runtime module
that runs processes, so no caller can go around it.

**Lifetime.** The daemon is nobody's child. A workspace stays open while a
client uses it, its agents work, the machine is kept awake, or a program runs on
a machine that never sleeps; nobody stops one by hand. The daemon stays while a
workspace is open or the network can reach it. Leaving asks first when it would
end a command. A workspace that fails closes alone. Workspaces never nest.

**The `cate` API.** Everything outside the UI drives Cate through one router.
A method is declared once, in its module's contract; dispatch, permissions,
help and the CLI are generated from it. Its handler calls the same functions
and ops clients use. A caller's token names its workspace and reaches only
this API. The access settings keep agents to what a person allows; they are no
boundary against programs of the same OS user.

**Clients.** A client declares its features when it connects. Work that needs
a feature, such as driving a web page, goes to a client that has it. What a
client cannot show stays in the document and keeps running.

## 6. Modules

**Kernel** knows no feature.

| Module | Owns |
|---|---|
| `rpc` | Capabilities, session channels, frames, the client proxies |
| `api` | Declaring and routing the `cate` API |
| `settings` | Declaring, storing and serving settings |
| `lifecycle` | The bus for shutdown and clients coming and going |
| `state` | State files: atomic writes, outside edits, damaged files |
| `log` | Logging |
| `interaction` | Actions, shortcuts, themes, error words, and `ClientUi`, the port through which views reach the person |

**Runtime** is the machine: it knows no document, panel or agent.

| Module | Owns |
|---|---|
| `daemon` | The program, its installs, lifetime, updates and composition |
| `workspaces` | The machine's workspaces: listing, opening and closing them |
| `data` | The data directories; the machine's socket is the lock |
| `transports` | Local, command and network transports, both ends |
| `security` | Keys, the handshake, known devices |
| `pairing` | Network access and joining with a code |
| `connect` | The client of Cate Connect |
| `push` | Sealed notifications for paired devices |
| `tunnel` | Reaching a loopback port of the runtime's machine |
| `power` | Keeping the machine awake |

**Workspace** is what a project consists of.

| Module | Owns |
|---|---|
| `document` | The schema, its ops and their inverses, order and persistence, presence |
| `lifecycle` | Trust, and what a workspace says about itself |
| `canvas` | Geometry: placement, arrangement, what is inside an area, curves |
| `files` | Files, search, and one shared buffer per open file |
| `repository` | Git, worktrees, pull requests, and where a checkout's work stands |
| `skills` | The skills installed in a workspace, and their catalog |
| `relations` | Who may give context to whom, and what flows where |
| `notifications` | Notification events, what each is about, and when a client shows one |

**Services** are used by more than one panel or caller.

| Module | Owns |
|---|---|
| `terminal` | PTYs and their screens: one PTY, every viewer |
| `browser` | Browser data, agent control of pages, the page driver |
| `agents` | The agent registry, hooks, status, prompts, recorded edits, conversations, usage |

- A web page lives in a client's webview; its tabs, addresses and data live
  in the runtime. Agent control never takes a person's input or focus.
- Every prompt to an agent takes one path, whoever sends it. Once sent, the
  runtime owns it and its outcome is state.
- A panel's context is compiled when its prompt goes, from what flows to it
  through relations. A relation carries context and nothing else. Nothing
  flows on by itself, and position connects nothing.
- Every agent CLI behaves the same, no exceptions: differences stay in adapters.
- What an agent edited comes from snapshots of the checkout during its tool
  calls. What Cate cannot know is marked as such, never guessed.

**Client** is everything a client needs that is not drawing.

| Module | Owns |
|---|---|
| `core` | `startClientCore`, the one entry every shell calls |
| `connections` | One connection per machine and its channels: reconnecting, its status, updates |
| `machines` | The machines this device knows, connecting new ones, their workspaces, leaving |
| `document` | The document mirror, window layouts, client state, attention |
| `host` | Creating, placing, opening and closing panels; edits of canvas items |

**Panels.** Each type is one folder, `panels/<type>/`:

- `definition.ts` is pure: what the type is, and the hooks generic code asks
  instead of naming it.
- `session.ts` runs in the runtime, owns all behaviour, and keeps working
  with no client.
- The view in each shell renders the session's snapshot and sends ops.

The UI, other sessions and the API use the same ops. A session never asks the
person anything; a view asks first and puts the answer in the op. A session
ends only when its panel is removed or replaced. A new type is its folder, an
entry in the panel index files, and a view in each shell.

**Shells.** `desktop` has `main` (windows and native OS work), `preload`
(desktop IPC only, no workspace work), `renderer` (starts the core) and `ui`
(React, mirroring the layers). `mobile` is the iOS app's TypeScript side: the
core runs headless; the native app draws. Countering canvas zoom is prohibited.

## 7. One path per concern

Before adding a rule, look for the one that exists. If two places need the
same answer, one of them owns it and the other asks. Write the least code that
solves the problem, and touch only what the change needs. A feature, setting
or option Cate does not need goes, and dead code goes with it.

| Concern | Home |
|---|---|
| Creating a panel and where it goes | `createPanel` (`client/host`), `placeNewPanel` (`panels/framework`) |
| What something new belongs to: its area, side and line | `placementContext` (`workspace/document`) |
| Which of the allowed spots and areas are good | models trained on `scripts/placement-model/examples.mjs` |
| What something new on a canvas stays clear of | `canvasSpace` (`workspace/document`) |
| How a window's panels are arranged | window layouts (`client/document`) |
| Opening a link or a file | `openLink` (`client/host`) |
| Closing panels with work in them | the session's close check, asked about once by `closePanels` (`client/host`) |
| Anything a key, menu or palette does | a declared action (`kernel/interaction`, `client/host`) |
| Asking the person, dialogs, the clipboard | `ClientUi` (`kernel/interaction`) |
| Changing areas, notes and skills on a canvas | `client/host` |
| What all canvas items share | `CanvasItems` (`workspace/document`) |
| The color an item draws in | `itemColorKey` (`workspace/document`) |
| What is selected on a canvas, nodes and items alike | `selection.ts` (desktop canvas) |
| Moving an item or a whole selection | `move.ts` (desktop canvas), `moveOnCanvas` (`client/host`) |
| Pressing, editing and coloring an item | `useCanvasItem`, `ItemCard` (`ui/client/layout/canvas/items`, desktop) |
| Joining skills into one item, and taking one out | `mergeSkills`, `takeSkillOut` (`workspace/document`) |
| What is inside an area | `areaAt`, `areaContents` (`workspace/canvas`) |
| Who may be connected, and which way | `relationBetween` (`workspace/relations`) |
| What context reaches a panel | `contextFlow` (`workspace/relations`) |
| Sending an agent a prompt | `sendToAgent` (`services/agents`) |
| What an agent is doing | `agentPhase` (`services/agents`) |
| Which worktrees count, and their state | `isLiveWorktree`, `isReadyWorktree`, `worktreeState` (`workspace/repository`) |
| Dragging anything, and where it lands | `ui/client/layout/drag` (desktop) |
| Moving the canvas camera | `moveCamera` (desktop canvas) |
| Emphasis and focus on the canvas | `emphasis.ts`, `focus.ts` (desktop canvas) |
| Menus, lists and floating layers | `ui/kernel/interaction` (desktop) |
| Colours and visual states | theme tokens (`kernel/interaction`) |

## 8. Tests define behaviour

Tests are the specification of what Cate can do and how it behaves.

- **Behaviour without a test is not guaranteed.** Anyone may change it.
- **Every new or changed behaviour comes with a test that fails without it.**
  A bug fix starts with a test that reproduces the bug.
- **Names state the behaviour** in plain words, so the list of tests reads as
  the specification.
- **Every behaviour is pinned by a test that runs on every pull request**, at
  the lowest level that proves it:

  | Level | Proves |
  |---|---|
  | Pure logic | Rules and decisions |
  | UI or client core over an in-memory workspace | What a click, key, drag or op does |
  | A real daemon, real git, the real CLI | Processes, files, agents, several clients |

- **End-to-end tests in the real app** (`e2e/`) cover only what Electron or
  the operating system does itself. They are few and run by hand, before a
  release or when touching that area; CI runs one of them as a smoke test.
  Tests against installed agent CLIs run in a workflow of their own.
- **Tests go through public entries**, not internals, so a refactor that
  keeps the behaviour keeps the tests.
- **Tests wait for a state, never for a time.** A flaky test is fixed or
  deleted, never retried until it passes.
- **Measurements are not tests.** A profile or a reproduction is not merged.

When a test and this document disagree about behaviour, the test wins. When
code and this document disagree about structure, this document wins: fix the
code, or change the document first.

Before a pull request: `npm run typecheck`, `npm run lint`,
`npm run lint:deps` and `npm test`. All run in CI.

## 9. Changing this document

This is the only document about how Cate is built. The rest is in the code,
its contracts and its tests.

**Change it when**

- a module, layer, side or state class is added, removed or given a new
  purpose;
- a decision, a boundary or a rule that always holds changes;
- a shared concern gets a new home (section 7).

**Do not change it for** a feature, UI, a bug fix, a setting, a limit, a
timing or an edge case. Those belong in a test, or in a comment beside the
code when the reason is not obvious.

**How**

1. Ask whether a test could say it. If so, write the test instead.
2. Edit the sentence that is there before adding one. Say each thing once.
3. State the rule, not its history, exceptions, examples or implementation.
4. Change it in the pull request that changes the structure.
5. Code never cites section numbers.

A test keeps this file under 400 lines and the repository free of other
documents. At the limit, something goes before anything is added.
