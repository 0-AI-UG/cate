# Cate architecture

This document is the model Cate is built on: what every system is, where it
lives, what it owns, how the pieces talk, and the rules they follow. Where the
code disagrees with it, the document wins: fix the code, or change the
document first. Exact method lists, fields, settings keys and limits live in
the contracts it names (a module's `contract/`), not here.

Three ideas shape everything below:

1. **The runtime is the application.** Everything that is not rendering, input
   or a native OS primitive runs in the runtime daemon of the workspace. A
   desktop window or a phone is a client: it renders what the runtime holds
   and forwards input.
2. **One obvious home.** Every piece of code has one place it belongs, every
   boundary (runtime protocol, the `cate` API, settings, actions) is declared
   once, and generic code never branches on a panel type, on a platform, or on
   whether a runtime is local or remote.
3. **Shared workspaces and a mobile client.** Several people, and phones, work
   in the same workspace at the same time. Because the application is in the
   runtime, that is a second client connecting.

State lives where it is most natural, and the model stays simple and complete.
State is shared; clients render it. Every client is the same to the runtime.
Every network connection is encrypted and mutually authenticated, and only
known devices connect. Once connected, a client has full access; per-person
state and permissions are left for later, and nothing here makes them harder
to add.

## Decisions

| # | Decision |
|---|---|
| D1 | One daemon per workspace, on every machine. No shared local daemon. |
| D2 | Everything that is not rendering, input or a native OS primitive runs in the daemon. |
| D3 | Every client is the same to the runtime. No roles, no per-client permissions. |
| D4 | Every network connection runs inside a Noise handshake with pinned keys; only known devices connect (7.6). The local transport is protected by the OS user (a `0600` socket); a caller there (the CLI, by its token) reaches only the `api` capability. Every client is a device of the workspace, whatever let it in. |
| D5 | All workspace state lives in the workspace data directory on the runtime's machine. The repository's `.cate/` holds only skills, temporary files and worktree checkouts. |
| D6 | Nothing is shared between workspaces. A new workspace starts from defaults. |
| D7 | Native OS primitives stay on the client's desktop side: windows, webviews and the page driver, the loopback web proxy, passkeys, native dialogs, notification display, drag ghost, screenshot capture, the updater. |
| D8 | Clean cuts: no migration code, no old formats read, no shims (18). |
| D9 | Clients share one core, not a UI. Every client runs the same client core (connections, the document mirror, client state, panel and action logic), and each shell draws it with its own UI: the desktop in React, iOS in SwiftUI. Shared code never draws and never asks for a platform; it asks for a client feature (12.2). |
| D10 | In the browser panel, `localhost` always means the runtime's machine, on every client (12.3). A loopback URL opened from anywhere opens in a browser panel of the workspace, never in the client's system browser. |

## 1. What we build

- **One daemon per workspace.** The same daemon program runs on every machine,
  and no code asks whether a daemon is local or remote.
- **Everything belongs to a workspace.** Settings, credentials, browser data,
  skills, trust and pairings are workspace state, held by its runtime. A
  client keeps only what is about its own screen and device: how Cate looks
  and feels, its workspace list, window bounds and its device key.
- **Thin clients.** A client connects directly to the runtime of each
  workspace it has open and renders it.
- **Collaborative workspaces.** Several people work in the same workspace and
  see one live state. A workspace is shared only with trusted people, so every
  participant has full access.
- **A mobile app.** The iOS app shows and drives a workspace's panels with its
  own native UI, on the same client core as the desktop (15).
- **Two ways to connect over the network, one flow.** Same network, or Cate
  Connect. Either way the user scans a QR code (or types its code) and is
  connected directly and securely.
- **Work that can outlive the window.** Terminals and agents live in the
  runtime; a workspace setting decides whether it keeps running without
  clients.

## 2. Vocabulary

| Term | Meaning |
|---|---|
| **Daemon** | The one Cate runtime program. The same build runs on every machine. |
| **Runtime** | One running daemon serving one workspace: files, git, search, processes, panel sessions, agents, the `cate` API, and its state. |
| **Machine** | A computer that runs runtimes. Runtimes on one machine share only the installed daemon program. |
| **Workspace** | A project (a root path) with its worktrees, panels and layout, served by one runtime. |
| **Workspace data** | A workspace's state directory on the runtime's machine (7.2). |
| **Transport** | How a client reaches a runtime: `local` (a socket on the same machine), `machine` (the local socket carried over a command the client runs there: SSH, WSL) or `network` (same network, or Cate Connect). A transport never changes what the runtime does. |
| **Cate Connect** | A coordination service we host: it passes connection setup messages and runs a TURN relay. It never sees workspace traffic in the clear and is never trusted with it. |
| **Pairing** | Connecting a device to a workspace for the first time with a QR code or pairing code. Afterwards both sides know each other's key. |
| **Capability** | A typed group of runtime methods and streams (`file`, `vcs`, `process`, ...), declared once with `defineCapability`. |
| **Document** | The shared structure of a workspace: panel records, windows and the panels in them, canvases (nodes, areas, notes, skills), relations, worktree metadata. The runtime holds it and orders every change. |
| **Op** | One change: a document op (9.1), or a session op sent to one panel session (11.2). |
| **Panel session** | A panel's live state and behaviour, in the runtime. |
| **Client** | One running Cate app: the client core plus its shell's UI. |
| **Client core** | The shared, UI-free part of every client (12). |
| **Client feature** | Something a client can do that not every client can, from one closed list (12.2). |
| **Device** | The machine a client runs on, identified by its device key. |
| **Shell** | A platform app around the client core: desktop (Electron and React) or iOS (SwiftUI). |
| **Service** | Infrastructure more than one panel or caller uses: terminal, browser, agents. |
| **Panel** | A session in the runtime, drawn by each shell's own view: terminal, editor, browser, review, canvas, surface. |
| **Caller** | Whoever calls the `cate` API: the CLI in a terminal, a client. |
| **Agent** | A provider CLI identity (claude-code, codex, opencode, pi), static data in one registry (`AGENTS`). |
| **Agent session** | One conversation of an agent CLI running in a terminal panel's PTY, observed through injected hooks and pid presence. Every agent runs as its CLI in a terminal panel. |

## 3. Layers

```
 ┌──────────────────────────────────────────────────────────────────────────┐
 │ shells     desktop (window host, native OS, React UI) · mobile (iOS core) │
 ├──────────────────────────────────────────────────────────────────────────┤
 │ panels     framework + terminal · editor · browser · review · canvas ·   │
 │            surface                                                       │
 ├──────────────────────────────────────────────────────────────────────────┤
 │ client     core · connections · workspaces · document mirror · host      │
 ├──────────────────────────────────────────────────────────────────────────┤
 │ services   terminal · browser · agents                                   │
 ├──────────────────────────────────────────────────────────────────────────┤
 │ workspace  document · lifecycle · canvas · files · repository ·          │
 │            skills · relations · notifications                            │
 ├──────────────────────────────────────────────────────────────────────────┤
 │ runtime    daemon · data · transports · security · pairing · connect ·   │
 │            push · tunnel · power                                         │
 ├──────────────────────────────────────────────────────────────────────────┤
 │ kernel     rpc · api · settings · lifecycle · state · log · interaction  │
 └──────────────────────────────────────────────────────────────────────────┘
```

Code is organised along two axes: the **layer** and the **side**. Every module
that crosses a process boundary has the same shape, with only the folders it
needs:

```
<module>/
  contract.ts   pure: types and pure logic both sides run; re-exports contract/
  contract/     capability.ts (defineCapability), api.ts (defineCateApi),
                settings.ts (defineSettings), other pure files
  runtime/      daemon side
  node/         Node code shared by the daemon and the desktop shell
  client/       client core side: no React, no DOM, no Node, no Electron
  desktop/      desktop-only code that is not UI (webview host, page driver,
                preloads, native addons)
```

A module's UI is not in the module: its desktop UI is
`shells/desktop/ui/<layer>/<module>/`, its iOS UI is in `ios/`.

Rules:

- **Sides first.** Contracts are pure (no Electron, Node built-ins, React, DOM,
  assets or I/O), importable from anywhere, and import only contracts.
  `runtime/` imports contracts, `runtime/` and `node/`. `node/` imports
  contracts and `node/`. `client/` imports contracts and `client/`. `desktop/`
  and all of `shells/desktop` import anything but a `runtime/` side. React,
  the DOM, xterm, Monaco and the icon sets are imported only in
  `shells/desktop`. The daemon never bundles `client/` or `desktop/`; a client
  never bundles `runtime/`.
- **Layers second.** A module imports only its own layer or lower. A lower
  layer that needs a higher one owns a slot the higher one fills: `runtimeFor`
  in `kernel/rpc`, filled by `client/core`; close guards, page operation
  handlers, reveal hooks and the canvas target picker in `client/host`, filled
  by a shell's UI.
- **Public entries only.** Across modules, import a contract or a side's
  `index.ts`, never internals. The panel index files
  (`src/panels/{definitions,runtime,api,capabilities,settings}.ts`) are public
  entries too.
- **One composition root.** `src/runtime/daemon/entry.ts`, `main.ts` and
  `compose/` build and wire every module's runtime side and are the only code
  exempt from these rules. A runtime side exports a factory taking an explicit
  deps object (`createFilesRuntime(deps)`) and a `<name>CapabilityImpl`; it
  never reaches for globals, singletons or Electron.
- **Every file is on a side.** A panel's `definition.ts` is a contract, its
  `session.ts` and `runtime.ts` its runtime side. The CLI imports only
  contracts, `kernel/rpc/client`, the definitions and API index files, and the
  local transport's socket adapter (`runtime/transports/node/local`, nothing
  but `node:net`).
- **Services point one way.** `services/terminal` never imports
  `services/agents`; agents plugs into its extension points (10.1).
- dependency-cruiser enforces these rules (`npm run lint:deps`), and a test
  proves the main rules reject fixtures that break them.

Four tests decide where code goes:

- **The client test.** If it is not rendering, input or a native OS primitive,
  it runs in the runtime. A phone has no Electron main and no Node.
- **The one-daemon test.** No module branches on local versus remote. Where
  behaviour must differ by transport (reaching a port on the runtime's
  machine), the connection object implements it.
- **The one-core test.** Shared code (everything outside `shells/`) holds no
  UI. Logic two shells need lives in the client core.
- **The no-platform test.** No shared module branches on desktop versus
  mobile. It asks for a client feature (12.2).

## 4. What runs where

### 4.1 In the runtime

Files (read, write, watch, search, path validation, imports); open file
buffers; git, worktrees and PRs; terminals, their screens and logs; agents
(hooks, status, changes, conversations, prompts, usage); browser data and
browser sessions; the document and panel sessions; presence; the `cate` API
and the CLI endpoint; workspace settings; skills; trust and grants; lifetime
and keep-awake; notification events; pairing, transports, security and Cate
Connect registration; the workspace data directory.

### 4.2 In the client

| What | Where |
|---|---|
| Rendering the document, panel views, input, drag and drop | shell UI |
| Dialogs, confirmations, notification display, clipboard (`ClientUi`) | shell UI |
| Webviews, partitions, the page driver, passkeys, the loopback web proxy, windows, menus, updater | shell native |
| Transports: finding and starting local runtimes, machine bridges, dialing, security and pairing (`ShellTransports`) | shell native (desktop main; the iOS core) |
| Client features | declared by the shell |
| Connections, the document mirror, client state, client settings | core |
| Workspace list and known runtimes (stored through the shell's `DeviceStore`) | core |
| Panel creation and placement, close guards, actions and shortcuts | core |

### 4.3 Not in the model

- No panel moves between windows or processes. Detaching a panel is a
  placement op.
- No runtime id inside a path string. The connection a path came through is
  the routing.
- No session asks for UI (11.2).
- No protocol of its own for SSH or WSL, no project lock file, no reverse
  tunnel for the CLI, no per-feature IPC between desktop main and renderer for
  workspace work.
- No client served differently for how it arrived (7.5).
- No state shared by the workspaces of a machine.
- No skill installed into an agent's own directories, in the project or
  user-global (9.6).

## 5. State classes

Every piece of state belongs to exactly one class.

| Class | Owner | Examples | Shared with |
|---|---|---|---|
| **Document** | the runtime | panel records, windows and the panels in them, canvases with their nodes, areas, notes and skills, relations, worktree metadata | every client |
| **Session** | a panel session | terminal screen, editor buffer, browser tabs and URLs, a review's source filters, agent status and queued prompts | every client viewing the panel |
| **Resource** | runtime capabilities | PTYs, files, git, agent processes, agent changes | through the runtime |
| **Workspace data** | the runtime | workspace settings, secrets, browser history and bookmarks, skill sources, trust, grants, devices | every client |
| **Device** | one client device | client settings, workspace list, known runtimes, device key, window bounds, window layouts, canvas viewports, browser cookies | never |
| **Client** | one running client, in memory | active tab, maximize, focus, selection, undo, per-panel view state (a browser's shown tab and zoom, an editor's source or preview, a review's filter, expansions and display options), one-shot intents | never |

Rules:

- Document changes are ops (9.1). **Records are state, never commands**: a
  record change may make a client follow it but never kills, restarts or
  discards a resource. Resource work is an explicit operation.
- Placement is shared: which window or canvas node a panel is in, and where
  a node sits on its canvas, is the same for everyone. How a client arranges
  a window's panels (stacks, splits, ratios, tab order) is its own device
  state, the window layout (9.1). The canvas is the shared table; a window
  is each person's own desk. Where a window sits on screen, which tab is
  active and maximize are not shared either.
- How a client looks at a panel is its own; what the panel is stays shared. A
  request to show something (reveal a line) is a one-shot `reveal` in the
  snapshot that each view applies once.
- Panel view state lives in the workspace's client state store
  (`usePanelView` in the desktop UI), survives view unmounts and is kept for
  removed panels so undo restores it.
- Undo is per client, over that client's own document ops (13.6).
- A developer adding a feature declares which class its state is in and never
  writes sync code.
- Agent CLIs keep their own logins in their own files. Cate never writes
  user-global agent files; it writes only repo-local agent files (hooks). Explicit setup may invoke a CLI's own login or installer.

## 6. Kernel

Generic machinery. The kernel knows no feature.

- **`kernel/rpc`**: the runtime protocol (7.8). `defineCapability` declares a
  capability once with typed named parameters; the daemon serves declared
  capabilities generically (to clients only, unless declared for callers:
  only `api` is), and the client side is a generic typed proxy that queues
  calls until connected. **Session channels** carry one subscription's
  snapshot, its changes and typed ops back (`session.subscribe`,
  `session.op`); a stream that has its own capability is not copied into the
  channel. **The runtime slot**: `runtimeFor(workspaceId)` returns an open
  workspace's proxy.
- **`kernel/api`**: `defineCateApi`, the router and targeting (14).
- **`kernel/settings`**: `defineSettings` (keys, defaults, validation, scope),
  composition, the stores and mirror, and the `settings` capability (8).
- **`kernel/lifecycle`**: a bus for shutdown and client connect and leave, so
  generic code never names a feature.
- **`kernel/state`**: hand-editable JSON state files: in-memory authority,
  debounced atomic write, external-edit watcher, corrupt-file quarantine,
  keyed locks. Every state file has one writer process. Client core code
  never touches files; it uses the `DeviceStore` port each shell implements.
- **`kernel/log`**: structured logging for every process.
- **`kernel/interaction`**: the core's side of interaction, with no UI: the
  `ClientUi` port, the theme schema and built-in themes, the action catalog,
  the shortcut registry (12.4), and `errorMessage`, which puts error codes in
  the words modules declare for them. The desktop components that draw them
  live in `shells/desktop/ui/kernel/interaction`.

## 7. Runtime

### 7.1 Daemon

- **`runtime/daemon`**: the program, its install layout, lifetime and update,
  and the composition root: `entry.ts` builds the daemon around one workspace,
  `compose/workspace.ts` registers every workspace, service and panel module.
  Features that are not always needed (Yjs, headless xterm, usage accounting,
  browser passwords) load on first use; capabilities stay registered at
  startup.
- **One workspace.** One daemon serves one root with all its worktrees. It
  validates every path against the root, its checkouts, its granted paths and,
  read-only, its screenshots and downloads. The connection is the scope.
- **Identity.** `runtimeId` is derived from the canonical root and names the
  data directory and the local socket; it never leaves the machine. On the
  network a runtime is known by its **network id**, derived from its static
  key: only the key's holder can claim it, and the path does not leak.
- **Install.** One layout everywhere: `~/.cate/runtime/<build>/` holds the
  daemon, its Node, ripgrep, the `cate` CLI, bundled skills and native addons.
  An install is never replaced in place, and a daemon keeps the tree it
  started in. The desktop app ships the tarball and installs it; any other
  machine installs it with one script. Unused installs are pruned by release
  daemons, never by clients.
- **`cate serve [path] [--connect]`** shares a workspace of the machine it
  runs on: it starts the runtime if needed, trusts the workspace, turns on
  network access and prints a pairing code. It refuses to run inside a Cate
  terminal (7.7).
- **Machines (SSH, WSL).** The desktop opens folders on machines it runs
  commands on. The desktop's transport process runs the system `ssh` (or
  `wsl.exe`); prompts ssh asks go through an askpass helper to main and the
  app window, and one shared connection per
  machine asks a password once. If the machine lacks this build, the app
  streams its runtime tarball over the connection, so the machine needs no
  network of its own. The connection runs `runtime.cjs bridge <root>` (7.3).
  SSH (or the Windows user) is the trust boundary; nothing listens and nothing
  pairs. Command lines are built in the shell from validated fields, never
  from renderer text.
- **Process model.** The daemon is detached, not a child of any client. Its
  PTYs and agent processes are its children.

### 7.2 Workspace data

**`runtime/data`** owns `~/.cate/workspaces/<runtimeId>/` (mode `0700`) on the
runtime's machine: the local socket, `runtime.json`, `document.json`, session
files and removed-panel state, unsaved buffers, `settings.json`,
`secrets.json`, `devices.json`, `push.json`, `trust.json`, `grants.json`,
skill sources, browser data, agent state (hooks, changes, resume stamps, usage
caches), terminal logs and CLI launchers, screenshots and logs.

- **Outside the repository.** A repository controls everything it commits: a
  cloned repo must not ship trust, layout that runs commands, or credentials,
  and `git clean` must not delete them.
- `<project>/.cate/` holds only `skills.json`, `skills/`, `tmp/`, `worktrees/`
  and its `.gitignore`, which shares `skills.json` alone through git.
- **Secrets.** `secrets.json` (`0600`) is the only file with secret material
  Cate owns. There is no OS keychain dependency, so a headless Linux machine
  runs the same code.

### 7.3 Finding and starting a runtime

- **The socket is the lock.** A starting daemon removes a stale socket only
  after a connect fails, then binds it; a second daemon for the same workspace
  fails to bind and exits (on Windows, a named pipe with the same rule). A
  stopping daemon writes its state files first and exits within a few seconds
  even when a step is stuck.
- **Workspaces never nest.** A daemon whose root contains, or lies inside, a
  live runtime's root refuses every hello naming the open workspace, then
  exits. Clients offer to stop the other workspace or open it instead, and
  retry until it is gone.
- **The machine's runtimes** are the data directories whose pid is alive and
  socket answers. The desktop lists those no sidebar entry shows under
  "Running in background".
- **A client on the runtime's machine** connects to the socket and, if nothing
  answers, starts its own build's daemon detached and retries.
- **A client that runs commands on the machine** runs `runtime.cjs bridge
  <root>` there, which does the same and then carries the socket over stdio.
- **A client on another machine** finds the runtime over the network by the
  network id it paired with.

### 7.4 Lifetime

What keeps a workspace running is one workspace setting, `keepRunningWhile`, a
list of triggers: `agents` (an agent runs a turn), `commands` (a terminal runs
a program other than its shell or an agent), `clients` (a client has the
person's attention and acted recently; the default) and `always`. While a
trigger holds, the runtime runs and keeps its machine awake (`power`).

- Clients offer it as one question, "After closing": stop it (the default),
  finish what's running, or always stay available. The runtime says whether
  its machine sleeps on its own, so each shell words the choices for it.
- A connected client keeps the runtime running but not the machine awake.
  With nothing holding and no client, the runtime stops after a grace period
  meant for dropped connections.
- **Leaving is deliberate.** A client that closes a workspace or quits calls
  `runtime.leave`; once the last client has left, the runtime stops at once.
  Before leaving it asks `runtime.whenLeft` and, when leaving would stop
  running work, asks the person first. So by default closing or quitting
  stops the workspace.
- "Stop workspace" lists what runs, confirms in the view and sends
  `runtime.stop`. The runtime tells clients why it stops: after a deliberate
  stop they show it stopped and do not reconnect until started again; after a
  crash, update or idle stop they reconnect as usual.
- A stopped workspace is started by a client on its machine. A paired device
  cannot start one, and the settings say so.

### 7.5 Transports

**`runtime/transports`**. Every transport carries the same frames (7.8).

**The transport decides who is admitted, never how a client is served.** Each
transport has its own door (the OS user, SSH, Noise with a paired key); behind
it every client is the same client connection, and nothing in the runtime
branches on how it arrived. A shared test runs one scenario over every
transport and requires the same result.

- **`local`**: a Unix socket in the data directory (`0600`), or a named pipe
  on Windows whose name carries a per-user random key. The trust boundary is
  the OS user (D4).
- **`machine`**: the local transport over the stdio of `ssh` or `wsl.exe`.
- **`network`**, always inside the security layer (7.6):
  - **Same network**: a WebSocket listener that serves only private addresses
    and advertises itself over mDNS; the pairing payload also carries its
    addresses. A machine with no private address is reached through Cate
    Connect.
  - **Cate Connect**: the LAN listener plus a registration with the service,
    which relays WebRTC signaling. Client and runtime talk over a data
    channel; ICE prefers a direct path and falls back to the TURN relay on
    its own. The relay forwards only Noise ciphertext.
- **The client side** of every transport is shared code each shell runs behind
  one port, `ShellTransports`. The desktop runs it in its transport process
  (a utility process; main only brokers each connection's port) and hands the
  renderer each connection as a finished, secured pipe; the iOS core runs it
  in its web view. The core sees only frames.
- **Dialing a paired runtime** tries the same network, then Cate Connect,
  whatever endpoints were stored. Endpoints are refreshed on every connect.
- **Failures explain themselves** in words and point at what to change; the
  runtime checks a same-network code before anyone scans it.
- **Liveness.** Both sides ping; a client checks its connections when the
  machine wakes, the network returns or the app comes to the front, and
  redials one that does not answer.

### 7.6 Security

**`runtime/security`**: one pure-JS Noise implementation shared by both sides
and both shells.

- **Keys.** Each runtime has a long-lived X25519 static key in `secrets.json`;
  each device has one in its `device-key.json` (`0600`).
- **Handshake.** Every network connection starts with
  `Noise_XX_25519_ChaChaPoly_BLAKE2b`; afterwards every frame is encrypted and
  authenticated.
- **Known peers only.** The client checks the runtime's key against the pin
  for that network id (pairing checks it against the code). The runtime
  checks the client's key against `devices.json`: a `connect` from an unknown
  key is refused; a `pair` carries a code's proof.
- **Why Noise inside the channel.** WebRTC's DTLS authenticates whatever the
  signaling carried, and Cate Connect does the signaling. With pinned keys, a
  compromised Cate Connect or relay can deny service but cannot read or
  inject anything. The LAN WebSocket needs no TLS for the same reason.
- **Before admission** the runtime bounds frame sizes, connection counts and
  handshake time, and says nothing about its version to an unpaired peer.
- **Every client is a device.** A device that paired, and one that connected
  as the machine's user (local socket or bridge), are both listed in
  `devices.json`. A connection that names no key (`cate serve`) is no device.
- **Revocation.** The settings list devices live; removing one drops its
  connections on every transport. A device can forget a workspace, deleting
  its pin.
- **After connecting**, a client has full access (D3).

### 7.7 Pairing and Cate Connect

**`runtime/pairing`**: network access is the workspace setting
`runtimeNetwork` (`off`, `sameNetwork`, `cateConnect`). It is turned on from a
connected client or by `cate serve`, which refuses to run inside a Cate
terminal: whatever drives that terminal could share the computer.

- **Pairing payload.** "Share" creates a one-time, short-lived secret, shown
  as a QR code (a universal link whose parameters ride in the fragment, so the
  service never sees them) and as a typed pairing code.
- **Creating a secret requires the person's acknowledgement** that whoever
  joins can use this computer as them.
- **Pair.** The joiner completes the handshake and opens with a proof binding
  the secret to that session; the runtime answers with its own. The runtime
  stores the device key and burns the secret; the client pins the runtime key
  under its network id. A wrong proof burns nothing, so nobody without a code
  can spoil one. Afterwards the device connects by key.
- **No pairing for the machine's user.**
- **Cate Connect** (registry, signaling, STUN, TURN) lives in its own
  repository; this one holds only its client, `runtime/connect`. The service
  refuses a network id the registering key does not derive.
- **Pushes.** A registered runtime sends sealed pushes for paired devices
  through the service, which adds a generic alert and rate-limits them.
  Pushes need `cateConnect`.

### 7.8 Protocol

**One way to talk to the runtime.**

1. Clients call typed capabilities and session ops, never `api.call`.
2. The `cate` API's handlers call the same service functions and session ops
   clients use, never a second implementation.
3. State a client watches across reconnects is a resumable stream (a
   snapshot, then changes).
4. One input path per resource (a terminal: its `process.attach` stream).
5. Session channels carry JSON only.

- **Frames.** A JSON message or a binary chunk `{streamId, bytes}`.
  Parameters are named objects, never positional arrays.
- **Hello.** Both sides send their release version and compatibility version.
  A client also sends its `clientId`, device and features; a caller sends its
  token instead. The runtime sends its `epoch`, new at every start.
- **Op ids.** Every call that changes something carries
  `opId = clientId:counter`; the runtime ignores an op it already applied. A
  call unanswered across a restart fails with `interrupted`, except
  idempotent ones (document ops).
- **Error codes.** `gone`, `conflict`, `dirty`, `rejected`, `untrusted`,
  `unsupported`, `no-renderer`, `timeout`, `duplicate`, `interrupted`.

### 7.9 Host capabilities

Capabilities not owned by a feature module:

- `tunnel`: a flow-controlled TCP stream to a loopback port of the runtime's
  machine, backing loopback routing (12.3). It never connects elsewhere.
- `power`: keep the machine awake while a lifetime trigger holds or for a
  time a person asks for.
- `push`: a device registers a target and a key; every notification event is
  sealed for each registered device and handed to Cate Connect. Nothing is
  queued.
- `runtime`: stop, leave, update, info and the lifecycle stream.

Feature capabilities are declared in their module's `contract/capability.ts`,
implemented in its `runtime/` side and registered by the composition root. A
client lists every capability it proxies in `RUNTIME_CAPABILITIES`
(`src/panels/capabilities.ts`), which fails to compile when one is missing.

### 7.10 Versions and updates

- Peers connect only with equal `COMPATIBILITY_VERSION`
  (`kernel/rpc/contract`). Bump it only when an existing client can no longer
  safely use the protocol. There is no range negotiation. The build id
  (version plus a hash of sources, skills and lockfile) identifies installs.
- An incompatible runtime answers only `anyVersion` methods. The fix is
  `runtime.update` to the client's version and build: the daemon restarts
  into that install, downloading the release if needed. Updating stops its
  terminals and agents.
- One flow for every client, in the core (`RuntimeUpdates`): an older runtime
  updates at once when this is its only compatible client and no work runs;
  otherwise it asks first, or stays in use at its release while compatible
  and shared. A newer runtime is never moved back; the workspace asks to
  update the app. Runtimes never update on their own.
- A workspace whose connection is not `connected` is covered and inert, with
  the state and its fix, in that workspace only; the sidebar stays usable.
- **The app updater** (`electron-updater`, desktop main) checks periodically,
  stages an update and installs it on restart or quit. Release CI ships the
  runtime tarballs inside the installers, so a new app brings the runtime its
  core will ask for. Installing the app never replaces a running daemon;
  workspaces move forward through the runtime flow above once connected.

## 8. Settings

Each module declares its slice with `defineSettings` in `contract/settings.ts`.
The rule: a setting about a person's screen, keyboard, fonts, device or
network is a **client** setting; a setting the runtime needs, or that changes
shared state, is a **workspace** setting. Prefer a sensible default to a
setting.

- **Client settings** live in the device's `settings.json` and apply in every
  workspace.
- **Workspace settings** live in the workspace data's `settings.json`, served
  by the `settings` capability, edited one key at a time (last write wins), so
  a change applies for everyone.
- Secrets never live in a workspace settings file. A client setting never
  leaves its device, so the client's upstream proxy may carry credentials.
- **Composition.** `src/panels/settings.ts` composes the shared slices; each
  shell adds its own client slices, so the kernel names no feature.
- The settings window has a Device tab and a Workspace tab; a page never mixes
  scopes.

| Slice (owner) | Client keys | Workspace keys |
|---|---|---|
| Appearance (`kernel/interaction`) | themes, `uiScale` | |
| Editor (`panels/editor`) | `editorFontSize`, `editorFontFamily` | |
| Canvas (`shells/desktop`) | `canvasGridStyle`, `snapToGrid`, `placementPicker`, `canvasBackgroundImagePath` | |
| Relations (`workspace/relations`) | | `panelRelationsEnabled` |
| Terminal (`services/terminal`) | font, cursor blink, option as meta | `defaultShellPath`, `terminalScrollback` |
| Browser (`services/browser`) | `browserProxyUrl`, `linkOpenTarget` | `browserSearchEngine` |
| Notifications (`workspace/notifications`) | `notificationsEnabled`, `notifyOnlyWhenUnfocused` | |
| Machines, Desktop (`shells/desktop`) | `sshMachines`, `warnBeforeQuit`, `betaUpdatesEnabled`, `disableGpuRasterization` | |
| Shortcuts (`kernel/interaction`) | `customShortcuts` | |
| Repository (`workspace/repository`) | `worktreeTint` | `closeWorktreePanelsOnDelete` |
| Runtime (`runtime/daemon`) | | `keepRunningWhile`, `runtimeNetwork` |
| `cate` API (`kernel/api`) | | `cliEnabled`, `cliControlEnabled`, `cliBrowserPasswordsEnabled`, `cliSkillEnabled` |
| Agents (`services/agents`) | | `agentHookInjection` |

## 9. Workspace

### 9.1 Document

**`workspace/document`**: the schema, its ops, and the runtime side that
holds, orders, persists and broadcasts it. The pure reducer `applyOp` runs in
the runtime and in every client's mirror.

- The document holds panels, windows (`main` always exists) with the panels
  in them, canvases (nodes with a rect and a mini dock, areas, notes and skills, 9.3),
  relations and worktrees.
- Every panel has exactly one placement: in a window, or a tab in the dock
  stack of a canvas node. The placement index is derived, never stored twice.
- **A window holds a list of panels, not a dock tree.** Each client arranges
  them in its own window layout (`client/document`): a dock tree per workspace
  and window, kept as device state. One rule reconciles it with the
  document: a panel in the window but not in the layout goes right after the
  panel before it in the window's list (or where this client's own drop put it,
  or where it was before it left); a panel in the
  layout but no longer in the window leaves it, and emptied stacks and
  splits go. A device with no layout starts with one stack. A client
  reconciles and saves only the layouts of the windows it draws. Splitting,
  reordering and resizing in a window are therefore never document ops, and
  every kind of client (the desktop dock, the iOS panel switcher) draws the
  same list its own way. A placement into a window names the window and,
  optionally, the panel it goes after in the list; stack ids of windows exist
  only in client layouts.
- Canvas node mini docks stay in the document: the canvas is shared space.
- A canvas is created and removed with its canvas panel and cannot be placed
  on a canvas.
- Viewport, zoom, active tab, maximize and selection are client state
  (`docs/dock-rules.md`). A detached window is shared; its bounds and layout
  are device state.

**Ops** cover records (add, replace, update, remove), placement (into a
window, a canvas node's stack or split, a new canvas node or a new window;
placing a placed panel moves it), containers (canvas split ratios, node
rects, closing a window), canvas areas, notes and skills, relations and
worktree metadata. Several ops go as one atomic `batch`.

- Ops name what they change by id, never by position.
- The runtime applies ops one at a time in arrival order. A missing id fails
  with `gone`. Empty canvas stacks and splits, nodes and detached windows are
  removed by the op that emptied them.
- A removal or replacement that would lose unsaved work fails with `dirty`
  unless `discard` names the panel.
- Container values and record fields are last write wins.
- Rules that need a module above the document are change guards the runtime
  applies to every op (relations are one); clients ask the same pure rules
  before proposing.
- The runtime persists the document, numbers applied ops, keeps recent ops
  for reconnects and broadcasts every op.

**Presence** (`presence` capability, never persisted): the connected clients
(device, `clientId`, features), the panel each views and focuses, which was
active last (the `cate` API's targeting reads it), and whether each has the
person's attention. Attention has one home in the core (`client/document`);
the shell sets it and nothing reads `document.hasFocus()`. Each shell shows
the other clients (desktop: avatars on the sidebar row).

### 9.2 Lifecycle and trust

**`workspace/lifecycle`**:

- **Open and close.** Opening is connecting to the runtime (starting it on
  this machine if needed). Closing leaves on purpose (7.4).
- **Trust** is one decision per workspace, in `trust.json`. Until trusted, the
  runtime serves the document and files but runs no process at all
  (terminals, agents, hooks, content search, git) and applies nothing from
  `<project>/.cate/`; those calls fail with `untrusted`. The gate sits inside
  each runtime that runs processes, not at its capability, so no in-process
  caller can skip it. Revoking trust ends what runs. The first client to open
  an untrusted workspace asks; one person's answer applies to everyone.

### 9.3 Canvas

**`workspace/canvas`**: pure canvas geometry: rects, placement of new nodes,
arrangement, and relation curves as data (`panelConnectionCurve`), which every
shell draws as it is. It treats a record with a `canvasId` as a canvas, never
testing the type name. The desktop draws it in
`shells/desktop/ui/client/layout/canvas`, mounting nodes near the viewport
only; culling disposes views, never sessions. The device's wallpaper (a
bundled image or an upload the shell copies into `canvas-backgrounds/`) sits
behind the grid and stays still while the canvas pans and zooms.

**Areas** give a position meaning. An area (`CanvasArea`) is a titled
rectangle of a canvas with an optional color and worktree, kept in the
document with the canvas and removed with it. What is in an area is derived
from position, never stored: a node, note or skill belongs to the smallest area
that contains its center (`areaAt`, `areaOfRect`). Areas may nest.

- Moving an area moves the nodes, notes, skills and areas inside it, as one batch.
- Deleting an area that holds something asks: the area alone, or with every
  panel and item in it (`askRemoveArea`). The panels go through the one close
  flow (11.2), so each that would lose work asks too and a no keeps everything;
  the rest goes in the same batch, so it is one undo step.
- A panel created inside an area bound to a worktree starts in that worktree
  (its inherited checkout, 9.5). A panel moved in keeps its own: records are
  state, never commands (5), and its tint shows the difference. The area
  draws in its worktree's color; removing the worktree unbinds the area.
- An area is drawn as a floor, not a panel: a raised, lightly tinted surface
  with a hairline border. A note is a card with a panel's frame, a skill a
  one-line label with the same frame. All are
  plain until they have a color. An area's header switches its worktree with
  the control of a terminal's tab (`WorktreeSwitch`).
- An area's header shows its title, the agents in it and the lines their
  agents changed, and opens a review scoped to the area: the recorded edits
  of the panels in it and, with a worktree, every edit recorded in that
  checkout.
- An area has two ports, `in` on its left edge and `out` on its right, where
  context lines meet (9.7). Being inside an area connects nothing.

**Notes** (`CanvasNote`) are short texts on a canvas: a rect, the text, an
optional color and the name of the person or agent who wrote it. Fields are
last write wins. A note reaches agents as context through the lines drawn from
it (9.7), wherever it sits, or is sent to one as its prompt. Agents read and
write notes with `cate canvas note`.

**Skills** (`CanvasSkill`) put a skill of the workspace (9.6) on a canvas: a
rect, an optional color and the skill's name, nothing else. Its files are
looked up when a prompt goes; an item whose files this machine does not have
says it is not installed. The same skill may be placed more than once. Removing
an item never uninstalls the skill; uninstalling the skill removes its items
(9.6). Like a note it gives context along its lines and
receives none. Agents place them with `cate canvas skill`.

Areas, notes and skills are not panels: they have no session and sit in no
dock. They are the three kinds of **canvas item** (`CanvasItems`): a record with an id and a
rect, kept on its canvas. What treats every kind alike (adding, patching,
removing, undo, validation, zoom to fit, moving with an area, a line's place)
takes the kind as a value and goes through the document contract's `items`.
Placement counts them too: whatever puts something new on a canvas passes
`canvasSpace`, the nodes it lines up with, the notes and skills it stays clear
of and the areas it lies inside or outside of, never across an edge unless the
person points there. A panel opened from one in an area goes to a free spot in
that area first.
What differs per kind (ops, commands, how it is drawn, what it gives as
context) stays code of its own, as a table or a switch over every kind, so the
compiler names what a new kind lacks.

On the desktop canvas each question has one home, and every gesture, menu and
layer asks it (12.6):

- **May a node move or resize**: `canMoveNode` (false while locked).
- **May a connection start at a panel, or join two ends**:
  `useCanConnectFrom`, `canConnect`, `connectTargets`.
- **Emphasis**: one vocabulary (`dropTarget`, `eligible`, `worktree`, `peek`,
  `focused`, `selected`, `connected`) in that priority, drawn only by the
  node's frame. Other layers mark nodes through the canvas view store and
  draw no box of their own.
- **Focus** flows one way, canvas to client, only through `focus.ts`. Code
  that wants a canvas panel focused activates its node, never sets
  `focusedPanelId` for it.
- **Camera**: every automatic pan and zoom (a reveal from the sidebar, the
  palette, a notification or a link; a peek; keyboard navigation; the zoom
  buttons and shortcuts; fit; a panel target request opening and ending; a
  minimap click) is one `moveCamera` towards a shot, a canvas centre and a zoom
  (`parts/camera.ts`). A move under way bends towards a new target from where
  it is, and calls stack on `cameraHeading`, never on where the camera is
  mid-move. A canvas that is not on screen (its workspace or tab hidden) keeps
  the move and lands it at once when it shows. The person's own gestures
  (drag, wheel, pinch, a minimap drag, and their momentum) set the camera
  directly and end any move.

### 9.4 Files

**`workspace/files`**:

- **runtime**: the `file` capability (read, write, manage, watch, grant a
  path, import dropped entries, open buffers, store a client's browser
  download or screenshot into the workspace data, the checkout's temp folder,
  and `serveUrl`, which serves a workspace file over loopback to a browser
  panel, scoped to its folder, and as plain text while untrusted) and the
  `search` capability (names in process; content through ripgrep, which needs
  trust).
- **Open buffers.** One Yjs document per open file, however many editors show
  it. Saving carries the hash it was loaded from (stale fails with
  `conflict`); unsaved edits persist to `buffers/`.
- **External changes** reload a clean buffer and mark a dirty one as
  conflicting; any viewer resolves it (reload, keep, or a three-way merge).
- **client**: the fs client, watch manager, buffer binding, file tree and
  search models, and the file-ref resolver.
- **File refs.** A file handed between views is a `FileRef`
  `{workspaceId, path}`, never a bare path. A ref of another workspace is
  copied in through both runtimes, never moved. A drop that names no folder
  goes to the target checkout's `.cate/tmp`. Files brought in land only inside
  a checkout. There are no OS file actions on workspace files (they would need
  the runtime's disk), and save dialogs are the in-app save-path dialog.

### 9.5 Repository

**`workspace/repository`**:

- **runtime**: the `vcs` capability (git and `gh` on the host, worktrees, PRs,
  merge), one status monitor per checkout, and the worktree lifecycle: create
  and remove are runtime operations that write worktree status ops and move or
  close bound panels. Once trusted it adopts worktrees made outside Cate and
  finishes interrupted ones. Checkouts live under `.cate/worktrees/`; panels
  bind by `worktreeId`.
- **Which checkouts count**: `isLiveWorktree` (listed by git or still being
  created) and `isReadyWorktree` (the only ones panels are created in or moved
  between). No other test.
- **The base** of a repository is `defaultBase`: origin's default branch
  (`origin/main`), else a local main or master. New work starts from it,
  "behind" is counted against it, and updates come from it.
- **client**: the status store and repository flows. A new panel inherits the
  checkout of the panel it is made from (`inheritedCheckout`). Where a
  checkout's work stands is `worktreeState` (base, unpublished, published, PR
  open, merged, closed or unknown); every surface that shows worktrees derives its facts and actions from them.
  A PR lookup GitHub could not answer is `unknown`, never "no PR".
- **Desktop UI**: the source control and PR overviews and worktree menus. The
  canvas worktree menu is the place to manage checkouts: one list, where a
  row shows one fact on where its work stands and, pointed at, buttons that
  open a panel in it and a menu of only what applies; merged ones collapse into one cleanup line. A new
  worktree starts in one field over the PRs, local and remote branches, which
  open as they are: the text names a new branch from the base and searches them; a name that is
  already a branch is never created again. A branch from another one starts
  in that worktree's menu. Once started, leaving the menu does not close it. Git
  comparisons (working changes, commits, branches) open in the repository
  overlay, not as Review panels.
- Removal never treats an I/O or permission error as proof that a checkout is
  gone, and preserves a folder git no longer registers.

### 9.6 Skills

**`workspace/skills`**: a skill is a folder with a `SKILL.md` (the open Agent
Skills format). It is installed once, into `<root>/.cate/skills/<name>/`, the
same for every agent; no agent's own skill folder is read or written. An agent
learns of a skill only through a line from a skill on a canvas (9.3, 9.7).

- **State** (`WorkspaceSkills`, one stream): every skill of the workspace with
  its name, description and whether it is installed, installing, failed or
  missing. A folder a person put into `.cate/skills/` counts like an installed
  one, read from its frontmatter.
- **Manifest** `.cate/skills.json`, shared through git: name, description,
  catalog id and source (repo, ref, path) of each installed skill, no paths of
  this machine. When a trusted workspace opens, a listed skill without files is
  installed from its source in the background; a failure is a warning.
- **Checkouts**: an agent reads files inside its own directory, so the skills
  are mirrored to `<checkout>/.cate/skills/`. The mirror changes only copies it
  wrote and nobody edited (`.cate/skills-mirror.json`).
- **Catalog**: the curated index, the bundled `cate-theme` and the workspace's
  sources.
- **`cate-cli`**, Cate's own skill about the `cate` command, reaches every
  agent with its first prompt without an item or a line, while `cliEnabled` and
  `cliSkillEnabled` are on (10.3). It is in no list.
- Nothing is read, installed or delivered before the workspace is trusted.
- **Uninstalling** removes the skill from the workspace: its files, its row,
  the copies in the checkouts and its items on every canvas, with their lines.
  The runtime does it, so it holds whichever client asks; the client's question
  says how many places it goes from.
- **client**: the mirror of the state, and what a person picked to use
  (`ensureSkill`).
- The desktop manages skills in a menu of the canvas toolbar, beside the
  worktrees menu and built like it. Only dragging puts a skill on the canvas,
  where it is dropped, connected to the agent or port it falls on; a row shows
  that it can be dragged. Pointing at a row offers its file; its own menu opens
  its page, updates and uninstalls. "Add skill" lists the catalog by repository,
  orders and filters it from one menu, adds a skill to the workspace without
  placing it, and adds and removes the catalog's sources. There is no settings
  page.

### 9.7 Relations

**`workspace/relations`**: a relation is a line a person drew, along which
context flows from one end (`from`) to the other (`to`); its arrow points at
the receiver. An end (`RelationEnd`) is a panel, a note, a skill, or one of
an area's two ports. Only drawn lines carry context: no position, area or type connects
anything by itself.

- **Who gives and receives** (`newRelationProblem`): every panel type with a
  `relation` role gives; only those that take prompts (`execution`) receive.
  Notes and skills give and never receive. A port passes on everything that reaches it
  to everything it leads to, so n sources reach n panels through one port,
  and areas chain. A canvas and a surface take no part, except that a line
  may be drawn to a surface while its type is being picked. The document itself
  refuses a line into a kind of end that never receives (`relationProblem`),
  so no mirror or saved file holds one; what depends on a panel's type needs
  the panel types, which only this module sees (9.1), and is a change guard.
- **Which way a line runs** (`relationBetween`) is the way it was drawn, or
  the only way it can. At a port it runs from left to right: into `in` from
  outside the area and on to what is inside, into `out` from inside and on to
  what is outside. Two terminals may have a line each way.
- **The context flow** (`contextFlow`, the one walk every consumer uses): all
  ends whose context reaches a panel, or that its own context reaches. The
  walk passes through ports only and stops at a panel, note or skill, so an
  agent never hands on what flowed to it. An end reached twice is listed once.
- **Connected editors**: the editors that flow to an execution panel share a
  working file with it, autosave, and flush before its agent prompt is sent
  (`docs/connected-editors.md`).
- The agents service delivers what flows to an execution panel as prompt
  context (10.3), by the panel's delivery mode (auto, next, always, off).
- The execution panel's own view lists what flows to it, notes, skills and what comes
  through ports included, and where its context flows on (shared chrome never
  draws it); it disconnects the sources connected to it directly. The canvas
  draws neutral curves with an arrowhead at the receiver and a midpoint handle
  to bend or remove a connection. Selecting a node lights up the flow of each
  panel it shows, both ways (`relationHighlight`, the same walk): its lines,
  and its panels through the `connected` emphasis. Hovering a curve lights up
  that curve and its ends.
- Removing a panel, note, skill or area removes its relations with it.

## 10. Services

Service logic runs in the runtime; the client side is a typed client.

### 10.1 Terminal

- **runtime**: the `process` capability: node-pty, shell resolution, login
  env, activity and cwd, the terminal log. A headless terminal per PTY keeps
  screen state and scrollback, so any client that attaches, and a restore,
  gets the serialized screen.
- **One PTY, every viewer.** Output fans out as a flow-controlled byte stream
  (`process.attach`); input from every viewer goes to the same PTY, as in a
  shared tmux session. The PTY's size changes only through an explicit fit;
  attaching, hiding or leaving never resizes it. Each viewer draws the PTY's
  grid scaled to its frame.
- **Extension points** (so terminal never imports agents): PTY env
  contributors (the `cate` CLI with `CATE_SOCKET` and a per-PTY `CATE_TOKEN`,
  agent hook env), output, input, activity and exit observers, launch intents
  including restore. The CLI on PATH is a private per-panel launcher,
  refreshed before a PTY starts and removed on exit.
- **Links.** `process.links` finds links on a row of the headless screen, so
  every client finds the same ones.
- When a one-shot command exits, the session starts an ordinary shell in the
  same panel and cwd.

### 10.2 Browser

A page lives in a webview on a client. Everything else lives in the runtime.
One module holds agent control of pages; the browser panel holds tabs, URLs,
navigation, viewport and downloads.

- **contract**: the `cate.browser.*` spec, the page operations a session sends
  its driving client (`page.*`), the page protocol and locators.
- **runtime**: the `browserData` capability (history, bookmarks, saved
  passwords in `secrets.json`, downloads stored into the workspace so agents
  find them) and **page control**, which binds each call to the active tab.
- **desktop**: the webview (one partition per workspace, cookies per device),
  the page ops, the **page driver** (CDP: accessibility snapshots, actions,
  screenshots, waits, uploads, console and network), JavaScript dialogs,
  password autofill and passkeys (the OS keeps them; macOS only).
- **Agents never take the person's input.** A page keeps its own focus, so
  the window's focus stays where the person put it; only the person's own
  input in a page an agent drives cancels the agent's pending work.
- **Parked pages render for agents.** A page op on a hidden surface stages it
  invisibly until the op ends.
- **Every client loads the page itself.** `localhost` comes from the runtime's
  machine (12.3), a path or `file://` URL is served from the workspace
  (`file.serveUrl`), everything else from the client's network, so a URL means
  the same page everywhere. Navigation in any client changes the session's
  URL. What is inside the page (scroll, forms, cookies) is per client.
- **Own tab, shared target.** Each client shows its own tab. The session's
  active tab is the last one selected by a person or a caller; page
  operations act on it.
- **Tabs for agents.** Tabs have short stable handles and remember who opened
  them; each call's result carries what happened to the tabs since the last
  one, and a call bound to a tab that is no longer active fails.
- **Passwords.** Shared through the runtime; each client keeps its own
  sessions. An agent's `login` and `signup` need `cliBrowserPasswordsEnabled`
  on top of `cliControlEnabled`; the credential goes from the runtime to the
  driver, never to the agent, and only into the field and origin it resolved.
- **The driving client.** Each definition lists its page operations and the
  feature each needs (`pageDriver`). An op runs on the connected client with
  it that last showed or used the panel, else the last active one; with none,
  it fails with `no-renderer`. On the client one registry (`registerSurface`)
  holds every view's handler and mounts a panel on demand.

### 10.3 Agents

All agent logic runs in the runtime.

- **contract**: the `AGENTS` registry. Each `AgentDef` declares its CLI
  (command, resume, session store, interrupt keys), config
  folder, process matching and hooks. Per-agent tables are total
  `Record<AgentId, ...>`, so a new agent is a compile error until every table
  has it. `PanelAgentState` carries what views show, computed in the runtime.
- **runtime**: one entry, `createAgentsRuntime`, the only owner of agent
  state. Other modules call a narrow interface (`start`, `send`, `busy`,
  `changes`, ...). Inside:
  - **setup**: one availability snapshot (installed, signed in, hooks, launch
    readiness) published as a stream that settings and menus mirror. Native
    logins and config stay the CLI's.
  - hook bridges and repo hook files (per `agentHookInjection`), hook
    ingestion, pid presence;
  - the **status** state machine, driven by hooks, pid presence, the input
    the runtime sends, and the transcript where a CLI pushes no hook. A CLI
    that sends no hook until its first prompt (`reportsAtLaunch`) counts as at
    its prompt once it has been up for three seconds with hooks it is known to
    run and shows the cursor, which a TUI hides while it starts. While that is not known nothing is typed into it, and its panel says
    why (`agentHooksIssue`). Hooks count only in the checkout the terminal
    opened in, where Cate installs them: an agent run outside it is reported
    as outside the workspace. There is no screen scraping.
  - recorded edits per checkout in `agents/changes/`. Hooks give each agent
    spans: a tool call from its start to its end, or the whole turn for a
    CLI that announces no tool start. When a span ends or a call completes,
    the repository snapshots the checkout into a private Git index (its own
    objects, the repository's as alternates), and each changed file goes to
    the spans whose time holds its ctime, so a shell command's writes count
    like an edit tool's. A file written while several agents' spans were open
    goes to each of them, marked ambiguous; one written outside every span is
    not an agent's. Nor is what a Git command put there (switch, pull, merge,
    rebase, reset); what an agent commits is. Records are matched against git to attribute commits;
    missing evidence never deletes a record.
  - session store readers and conversation reads. Identity comes from hooks,
    or from the transcript the exact agent process holds open; it is never
    guessed from cwd or recency. A watched Codex or Claude Code
    transcript resumes parsing at the last complete line when the file grows.
  - resume stamps: a restored terminal resumes its stamped session.
  - live conversations (the `conversation` channel), with a generation that a
    conversation reset advances. Incremental transcript readers keep their
    checkpoints with the runtime's active watch and discard them on reset
    or release.
  - **prompts**: every prompt takes one path, `sendToAgent`, from the CLI,
    any client, or another module. It is refused only when nothing could ever
    take it; otherwise the runtime owns it from then on (`queued`, `sending`,
    `failed`), and its outcome is state every caller observes. A queued or
    failed prompt can be withdrawn.
  - prompt context: what flows to the panel (9.7), one delivery policy for
    every CLI that supports injection. It is compiled when the prompt goes.
    Each source gives its content: a note its text, a skill a
    reference (its description and where its `SKILL.md` is in the agent's
    checkout, to read before work it applies to), an agent its conversation, any other panel what its session's `flowContent` returns,
    or else its reference. The sources share one size limit, under what a
    hook may return; a cut one names the command that reads the rest. In
    auto mode only what is new since the last prompt goes, per source.
    Skills have a limit of their own, so they never crowd out the rest, and one
    reached twice goes once. `cate-cli` goes once per conversation in every
    mode, with or without lines; it is never shown as a connection and does not
    count as context that went. An
    agent whose own context flows on is told where, and the command that
    hands work over there; nothing starts the other agent by itself.
  - notification events.
  - **usage**: what the agent CLIs used in this workspace, read from each
    CLI's own records with no per-agent code, priced by the CLI's recorded
    cost or else LiteLLM rates, bucketed by day or hour, plus subscription
    limits where a CLI reports them.
- **Starting an agent** (`cate.agent.start`): its CLI in a new terminal panel
  or an idle one, in a checkout or new worktree. Launch never waits for
  inspection. The CLI opens its interactive session, and the first prompt
  takes the prompts' path like any other; it is dropped when the CLI exits
  or never comes up. Once started it is an agent panel like any other. The review
  panel starts its reviewers the same way.
- **terminal agents**: plug into the terminal service (hook env, status,
  resume, prompt submission, interrupt).
- **client**: the panel states mirror, an agent chat (`watchAgentChat`), and
  usage reports. The desktop shows decorations, hook settings and the Usage
  overlay.

Dependencies point one way: `agents → terminal`.

### 10.4 Notifications

`workspace/notifications` owns notification events (an agent needs input or a
permission, or a `runtime.warning`). Agents publish through the runtime side;
a warning raised before any client was there is kept. Clients follow the
`notifications` stream, and every event also goes to push delivery (7.9).

Every client consumes them the same way: `attachNotifications` feeds a
`createNotificationGate`, which shows an event only when the notification
settings and the client's attention allow; each shell gives it `show` (an OS
notification, an iOS banner). An agent working again cancels its
pending event.

## 11. Panels

### 11.1 Framework

`panels/framework`: `definePanel`, `PanelSession`, the session host, the
registry and the surface broker (runtime), records and session persistence.
The core half (`createPanel`, close guards, actions) is `client/host`.

Each panel type is one folder, `panels/<type>/`:

- `definition.ts`: pure. Label, icon name, sizes, flags, record fields, the
  session channel schema, its API spec, `create(options, kit)`, `creation`
  (its place in creation menus, its "New" key, whether it is created in a
  worktree), `opens` (the generic open actions it serves), and the hooks
  generic code asks instead of branching on the type (`checkoutPath`,
  `ownsKeyboard`, `claimsShortcuts`, `commands`, `describe`, `chrome`,
  `relation`). The daemon imports definitions, so they hold no components.
- `contract.ts` / `contract/`: snapshot and op types, the API spec.
- `session.ts`: the runtime session: all behaviour, the snapshot, op handlers
  and its `cate` API handlers.
- `runtime.ts`: what the daemon needs to register the type.
- `client/`, `desktop/`, `parts/`: supporting code split by side. No UI.

The desktop view is `shells/desktop/ui/panels/<type>/`; the iOS app draws every
type with its own SwiftUI views over the core's panel API.

The index files list the types, so no generic code names one:
`definitions.ts` (`PANEL_DEFINITIONS`), `runtime.ts` (`PANEL_RUNTIMES`, read by
the composition root) and `api.ts` (`CATE_API`). Adding a type is its folder,
its name in `PANEL_TYPES`, an entry in each index file that applies, and a view
in each shell.

### 11.2 The panel contract

1. **The session owns the panel and runs in the runtime.** It keeps working
   with no client. Constructors have no side effects; work starts in
   `start()`. It persists to `sessions/<panelId>.json`; a removed panel's file
   is kept for a day so undo restores it.
2. **Views render snapshots and send ops.** Snapshots are plain JSON. A view
   attaches through the session handles of `client/host` (in the desktop UI
   only via `PanelSessionBoundary`). A snapshot names its session's panel
   type (`subject`), and a view gets only one of its record's type
   (`sessionSnapshot`): a panel replaced under its id changes type in the
   document before its channel restarts with the new session. Where a service already serves a stream,
   the view attaches to it directly: the terminal to `process.attach`, the
   editor to `file.buffer`. The mobile shell validates the payload shape
   when a connected runtime omits the optional session subject.
3. **One set of operations.** UI, other sessions and the `cate` API call the
   same typed ops.
4. **Native surfaces.** Operations that need a webview run through
   `withSurface()` on the driving client (10.2).
5. **Records are state, never commands** (5).
6. **Only views reach the user, and only through `ClientUi`.** A view asks
   before it sends the op and passes the answer in it (`openFile {discard:
   true}`, `saveAs {path}`). Sessions never ask: an op that would lose work
   without an explicit choice fails with `dirty`. `closePanels` runs each
   type's close guard, then sends one `removePanels` with the panels to
   discard; what goes along with panels (an area) joins that batch
   (`closeAsked`). A guard never re-derives what would be lost: it sends the
   session's `prepareClose`, which every session answers from its
   `closeBlocker` (after `refreshCloseBlocker`: a terminal looks at its
   processes afresh, since a periodic scan misses a program just started), and asks the person only on `dirty`
   (`sessionCloseGuard`; a compatible runtime of an earlier release may not
   know the op, then the guard reads the session's snapshot); the runtime checks the whole removal set and refuses one that
   would lose work outside `discard`, whoever sent it. A test fails on a
   native call outside the port and on `clientUi()` in runtime code.
7. **Explicit lifecycle.** A session is disposed only when its panel is
   removed or replaced. Ops for a removed panel fail with `gone`.

### 11.3 Panel types

| Panel | Built on | Session state | Notes |
|---|---|---|---|
| terminal | services/terminal, services/agents | PTY status, title, cwd, activity, exit; screen as a stream | hosts agent sessions; without one, gives the end of its screen as context |
| browser | services/browser | tabs, URLs, titles, viewport preset, navigation, downloads | each client loads the page itself; gives its open tabs as context |
| editor | workspace/files, workspace/relations | file, dirty, conflict, connected draft, reveal; buffer as Yjs | one buffer per file; source or preview is per client; the desktop view highlights syntax only (no language services) |
| review | workspace/repository, services/agents | recorded agent edits, source scope, file list | per-terminal outline of edits; expansion and display are per client; gives the paths it lists as context, never the edits |
| canvas | workspace/canvas | none; renders its canvas from the document | cannot sit on a canvas |
| surface | framework | none | a picker that becomes the picked type through `replacePanel` |

## 12. Client

The client core is everything a client needs that is not drawing, with no
Electron, Node, React or DOM. Each shell draws it with its own UI.

### 12.1 Modules

- **`client/core`**: `startClientCore`, the one entry every shell calls with
  its transports, device, features, device store and the panel and capability
  lists. It fills the runtime slot, opens connections and attaches documents,
  sessions and page operations. A shell fills only the UI slots of
  `client/host`.
- **`client/connections`**: one connection per open workspace: typed proxies,
  session subscriptions, reconnect, the offline and stopped states, `leave`,
  short-lived `reach` connections, `dialLoopback` (12.3) and runtime updates
  (7.10). `connectionStatus` is the one table of what a state means and its
  remedies, which every shell shows.
- **`client/workspaces`**: the device's workspace list and history, paired
  workspaces and pinned keys, machines, background runtimes, joining, the
  trust question, and what leaving would end. Opening is one flow (connect,
  first document, trust); a shell shows a workspace only once it is ready.
- **`client/document`**: each workspace's document mirror with optimistic ops
  (13.5), its client state store, presence and attention.
- **`client/host`**: `createPanel`, placement, `openLink`, session handles,
  closing, focus and reveal, inherited checkouts, page operation handlers,
  the action registry and creation menus, and the edits of canvas areas,
  notes and skills (`createArea`, `createNote`, `createSkill`, `moveArea`,
  ..., `sendNoteToAgent`) that the desktop canvas and the mobile core both call.

Logic every shell's view would need sits in its module's `client/` side,
never in a view.

Agent activity has one phase everywhere (`agentPhase`) and agent titles come
from `agentTitle`; services decorate panel titles through
`registerPanelDecorations`. Shared panel chrome shows only what every panel of
a declared kind gets; what one type adds is drawn inside its own view.

### 12.2 Client features

One closed list, `ClientFeature` (`kernel/rpc/contract/features.ts`):
`webview`, `pageDriver`, `passkeys`, `windows`, `canvas`, `fileDrop`,
`osNotifications`, `screenCapture`, `clipboard`, `camera`.

1. A client declares its features per connection in `hello`; deciding the set
   is the only place a shell looks at its platform.
2. Shared code asks `clientHas(feature)`; nothing asks which shell, platform
   or device a client is.
3. Each UI draws what its shell can. A panel a shell cannot show stays in the
   document and keeps running. Actions that need a feature declare it and are
   not offered without it. `ClientUi` methods tied to a feature are optional.
4. The document never depends on features.
5. The runtime uses features only to choose a client for client-side work
   (the driving client, `pageDriver`). Everything else goes to every client,
   which handles it within its features.

### 12.3 Loopback routing

Terminals and agents start dev servers on the runtime's machine, so in the
browser panel `localhost` means the runtime's machine on every client (D10). A
shared `http://localhost:3000` is the same page for everyone, and no dev
server needs to listen on `0.0.0.0`.

- **Which hosts**: `localhost`, `*.localhost`, `127/8`, `0.0.0.0`, `[::1]`,
  `[::]`, any port, decided on the resolved address.
- **Opening links.** Every clicked link (terminal URLs and paths, OSC 8,
  markdown links, URLs opened with the app) goes through one `openLink`. A
  loopback URL always opens in a panel; another web URL follows the client's
  `linkOpenTarget`. A file opens in the panel showing it, else a new one. A
  panel another panel opens is placed through `createPanelFrom`.
- **The connection decides how.** A local connection dials the port directly
  (it is the runtime's machine) and lets Chromium network natively. Every
  other connection's webviews go through an authenticated web proxy in desktop
  main that sends loopback hosts through `tunnel.connect` and refuses the
  client's own private ranges. Nothing branches on the transport.
- **Pages are not rewritten.** Origins and cookies behave as on the runtime's
  machine.
- **iOS.** WebKit never proxies loopback, so the app listens on the phone's
  loopback at the port before a page loads it and forwards through
  `dialLoopback`.

### 12.4 Actions and menus

Everything a person can ask for by key, menu, palette or toolbar is an
**action**, and every list of them is generated. Nothing names an action or a
panel type in a menu by hand.

- **Declared once, by the module that runs it.** `defineActions` gives an
  action its title, default key, icon, key policy, native menu place, context
  menus, danger and palette listing; `registerActions` binds what it does
  (`run`, the features it `requires`, `enabled`).
- **Panel types bring theirs.** Every definition with `creation` gets
  `panel.new.<type>`; every command gets `panel.<type>.<id>`. A new type
  appears in every menu, the palette, the shortcuts settings and toolbar
  tooltips with no other code.
- **Creation menus** list `creatableDefinitions()` in creation order; a
  `creation.inWorktree` type is offered per ready worktree. A dock's new-tab
  button creates the placeholder type, whose picker lists them.
- **Panel menus** are the same wherever a panel is offered (`panelMenuItems`).
- **One rule per panel move**: `newPanelNear`, `placeholderDefinition`,
  `canMoveIntoDock`, `moveIntoNewWindow`, `confirmBulkClose`.
- **Keys.** The shortcut registry resolves each binding from its default and
  `customShortcuts`. One rule dispatches a matched action from a key, a web
  page or the native menu (`dispatchAction`): its policy may yield to what has
  focus, a panel that claims it gets it first, else it runs. Every key shown
  is formatted from the binding for this keyboard.
- **Every key shown names its action.** A menu row, palette entry, tooltip or
  picker row that does what an action does passes the action (`action`), and
  the key is read from the registry (`useActionShortcut`) and drawn as key
  caps (`ActionKeys`; a menu row's end as text). A key no action binds (a
  dialog's Esc, a find bar's Enter) is a fixed `StoredShortcut` drawn the same
  way (`keys`). Label text never spells a key, and a control's hover label is
  always `Tooltip`, never a native `title`. A command a stack, view or file
  offers (split, close others, copy path, fit terminal) is a declared action
  with `contextMenus: ['panel']`, run on the panel the menu names, so it
  gets a key, a palette entry and a native menu place like any other. One
  the empty canvas offers (New Note, New Area, Zoom to Fit) has
  `contextMenus: ['canvas']` and runs at the point the menu opened
  (`ActionContext.point`), else the middle of the view.
- **Lists and menus have one keyboard** (`useListNavigation`, `MenuList`):
  arrows, Home/End, Enter and digits; Escape closes the topmost layer. A list
  that takes the focus keeps it when something in it is pressed
  (`useFocusWhileShown`), so its keys go on working.
- **Floating layers are one stack** (`dialogLayers`). Every dialog, menu
  and popover registers on it when it opens; the topmost gets Escape. A
  layer opened from inside another (a row's "⋯", a selector) is part of it
  (`layerOwnership`). A modal opened while a layer is open covers it
  (`coveredByModal`): a covered layer does not dismiss on an outside press
  or a pointer leave (`useDismissableLayer`, `useHoverIntent`), so a menu's
  confirm keeps the menu. It closes once the modal is gone, unless the
  pointer is back on it.
- **A toolbar's popups belong to its bar** (`ActionBar`). The bar holds which
  one is open, so opening another closes it, pinned or not. Each is a
  `useActionBarFlyout` drawn by `ActionBarFlyout`, which own how it opens, stays,
  closes and where it sits; a button brings only its content.
- **Menus have one shape per gesture.** Every menu's rows are a `MenuList`.
  A right click opens `showContextMenu(items)` at the pointer. An object's
  "⋯" (`MoreButton`) opens the same items, built once, under itself
  (`showContextMenu(items, { anchor })`); a menu that belongs to a button
  alone is a `MenuButton`; picking a value is a `DropdownSelect`; content
  that is not a list of choices is a `PopoverButton`. A row that runs a
  declared action names it (`action`), so it shows that action's key. A menu
  offers only rows that do something here: a row that would do nothing is
  left out, or drawn disabled when its absence would confuse.
- **The native menu bar is a model** the renderer builds from the catalog;
  main only renders it and names no action.

### 12.5 Opening, joining and sharing

A **machine** is where a workspace's runtime runs; a **workspace** is a folder
on a machine; a **device** is what joins one. **Open** a folder on a machine
this device reaches, **join** a workspace on another machine with a pairing
code, **share** a workspace.

- **Open.** The picker leads with recent workspaces and Open Folder, and lists
  SSH machines and WSL distros.
- **Join.** A code input in the picker takes a typed code or a pairing link.
- **Share.** One dialog sets who can join (this machine, the same network,
  anywhere), offers an invite (opening it is the person's consent and creates
  the code) and lists devices with revoke. Narrowing access asks first.
- **The sidebar** opens on Threads: the agents across open workspaces that
  wait on the person (at its prompt, just opened or with its turn over, or
  asking something), in one list, and one warning for every agent whose
  status does not reach Cate (hooks off, not approved or not confirmed). Threads are made of
  agent states alone: a panel without an agent is never one. Both are built by
  `workspaceThreads` and `mergeThreads` in `services/agents/client`, the same on
  every shell; a thread names its machine with `machineName` from
  `client/workspaces`. Working agents are no threads: Workspaces (the
  workspace list and panel tree) shows them, their titles shimmering.
  Clients see an agent start to wait only once it has waited 1.5 seconds
  (`createSettledAgentPanels` in the agents runtime, which also delays its
  attention notification), so a wait that a turn ends at once never shows.
  A thread's own menu helps with the wait: review the agent's changes,
  dismiss, rename, close. The menu closes when its card disappears.
  A dismissed thread stays away, in this window only,
  until its agent works or asks something again; a question cannot be
  dismissed.
  `workspacePlacement` puts each listed
  workspace in use or under **Not open**; its row shows a spinner while it
  connects and a warning triangle while it needs the person, and the
  explanation and remedies are the workspace's own cover. **Running in
  background** lists unlisted live runtimes.
- **What a window shows** is one rule (`windowContent`): the selected
  workspace while it is listed, else the welcome screen.

### 12.6 Interaction rules

Every question about what a gesture, key or menu may do, and how a state is
shown, has one home; callers ask it and never re-derive it.

| Rule | Home |
|---|---|
| A canvas node may move or resize | `canMoveNode` (9.3) |
| Which area a node, note or skill is in; what moves with an area | `areaAt`, `areaOfRect`, `areaContents` (`workspace/canvas`, 9.3) |
| The kinds of canvas item and what they share | `CanvasItems`, `canvasItems`, `itemsOf`, `findItem` (`workspace/document` contract, 9.3) |
| What something new on a canvas stays clear of | `canvasSpace` (`workspace/document` contract, 9.3) |
| Where on the canvases a skill is | `skillPlacements` (`workspace/document` contract, 9.3) |
| What an area holds, its color, where a new area, note or skill goes, whom a note goes to | `areaHoldings`, `areaColorKey`, `newAreaRect`, `newNoteRect`, `newSkillRect`, `notePanels` (`workspace/document` contract, 9.3) |
| The edits a client makes to areas, notes and skills | `client/host` areas (12.4); `cate canvas note` and `cate canvas skill` for agents |
| Which skills the workspace has and their state; whether a picked one needs installing | `WorkspaceSkills`, `ensureSkill` (`workspace/skills`, 9.6) |
| How a window's panels are arranged on this client | the window layout (`client/document`, 9.1) |
| A connection may start at a panel, or join two ends, and which way it runs | `useCanConnectFrom`, `canConnect`, `connectTargets` (9.3), on `relationBetween` (9.7) |
| What flows to a panel and where its own context goes | `contextFlow` (9.7) |
| How a canvas node is emphasised; which node and panel have focus | `canvas/emphasis.ts`, `canvas/focus.ts` (9.3) |
| Where a new panel goes, whoever opens it | `placeTargetFor` (`panels/framework` contract): beside the panel it is opened from, at the spot the canvas recommends first (`newNodeRect`) or right after it in its window |
| What a panel's menu offers; which panel a new one is opened from; moves and bulk close | `client/host` (12.4) |
| The client has the person's attention | `client/document` (9.1) |
| A text field has focus; the keyboard platform | `isTextEntry`, `isMacKeyboard` |
| Which worktrees count | `isLiveWorktree`, `isReadyWorktree` (9.5) |
| A repository's base, and where a checkout's work stands | `defaultBase` (`vcs`), `worktreeState` (`workspace/repository` client, 9.5) |
| A worktree's color in the active theme | `worktreeColor`, `worktreePalette` (`workspace/repository` contract) |
| Which panels get a worktree tint, in which color | `panelWorktreeTint` (`workspace/repository` contract): the checkout's color (`panelCheckout`, the primary included) while there are parallel worktrees and `worktreeTint` is on |
| What a list search matches (threads, workspaces) | `matchesSearch` (`kernel/interaction` contract) |
| How a relation context mode and an agent hooks issue are named | `CONTEXT_MODE_LABELS` (`workspace/relations`), `AGENT_HOOKS_LABELS`, `agentHooksIssueText` (`services/agents`) |
| What a file drag carries | `ui/workspace/files` |
| Dragging a tab, a node or a new thing (a panel out of the toolbar or the worktrees menu, a skill), its ghost and where it lands | `ui/client/layout/drag`; a new thing says its label, size and what a drop makes (`NewThing`) |
| The colors a worktree, area, note or skill is recolored with, and their row in its menu | `showColorMenu` (`ui/workspace/repository`) |
| Whether a file panel opens with its file tree | the editor definition's `showTree`: by default only without a file |

**Visual states are named once.** Interaction and status colours derive from
theme tokens and are used through semantic classes (`drop-target`,
`bg-row-selected`, `text-success`, `text-git-<state>`, ...), so every theme
gets them. Views never hardcode palette colours. Every resize handle is the
shared `Splitter`.

## 13. Several clients

### 13.1 The runtime owns the work

The document, panel sessions, workspace settings and all backend work live in
the runtime; every client renders it and is the same to it. A panel's
execution never moves between clients or windows. Joining never clones the
repository onto the joining device.

### 13.2 Joining

Someone shares the workspace (12.5); the joiner scans or types the code, pairs
(7.7) and connects, receives the document, settings and presence, and
subscribes to the sessions they view. The device that opened the workspace on
its machine needs no code.

### 13.3 Concurrency

The runtime is the only writer, so it orders everything and no client holds a
lock.

- **One queue per thing written** (the document, each session, each file,
  each repository, each state file); everything else runs in parallel.
- **Writes say what they are based on.** A save carries its base hash; stale
  fails with `conflict`. Document ops and settings are last write wins.
- **Work the runtime can't order is detected** by the watcher.
- **Slow shared work is visible state** in the document or a snapshot.
- Terminals: every viewer types into one PTY. Editors: one Yjs buffer per
  file, so concurrent typing merges.

### 13.4 What clients receive

- On connect: the document with its sequence number, settings and presence,
  then every applied op in order.
- Sessions: only for the panels a client shows.
- Large data (file contents, diffs, screenshots) is fetched, never pushed.
- On reconnect: the ops missed since its last sequence number in the same
  epoch, or the full document; then the client resends unconfirmed ops (their
  `opId`s make that safe), and ops a restart lost are sent again.

### 13.5 Optimistic updates

- Document ops and settings edits apply locally at once; on confirmation the
  client rebuilds from confirmed state and reapplies its pending ops. A
  rejected op is dropped and explained.
- Clients create the ids of new panels, nodes, splits, windows and relations.
- Drags and resizes apply locally every frame and send one op at the end.
- Resource work (saving, git, processes) waits for the runtime.

### 13.6 Undo

Each client keeps an undo stack of its own confirmed document ops with their
inverses (`invertOp`). Undo sends the inverse as a new op; any part that names
something gone or changed since is skipped. Undo never covers session or
resource work.

## 14. Access: the `cate` API

Everything outside the UI that drives Cate goes through one router.

- **Router** (`kernel/api`, in the runtime): resolves the target panel
  (explicit id or prefix, the caller's sticky target, the active panel of the
  last active client, the only panel of the type; each method says how far it
  goes) and calls the target's session or the owning service.
- **Callers**: the `cate` CLI in a terminal, over the local socket
  (`CATE_SOCKET`) with a per-PTY `CATE_TOKEN` that names the calling panel and
  dies with its process; and clients, through the `api` capability. A caller
  connection reaches only `api`.
- **Access.** Each method declares `read` or `control`. `cliEnabled` turns
  the CLI on, `cliControlEnabled` allows `control` on top, and a method may
  declare an opt-in of its own, off by default (`defineCliOptIn`; browser
  passwords). They gate CLI callers only (clients are not gated, D3), keep
  agents to what the user allows, and are not a security boundary against
  programs of the same OS user (D4).
- **Declarations.** Each module declares its methods once in
  `contract/api.ts` (access, handler `service` or `session`, args, timeout,
  output format, CLI words); `src/panels/api.ts` lists them. The declaration
  is the single source for dispatch, permissions, timeouts, CLI commands,
  help and parsing. A session method targets a panel through the reserved
  `panelId` argument (`--panel`).
- **CLI** (`src/cli/`): a generic engine generates commands, help and
  parsing from the specs. Help is short; explanations live in the `cate-cli`
  skill. The only command that is not an API method is `cate serve`.

Namespaces: `panel`, `canvas`, `ui`, `terminal`, `browser`, `editor`, `agent`.
There is no focus method: focus is client state. Browser commands act on the
active tab and name elements by the latest snapshot's ids or by exact role and
name; there is no page evaluation.

## 15. Shells

- **`shells/desktop`**
  - **main**: windows, the native menu bar from the renderer's model, native
    dialogs, notifications, the updater and installing the bundled runtime,
    analytics and crash reporting, open path and URL handling, screenshot
    capture, the webview host, partitions and the loopback web proxy,
    passkeys, starting and installing runtimes for the shell's transports
    (the transport process, a utility process, holds every connection and
    hands the renderer each as a pipe; main brokers the ports and answers
    for runtime starts, installs, ssh prompts and known-runtimes.json, so a
    busy main never stalls a workspace),
    serving the renderer on the `cate-app://` scheme (V8 code cache), device
    files behind `DeviceStore`, cross-window drags and the drag ghost, and the
    client features it declares.
  - **preload**: `window.cateDesktop` (typed by `DesktopApi`), desktop IPC
    only; no workspace work crosses it. Each entry bundles self-contained (a
    test enforces it).
  - **renderer**: boots the client core, installs `ClientUi` and ports, maps
    each panel type to its view, and mounts the UI.
  - **ui**: the whole desktop UI in React, mirroring where things belong
    (`ui/app`, `ui/kernel/interaction`, `ui/client/{host,layout}`,
    `ui/<layer>/<module>`, `ui/panels/<type>`). The only place React, the
    DOM, xterm, Monaco and icon sets are imported.
  - **Quitting** leaves every workspace on purpose (7.4) after one
    confirmation for all work it would stop. A restart for an update does not
    leave.
- **`shells/mobile`**: the iOS app's TypeScript side. The app (`ios/`) is
  native SwiftUI; the client core runs headless in a hidden web view
  (`shells/mobile/core`, bundled by `npm run build:mobile`). The bridge
  (`contract.ts`) carries what the core asks the app for (native primitives
  only: storage, Keychain, mDNS, URLs, banners, features) and the core API the
  app calls. The core dials with the web view's WebSocket and WebRTC. The app
  uses one navigation stack rooted in a list of threads followed by
  workspaces, including workspaces closed on this device. It shows a workspace one place at a time
  (a dock panel or a canvas map, with the canvas's areas, notes and skills drawn
  behind its panels and edited through the core's `canvas.*` methods) and has
  a native view for every panel type.
  Agent chats open from threads, agent panels and notifications and use the
  same prompt path as every client. The mobile core projects the requested
  message window before passing rows to Swift. The app consumes notifications
  through the same gate and receives pushes through a notification extension.
  The core's state carries
  what the app shows and would otherwise re-derive: the home's threads across
  every connected workspace and the warning for agents without status
  (core-built, filtered by the search the app sets),
  the active theme (this device's theme settings resolved as on the desktop,
  colors as `#rrggbbaa`, following the app's appearance), worktree colors
  resolved for that theme, each panel's worktree tint (`panelWorktreeTint`),
  and each agent's
  status line data (changed lines, hooks issue, connected panels, context
  mode label).

## 16. Persistence

| Where | What |
|---|---|
| Workspace data, `~/.cate/workspaces/<runtimeId>/` | all workspace state (7.2) |
| Project `<root>/.cate/` | `skills.json`, `skills/`, `tmp/`, `worktrees/`, `.gitignore`; a copy of `skills/` and `skills-mirror.json` in each checkout |
| Machine, `~/.cate/` | runtime installs, the Windows pipe key, the ssh helper |
| Client device (Electron `userData`, through `DeviceStore`) | `settings.json`, `ui-state.json`, `boot.json`, `workspaces.json`, `known-runtimes.json`, `workspace-views.json`, `window-layouts.json`, `device-key.json`, update and analytics state, Chromium partitions, logs |

Every JSON state file is hand-editable and written through `kernel/state`
(atomic, fsynced for `0600` files), except the project skill manifests, which
are published with an atomic write of their own. Sockets, buffers, logs,
downloads, screenshots and Chromium data are written by their owner directly.

## 17. Folder layout

`src/` is organised by layer (3), each module by side. Outside `src/`:
`scripts/` (builds, packaging, the install script, e2e and perf runners),
`skills/` (bundled skills), `registry/` (the curated skills index),
`native/passkeys/`, `ios/` (the iOS app and its push extension), `e2e/`
(Playwright), `test/depcruise-fixtures/`, and `docs/`. Each process has one
entry (the daemon, desktop main, the preloads, the renderer, the CLI, the iOS
core), which bundles only its own side of each module. Tests live next to the
code they cover. The Cate Connect service is not in this repository.

## 18. Working rules

- **Clean cuts.** No migration code, no compatibility layers. A changed name,
  op or persisted format replaces the old one; old files are ignored.
- **No shims.** No re-exports from old paths, deprecated aliases, or flags
  that switch between two models.
- **No bridges.** State has one owner (5). Code that only copies state
  between processes or windows means the state is in the wrong place.
- **Prefer cutting.** A feature or setting that Cate does not need goes; a
  sensible default beats an option.
- **Dead code goes**: unused exports, unreachable branches, obsolete tests,
  outdated docs.
- **Checks.** `npm run typecheck`, `lint`, `lint:deps` and `test` run in CI.
  Tests guard this document: the `ClientUi` contract test (11.2), panel
  definitions, document convergence across clients that drop and reconnect,
  security (unknown keys, wrong proofs, a hostile Cate Connect, revoked
  devices), self-contained preloads, the shared transport suite, and a real
  daemon over its socket.
