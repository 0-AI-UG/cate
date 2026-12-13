# Cate architecture

This is the canonical architecture of Cate: its systems, ownership, boundaries
and behavior. Implementation must follow this document. Change the architecture
before changing those rules. Exact message schemas, method lists, settings keys
and resource limits belong in their owning contracts, not in this document.

[The Rust implementation design](rust-rewrite.md) specifies libraries, crates,
folders, build targets and tests. It implements this architecture and does not
override it. Implementation can lag the architecture while work is in progress;
that does not make an incomplete implementation the specification.

## Decisions

| Rule | Decision |
| --- | --- |
| Runtime ownership | One detached runtime per workspace owns all workspace work and shared state |
| Client ownership | Clients own presentation, input, native surfaces and device integration |
| One protocol | Local, machine-bridged and network clients use the same workspace protocol |
| Shared work | Every admitted client has full workspace access; presence identifies devices, not permission roles |
| Explicit operations | Records describe state; operations start, stop, save or discard resources |
| One writer | Every persisted file and live resource has one owner |
| Client features | Shared code asks what a client supports, never which platform or transport it uses |
| Workspace isolation | Settings, trust, secrets, skills, pairings and browser data are isolated by workspace |
| Runtime localhost | Loopback URLs in a workspace browser always reach the runtime's machine |
| Clean replacement | Changed models and formats replace the old ones without migration layers or parallel production implementations |

## 1. What we build

Cate is a shared workspace for agents, terminals, browsers, text editing and
reviewing work. Panels live in docks and on an infinite canvas. Several clients
can use the same live workspace, including a native mobile client. Joining does
not clone the repository or transfer execution to the joining device.

The runtime is the application. Files, processes, agents and shared state remain
on the machine holding the workspace. Closing an application disconnects that
client; runtime lifetime follows workspace policy. Clients share a UI-free core
and render their own interfaces.

Support basic collaborative text editing, Markdown, images, lightweight syntax
coloring and PDF viewing. Language servers, semantic project indexing, completion,
debuggers, IDE extensions and Office document rendering are outside the product
scope of this implementation. Unsupported document formats can be explicitly
exported and opened in a system application.

## 2. Vocabulary

| Term | Meaning |
| --- | --- |
| Runtime / engine | One daemon serving one workspace root and its worktrees |
| Workspace | The project, its shared document, resources, settings and runtime |
| Machine | A host that can run runtimes; runtimes share installed programs, not workspace state |
| Transport | The connection carrying workspace protocol frames |
| Capability | A typed service interface of methods and streams |
| Document | Shared panel records, windows, docks, canvases, relations and worktree metadata |
| Session | A panel's runtime-owned state and operations |
| Resource | A PTY, buffer, repository monitor, process or other explicitly owned live object |
| Client core | Portable connection, synchronization, panel, action and workspace logic |
| Shell | A platform application that renders the core and supplies native ports |
| Device | A client installation identified by its long-lived key |
| Client feature | A declared ability such as hosting pages, driving them or showing windows |
| Browser host | Client-side execution and rendering of web pages and web-based previews |
| Agent | A registered provider CLI identity running in a terminal PTY |
| Agent session | A specific provider conversation associated with that terminal's process |
| Cate Connect | Separately deployed rendezvous, relay and push delivery services |
| Caller | A client or a token-authenticated CLI invocation using the Cate API |

An agent is not a panel type or a second process system. Agent conversations,
changes and prompt queues are services attached to terminal-hosted provider CLIs.

## 3. Layers

Logical layers, from lowest to highest:

| Layer | Owns |
| --- | --- |
| Kernel | Protocol machinery, API metadata, settings, persistence, lifecycle, logging and interaction contracts |
| Runtime infrastructure | Daemon lifecycle, storage paths, transports, security, pairing, Connect, tunnels, power and push |
| Workspace | Document, trust, canvas geometry, files, repositories, skills, relations and notifications |
| Services | Terminal execution, browser data/page control and agents |
| Client | Connections, workspace history, document projections, panel hosting and actions |
| Panels | Definitions, runtime sessions and type-specific client behavior |
| Shells | Native views, layout, windows, OS integration and application boot |

A module imports its own layer or lower. A lower layer declares an explicit port
when a higher layer supplies behavior. Composition roots create services and
wire these ports; services do not find one another through globals.

Separate each module's pure contracts, runtime implementation, client logic and
platform implementation. Contracts contain data, validation and deterministic
logic; no I/O, UI or platform calls. Across modules use public interfaces, not
internal files. Client code cannot import runtime implementations. A terminal
service exposes extension points; agents use them, never the other way around.

Reviewed serialization dependencies may perform deterministic numeric conversion
inside pure contracts. JSON's float formatter is a memory-only runtime
dependency, with its package identity checked by the resolved graph policy.
The macOS desktop also enables Serde JSON's ordered-map feature. Its reviewed
in-memory map and allocation dependencies are permitted only below that
serialization package when checking pure contracts. The default headless
build keeps its independent feature resolution.

The text model may use the pinned Regex search graph to match escaped literals
with Unicode word boundaries and simple case folding in memory. Pure-crate
verification permits Regex and its reviewed matching dependencies only on the
branch beginning with `cate-model`'s direct Regex dependency. Runtime, shell,
and platform access remain outside the text model.

Opaque credential values may clear their owned memory on drop using a portable
memory-only primitive. This does not grant pure contracts randomness, storage,
authentication or platform access; those remain explicit runtime/shell ports.

## 4. What runs where

### 4.1 In the runtime

The runtime owns document operations, sessions, files and authorization, shared
text buffers, search, Git and worktrees, PTYs and terminal screens, agent setup
and execution state, prompts, transcripts, usage, recorded changes, browser data,
skills, notifications, workspace settings, trust, pairings, presence, the Cate
API, host loopback tunnels and machine keep-awake policy.

Domain operations work without a client attached. An operation needing a native
surface explicitly requests a client with the required features.

### 4.2 In the client

The core owns connection and update state, optimistic projections, subscriptions,
workspace history, transient focus and selection, undo, panel flows, actions and
requests for user decisions. It reads device state through a storage port.

The shell owns drawing, input, accessibility integration, native windows, menus,
dialogs, clipboard, camera, capture, notifications, device files and keys,
application installation, telemetry and its platform transport adapters.
Browser execution, website storage and page-driving primitives are client-side.

### 4.3 Boundary rules

Only views ask the user. Sessions reject destructive operations without explicit
discard or overwrite arguments. A client confirms first and includes the result
in its operation; the runtime rechecks the current state before acting.

Panel execution does not move when its placement changes. A file path is always
on its runtime's machine; it carries no runtime ID inside the path. A reference
passed between workspaces contains both the workspace identity and path.

## 5. State classes

| State | Authority | Examples |
| --- | --- | --- |
| Document | Runtime | Panels, shared placement, windows, canvas nodes, relations, worktrees |
| Session | Runtime panel session | Open file, browser tabs and viewport, review source filters, terminal lifecycle |
| Resource | Runtime service | PTY and screen, shared buffer, agent conversation, repository evidence |
| Workspace data | Runtime | Settings, trust, grants, secrets, devices, browser history/bookmarks/downloads, skills |
| Device | Shell storage | Client settings, workspace history, pinned runtimes, device key, window bounds, website storage |
| Client | In-memory core | Viewport, zoom, active tabs, focus, selection, maximization, expansions, undo and reveal intents |

Each value has one authority. Client projections and CRDT replicas are explicitly
synchronized views, not additional writers of persisted runtime state. One
runtime buffer exists per open file, regardless of panel count. Text undo belongs
to each editing participant; document undo belongs to each client.

Shared placement includes a detached window's existence and dock tree, but not
its screen coordinates. Browser tabs and navigation intent are shared; the tab a
client displays and its page zoom are personal. A review's sources are shared;
its expansions and focused file are personal. Presence is transient.

## 6. Kernel

- **RPC** defines framing, typed capability dispatch, requests, cancellation,
  errors, resumable subscriptions and binary flow control. Session channels
  carry snapshots, changes and typed operations; bulk resource streams remain
  separate and are never duplicated in session snapshots.
- **API** declares external methods once, including targeting, access class,
  arguments, timeout, output and CLI words. Runtime dispatch and CLI parsing use
  the same metadata.
- **Settings** composes module-owned schemas with defaults, validation and one
  declared scope. Workspace edits are shared; device settings never leave the
  device. Secrets are not settings.
- **Lifecycle** distributes shutdown and client connection events without naming
  individual features. Shutdown flushes durable state before resource teardown.
- **State** provides atomic file replacement, external-edit reconciliation,
  corruption quarantine and keyed serialization. Live state uses one in-memory
  authority; rebuildable caches use one-shot atomic writes. Before starting state
  owners, the runtime may remove private staging files from its own data
  directory after acquiring exclusive writer admission. Reads never clean
  another owner's staging files.
- **Log** supplies structured, bounded logs, correlation IDs and diagnostic events
  for every process. Private content and credentials are excluded.
- **Interaction** declares themes, actions, shortcut policy and the UI request
  port. It contains no rendering implementation.

## 7. Runtime

### 7.1 Daemon

One detached process serves one canonical workspace root and all its worktrees.
It owns its child PTYs and jobs. Runtime startup restores durable state, registers
capabilities and sessions, then serves clients. Constructors do not start work.

Runtime identity derives from the canonical root and is used only on its machine.
Network identity derives from its long-lived public key and does not expose its
root path. Losing that key creates a new network identity and requires pairing.

Installed engine builds are immutable and shared only as executable artifacts.
Runtimes keep their own build until an accepted restart. A headless installation
includes the engine, CLI, bundled skills and required assets, without a desktop
or browser dependency.

### 7.2 Workspace data

The runtime owns a private data directory outside the repository. It contains
the document, sessions, buffer recovery, settings, secrets, devices, push targets,
trust, grants, browser data, skills sources, agent state, terminal logs, CLI
launchers, downloads, screenshots and rotated diagnostics.

The project's `.cate/` contains only skill manifests, temporary working files,
worktree checkouts and its ignore file. A repository cannot grant itself trust,
provide saved credentials or supply executable workspace layout state.

### 7.3 Finding and starting a runtime

Binding the workspace's local endpoint is the single-runtime lock. Stale endpoint
recovery verifies the previous owner has exited; concurrent starts never write
the same workspace state. Unix sockets and Windows named pipes are private to
the OS user. Within an injected runtime-data namespace, active parent and child
workspace roots cannot both be served; startup refuses nesting and identifies
the workspace already open. A short-lived private registry lock serializes
check/bind/registration, while OS-held activity leases identify live registrations.
These leases do not replace endpoint binding as the same-root runtime lock.
Unix recovery holds the startup registry lock, proves the recorded activity
lease is free and removes only the private socket inode recorded by that runtime.
Missing proof or a replacement endpoint fails closed without deleting it.
Independent test/dev namespaces remain isolated from installed account state.
Explicit offline state maintenance uses the same namespace and an exclusive
activity lease. It can reclaim reserved atomic-write staging for the verified
registration while retaining the endpoint, lock inodes, and committed data.
An explicit maintenance command can also reclaim one empty runtime directory
left by an interrupted startup. It holds the startup registry lock and removes
only the exact owner-private directory derived from the configured workspace.
The kernel's empty-directory check protects every existing entry, including
activity locks. Registry lookup bounds the scan even for unrelated entries.
Only directories with a workspace activity lock use registration slots.
Directories left before lease creation still count toward the total scan budget.
Startup reserves capacity for the requested directory and activity lock when
they are missing. A restart can reuse its existing entries at the limit.

A local client connects first and starts its installed engine only when none
answers. SSH and WSL open a folder by running the engine's stdio bridge on that
machine. The bridge connects to or starts the same workspace runtime and carries
the same protocol. SSH configuration, credentials and host verification stay with
the system SSH client; native prompts cross a shell port. Validated argument
vectors, bounded startup and cancellation govern machine commands.

Install the requested engine build on the machine when absent. Transfer the
exact verified artifact through the machine connection, so the remote machine
needs no independent download access. A paired network client can connect to a
running runtime but cannot launch one on a sleeping or stopped machine.

### 7.4 Lifetime

Workspace policy controls whether runtime work keeps running: active agent turns,
non-agent terminal commands, attentive clients and an explicit always-available
setting. Idle agent prompts are not active turns. Connected clients retain their
runtime. Machine keep-awake follows workspace policy, including always-available,
and explicit requests. Clients offer the policy as one question, After closing:
stop it (the default: only attentive clients retain it), finish running work
(agents, and commands unless left out) or keep available; any other combination
shows as custom.
No client plus no retaining work leads to a bounded grace period, then shutdown.
That grace period is for connections that drop. Open text buffers retain the
runtime through it.

Leaving is deliberate. A client that closes a workspace or quits sends
`runtime.leave`. When the last connection to go left this way, the runtime stops
after two seconds; unsaved texts are recovered on the next start. Before leaving,
the client asks `runtime.whenLeft`. The answer says whether the runtime would
stop, which other devices are connected and what runs. The client asks the person
first when leaving would stop running work.

A deliberate stop confirms the affected work, flushes state, terminates process
trees and tells every client why it stopped. When no work runs there is nothing
to ask, also with other clients connected or a shell at its prompt. The runtime
then refuses if work started since the client looked, and the client asks after
all. A question that stays open beside the workspace follows what runs there.
Approving it when work runs elsewhere than it named asks again instead of
stopping. Clients do not automatically restart
a deliberately stopped workspace. Crash, idle stop and update restart use the
normal reconnect policy. Quitting leaves every workspace; it never sends a stop.

### 7.5 Transports

Local sockets, SSH/WSL stdio bridges, direct network connections and relayed
connections carry the same capabilities and operations. The transport establishes
admission and exposes a secured framed connection. Domain code never branches
on transport kind.

Direct network connections use QUIC. Cate Connect supplies a TLS-protected TCP
relay path when direct connection fails. The client core owns retries, bounded
backoff, liveness, wake/network-change recovery and user-facing failure state. An
open workspace retries until it is back or closed; only a fault of identity,
trust, version or storage stops that.
Local discovery and saved endpoints are tried before rendezvous. Updated
endpoints replace stale addresses after a successful authenticated connection.
Bonjour advertises a managed Direct listener only on its bound interface.
Advertisements carry a digest of the runtime's public key as a lookup hint.
Candidates remain untrusted until the pinned Direct handshake and workspace
admission succeed. The macOS transport owns a native helper and closes its
discovery or publication session when the owner retires.
The paired desktop tries its saved address first. After a pre-TLS
reachability timeout it subscribes to Bonjour, verifies on-link candidates
with the saved runtime pin, and caches the selected address after document
synchronization confirms workspace admission. The desktop bundle supplies
the helper for browsing and for managed Direct publication when it launches
a verified installed engine.

### 7.6 Security

Every network connection uses mutually authenticated TLS 1.3 with pinned device
and runtime identities. Admission verifies key possession and workspace access
before capabilities become available. End-to-end authentication is independent
of rendezvous and relay services. Early data cannot execute workspace commands.

Local and machine-bridged admission trusts the OS user and records that device.
Network admission requires a known key or a valid pairing invitation. Only the
initial pairing exchange can admit an unknown network device. A revoked device's
live connections close and later network admission fails until it pairs again.
All admitted clients have full workspace access; no per-person roles exist.

Bound unauthenticated connection counts, input sizes and handshake time. Never
log invitation secrets, private keys, tokens or credentials. Keep private files
under per-user filesystem permissions and platform ACLs.

Native device signing identities use Ed25519. Public identity bytes are canonical
DER SubjectPublicKeyInfo; private key material is PKCS#8 in shell-owned,
owner-private storage. Creation is serialized and durably published before the
identity is returned. Corrupt or unsupported identity evidence fails closed;
startup never silently generates a replacement identity. A persistent creation
marker also refuses a missing established key or an incomplete initial creation.
An explicit creation retry can finish a prepared marker when the protected key
already matches its recorded public pin and exact PKCS#8 digest.
Device IDs retain the
versioned SHA-256 identity domain already used by local registration. The same
public device ID supplies stable document operation-client identity; further
main windows showing the same workspace on that device use derived per-window
identities (`<device ID>.window-n`) with their own recovery slot. Generic
cryptographic primitives belong in foundation; shells own key files and declared
client metadata. Public-key bytes or a generic signature alone do not grant
network admission: mutually authenticated TLS and workspace authorization still
have to prove possession and access.

### 7.7 Pairing and Cate Connect

Workspace network access is off, same-network or anywhere through Cate Connect.
Share creates a single-use expiring invitation and presents a QR code, link and
typed code. It states that joining grants access as the runtime's machine user;
asking for an invitation there confirms it, and an expired one is replaced while
the person keeps it open. The QR code is drawn on the device, and no code, link
or QR code is logged or sent to a service. Reducing network access disconnects
affected clients.
The host creates an invitation without knowing who will join; the guest never
sends its key ahead.

Bind pairing proofs to the authenticated connection and expected runtime identity.
The runtime grants the device key that authenticated the connection carrying a
valid proof. Successful pairing records the device, pins the runtime key and
consumes the invitation. Failed guesses do not consume someone else's valid
invitation. Expiry or cancellation releases the invitation slot even while its
listener is winding down. The listener can no longer publish a grant after retirement.
Share and revocation state are observable by every admitted client.

The workspace lists every device that has opened it, paired or as a user of the
runtime's machine, with its name and when it was last there. The list is kept and
managed with network access off too. Removing a device drops its pairing and its
record and closes its live connections, whatever carried them. A user of the
machine is admitted and listed again when they reconnect.
Direct invitation issuance and device revocation require a compatible
workspace session admitted through the host's owner-verified local socket.
The runtime owns and persists the workspace's Direct listener policy. A
compatible owner-local session changes the policy against the runtime epoch
and policy revision. Managed Direct accepts only source addresses in the
observed prefix of its bound interface and closes affected sessions when that
interface or prefix changes. Off closes Direct sessions and cancels outstanding
Direct invitations. Approved devices and the host key survive for later
reconnects.
Network-admitted guests can inspect public access state. The invitation code
is returned only to the local session that requested it.
The desktop Share panel uses the runtime's per-session management capability.
It shows public device state, requests confirmation before revocation, and
copies a freshly issued code or link on an explicit action. View snapshots carry
public status only.

Cate Connect is a separate deployment built from `crates/cate-connect` in this
workspace. It shares the wire contract with its peers through `cate-protocol` and
`cate-transport`. No application links it. It is independent of the Electron
app's service, which speaks another protocol. Rendezvous exchanges endpoints;
relays forward encrypted workspace traffic without terminating its inner TLS.
Service compromise can prevent delivery but cannot impersonate a pinned peer or
read workspace traffic. Push delivery carries only device-sealed content and
opaque delivery targets.

Cate Connect has no accounts. A key proven in the TLS handshake is the only
identity, and the runtime is the only authority over its workspace:

- A runtime registers scopes under its own key. The service files a registration
  under key and scope together, so nobody can claim or disturb another
  runtime's scope.
- The runtime uploads the device keys that may look the scope up with every
  registration. The newest list replaces the former one; leaving a key out
  withdraws it.
- An unknown guest presents a route ticket derived one way from the invitation
  secret. It opens a bounded number of relay routes to that runtime while the
  runtime offers the invitation. The service cannot derive the secret from it,
  and the runtime still demands the invitation proof inside the pinned inner
  TLS.
- The service grants nothing the runtime does not check again. It answers alike
  for an absent, expired and ungranted workspace.

The service keeps registrations, offers and routes in memory only. A runtime
registers again after a restart, which restores everything. Only the service's
private key is durable, because clients pin its public half. Every table, queue,
connection count, byte rate and wait is bounded per address, per key or in total.
Logs hold counts and error kinds, never keys, scopes, tickets, push targets or
peer addresses.

### 7.8 Protocol

Typed capabilities serve clients. Token-authenticated callers reach only the
external API capability. Each connection declares identity, supported client
features and an integer compatibility version. Equal compatibility versions
interoperate; release version and build identify artifacts, not compatibility.
An incompatible connection can use only version/update recovery operations.

Every mutation has an operation identity. The runtime serializes writes per
document, session, file path and repository, deduplicates retried operations and
returns explicit results. Failed requests distinguish missing objects, stale
bases, unsaved work, invalid input, untrusted workspaces, unsupported features,
missing page drivers, deadlines, duplicates and interrupted execution.

Protocol JSON has unique object member names at every nesting level, including
opaque parameter values and JSON carried over resource streams. Compare decoded
names, so alternate escape spellings cannot hide duplicates. Reject ambiguous
input before dispatch or projection installation; never choose a first/last
value implicitly. Byte and nesting limits still apply before interpretation.

Each runtime start creates a new epoch. Subscriptions start with a snapshot and
revision, then ordered changes. Reconnect resumes retained history or replaces
the projection with a fresh snapshot. Durable document acknowledgements let a
client recover confirmed edits lost in a crash before persistence. Non-idempotent
resource commands with uncertain outcomes are not blindly replayed after restart.

Use bounded queues and byte-based backpressure for bulk streams. Lossless output
cannot be silently dropped; replaceable display updates can coalesce. A blocked
viewer must not prevent progress for other resources or clients.

### 7.9 Host capabilities

- **Tunnel:** opens only runtime-machine loopback ports through flow-controlled
  streams, trying both address families. The admitted workspace control
  requests a port and issues a one-use stream ticket bound to that control's
  lifetime. Both directions can finish independently, including over machine
  bridges. The runtime accepts no destination host from the client.
- **Power:** applies machine keep-awake policy and explicit timed requests.
- **Push:** registers a device delivery target and encryption key, seals
  notifications per device, expires invalid targets and removes revoked devices.
- **Runtime:** exposes identity, lifecycle, diagnostics, stop and update progress.
  It tells admitted clients its machine's host name and whether that machine
  sleeps on its own: macOS and Windows do, Linux does with a battery, under a
  graphical session or under WSL, and any other is a server. Clients word the
  Availability choices for it. The name is a peer's text: show it only when it
  is at most 128 bytes without control characters, and never decide on it.
  A paired device remembers the last name, so its lists can name the computer
  while it is not connected.

### 7.10 Versions and updates

The macOS release publisher produces the updater's archive from a
native-signed app with an explicit source and destination. It validates the
archive with the updater's extraction and signature checks before publishing
it to a new path. The signed feed binds the exact archive bytes and app
identity.

Application updates and engine updates are separate stages. The shell installs
the application; the client core coordinates each runtime update. A local or
machine-bridged client first connects to an existing runtime, and starts its own
build only when no runtime answers. No runtime updates itself without a request.

A sole compatible client updates an older idle runtime automatically. The engine
checks for other compatible clients and running work both before preparing the
install and before committing restart. A compatible shared runtime stays usable;
a sole client's busy runtime asks before ending work. An incompatible runtime
blocks workspace interaction until repair. A newer compatible runtime remains
usable and is never downgraded; an incompatible newer runtime requires a newer
client. Saved pairings alone do not make an idle runtime shared.

Keep update progress visible through restart. Success requires a new epoch and a
compatible runtime at the requested build; disconnect, timeout or refusal is not
success. App update cleanup flushes device and browser state and confirms only
client-local blockers. It does not stop detached workspace runtimes.

A managed macOS app holds a shared lease in its private installation root
while it runs. The updater requires the exclusive lease when exchanging the
installed and staged bundles. Release the exchange lease before launching the
candidate so startup can acquire its own running lease.
The shell rechecks the exact staged update before initiating quit. An invalid
or unavailable stage leaves the current app open. Activation verifies the
pair again after the running lease is released.
An explicit retry can stage the retained signed update while the app stays
open. A different occupied candidate is preserved, and a repaired stage
still requires explicit approval before restart.
For an approved update, the macOS shell returns from the AppKit event loop
so it can finish draining its workers and release the running lease before
activating the staged bundle.

Publish release artifacts as one verified set: installers, signed manifests,
engine archives and integrity metadata. Install builds atomically, retain builds
used by live processes and prune only unused installs. Restore normal quit
behavior after installer failures and provide a manual recovery path. Runtime
update failures remain workspace errors, not app installation failures.

## 8. Settings

Modules declare settings once with scope, validation and defaults. Device settings
include appearance, themes, fonts, shortcuts, canvas presentation, link handling,
proxies, notification display and saved machines. Workspace settings include
shells, terminal history, agent hooks and usage prices, browser defaults,
relations, network access, lifetime, worktree policy and API permissions.

Workspace settings are shared key-level operations. New workspaces start from
defaults. Device settings are stored through the shell's device port and never
broadcast. Device and workspace settings are separate UI scopes, including when
only one scope is available. Custom themes cover application chrome, terminal
colors and syntax tokens; the action catalog supplies editable shortcut bindings.
The runtime validates external lifetime settings while running. A valid value
joins the same revision stream as workspace commands. Missing or invalid file
observations preserve the accepted policy. Compare-and-set writes continue to
protect the exact version read from disk.
The workspace terminal owner persists a shared scrollback preference. A
committed preference applies to the owned terminal screens, including
retained screens and new launches. Each screen honors its grid and transport
limits. Clearing the workspace override restores each terminal's launch
preference.
History scans keep their admitted rate snapshot.

## 9. Workspace

### 9.1 Document

The document contains panel records, shared windows and dock trees, canvases and
node mini docks, relations and worktree metadata. Every panel has exactly one
placement. Placement indexes are derived rather than persisted twice. A canvas
is created and removed with its canvas panel and cannot be nested on a canvas.

Operations refer to stable IDs, support atomic batches and normalize empty
containers. Clients allocate new IDs. The runtime validates every operation,
including those issued internally, and orders accepted changes. Module guards
supply higher-layer constraints without document code naming those modules.
Removing or replacing dirty sessions requires explicit discard for the complete
removal set, naming each panel and the reported work it may lose (section
11.2). A record edit never restarts a resource or switches an open file.
When moving a panel causes its chosen split target to collapse, placement
follows the surviving dock node in that same operation. If that dock merges
into a same-axis parent, placement follows the parent.
Each canvas node carries a creation index. The document assigns it when the
node is created: one more than the highest index on that canvas. It is
persisted and sent with the node. Ties, including older documents without the
index (read as 0), order by node ID. Planners that need recency (placement next
to the newest node, Auto Layout, node cycling, equal-depth drawing) read that
order rather than the ID order of the node map.

Presence reports device identity, declared features, viewed/focused panels,
attention and recent activity. Clients use the same stream for collaborator
indicators, targeting and activity policy. It is not persisted.

### 9.2 Lifecycle and trust

Opening means connecting, receiving the initial document and resolving trust
before showing interactive workspace views. Closing disconnects this client and
retains its history. Forgetting explicitly removes remembered access and pins.

An untrusted workspace permits safe document/file reads but cannot start
terminals, agents, hooks, repository processing, content search or skill installs.
Executable preview content is inert. Trust is enforced inside the owning runtime
services, including in-process calls. Revocation terminates active processes,
revokes their API tokens and stops trusted background work. One workspace trust
decision applies to every client.
Foreground content-search and skill requests use bounded waiting for the trust
worker. They revalidate trust before starting native work.
Repository work holds neither the trust worker nor its lock while Git runs. The
runtime checks trust and the workspace folder on that worker, releases it, runs
the work, and checks the folder again there before it answers. Other programs
can change the checkout meanwhile. An operation that moves a checkout therefore
opens it again and reports success only if it is the same checkout on the
expected branch. One repository change runs at a time per workspace, worktree
removal included. Later ones wait a few seconds and are then refused. They take
their turn before any worktree binding reservation. A worktree operation
reserves only the worktree it changes: until it ends, no panel is bound to that
one and nothing starts in it, and it first waits for what is starting there. The
document's worktree records change only through the operation meanwhile. A
program that starts holds its own worktree until it runs, beside any other.
Reads, terminals, typing, launches elsewhere and file edits go on beside it. A
save is refused as a conflict when Git replaced the file's contents. Git with the user's setup runs under the trust
grant it was admitted with. Ending that grant, by withdrawing trust or ending the
runtime, stops its process groups and starts no further Git for it, not even to
take a merge back: such a merge stays in the checkout, and an answer that can
still be sent says so. A trust change is complete only after those processes
ended.
Idle background observers yield the worker. Trusted startup and successful
trust or skill-policy transitions reconcile the eligible skill state.

### 9.3 Canvas

Pure geometry owns placement, arrangement, snapping inputs and relation curves.
Document operations own node rectangles and mini docks. The shell owns viewport,
pan, zoom, visibility, hit testing, minimap, worktree territories and overlays.
The Canvas toolbar scrolls horizontally to expose its actions. It accepts an
explicit zoom percentage and keeps the viewport center fixed while applying it.
Moving between dock, canvas and detached window changes placement, not execution.
Render only relevant detail and stop scheduling frames when nothing changes.
The Canvas keeps keyboard focus during a title-bar drag. It previews the node
locally and submits the final geometry when the pointer is released in the Canvas.
Canvas resize gestures use the current panel and mini-dock minimum sizes.
A queued resize whose minimum size has changed leaves the shared node intact.
Dragging a shared cardinal border resizes the overlapping neighbors as one
operation. The current participants, their minimum sizes, and the geometry
on the moving axis must match the gesture. An invalidated group leaves every
participant intact. Geometry on the perpendicular axis is preserved while
the same nodes still share the border.
Arrangement changes a whole canvas or an explicit selection as one operation.
If a participant's geometry or minimum size changes before application, the
operation leaves the arrangement intact. Whole-canvas commands also check
membership. Undo and redo use the corresponding guards.

### 9.4 Files

Authorize paths after canonicalization against the root, registered worktrees
and explicit grants. Limit access to runtime data to separately authorized
artifacts such as downloads and screenshots. Directory traversal, symlink
replacement and stale authorization cannot expose private runtime state.
Canonical roots establish directory capabilities; native traversal must stay
within those capabilities rather than reopening a checked ambient path. Reads
require workspace admission and run as bounded native work. Captured content is
immutable, connection-owned and explicitly releasable; cancellation retains
worker accounting until actual filesystem work ends.
Directory browsing uses bounded pages and explicitly owned cursors. A client
shows a bounded group of pages at a time and can continue through the rest of
the folder. Entry actions cite the current group's last page. Starting a new
group retires observations from the previous group while keeping the open cursor.
Listing an entry does not follow its symlink. A changed directory requires reconciliation;
pagination must not claim an atomic filesystem snapshot. Closing a cursor ID
permanently retires that ID and older listing work within its control session,
including work queued before the close that has not reached native iteration.
Once a watch confirms a directory change, the listing refuses both new pages
and retries of its cached page until the client opens a fresh listing.
Native directory events hint at a confined recheck. If registration is
unavailable, the current poll uses its bounded fallback and the next poll
can register again for the same listing.
A temporary capacity refusal delays the background watch while preserving
the listing and its pagination cursor.
Opening a listed PDF without the browser host, or an Office document, uses the
desktop's bounded, owner-private document export into the default app. The
workspace original stays in place. The action is scoped to the observed
directory listing or search result.
A private PDF preview opened from a directory listing uses that listing's file
observation on the current admitted connection before publishing bytes to the
browser host.

The file service owns read/write, directory operations, search, shared watches,
imports, scoped file serving and one shared text buffer per file. File and
directory creation use one bare name in an existing confined parent and report a
collision if the entry already exists. A save carries the disk-content hash
it is based on. External changes reload a clean buffer;
a dirty one becomes conflicting without discarding either version. Resolution
supports reload, keep and three-way merge. Unsaved buffers survive runtime restart.
Three-way merge uses the authenticated accepted disk text as its base. It
preserves unresolved drafts and external captures when edits overlap or the
merge exceeds the runtime's work limits.
Late participants can open the retained draft while a save is pending. The
open returns the frozen head and save receipt. Reconciliation retains
authority over the checkpoint and any newer disk observation.
Opening a missing path can recover a retained draft, conflict, or pending
save when the exact leaf is absent under its confined, unaliased parent.
Recovery by path creates no disk entry. Recreating the file requires a
separate save operation.
When an initial editor open reports that its path is gone on the current
connection, Desktop returns to Files and refreshes the folder. An existing
editor buffer or a recoverable draft stays in the editor flow.

Files with invalid UTF-8 open as bounded read-only previews. The runtime
tracks the original bytes and keeps the preview read-only after a refresh.
After UTF-8 conversion, an exact close and reopen can create a writable buffer.
An explicit open after an external invalid UTF-8 write atomically replaces a
clean, settled buffer with a new read-only preview. The old buffer ID retires
with its text history and completed save receipts.
When an external invalid UTF-8 write affects a retained dirty draft, opening
the path recovers the draft and marks the disk text unavailable. The existing
save observation still governs writes to that path.

An explicit rename applies to a regular file or directory within its existing
confined parent. It preserves occupied destinations. The text owner serializes
the rename with edits and saves, refuses affected recoverable drafts or save
intents, and retires affected clean text buffers so their old paths cannot
recreate the moved entries. If publication fails before the move and the
prepared source still occupies its exact path, restore the retained clean
buffers. An error after the native move keeps the old buffer IDs retired.
Desktop Files binds the rename to the connection's displayed directory page.
The runtime rechecks the directory observation and native source identity
before publishing the rename.

An explicit same-workspace move uses the same text-owner transaction for the
source and destination. Both parents must be existing confined directories
under the checkout. The move preserves occupied destinations and uses one
native no-replace publication. If the filesystem cannot move the entry
atomically, the operation fails. The source and destination paths are
resolved in one runtime. A move from desktop Files binds the source to
the connection's observed directory page and rechecks the directory and
native source identity before publication. Absent entries with pending drafts
or saves may still reserve a destination when the filesystem cannot
distinguish their names.

Buffer identity, version and splice contracts are pure model data. Composition
roots construct the shared Rust CRDT adapter with explicit buffer and participant
identities; native construction and serialized-state admission stay outside the
UI-free client core. The adapter grants no filesystem save authority.
The file owner composes the shared native buffer registry. Native buffer work
holds runtime ownership until actual completion; open buffers retain idle work.
Disk refresh preserves CRDT identity and dirty conflicts retain both versions.
Only explicit, observed conflict resolution may replace the current text.
A newly opened UTF-8 file separates its leading byte-order marker from the
editable text. Disk observations and save receipts still cover the encoded
bytes. Save and Save As preserve the source encoding. Restored legacy
replicas keep their existing offsets until the buffer closes and reopens.
Undecodable files follow the read-only preview rules above; the runtime
refuses editor writes and rechecks encoding on close and reopen.
Admitted workspace clients may share a buffer through typed file commands.
Connected splices bind the observed causal version and run under the native
owner with an actor derived from the admitted device. Immutable text captures
use connection-owned bulk resources. Resource IDs are workspace-scoped and do
not grant access without admission. Raw CRDT bytes have no wire admission here.
Find operates on the captured draft. Replace binds its observed causal version
and applies literal matches in one participant-authored change.
Desktop views map their own selections across acknowledged captures through
bounded UTF-8 text comparison. Selection offsets remain local view state.
Saved Markdown opens with split preview visible in an ordinary Desktop
editor attachment. Draft recovery and source-line reveals start in source.
The preview toggle belongs to the local attachment and its exact file.
Markdown fenced code preserves long lines in a horizontal viewport with a
draggable scrollbar. Copy actions stay visible while the code scrolls.
A bounded observation lane exposes the latest committed buffer metadata without
holding the native worker or queueing text snapshots. Sessions own that watch
intent and retire it on disconnect.
A runtime-owned watcher subscribes to the parents of open file buffers.
Native events schedule confined reconciliation for affected buffers. If a
concurrent change interrupts the capture, the event worker retries once.
A bounded rotating check also reconciles missed events and unavailable watches.
Unchanged bytes do not publish new checkpoints. Unavailable disk observations
preserve workspace text, and a pending save keeps sole reconciliation authority.
File preview watches use confined observations and may watch an existing
ancestor while their target is missing. The next probe checks the current
directory identity before registering a closer parent.
Private native recovery authenticates generated checkpoints with the file owner's
selected workspace key before CRDT decoding. Durable publication precedes buffer
adoption; failed or uncertain persistence cannot silently become a fresh buffer.
The first checkpoint key carries a mark until the first registry it signed is
stored, and nothing is reported as kept before the mark is gone. A marked key
without a registry is a first publication that was cut off: the runtime starts
and keeps the key. Without the mark a missing registry is refused.
Admitted clients discover retained buffers in bounded, epoch-scoped pages.
Discovery uses retained native path identities and never opens or writes those
paths. Text recovery remains an explicit capture of a restored resource ID.
File publication has a separate explicit write capability and a durable intent.
Desktop Save binds the displayed editor attachment and draft. It can wait for
acknowledgment of the local edit already included in that draft. An intervening
shared draft requires a fresh Save action. Text typed in the same view after
Save does not: the file gets the text shown when Save was used. The view shows
the newer text at once, marks it unsaved and sends it to the runtime when that
Save has ended, however it ended. The runtime takes no edit between preparing a
save and finishing it. A newer Save replaces one that has not started.
Save is accepted while an earlier operation of this view is still running: the
runtime also reports the view's own edits and saves back to it, and these do not
count as intervening. A Save that cannot be carried out leaves its reason on
screen until the text is saved or Save is used again.
Save to restore on a deleted file and Save As follow the same rule: they write the
text shown when they were used, and later typing stays unsaved, after Save As as a
draft of the new file. A file that came back meanwhile stops Save to restore.
Every Editor of a file, in one window, in several windows or on several devices,
shows the runtime's one buffer. Like Electron's shared Y.Text, it asks no question
when several people type at once:
- The runtime holds the replica. It merges each edit from the version that the edit
  names, and answers with the change that the edit became and the merged head.
  Clients hold text and versions, never replica state. A view that learns of a
  newer head captures it and shows that text.
- Text that the runtime has not confirmed stays in the view. When other text arrives
  meanwhile, the view carries its own insertions and deletions over to the new text.
  Nobody's insertion is dropped, and what either side deleted stays deleted. Edits
  at separate places travel as separate changes.
- Unconfirmed text survives a lost connection and a restarted runtime and is sent
  after reconnecting, merged with what others did. An edit without an answer is sent
  again unchanged before anything else: the runtime recognizes it and never applies
  it twice. If edits stay unanswered on a live connection or the buffer is full, the
  view keeps the text, says so, and tries again with the next edit or connection.
- While another client's save holds the buffer, typing waits. A save that does not
  end within a few seconds offers Retry.
- Undo and Redo take back only what was typed in the same Editor, one step of typing
  at a time, and leave text that others wrote in between. A step that others changed
  since is skipped with a message.
- The runtime drops the history of a buffer that outgrew its limits and keeps the
  text. Edits from before are then carried over as text, and their undo steps end.
- The registry keeps a bounded number of buffers. When it is full, opening a file
  retires the clean buffer that went unwatched longest. Unsaved text, conflicts,
  pending saves and watched buffers are never retired. A view whose clean buffer was
  retired opens the file again.
An atomic exchange retains the actual replaced file until publication and recovery
state are verified. Ambiguous outcomes retain the intent and available versions;
recovery observes them rather than automatically replaying a save.
A runtime can end at any step of a publication. The kept intent holds back edits
until a client asks to settle it, and the file then decides: exactly the intended
bytes mean saved, anything else not saved. Incomplete staged files never keep a
save undecided. The file's current text becomes the observation, so an outside
change is an ordinary conflict. A displaced file that changed unobserved returns
to its path first. Staged content that the save did not write stays in the
workspace. Desktop's Retry settles the save, and if the file still holds the text
that the save was based on, saves what the Editor shows.
Explicit recreation of a missing buffer path publishes without replacing an
existing directory entry. Recovery identifies its publication using the retained
staged inode, and any competing destination remains untouched.
Save As binds a separate destination and any observed overwrite to its durable
receipt. An open buffer retains sole write authority over its file. The source
buffer keeps its path and history, and clients explicitly open the newly saved
file as a new buffer. A shared source cannot be redirected by another client.
The Editor that asked for Save As then changes over to the new file. It first
opens that file's buffer, then replaces its panel record in the document, and
only then shows the file, so a failure at any point leaves it on the source with
all its text. Replacing the record discards the source's unsaved text when no
other Editor shows the source. The client asks for that only while the source
still holds exactly the saved text; text that someone else typed there meanwhile
keeps the Editor on the source. A file to replace that already has a buffer takes
the text through that buffer, and is refused while it holds other unsaved text.
A create-only Save As may explicitly authorize creating missing parent
directories. Preparation records that intent without creating paths. Publication
stays under the verified directory authority and preserves any competing entry.

File references contain workspace identity, path and a line when applicable.
Transfers between workspaces copy through both authorized file services. OS drops
upload through the same destination checks. Imports and moves land only inside a
checkout, with unspecified destinations using that checkout's `.cate/tmp/`.
Source-local moves stay inside the workspace; cross-workspace operations copy.
An explicit regular-file copy captures immutable bytes on the source
connection. Copy File and listed PDF export bind the source to the
displayed directory page owned by that connection. The runtime checks the
observed directory and native regular-file identity around capture and
refuses a changed page or path. Observed reads publish a bounded, unlinked
file snapshot under injected runtime storage. Exact retries use the same
immutable capture while the connection retains it. The destination connection
reserves a bounded upload for the exact size, digest, and target. The file owner
publishes the upload only after verification, using no-replace publication
and the same text-owner serialization as edits and saves. One admitted destination connection owns
the receipt and can retry its exact commit. An unspecified destination
authorizes preparing only the checkout's `.cate/tmp/` directory.
The desktop captures regular files chosen by an OS drop under a bounded
native read. On macOS the drag adapter accepts local file URLs and legacy
filename lists. It reads the first advertised file format because AppKit
may synthesize the other as an alias. Dropping onto Files selects the displayed
directory or a directory row on its current page. Before publishing, the
runtime verifies the target's native directory identity against the listing.
Dropping onto the workspace
canvas selects `.cate/tmp/`. A batch imports entries individually through the
same destination service and reports how many imports the runtime confirmed.

File browsing and save dialogs operate on runtime files, including on remote
machines. System opening first performs an explicit authorized export to a
client-local temporary file; it cannot reveal a runtime path on another machine.
Scoped preview endpoints retain folder/document authorization on every request,
including ranges and symlinks, and cannot execute untrusted repository content.

### 9.5 Repository

One monitor per checkout owns status, revisions and invalidation. The repository
service owns branches, commits, staging/discard, comparisons, GitHub operations,
PRs and worktree lifecycle. Shared progress is observable, concurrent identical
worktree operations coalesce, and interrupted creates/removals reconcile on start.

In a trusted workspace, Stage, Discard, branch creation, switching and deletion,
Stash, Pop, Commit, Merge into Primary and Update from Primary follow the user's
own Git setup, as Git does in the user's terminal. They use the `git` on the
login shell's `PATH` with that shell's environment, and the system, global and
repository configuration: includes, attributes, line endings, filters and hooks.
Status and working comparisons apply the same conversions, so a file they call
unchanged is one Git calls unchanged. The runtime leaves conversions to native
Git instead of reimplementing them. Each Git process runs in its own process
group under a limit and never prompts. A program that a hook leaves running
keeps running and does not hold up the operation. A hook that fails after the
operation took effect is reported as that, not as a refused operation. Following
the user's setup does not relax the checks below: an operation still binds what
the client displayed, stays inside the checkout, and preserves staged changes.
An untrusted workspace runs no Git program, filter or hook.

Operations that can run the user's hooks, signing or transfers have the patience
of Electron: the runtime stops Git once it wrote nothing for two minutes, not
after a total time. An hour is the outer bound, and the calls that wait for such
an operation wait longer than that, so a client never reports a failure while
Git still works. A runtime that ends stops its Git at once. Stopping asks the
whole process group to end, so that Git removes its locks, and then ends it.

Create and switch branch is an explicit operation on the selected checkout.
The request carries the displayed HEAD and the exact start commit. The trusted
repository worker verifies checkout ownership and the displayed HEAD before
starting a non-forcing native Git switch. Git owns its index and ref locks
and carries compatible staged and working edits into the new branch.
The operation disables submodule recursion and protects ignored files from
overwrite.
A detached checkout can create a branch from its displayed commit. An
unborn checkout can change its symbolic HEAD while retaining the staged
files for the first commit. After Git starts, cancellation of the request
lets the admitted operation settle within the subprocess deadline.

Switching to an existing branch also binds the full displayed ref and its
observed commit. A remote row explicitly creates a local tracking branch
using the configured fetch mapping. Git refuses an occupied local name or
a local branch checked out elsewhere. Tracking uses available local refs
and performs no fetch. The runtime refuses a busy configuration lock before
starting tracking. If another Git process acquires the lock during the
switch, the caller refreshes the branch inventory to confirm the resulting
state.

Delete Branch binds the displayed local ref and tip to the selected
checkout. The runtime checks that observation, then asks native Git to
delete the branch from the primary repository using its merged-branch
rule. Git checks the upstream or primary HEAD and refuses branches in
use by any checkout. The confirmation grants no force deletion. Cate's
tip and config-lock checks run before launch. A concurrent external Git
process can still move the ref or take the configuration lock during
Git's operation.

Clean Up Merged Branches confirms the displayed local candidates as a
batch. The runtime applies the same non-forcing Git deletion rule to each
confirmed ref and reports deleted, kept, and unconfirmed counts. The batch
uses one deadline and the client refreshes the branch inventory after it
settles.

Stash and Pop Stash operate on the selected checkout and the displayed
HEAD and shared stash tip. The runtime verifies that observation before
launching native Git. Save includes tracked staged and working edits. Pop uses
Git's default index behavior and preserves the entry when apply conflicts.
The client refreshes the stash and working comparison after the operation.
The observation precedes Git's own locking. A concurrent external Git
process can change the shared stash between those steps.

Fetch, Pull and Push follow the user's own Git setup too. They run `git fetch
--prune`, `git pull` and `git push` against the remote `origin`, so Git chooses
the address, branches, tags and merge or rebase from its configuration. SSH,
credential helpers and hooks work as in the user's terminal, without a prompt.
Fetch covers the whole repository. Pull and Push bind the selected checkout, its
displayed branch and commit, which the runtime rechecks before it starts Git. A
failure shows the last lines Git wrote, because the cause can come from SSH, a
hook or the server.

A runtime that was given a GitHub credential uses it when `origin` is that
repository's HTTPS address. It then replaces the user's helpers for the
operation, because Git would hand them the credential to store.

A Pull that stops with conflicts leaves them in the checkout, as Git does.
Staging a conflicted file records its working content, or its absence, as the
resolution, as `git add` does, after the same check that it is still what was
shown. Conflict markers left in the file are not looked for. The comparison of a
conflicted file shows this side against the working file, where Git wrote both
sides between its markers. Unstage takes the version of HEAD into the index and
leaves the working file, as `git reset` does. Discard refuses a conflicted file,
as `git checkout` does, because it would lose one side.

Commit finishes a merge, cherry-pick or revert once its conflicts are resolved
and staged, as `git commit` does. A merge also ends when the result equals this
side. It records the merged commits as further parents. A cherry-picked commit
keeps its author and their date. Commit then removes Git's files of the
operation. During a rebase it adds one commit and leaves the rebase itself to a
terminal. It refuses a merge holding automatically stashed changes.

Stage leaves a link and a file over 16 MiB to the user's Git, which stores it in
the repository without Cate reading it. The file's identity, size and times
stand for its content between the displayed plan and the new index. An operation
that stops halfway leaves at most an unused Git object.

A host without a login shell has no Git setup of a user. There the runtime
verifies the remote address and fetch mappings itself and accepts anonymous
HTTPS, the credential's GitHub repository and bare repositories confined to the
workspace. Repository-provided credential, HTTP and URL overrides are refused
and hooks stay off. Fetch writes only to the remote's tracking namespace, Pull
only fast-forwards to the configured upstream, and Push publishes exactly the
displayed commit to it.

Merge (Fast-Forward) takes an exact local source branch and commit from the
selected checkout's branch inventory. The runtime validates that source and
the destination's attached HEAD before invoking Git's fast-forward-only merge.
The operation uses local objects and can advance the primary or a verified
linked checkout. Native Git retains disjoint edits and refuses divergence or
overlapping changes. Once Git starts the merge, its ordinary `ORIG_HEAD`
bookkeeping applies even when the branch does not advance.

Merge into Primary confirms the attached branches of a verified linked
worktree and its primary checkout. It requires a clean primary index and
working tree. An untracked entry for a verified managed checkout is
recognized as that checkout. Other untracked files block the merge, and so does
another unfinished Git operation in either checkout. The runtime revalidates the
source registration and both tips, refuses a branch that tracks files where a
linked checkout lies, and then runs `git merge --no-edit` with the user's Git.
Their configuration decides about fast-forwards, merge drivers, hooks, identity
and signing. When the merge stops on conflicts, a hook or signing refuses its
commit, or the runtime stops Git, the runtime aborts it, so the primary checkout
is as before. It aborts only what this request began: no merge was unfinished
before, and Git's own files name this merge's commit or exactly the staged tree.
If Git cannot abort it, the refusal says so and leaves the merge to a terminal.

Update from Primary merges the confirmed local primary tip into a clean,
verified linked checkout in the same way. Conflicts, and a merge whose commit
was refused or stopped, stay in that checkout, and the answer says so. The
runtime attributes a conflict to the exact merge source. Fetch remains an
explicit action. The primary checkout supplies committed history and retains its
branch, index, and working files.

On a host without a login shell, native Git runs isolated for both. It previews
the merge using local objects first, and a conflicting preview leaves the
primary branch, index and files untouched. Merge commits use the resolved Git
identity, and required signing, signature verification, external merge drivers
and custom merge options are refused. External changes can race Git's preflight
and merge; a failed native merge reports the resulting state for inspection.

An explicit Stage or Unstage uses an observation of its checkout, native
paths, HEAD, Git administration identity and exact index bytes. A recognized
rename binds its source and destination and publishes both index entries in
one transaction. Working comparisons pair unique, bounded, exact
content-and-mode matches. A selected linked checkout also requires its
recorded generation and live reciprocal Git registration. Stage observes
the working bytes, mode and
effective clean conversion. Review enables the action after the runtime's
prepared comparison matches the displayed diff. The owner rechecks the
inputs under Git's index lock before atomic publication. Native Git converts
the working bytes, running the configured filters. Git builds an index
replacement in private storage. Only the repository owner publishes it
to the live index.
A staged commit prepares an observation of the selected checkout, HEAD,
branch and exact on-disk index. The runtime rechecks the observation before
publishing the commit under Git's locks. The commit uses the staged tree
and preserves both the index and working files. The user's Git supplies the
author and committer, cleans the message and writes the commit object, signed
when their configuration asks for it. The runtime reads that object back and
publishes it only if it holds the staged tree, the observed parent and the
final message.

A host without a login shell has no Git setup of a user. There the staged
transaction uses the checkout's configured author identity and applies a host
fallback per missing key. At startup the runtime reads the optional
`device/git-config` under its injected data root. The reader consumes Git
identity and signing policy without following includes or executing programs.
The device keys below belong to this fallback.
For SSH commit signing, the host supplies a private
`device/git-signing-key`. The runtime signs the exact commit object
content with the native SSH signer before publishing. Repository settings
can select SSH signing and refer to that key. The key and signer belong
to the host runtime. A private signing snapshot is retired on completion
or by the next runtime start under its writer lease.
OpenPGP commit signing uses a host-configured executable and full key
fingerprint from the private device Git config. The signer uses the
device's isolated `git-openpgp` keyring in batch mode. A repository can
select the format and use the approved fingerprint.
X.509 commit signing uses the same final commit content and publication
boundary. The host device Git config pins the CMS signer executable and
full 40-digit hexadecimal certificate fingerprint. The signer uses the
private `device/git-x509` keyring in batch mode with interactive
authorization and network certificate lookups disabled. Repository
settings cannot substitute the approved executable or certificate.
An explicit commit can execute the selected checkout's Git hooks under workspace
trust. Git resolves the hooks with the user's configuration and login shell
environment. The runtime gives pre-publication hooks a private copy of the
staged index and a private message file. Message hooks can edit the message. As
in Git, the commit contains what the pre-commit hook staged in the copy, and the
live index receives what the hooks left there, also when a hook stops the
commit. The runtime rechecks the live index, checkout and reference before
publishing. Hook programs can edit working files under the same workspace
authority as other trusted processes. The post-commit hook runs after
publication and lock release. The receipt distinguishes post-commit failure from
commit failure.
For a symbolic HEAD, the runtime records the checkout-local reflog with its
HEAD lock held. Existing logs receive entries even when automatic creation
is disabled. The commit receipt reports a log write failure after reference
publication without admitting a second commit.
Desktop can retry a failed staged preview for the same checkout while
retaining the draft. Commit and preview outcomes have independent lifetimes.
Externally created worktrees are adopted. Panels bind to worktree identities and
new panels inherit their originating panel's checkout. With two or more ready
checkouts, the creation menus and the palette also offer each checkout for a new
terminal, editor or Review.
After verifying publication of a managed checkout, the repository owner may
publish its Ready record through the reserved document owner. Adoption
publishes the adopted checkout's Ready record the same way unless the
document already records its path. A document client cannot declare a
managed checkout ready. The document owner chooses a new record's color: the
first palette color that no record uses. The first color, green, is reserved
for the primary checkout. A recorded identity keeps its color. The primary
checkout is the workspace root. It has no record, and clients derive it from
the root they opened. A panel works there when it is bound to no worktree.
The shared record can refer
to a pull request only when the repository owner has verified its PR source, or
the user's `gh` has checked the pull request out.
For a public GitHub pull request, the runtime verifies the workspace's exact
GitHub origin and the requested head commit against the GitHub API. It records
that association in the managed checkout journal for publication and recovery.
The desktop inspects the PR before asking to check out its exact head. A missing
head is fetched into a private bounded Git repository from the verified public
origin. Only a matching ref and verified objects are imported into the workspace
object store, without changing its refs or fetch configuration.
After object verification, a new PR checkout owns a separate writable local
branch. The journal reserves a collision-free name and its create-only ref
before the checkout is exposed. Archiving retains that branch. Restoration
requires the original tip and a branch free of other active checkouts.
An explicitly injected private GitHub credential is scoped to one repository.
The runtime uses it for trusted PR inspection and checkout of that exact
origin, and for Fetch, Pull, and Push against an exact match. The authenticated Git
subprocess receives the token over an anonymous pipe. Its credential helper
checks the protocol, host, and repository path.
After archiving an unbound managed checkout, the owner retires only that
native generation's shared record. Restoring the archive republishes its
identity. Other shared records continue to block removal when they refer to
the same checkout.
During trusted startup, the runtime reconciles exact managed generations
from the recovered native journals with the reserved document owner before
serving clients. Ambiguous native or document identities remain untouched.
Terminal checkout and historical usage admission use the same live
observation as Repository. An interrupted restore needs a sealed journal
before those consumers can open the restored checkout.
If Git has pruned the empty registration parent during archive recovery,
startup can recreate it through the existing journaled repair once it has
verified both quarantined directory identities and the vacant live checkout.

Starting a worktree from the canvas menu runs the user's Git, as legacy
`worktreeCreate`: `git worktree add -b` under `.cate/worktrees`, from HEAD or
the chosen branch. The runtime derives the branch and folder from the typed
name, which stays the label when it differs. For a pull request, the checkout
starts detached and the user's `gh pr checkout` puts it on its own new local
branch. The runtime lists the open pull requests with `gh` too. It then adopts
the checkout and publishes its Ready record. A checkout that Git or `gh` could
not finish is taken back; one whose post-checkout hook failed is kept and the
hook's message shown. `.cate/.gitignore` is written once and never replaced. A
host without a login shell refuses to start a worktree this way.
Git runs here without the document's worktree reservation. The runtime takes it
only to read the known worktrees and to publish the new record.
While the menu is open, the runtime reports each checkout's Git status and, in a
separate answer, the pull request `gh` finds for its branch or recorded number.
Publishing a branch pushes it to `origin` by name with the user's Git. Creating a
pull request publishes the branch with an upstream, then asks `gh` to create one;
without `gh` the answer is GitHub's page for opening it by hand.
The status answer also says whether the folder is a Git repository and names the
Ready records whose checkout Git does not list. Cleaning up runs `git worktree
prune` and retires those records with their panels, under the same answers as
a discard. It names none while a registration cannot
be verified. Starting a repository is `git init` with the user's Git.

Discarding a worktree deletes its checkout and its branch, as legacy
`discardWorktrees`. The client first reads a summary of the checkout: its branch
and HEAD, the changed files, and the commits no other branch, remote or tag has.
The confirmation shows what will be lost, the bound panels among it. The request
carries that summary. The runtime refuses when the checkout has moved to other
commits or has gained changes since, so only what was shown is deleted. The
runtime then runs the user's Git: `git worktree remove`, forced when the person
agreed to lose changes, and `git branch -D`. A branch Git will not delete is
reported and does not undo the removal.
The runtime closes the bound panels after Git removed the checkout, or moves
them to the primary checkout when `closeWorktreePanelsOnDelete` is off. A
terminal that moves starts again there. The client asks about each running
program and unsaved file in the bound panels first, as for any close, and for
every worktree before the first one is removed; Cancel keeps them all. The
request carries those answers as `document.prepareClose` stamped them, never a
blanket permission, which the runtime refuses here. Before Git runs, the runtime
checks that the answers cover everything the panels hold. It checks again once
Git is done: a panel that gained a program or edits meanwhile stays open, as
does the document record, and the receipt counts it. The document record and the runtime's creation and adoption records of
the checkout go last, so a discard that was interrupted can be repeated.
Missing Git registration does not authorize deleting a surviving folder or
branch: only the record goes, and the receipt names the folder that stays. Permission
errors are not evidence of absence. Recoverable stale metadata can be forgotten
without a working Git installation. Forgetting a stale adoption first retires
its document record. Panels still bound to that record block forgetting.

An explicit archive verification checks one observed generation against the
quarantined checkout, Git objects and retention ref. The check leaves the
repository, archive and restoration state intact.

Desktop shows Repository as an overlay over the canvas, like the legacy
`pullRequests` overlay: header "Repository" and the Source Control and Pull
Requests tabs. The sidebar's bottom-bar Repository button, Command-Shift-G and
the palette open it; Option-Command-G opens it on Pull Requests. Opening a file
from it closes it. The canvas is always the main area: there are no
whole-window workspace screens and no sidebar view rows (Canvas, Files,
Repository, Browser Library); do not add them back.

Repository views show staged/working, commit and branch comparisons with lazy
file diffs, split/word/wrap/whitespace/context controls and bounded image sides.
Desktop lists the returned file summaries together and can keep several
diffs expanded. Collapse All retires pending reads and keeps completed
diffs available for reuse under the same observation. Repository actions
bind to the focused expanded file and its current patch.
The Files list can open Repository focused on an exact listed file.
Repository expands it once the combined staged and working inventory confirms the path.
Text diffs display three unchanged lines around each change by default.
Full File Context shows the complete bounded source already in the diff.
Ignore Whitespace in Changes filters the bounded HEAD-to-working summary
and projects each expanded patch with the same line matching. The runtime
keeps rows whose sides cannot be compared within the inventory budget.
Stage, Unstage and Discard require the unfiltered patch.
The Desktop selected-file whitespace mode projects the checked diff with
the original line numbers and source text.
An expanded raster comparison requests the two exact Git sides through
the connection's bounded bulk file lane. Tree and index sides come from
their Git blobs. A working side uses a confined file capture. Desktop
decodes these bytes with the existing bounded image decoder.
Opening a working file from Repository opens the selected runtime-relative
path in a canvas Files panel. The action binds the displayed
inventory row to the current repository connection. Opening a file in a
linked checkout inside the workspace requires the runtime to verify the
selected registration and resolve an unaliased file under that checkout.
The existing text owner verifies the workspace-relative path and native
identity before attaching to the buffer. The opened buffer and its path
then follow the normal editor and save flow. Image previews and document
exports use a bounded, connection-owned file capture verified against the
same selected checkout. A checkout outside the workspace uses its own
admitted file owner. The source runtime resolves the selected checkout to
an absolute native path and observes the checkout and regular file
identities. Workspace navigation carries the relative file path and those
identities through the usual destination admission. The destination file
owner checks both identities in its confined capture before opening an
editor buffer or publishing a file capture.
Discard is an explicit, confirmed working-tree action in the raw comparison.
Preparation binds the selected checkout, its index, the observed working file
and the displayed patch; a change Git would convert away also invalidates it.
Apply checks those inputs again. The index, unrelated paths and retained editor
drafts stay as they are.
The user's Git restores a tracked change of any kind: text, binary and large
files, symlinks, modes and deleted files, with their filters and line endings.
It writes the file to a private folder in Git's administration folder first. The
runtime then moves the working file there, checks that it is the confirmed one
and moves the restored file into place. No rename overwrites, so any other file
it meets goes back or stays. If neither is possible, the private folder keeps
the user's file and the error names it.
An untracked file moves to the trash of the login shell's user under a free
name. It is deleted only when that trash is on another disk, and stays when the
trash refuses it.
A host without a login shell discards only tracked text files that need no
conversion, through confined atomic publication.
A combined Repository comparison groups staged and working rows from one
status observation. It keeps exact paths for each area's index action and
retains partially staged rows when their net text change cancels. The inventory
reports net line counts from captured HEAD and working text within an aggregate
read budget. Rows remain visible when their counts are unavailable. An expanded
row captures HEAD, index, and working sides together and both patches reuse
the captured index. The runtime revalidates the checkout and captured identities
before replying.
Whitespace-filtered inventories cover working, staged, and immutable
comparisons, including working and staged comparisons of a verified linked
worktree. The runtime omits regular text modifications
whose line sequences differ only in whitespace. Structural changes and
unavailable text remain visible. Raw inventories, file diff sides, and
index edit receipts retain their existing contract.
History and commit file lists also work for the selected linked checkout.
History reads that checkout's HEAD and uses the existing bounded
pagination and shallow-boundary checks. The runtime revalidates the selected
registration for each page, file list, and lazy commit diff. Changing the
Desktop checkout retires its history, comparison, and pending reads.
Queued commit and older-page actions retain their displayed history page.
Branch comparisons also work for the selected linked checkout. The branch
inventory identifies its current branch and HEAD. Selection
captures both displayed tip IDs and computes their merge base within the
verified repository. Desktop retires a queued row selection when its
inventory or checkout changes. The file list and lazy diff use those
immutable comparison IDs and the same verified checkout selection.
Desktop can create a managed worktree from the commit displayed in a
completed comparison or a branch in the current inventory. The creation
form keeps that exact commit through confirmation and retry. The runtime
uses its existing managed worktree publication and document registration.
Split and unified layout, word emphasis, wrapping, and context visibility are
local presentation choices. They use the same validated file sides and hunks.
These comparisons and mutations belong to repository UI, not agent Review panels.
Content revisions invalidate bounded shared caches independently of status labels;
warm data remains visible while revalidation runs.

### 9.6 Skills

The skill service owns sources, curated discovery, registry queries, installation,
project manifests and per-worktree mirrors. Provider definitions declare target
paths and bundle layout. Publish atomically and preserve user-edited copies.
Only an explicit reinstall of a bundled skill replaces edits: it writes the
bundled files for every agent that has the skill or whose project folder exists,
and keeps files the bundle does not have.
Bundled skills install through the same trusted, permission-gated path as other
sources. Cate writes project-local agent files, never user-global agent settings.
Desktop's catalog is the legacy Skills dialog content: search as you type, a
refresh icon, and per skill Install (Agents once installed) with an "Install
for" agent checklist, Update installed copies and Open on GitHub. It reads
every catalog page; there is no paging, preview, origin label or separate
management panel. Desktop catalog mutations identify the selected skill and
provider. They use a separate request owner from search. Hiding the catalog
preserves a pending mutation, and removal carries the engine-confirmed
installation target.
The catalog reads provider installations from confined project ownership
records. Selected-entry reads distinguish verified absence from an unavailable
or ambiguous inventory, and the desktop refreshes that result after a mutation.
Remote previews revalidate the selected catalog origin, repository, path,
and ref after fetching Markdown.
A registered source removal retires its cached selections when the registry
publishes the change or cannot confirm its durability after publication.
Remote catalog installation revalidates the selected source after fetching
and retains it through atomic publication. A curated refresh that leaves
the selected repository, path, and ref intact preserves that selection.
The development index builder resolves each declared public GitHub source to a
commit before reading its tree and skill metadata. It verifies each fetched
skill file against the blob ID in that tree before parsing its metadata.
Output install references use that commit. The index builder reads first-party
entries from a declared path in an explicitly supplied local checkout.
Curation also accepts a supplied snapshot for first-party entries.
The builder replaces the output only after discovery and catalog validation
succeed.

### 9.7 Relations

Relations are untyped connections between two panels. A relation stores its
endpoints, optional sides and an optional waypoint; the endpoint order is
geometry, not meaning. Each unordered panel pair has at most one relation, so
a pair connected in either direction is refused again. Loops are allowed.
Panel definitions declare participation. Runtime guards validate both ends.
Clients edit the graph using the same pure rules. The runtime compiles prompt
context from the connected panels' references and supplies its preview.
Context inclusion has once, always and off modes.

Relations are untyped connections: do not add relation kinds, labels, a label
library or a meaning picker.

Connected text editors expose ordinary working files to agents. Untitled buffers
receive persistent checkout-local drafts. The runtime saves connected edits shortly
after they were typed, and a queued prompt waits for that. A conflict or save
failure holds no prompt back: the agent reads the file as it is, and both versions
stay until the person resolves them. A prompt typed into the agent's terminal goes
to the agent at once. Disconnecting stops autosave; context mode is separate
from synchronization. Saving a draft elsewhere changes future context, preserves
the old recovery file and does not redirect an agent's existing file handle.
Images and PDF are not connected text buffers. Relations do not run agents or
schedule tasks automatically.

## 10. Services

### 10.1 Terminal

The terminal service owns PTYs, shell resolution, login environment, cwd,
activity, screen/history, logs and restore. Input from all
viewers reaches the same PTY. Parse output once; clients receive a screen
snapshot followed by changes. The engine answers terminal-generated queries.
Desktop requests the session and input catalogs after it observes a successful
shell start in the current runtime epoch.
The CLI checks terminal grid, history and explicit command limits before
opening a caller connection. The runtime applies the same limits when
admitting a launch.

A terminal has one grid, the one the last fit asked for, from any client. A
desktop panel fits the terminal when it starts to show it and whenever the grid
the panel holds changes: its size, the font, the UI scale or a Find bar. It
waits until the size is stable for 32 ms and no panel drag is active. Canvas
zoom, scrolling and hiding never change the grid. `Fit Terminal to Panel` asks
again after another client fitted the terminal. Clients never answer each
other's fits: a viewer draws the current grid scaled down to its panel until
its own panel changes. iOS draws the grid and does not fit it.
Preserve Unicode,
alternate screens, mouse modes, paste, selection/search and link semantics.
Desktop selection follows absolute terminal rows through output and scrollback.
Copy resolves those rows against the retained grid in the same selection
generation. Eviction or reflow retires the selection.
The native canvas sends keys and paste only from a focused, writable view
bound to the exact terminal screen. A settled scrollback view retains that
authority. Moving the focus or replacing the live view retires held keys.
Clipboard escape sequences obey client policy. Resolve links against the PTY's
cwd and reject stale row/text observations.

Environment contributors, lifecycle observers and launch intents are extension
points. Agent integration uses those ports. Terminal launchers supply the CLI
endpoint and a fresh per-PTY token, replacing inherited stale credentials. Exit
revokes tokens. A one-shot command can continue into a normal shell using the
retained primary screen without rerunning the command. The new shell starts
with normal input modes and a fresh escape parser. Ordinary shell exit stays
exited.
iOS offers Continue in Shell for a settled final frame at the live
position; the desktop has none, as in Electron. It sends the exact displayed cursor from that attachment. An
uncertain result permits an explicit retry of the retained request.
On Unix, launch in a bound worktree verifies the durable panel binding and
the repository owner's recorded checkout identity. The PTY child enters the
opened directory descriptor before starting the program.
Agent hooks and transcript discovery use the verified checkout. A process
that continues an existing terminal screen must reopen the same checkout
identity as the process that produced that screen.

### 10.2 Browser

The runtime owns tabs, navigation intent, titles, viewport presets, history,
bookmarks, passwords and download records. Each capable client owns its live
pages and workspace-isolated website storage. Browser hosts are client resources;
page actions do not run on the workspace engine. Website interaction is visible
on its driving client; browser pixel mirroring is outside the architecture.
Routed pages keep website storage in the client's private workspace profile.
An orderly host exit flushes that profile under its exclusive lock.
Viewport settings belong to the browser panel across tab changes. Compact uses
the panel's available size. Mobile uses 390 × 844 and Desktop uses 1280 × 800.
Custom accepts integer sides from 1 to 4096 pixels. Editing a viewport compares
the displayed setting before storing the replacement. Native hosts apply it when
a renderer is available.
On macOS the Desktop's private browser broker binding owns the signed XPC
connection, control descriptors, and adopted IOSurface handles. Only that
binding may cross the C ABI with unsafe Rust. It exposes owned resources and
asynchronous operations to the rest of Desktop, which denies unsafe Rust.
Release peers authenticate the Apple signing team. A private native development
bundle can use ad-hoc signing with the exact app and service code identities and
paths bound to its embedded XPC connection.
Native broker startup has a separate 15-second aggregate deadline for
code validation and the bounded XPC exchanges. The authentication and
launch exchanges each retain their five-second limits.
Each workspace profile has one browser process and one serialized control
connection across pages, PDFs, and diagrams. The workspace worker can issue
a loopback ticket while the browser is waiting on a frame. A pending startup
belongs to its launch mode and, for routed pages, its exact connector.
A replacement can proceed after an earlier launch fails. After acquiring
the profile slot, retirement resolves a pending launch only for its owner.
GPUI owns copies of admitted frames and checks the visible demand before
painting them. An accepted copy schedules redraw on its owning window.
A copy whose demand retired releases the producer frame without admitting
it for display.
A PDF frame request names the exact captured document. A dedicated WebView
serves its synthetic origin through the private host resource reader and
shares the presentation generation and frame lease with website rendering.
Closing the capture retires the PDF view. The producer surface stays valid
through release of an outstanding frame.
The bounded PDF preview may list embedded attachment names. Attachment
payload access uses the explicit original-document export path.
Selection and copy use the active capture token and admitted viewport. The
isolated viewer returns bounded text from its private clipboard for a scoped
Copy command. Desktop publishes the text while the same capture holds focus.
A physical click can return a bounded HTTP(S) annotation target. The exact
preview must still own the interaction when Desktop applies Open links.
Internal GoTo links stay in the preview.
Wheel input belongs to the focused page within its painted bounds. Desktop
maps it into viewport pixels and sends it on the same control connection
after releasing any outstanding frame. A rounded-zero delta or full input
queue does not transfer that event to the Canvas. A primary click on the
painted page focuses it and follows the same control path. The host checks
the active page generation and viewport before dispatching either event.
Empty Browser tabs show an empty address and a local start page. Each close
button acts on its own tab identity, including when another tab is selected.
Desktop sends ordinary text and editing keys to its focused Browser page.
The host dispatches them to that page's focused element, and Desktop
retires queued keys when the page or its focus changes.
A key with Command, Control or Option, Escape, Page Up, Page Down and other
named keys go as a press record with their modifiers. The host waits a bounded
time for the page to handle a press that needs an answer. It then says whether
the page used it. A lent or copied clipboard text belongs to one such press.
A page has no clipboard of its own. Desktop lends the person's clipboard text
only with their own paste, from the key or the Edit menu, while that page has
the keyboard, and for that one press, page and navigation. The host drops the
text when the press ends, so no later script, tab or navigation can read it.
Text goes to the person's clipboard only as the answer to their copy or cut. An
empty selection or a password field leaves the clipboard as it was. Text beyond
the bound is refused with a notice, never cut. Neither side logs the text.
Automation gets no clipboard.
When the WebView commits a different top-level URL, the host holds its
frames until Desktop submits the URL against the displayed tab's confirmed
generation and the runtime accepts it. Desktop then asks the host to adopt
the loaded page under the confirmed generation. The handoff keeps the offer
while the visible panel replaces its old frame request, and rechecks the
attachment and foreground context before adoption.
Desktop can traverse the confirmed addresses it has observed for a tab in the
current workspace epoch. A traversal checks the displayed generation, submits
an ordinary navigation, and moves its local cursor only after exact acceptance.
A new confirmed address branches from the current cursor. This address trail
survives tab switches while the workspace stays open. Renderer document
state and same-document traversals use the selected WebView's live history
when the private host reports its availability. The host checks the admitted
navigation and selected web slot before traversing. Same-URL traversal
stays in the slot. A different committed URL follows the existing workspace
acceptance and adoption flow. Desktop keeps the confirmed-address trail for
a retired or unavailable WebView.

The isolated host can include a bounded title observation with a successful
page frame. It publishes a numbered frame when the title changes even if the
pixels are unchanged. The foreground view reports an admitted observation
under a lease for the current logical tab and document revision. A blank
observation clears the title. Visits remain tied to admitted navigation.
Favicon requests use the workspace page route and require the active top-level
document origin at the initial request and each redirect. The host publishes
a bounded static bitmap with the exact page, request, and response URLs.
The host can decode bounded PNG, ICO, JPEG, still GIF, and standalone SVG
geometry. Favicon SVG decoding does not resolve resources or load fonts.
Desktop keeps these thumbnails for the current attachment and reads History
and Bookmark icons from that cache by exact page URL.
The runtime records observed titles under a reserved document author. The
person's edits keep their own journal and counter through title-report failures.
Browser data lives in the Browser panel, as in Electron: the menu's Bookmarks
submenu, History and Passwords as internal tabs, and a toolbar Downloads
popover and bookmark star. There is no Browser Library screen and no Settings
Passwords page. The History tab sends the settled title or URL filter to the
runtime. Only the current query can publish a result to the tab.
Automatic History uses the confirmed local navigation and a successful
main-document load reported by the isolated renderer for its exact frame.
This includes top-level documents the foreground view adopts after the
runtime confirms the URL. History uses the final committed address.
The client records under the lease for the current workspace revision.
Replacing the view retires the intent, and an uncertain write is never replayed.
A download is a workspace copy. Opening or revealing it from the popover first
saves it on this client through a native save picker bound to the displayed
record; later opens use that local file. A snapshot that makes the record
unavailable refuses the save.

The surface broker selects a client declaring page-driving support and binds
operations to panel, tab and document generation. Without a driver, page methods
fail explicitly. Actions cannot silently switch targets after navigation or tab
changes. Snapshots, locators, screenshots, input, waits, dialogs, uploads,
downloads, console and network observations have bounded deadlines and caches.
No external page-evaluation API bypasses that contract.

Agent operations preserve the person's focus. Direct user input cancels
conflicting automation. Offscreen pages can render for automation without being
foregrounded. Idle clean manual pages can be discarded; unsaved inputs, media,
transfers, dialogs and automated work retain the resources they need.

Passwords are selected by the runtime and filled only into the authenticated
requesting origin. Agents do not receive stored passwords. Passkeys stay with
OS/provider credential stores; native bridges validate secure origins, RP IDs,
frame ownership and cancellation. Dialogs and permissions are explicit state.
Uploads reach the driving client through authorized transfers; finished downloads
and screenshots are stored by the runtime before being handed to agents.

Loopback includes literal, normalized and DNS-resolved loopback addresses. Browser
requests retain their original URL, origin, cookies, redirects and WebSockets
while loopback connections use the workspace tunnel. For connections lacking
client-network reachability, deny other client-private network destinations,
including redirects, address-family fallback and DNS rebinding. Apply upstream
proxy policy before navigation and close old connection pools when it changes.
Loopback links always open inside their workspace, including links from terminals.

### 10.3 Agents

One provider registry declares commands, launch/resume arguments, hook formats,
process identity, transcript stores, interrupt sequences, skills and setup.
Support the registered Claude Code, Codex, OpenCode and Pi workflows.
Unsupported provider operations report an explicit reason. Cursor, Grok and Kiro
were supported before. Their recorded edits stay readable in Review under the
stored name; their saved hook choices and resume stamps are ignored, so a saved
Terminal opens as a plain one. Hook files they left in a repository stay there.

The service owns one availability snapshot for installation, authentication,
hooks and readiness. Inspections coalesce; explicit refresh and setup completion
update the same snapshot. Account state comes from provider-native facilities;
an unavailable identity is not proof of sign-out. Explicit login/install actions
require trust, and the provider CLI remains writer of its account files.

Hooks, verified process identity and provider transcript events drive status,
approvals, tool steps and conversation identity. Do not scrape terminal screens
or guess a session by cwd or transcript recency. Hook identity takes precedence
over unambiguous process-bound transcript discovery. Store provider resume stamps
only from authoritative resumable events. Conversation resets advance a generation,
invalidate reads and clear client pagination even for identical or empty chats;
replayed starts and title changes do not reset a conversation.
An authenticated provider title can label the Conversation view before there
are messages. Display titles are bounded to one line. A title-only
update preserves loaded messages and their history cursor.
The runtime publishes an authenticated title to the current terminal panel
through the document owner. The owner checks the terminal incarnation and
current conversation before committing. An explicit title edit pins the
panel caption in durable state. A stored custom caption with no recorded
author is treated as user-owned.
OpenCode titles use the same confined database snapshot and top-level
workspace binding as its conversation. Caption polling can read the title
alone under that binding.
Claude reads complete native `ai-title` records from the authenticated
session's transcript after verifying its workspace prefix. A title-only
append preserves that conversation's message history.
Codex uses the fixed native session index under the configured provider
home. A name applies only after the authenticated rollout proves the same
session and canonical workspace.
Codex holds its first hook back until a prompt is submitted, also after a
resume. Until then a conversation poll looks at most every three seconds for
the rollout its process group holds open under the configured sessions. One
interactive session shows its conversation; several, or only subagent
rollouts, show none. It authorizes nothing: prompts, Resume and usage wait for
the authenticated hook, which replaces it.
An authenticated Codex hook can report a reverted rollout whose basename
includes both the stable thread UUID and a distinct rollout UUID. The
runtime uses the exact reported file for Conversation under the same
header and workspace checks. A verified native history position can extend
that view into an exact predecessor in the same thread and workspace.
The runtime bounds discovery and reads, and recognizes the predecessor by
its rollout UUID and verified prefix. Resume selection requires separate
provider evidence.
A verified fork header can identify one explicit parent thread in the same
workspace. The parent rollout must match that declared owner and the exact
fork cutoff before Conversation can include its prefix.
An already authenticated Codex conversation can follow its original rollout
to the provider's flat archive when the active path disappears. The read
requires the same pinned file and header under the same basename and
provider home. Conversation pagination keeps its identity across that move.
Resume and usage retain their active-rollout rules.
Restoring a worktree agent requires the durable terminal incarnation and trust
grant, verified transcript, and the original repository checkout observation.
Recovery never starts a child, and the explicit resume revalidates the checkout.
Undo of a closed panel is the one resume without its own request (section 13.6):
the runtime keeps the session of an agent that still ran when its panel was
closed in memory for a day, and applies the same checks before it resumes it.

A hook uses the registered PTY session identity. A supported provider that
starts its hook in a detached Unix session can also prove live ancestry back
to the exact owned agent process. For that path, the runtime binds the admitted
peer to its process start identity and revalidates every ancestry link when it
handles the hook. Unverifiable detached calls are refused.

An agent that a person starts by typing its command in a document shell is found
through its first lifecycle hook, never through process names. Opening a shell
therefore writes the hooks of every agent the workspace uses into the checkout,
under the same hook settings as a launch; a file that cannot be written never keeps
the shell from opening. The hook names its provider, and its caller must descend
from the job in the foreground of that shell. While that job lives, no other
provider and no process outside it speaks for the terminal. The agent then has the
status, conversation and prompts of a launched one, and ends when its job ends. An
agent whose hooks never report stays an ordinary program.

All prompt sources share one runtime queue per panel, including client UI, API
and review. Accept a valid prompt immediately into queued state, even while busy.
Track sending, confirmed consumption and failure explicitly; never infer delivery
from text appearing in a transcript. A failed prompt can still be in CLI input,
so block later sends until it is consumed or withdrawn. Preserve FIFO ordering,
attachments, edit/withdraw, interrupt and relation-context flush without a caller
remaining connected. Removing the agent ends its pending prompts.
A prompt can carry up to 20 files of any kind, and may be only files. The
agent gets their absolute paths on the runtime's machine and reads them
itself, as in Electron: the runtime copies nothing, so an edit made before the
turn is what the agent sees. A path is one in the verified checkout or an
absolute one, and must name a file when it is queued. Paths too long together
for the hook context are refused, never cut.
Codex, Claude Code and Pi receive the paths from the
authenticated submit hook that matches the queued prompt. OpenCode takes files
after its authenticated message hook confirms the current session; its plugin
adds the paths to the system prompt of that turn. The native busy event
consumes the queue head, keeping later prompts behind it until then. Any
agent without the hook bridge gets the paths typed after the prompt.
Relation context uses the same channels.
[OpenCode 1.19.3 hooks](https://github.com/anomalyco/opencode/blob/v1.19.3/packages/plugin/src/index.ts)
An exact terminal queue can return its verified checkout path to the trusted
workspace client. The local desktop picker converts selections against that
path.

Stream latest conversation pages and incremental changes; load older pages on
request. Preserve provider tree/leaf semantics and compaction boundaries. Usage
reads only workspace-associated sessions, incrementally scans stores, deduplicates
records, applies reported costs/rates and reports subscription
limits when the provider exposes them.

Live usage for Codex, Claude Code and OpenCode is queried by exact terminal resource
over the admitted workspace connection. A bounded read returns per-model
token totals and the generation of the currently authenticated conversation.
The connection owns incremental progress. A changed conversation resets that
progress, and an incomplete scan returns a retryable limit error.
OpenCode usage reads the authenticated top-level session in a read-only SQLite
transaction. Step completion records preserve separate model calls in one
assistant message. An older message without step records supplies its own totals.
Database or WAL changes restart the bounded scan so updates and deletions of
existing rows replace previously observed totals.
Historical discovery uses the configured provider store and the trusted
primary workspace plus Ready worktrees with verified native Git identities.
An open reader rechecks that authority and checkout identity around each
bounded increment.
For Codex, Claude Code, OpenCode and Pi a checkout covers every folder under it,
also when a provider recorded the folder through a symlink. A folder in the trusted
workspace needs no worktree identity of its own. Every usage record is counted by
the folder it was recorded in, so a session that moves counts for the part spent
here, wherever it started; a session started elsewhere never replaces one started
here. Subagents and child sessions count as part of their session. Files unchanged
since before the requested days are skipped, and the connection remembers unchanged
transcripts without usage here. Live usage applies the folder rule to the records of
the current session. The session's first record must still match the transcript.
OpenCode history uses an explicitly configured SQLite store in a directory
separate from the admitted checkouts. It admits sessions with a message in those
checkouts. A single scan keeps the same database and WAL image through
the final scope verification. A changed image retires the scan and requires
refresh. Live and historical usage share token normalization.
OpenCode usage reads projected assistant steps for a session that has no
conventional messages. A projected step supplies its completion time,
model, and token totals. Sessions with both layouts use conventional
messages, which prevents mirrored steps from being counted twice.
Pi history reads bounded JSONL from an explicitly configured separate store.
The bucket and the session header must name the same native folder in an admitted
checkout. Inherited entries in a fork are skipped using the recorded creation
time. Usage groups tokens by upstream provider and model, uses the model last
chosen for a record that names none, and uses Pi's recorded cost when it is
above zero.
The historical usage RPC reads a bounded day range for one configured
provider. The desktop supplies calendar-day boundaries resolved in its
device time zone. The runtime groups timestamps against those boundaries.
Each workspace connection holds one scan, and an opaque
continuation resumes the exact provider, range, and boundaries. The desktop
displays per-day, per-model totals after the scan finishes.
Historical cost estimates use LiteLLM's public model rates, with the
workspace's configured USD rates and model overrides over them. The runtime
downloads the public table at most once a day when usage is read, sends
nothing about the workspace, and keeps a compact copy in private data for use
offline. A scan applies one snapshot of these prices across continuation.
Totals identify incomplete pricing, and missing prices leave token totals
available.

Recorded edits belong to their checkout and retain source session/panel and PR
association at capture. A PR association requires a unique Ready registered
worktree at the authenticated hook's reported capture directory, with repository
evidence that the edit belongs to that checkout. Repository evidence supplies
exact commit attribution and verifies reverts against captured baselines,
including staged changes.
Missing or ambiguous evidence never deletes edits. Persist one patch/hunk
representation, cache bounded decoded results and show cold records before slow
attribution finishes. Fully verified reverted contributions can be pruned.

The matching-commit view verifies complete Codex file additions in the
confined primary checkout. It captures a named Git HEAD baseline and checks a
later first-parent child on that branch for the same regular-file bytes.
Competing retained evidence leaves the path in its conversation group. A
verified match and its captured diff remain available after checkout changes.
The matching commit describes repository evidence for the file contents.
Matching also supports a workspace opened at a reciprocal linked checkout and
registered linked checkouts inside the workspace. The runtime binds the exact
checkout, Git administration and common repository identities before comparing
commits. Patches spanning different checkouts and paths in unrelated nested
repositories stay in their conversation groups.

A trusted repository read in the primary workspace can select a linked
checkout by its native registration and current observation. The repository
owner admits only a live checkout with a matching managed or adopted record.
It resolves the path itself and verifies the same checkout and registration
before returning status or diff data. Selecting a checkout grants no file or
process authority beyond the requested repository operation.
Live review carries the same selection into its watch cursor. The runtime
rechecks trust and the selected checkout before replying. The desktop clears
review state when its selection changes or is withdrawn, so updates from one
checkout cannot be applied to another.

### 10.4 Notifications

The runtime publishes typed agent and workspace-warning events. Retain warnings
raised before a client connects. Clients apply one notification gate using their
settings, focus, cancellation and per-panel collapse identity. An agent resuming
work cancels its pending notification. The shell shows what passes as native alerts.

Desktop permission and turn-completion alerts require current admitted
activity and the matching live terminal incarnation from the same workspace
connection. The runtime advances a terminal's completion sequence only for
an authenticated turn-end event that finishes an active turn. It publishes
that completion while the terminal is waiting for input. A new
runtime epoch establishes a quiet baseline. Every workspace the window has
open alerts, shown or not. After the agent's 1.5 s of waiting the client
waits 300 ms more for a newer event or a cancel. The desktop evaluates device-local
notification preferences and application focus at delivery and posts a native
alert, in front or not. A click shows the alert's workspace and reveals its
panel.

An error the window runs into shows once in a message dialog. A copy that
misses files names them. Finished work, progress and layout edits the runtime
refuses show no message; a refused edit rolls back on screen.

Away devices receive device-sealed pushes through Cate Connect. Keep registration,
revocation, collapse and failed-target cleanup separate from display. Delivery
failure never blocks the underlying work; do not retain an unbounded push queue.

The desktop polls retained workspace warnings on the current admitted
document connection, including restricted workspaces. It shares the
notification settings and delivery policy for agent alerts. A held poll
cannot update a different attachment or postpone agent activity.

The iOS workspace shows retained storage warnings in the active scene after
admission, including in a restricted workspace. It polls on the existing
Direct connection and clears warnings when the attachment retires. A warning
poll leaves room for other control traffic.

## 11. Panels

### 11.1 Framework

A panel definition declares fields, snapshot/change/operation schemas, settings,
API metadata, creation rules, required features, keyboard ownership, commands,
checkout behavior, title decorations and relation role. Generic code uses those
hooks rather than branching on type. Composition registers definitions, session
factories and shell views explicitly.

### 11.2 The panel contract

Sessions own runtime behavior and persisted session state. Views subscribe to a
snapshot and changes and send the same operations used by API callers. A resource
stream is attached separately. Refcount subscriptions and release them when no
view needs them; visibility alone does not destroy the resource.

Start work explicitly after construction. Dispose only on panel removal,
replacement or runtime shutdown. Restore an undone removal from retained session
state. Close guards inspect the whole removal set so closing two views of one
dirty buffer cannot silently lose it. Both the UI and runtime enforce discard
requirements, and operations on removed sessions fail as gone.

A client asks before it closes, with the same questions on every path: tab,
node, selection, Canvas, detached window, sidebar and worktree.
`document.prepareClose` takes the complete removal set and reports the running
programs and the unsaved files no Editor outside the set shows. Each carries an
opaque stamp of that program or text. The person's answers travel with the one
removal as those stamps, and the runtime checks them again when it removes: new
work, another program or newer text refuses the whole removal, and the client
asks again about that work only. Text typed just before the close is delivered
first. Text the runtime cannot take, such as an offline draft of a file that
changed meanwhile, exists only in that client's Editor: the client asks about it
too and checks itself that the answer covers the last typed revision. Cancel, a failed save, a refusal or a lost connection leaves every panel
open, so the client shows the removal only once the runtime accepted it and
never sends it again on a later connection. A save that succeeded before a
later Cancel stays saved.
Terminal screen feeds observe the owning session's retirement. A retired
session cannot publish or replay screen frames through an existing view.
An explicit recoverable close for a finished terminal can retain its output
under the confirmed close receipt. Reopening allocates a new session
generation without launching a process or reactivating old views.
A recoverable detached-window close reserves and restores every retained
terminal in the window as a group. An unavailable member rejects restoration.
If the retained terminal finished an eligible command, the restored session can
explicitly continue into the configured shell with new caller credentials.

Surface-dependent work goes through the client-feature broker. Only the shell's
UI port asks for dialogs, errors, clipboard, external navigation or confirmations.
Transient focus and reveal requests are consumed once, not persisted commands.
An Editor reveal requested through the caller API names the observed panel and
file. The runtime keeps the latest reveal for each panel in the current epoch
and publishes it through the document feed, including for newly attached
clients. A removed or retargeted panel loses its reveal. The client applies
each reveal once when the matching Editor mounts.

### 11.3 Panel types

| Type | Responsibility |
| --- | --- |
| Terminal | PTY lifecycle and terminal view, with agent chat/status supplied by the agent service |
| Editor | Shared text file or connected draft, save/conflict workflow, source/Markdown/image/PDF view |
| Browser | Shared tabs and navigation with client-hosted live pages |
| Review | Recorded agent edits and source filters, grouped by commit, conversation or captured PR association |
| Canvas | Shared spatial layout and node mini docks; cannot be placed on another canvas |
| Surface | Placement-preserving picker that becomes another panel through explicit replacement |

An Editor panel can live in a window dock or on a Canvas. Its document record
may name a file using the file service's workspace-relative path encoding.
The runtime validates the reference when it admits the document change.
Opening the referenced file is an explicit, confined file-service operation
on the workspace connection. The file owner retains the buffer and its
recoverable draft across view retirement and while another Editor shows the
file. Removing or retargeting the last Editor of a file with unsaved edits
requires explicit discard of exactly the text the person was asked about, which
retires that draft; otherwise the runtime refuses the change.

Moving an Editor to another checkout keeps its relative path when that
checkout holds the file. Otherwise the runtime writes the text to a new draft
under the target's `.cate/tmp` and the Editor shows that. Both are one
document change under the same discard rule.

Files exists only as Editor panels, like the legacy EditorView: the file
tree and search are the panel's own sidebar, shown by the Files and Search
toggles in its header. The sidebar can stay open beside the file and its
preview. Find in Files toggles search on the focused Files or Editor panel.
Opening a file from Repository, a
terminal link or another workspace's handoff opens it in a Files panel, bound
to the worktree of a linked checkout. There is no whole-window Files view.
Each Files panel owns its session: tree, search, open file and preview, so
several Files panels on one workspace browse, search and edit independently.
A workspace connection carries at most eight live Files panels; PDF preview
stays one per workspace.

Review lists file summaries immediately and fetches bounded diff pages for
expanded files. Clients own expansion, grouping presentation and pagination.
Source selection includes open terminal panels with no matching edits and a
history of closed sources. Desktop's Review panel follows the legacy
AgentChangesView: a scope chip (pick a source terminal, its title, clear), the
summary or search, and an options menu with the display toggles and Collapse
all files. Failures show inline with Retry; diff and history pages use the
Pagination control. Sources show terminal titles, closed ones their recorded
title, never panel, epoch or generation IDs. A Review shows only the edits recorded
by terminals of its own checkout. The runtime records each edit's checkout and
applies that filter, so history pages and prompts contain no others. Clients
remember the picked source per checkout. Choosing a terminal of another checkout
moves the Review there. Reviewers start through the
ordinary agent launcher and report in their terminal conversation. There is no
separate Review API, review-comment store or completion protocol. General Git comparisons remain in
the repository interface.

## 12. Client

### 12.1 Modules

| Module | Responsibility |
| --- | --- |
| Core boot | Installs ports and registries, starts connections and attaches shared subscriptions |
| Connections | One connection per open workspace, typed proxies, reconnect, loopback dialing, availability and updates |
| Workspaces | Open/history/sidebar ordering, machine grouping, restore/forget, pairing and trust flow |
| Document | Confirmed projection, bounded optimistic operations, client state and presence |
| Host | Panel creation/close guards, session handles, checkout inheritance, links, actions and surfaces |

Shared file-tree, search, repository, relation, browser-follow and conversation
logic belongs in the core, never reimplemented in each shell. Panel title models
combine definition icons, derived titles, agent state and worktree decorations
through registered contributors. A shell only renders the resulting model.

### 12.2 Client features

The closed feature set is `webview`, `pageDriver`, `passkeys`, `windows`, `canvas`,
`fileDrop`, `osFiles`, `osNotifications`, `screenCapture`, `clipboard` and `camera`.
A connection declares its actual supported set; unknown entries are ignored.
The runtime uses it to select client-side work, not to change shared state.
Unsupported UI is hidden or disabled without editing the document.

Platform selection is confined to shell adapters and boot. Core and runtime
code never infer capabilities from desktop/mobile identity or local/remote
transport. Headless tests supply the same ports as native shells.

### 12.3 Loopback routing

Every connection exposes loopback dialing with runtime-machine semantics. Browser
networking and link handling consume that interface rather than rediscovering
where the runtime lives. The file-reference resolver similarly routes by workspace
identity. Apply the browser's origin and network restrictions on every request.

### 12.4 Actions and menus

Modules declare actions once with context, enablement, required features, key
policy, menu placement and palette exposure. Generate creation menus and shortcuts
from definitions. The registry resolves user bindings and prevents shortcuts from
stealing text input, panel-owned keys or overlay navigation. Shell menus render
the action model; they do not implement domain commands.

Themes, UI scale, terminal and syntax palettes, custom shortcuts, settings search,
onboarding and release notes are shell views over shared declarations and device
state. Link actions honor user policy, except workspace loopback always stays in
a workspace browser. Opening a file reuses its view when appropriate, otherwise
creates a panel using the origin's placement and checkout.

A question or message is drawn in the window that asks, over its content, and
takes every key until it is answered. Escape answers Cancel and nothing else. A
question that would stop running work starts on Cancel. Closing the window leaves
it unanswered, which counts as Cancel. Only a window that cannot draw gets a
native alert.

Right-click menus are drawn in the window too, one at a time. An open menu takes
every key; Escape, Tab or a press outside closes it and gives the keyboard back.
A panel has one menu, wherever it is opened: what it can connect to, then the
declared panel actions it can run. The menu bar and the palette offer the same
actions for the focused panel. The key of a panel action that cannot run goes on
to what has the keyboard.

A panel type claims shared actions in its definition. While such a panel is
focused, its view takes the action from a key, the menu bar or the palette: Files
takes Save, Toggle File Explorer and Find in Files, a Browser takes zoom. Without
a claiming panel, zoom acts on the canvas and the Files actions do nothing.

A Browser's web page with the keyboard keeps the keys of Undo and Redo, of
actions that yield to text, of actions a Files panel claims and of actions a held
key must not repeat. Neither the app nor the menu bar runs them. Zoom, the
command palette, a new or closed panel and Close Window work from a page and
never reach it, like the Browser's own address, reload and history keys. The
page gets the key of any other action first. The app runs the action once the
page has answered that it neither cancelled nor used the key, or when the page
could not get it. A page that does not answer in time keeps the key. Typed
text asks for no answer. A menu or palette pick always runs. Cut, Copy,
Paste, Delete and Select All in the Edit menu act in the page with the keyboard.

A desktop app whose interface stops answering is asked about in a native alert
shown by a separate process: keep waiting, or reload. Reloading ends the app and
starts it again. Runtimes see a lost connection, not a departure, and keep agents
and terminals for the app that comes back. It waits until every open Editor's
text has reached its runtime and does not go ahead while some has not.

A desktop app that crashes starts again by itself. All its windows share one
process, so a small supervisor process, told which windows are open, starts the
app again once the app died from a fault. After a crash or a reload every main
window comes back where it was with the workspace it showed, and reconnects the
workspaces it had open on this machine. After three crashes within 30 seconds the
supervisor asks before it starts the app once more. Quitting, ending the app from
outside and a failed launch never start it again. The list of windows stays in
the supervisor's memory; an ordinary launch opens one window.

### 12.5 Opening, joining and sharing

Open chooses a folder on this machine, SSH or WSL. Join accepts an invitation
code or QR; an external pairing link pre-fills the join flow and does not grant
access without the person's action. Share controls access, invitations and devices.
The workspace list preserves manual ordering and recents across closes. Restore
adds sidebar membership; forgetting removes history and pinned access explicitly.
Publishing a synchronized saved local or machine workspace rechecks membership
under the same history lock as Forget. A forgotten entry withdraws that pending
open and leaves the workspace out of history.

The sidebar lists a workspace as in use while it is connected, connecting or for
a minute after its connection dropped, and as not open otherwise. Below them it
lists the workspaces running on this machine that it does not show, which can be
opened or, after a question when work would end, stopped. Reading that list never
starts a runtime.

After a launch the first window connects to the listed local workspaces that kept
running, one after the other and at most 16, so that their agents and alerts are
visible. It starts no runtime for this, and a workspace that asks for trust or an
update waits until it is opened.

Opening proceeds through connection, compatibility, initial document and trust.
Disconnected workspaces remain visible but inert with actionable state, while
other workspaces and the sidebar remain usable: the desktop covers the workspace's
main area with one status card and its remedy, never banners over working
content. The workspace picker (recent workspaces, a folder on this device,
another computer, joining) opens over the shown workspace without leaving it. A deliberate stop offers Start;
a refused key offers pairing; a nested root identifies its containing workspace.
Window reconciliation shows a listed workspace or the welcome view and withdraws
requests belonging to a workspace that closed.

## 13. Several clients

### 13.1 The runtime owns the work

Every admitted client sees one workspace. Shared placement, settings, resource
operations and session changes are ordered by the runtime. Views, camera and
selection stay local. Nothing copies a repository merely to show it elsewhere.

### 13.2 Joining

After admission, receive document, settings and presence, then subscribe only to
needed sessions and resource streams. Page execution remains client-local. Joined
devices are visible alongside devices admitted by the machine's user.

### 13.3 Concurrency

Serialize writes per authority; allow independent work in parallel. Validate
file hashes and operation preconditions at commit time. Watchers detect writes
made outside Cate, including by agents and Git. Long-running work publishes
shared progress rather than holding client locks.

### 13.4 What clients receive

Document changes are ordered. Session subscriptions have snapshots and revisions.
Large diffs, files, history and images are fetched on demand. Resume by epoch and
sequence when retained history permits, otherwise replace with a fresh snapshot.
Release subscriptions and bound retained state when the last consumer leaves.

### 13.5 Optimistic updates

Apply document/settings edits locally, reconcile against confirmed changes and
reapply pending operations. Reject invalid edits visibly. Send drag geometry at
gesture completion; camera motion stays local. Resource work waits for runtime
acknowledgement. Preserve confirmed document edits until durable acknowledgement,
including recovery after a runtime restart loses its last debounced write.

### 13.6 Undo

Document undo stores each client's confirmed operations and conditional inverses
in bounded undo/redo stacks. Undo submits a new operation and skips fields
subsequently changed by others. It never undoes resource execution. Text undo is
participant-local within the collaborative buffer and cannot revert another
participant's concurrent edits.
After reconnect, a same-epoch snapshot may preserve layout history when the
client counter is unchanged. Missing local edits or a changed runtime epoch
invalidate the affected history when the client cannot recover the operations.
Canvas geometry inverses compare each changed coordinate and dimension against
its confirmed value at application time. Missing nodes and mismatched fields are
left alone. Redo captures the fields the inverse actually changed.
When a resize moves a leading edge, its origin and extent form one guarded
axis so that a concurrent edit cannot shift the opposite edge. The other
axis remains independent. Undo and redo preserve that guard.
Shared-border undo and redo use the same group guard as the original resize.
History retains the affected nodes and checks the adjacency observed at the
end of the operation. A stationary node that became adjacent during a resize
stays stationary during undo.
Split resize inverses compare the ordered children, axis and weights. Layout
history can restore geometry and placement from the same confirmed batch,
with separate guards for independent changes.
Title and relation inverses compare the confirmed values before restoring them.
A relation is restored only while both endpoints exist.
Panel move batches also retain conditional inverses. Their source and destination
dock roots are compared and restored together. A changed dock root invalidates
the batch inverse without changing panel resources or unrelated roots.
Closing panels of any kind can be reversed from retained document records, as
one step for one removal: a Canvas comes back with everything on it. The inverse
restores affected docks and available relations. It brings back records, not
work: a program that ran or text that was discarded stays gone, and a restored
terminal starts a new shell in the last known folder. An agent that still ran
at the close continues its session in the restored terminal; when that session
cannot be continued, the terminal starts a shell. Only a finished terminal
closed on its own, or in a window of such panels, also gets its final screen
back. Redo is a removal
without answers, so the runtime refuses it while a program runs or text is
unsaved. Undoing the creation of a panel that owns a resource is not offered.
Newer panel or dock changes can block undo and redo.
If the runtime rejects a terminal inverse because its close receipt is no
longer valid, the client reports the rejection and drops that history entry.
The document and other history entries are preserved.
Connected text undo submits an inverse for a confirmed change by the same
participant. The inverse has its own causal identity and can itself be reversed
for redo. An ambiguous overlap leaves the shared draft intact.

## 14. Access: the Cate API

The external router exposes version, panels, canvas placement, terminal, browser,
editor, agent and notification operations. UI capability calls and external API
handlers invoke the same domain/session operations. Methods declare read/control
access, targeting, timeout and formatting once; CLI help and parsing use that data.

The CLI reaches its runtime over the local endpoint with a per-PTY token naming
the calling panel. Caller connections can access only the API router. `cliEnabled`
turns the CLI on and `cliControlEnabled` allows control methods on top of it. A
method may declare an opt-in of its own, off by default, such as browser passwords.
These controls do not restrict programs already trusted as the OS user.
Tokens expire on PTY exit, panel removal or trust revocation.

Targeting resolves explicit ID/prefix, the caller's sticky target, placement group,
recent client focus and a unique eligible panel, to the limit each method declares.
No API call takes the person's client focus. Browser element IDs belong to fresh
observations and unique locators; there is no arbitrary page-code execution mode.
Editor APIs expose file/session operations, not a second editor-content protocol.

`cate serve` is a host launcher command: open/trust the root, enable the requested
network scope and show an invitation. It refuses to run from a Cate terminal,
where an agent must not silently share its host. Version/help and the engine's
serve/stdio bridge entry points are host commands, not workspace API methods.

## 15. Shells

The desktop shell boots the common core, renders panels/docks/canvas, supplies
windows, menus, drag/drop and OS ports, launches isolated browser hosts and owns
application updates and device storage. Cross-window dragging changes document
placement; a native drag image is transient. Capture and exported files use
scoped transfers rather than runtime filesystem shortcuts.

The mobile shell uses the same core with native views and lifecycle ports. It
renders supported panel types, agent chats, worktree and relation operations,
pairing, notifications and keep-awake controls. Its text/terminal presentation,
keyboard gestures and chat scrolling are native concerns. Preserve visible
anchors during pagination and resizes. Foreground/network changes trigger core
liveness checks; a notification extension uses device-protected keys to open pushes.
On a trusted mobile workspace, the keep-awake controls show the confirmed
manual mode, timed expiry, and automatic state from the runtime. A timed
request or cancellation uses the displayed revision on the active attachment.
The mobile shell discards late replies after attachment retirement.
After transport negotiation, a pending mobile scene attaches the shared
document and trust controllers through one control request router. A validated
initial projection and a resolved trust decision from the same runtime epoch
allow that exact open to enter workspace history. A superseded or closed scene
discards late responses.
The mobile Direct adapter uses the saved runtime pin and device identity for
negotiation, then opens document transfers on that same authenticated connection.
The committed scene keeps the shared projection when its transport is lost.
A newly negotiated attachment resumes from that projection, applies retained
changes, and observes trust again. A pending trust choice expires with its
attachment. Selecting another workspace or closing the scene retires its
workspace session.
Returning to the foreground or changing to an available route rechecks Direct
liveness for the current scene. A healthy attachment keeps its terminal view.
After a confirmed loss, the scene can reconnect through the same saved pairing.
The Direct attachment enforces the declared document and trust RPC
deadlines even while the peer remains connected but silent. A timeout
during document synchronization retires the attachment and preserves the
confirmed projection for reconnect. Expired resource cleanup keeps the
attachment. Trust expiry uses its existing exact-request
backoff and discards late replies.
The mobile panel list reads panel identity and kind from the confirmed
document through the current attachment. A committed scene retains its last
confirmed list while disconnected and applies catch-up from the replacement
attachment. Retired attachments cannot supply panel updates.
The iOS Worktrees view uses confirmed worktree identities, status and panel
bindings from its current attachment. Selecting a worktree filters the panel
list locally. A deleted worktree or replaced attachment clears that filter.
The iOS Relations view shows the endpoints of confirmed panel relations. Following a relation rechecks the observed record and the
visible Terminal destination under the current attachment and worktree
filter before opening the screen view. If that Terminal is already
displayed, recheck its exact view receipt and preserve the screen and draft.
Creating a relation explicitly selects two confirmed workspace panels and
binds the request to the displayed attachment and document revision. The
document owner validates the new identity, direction, and graph.
Removing a relation uses the displayed attachment, document revision, and
exact relation in a conditional edit to the shared graph. The row shows the
confirmed relation until the runtime acknowledges the removal. Removal
preserves both endpoint panels.
Mobile shows collaborators from the admitted presence stream and groups their
connections by device. The snapshot identifies the admitted local device
independently of publication. Mobile excludes that device's connections,
including overlap during reconnect. The current scene reports attention and the exact
terminal selection and keyboard focus. An attachment change clears the
collaborator list. A failed presence poll leaves the document and terminal
controllers connected.
Selecting a confirmed Terminal panel opens a read-only screen view for the
exact live session and terminal on that attachment. The mobile client uses
the shared catalog, screen cursor and bulk validation. Removing the panel
or replacing the attachment retires the view.
When the selected panel has no terminal yet, mobile retries read-only catalog
discovery with bounded backoff. It stops when the terminal appears, the
startup window expires, or the selection or attachment is retired.
An explicit text submission or terminal key uses the exact displayed cursor
and the shared terminal encoder and ordered control lane. Authority requires
a current trusted workspace and a writable terminal. Retiring the view
cancels its queued input.
The iOS native Paste control delivers text only after the user invokes it.
The shell revalidates the captured attachment, view and cursor after the
item provider returns. The shared encoder applies the selected terminal's
paste mode before queuing the bytes.
Terminal scrollback moves the selected mobile view through bounded retained
pages. The displayed cursor anchors each request. Input remains disabled
while scrolling and resumes after the live viewport is confirmed.
Wide terminal rows can be panned horizontally in the mobile view. This
changes local presentation while preserving the runtime grid and cursor.
An explicit mobile Copy Visible Output action captures the full confirmed
viewport through the shared terminal text service. The capture is bound to
the selected attachment and screen revision. Concealed cells contribute
blank space and soft wrap does not include rows beyond the viewport. The
native shell writes text after reconfirming the selected view and cursor.
Mobile terminal Find uses the shared literal search over the retained grid.
Only a result for the selected terminal and screen revision can move its
viewport. Concealed cells contribute blank space to search.
On iOS, a confirmed result highlights the visible part of its match in that
viewport revision. The mobile bridge projects cells into the same text used
for display. The native view applies the highlight only to that frame and
clears it when the result retires.
Cancel Search retires the exact active search or deferred capacity retry
while preserving the current query and viewport.
The trusted mobile workspace can open a Conversation for its
selected terminal. The shared client binds the conversation to the current
attachment and terminal resource. It observes recent messages and loads
older pages through an explicit action. The native view preserves the
visible message anchor when pages are prepended. Closing, trust loss,
terminal replacement, or attachment retirement clears the conversation.
The terminal screen subscription pauses during Conversation and is
rediscovered when the view returns to Terminal.
The mobile Conversation composer submits plain text to the selected
terminal's existing prompt queue. It confirms acceptance through the exact
queue mutation receipt. A failed or uncertain submission keeps the draft
available in the current conversation. Retiring that conversation clears
the composer and its local request state.
Conversation also displays the selected terminal's confirmed queue. An
explicit Withdraw action requires a queued or failed item and the displayed
queue revision. The matching runtime receipt confirms the withdrawal.
An Edit action requires a queued item at the displayed generation and
revision. It updates the text of that item and preserves its attachments,
position, and the separate composer draft.
Conversation can request Interrupt for the selected terminal while the
confirmed provider activity shows an active turn. The action binds the
attachment and displayed conversation generation and version. The runtime
revalidates the exact terminal resource and current turn before sending the
provider's interrupt sequence. Its acknowledgement confirms the request.
Provider activity reports when the turn ends. An uncertain request is never
replayed, and retiring the conversation clears its local receipt.
Resume Agent requires an exited terminal whose final screen and current
catalog confirm the same resumable resource. The trusted mobile client
uses the existing resume operation with that screen cursor. It retains the
final output during the request and after a failure. A confirmed replacement
returns the same selected panel to live terminal output. Retiring the
selection discards local observation of the attempt.
Continue in Shell uses the same selected-terminal scope for an eligible
command exit at the live position. Mobile keeps the final frame during
the request and verifies the returned resource against the session catalog.
An uncertain result permits an explicit retry of the exact request only
while the same attachment and exit remain selected.
The device shell stores mobile pairing records in its injected private
store. A record binds the workspace scope and device public key to the
saved runtime pin. Mobile and desktop redeem portable Direct invitations
through the same pinned TLS proof. The mobile bridge returns the workspace
scope and pins for storage only after the runtime acknowledges the grant.
Before redemption, the mobile shell compares the invitation's public
binding with the saved runtime pin for that scope and asks for explicit
confirmation. Publishing the acknowledgement requires the saved pairing
to still match the record observed before redemption.
An admitted client can ask the runtime for its canonical workspace folder
before choosing trust. The response identifies only that workspace and
does not grant file access. Mobile uses it to build the scene's location
without taking a folder from the invitation or an out-of-band setting.
Local cleanup removes the selected saved publication and preserves
subsequent pairings. A versioned history checkpoint records recency and
sidebar order. Welcome enumerates the shell's private pairing records for
the current device. It opens a row with that exact saved publication and
uses a stable history identity for each workspace scope. Scene ownership,
live attachments, and observed trust are reestablished through the normal
opening flow.
Mobile browser adapters supply the same loopback and origin guarantees before
declaring the corresponding feature.

Every shell provides the UI decision port, device storage and declared features.
No workspace business operation is implemented through shell-specific IPC.

## 16. Persistence

| Scope | Contents and writer |
| --- | --- |
| Workspace data | Runtime document, sessions, buffers, settings, secrets, devices, push, trust, grants, browser records, skills sources, agents, logs and artifacts |
| Project `.cate/` | Runtime-published skill manifests/mirrors, temporary files and worktree checkouts |
| Installed builds | Immutable engine/CLI/assets per build; installer publishes a completion marker last |
| Device data | Shell-owned settings, workspace list/history, runtime pins, device key, window/UI state, website profiles, update recovery and diagnostics |

Configuration and structure are hand-editable JSON with one writer, atomic
replacement and external-edit validation. Sync secret material durably before
acknowledging security changes. Quarantine corrupt state and publish a retained
warning. Buffers, provider transcripts, logs, downloads and browser storage keep
their own formats and explicit retention policies. Removed sessions are retained
for bounded undo recovery, then pruned.

## 17. Module map

Keep the logical layers and ownership in section 3 independent of language and UI
toolkit. The implementation's physical directories and crate dependency graph
are defined in [the implementation design](rust-rewrite.md#code-organization).

Each feature has pure contracts, an owning implementation and client-facing
behavior where needed. Central registries list panel definitions, capability/API
metadata, settings and actions exactly once. Only composition roots register
implementations and connect higher-layer ports.

The protocol owns the Direct invitation encoding and the device-key text form
used in access lists. Its base64 dependency is a deterministic codec with no
workspace access or native I/O. TLS, private storage, and clipboard operations
belong to the owning transport, runtime, and shell.

## 18. Verification and operations

Audit advisory and source policy over the complete dependency lock graph. Check
licenses and duplicate versions separately for every advertised release target,
and for an explicitly selected build target. Target-specific dependency branches
that cannot coexist in one artifact must not be merged for those checks. Keep the
same deny rules for every target; missing target configuration fails verification.

Verify architecture boundaries, complete registries, safe close guards and single
state authority. Run the same behavioral scenarios through local sockets,
machine bridges, direct network and relays. Test multi-client convergence,
reconnect, persisted acknowledgements, dirty conflicts, revoked trust and keys,
malicious rendezvous/relay peers and bounded slow-consumer behavior.

Validate real PTYs and provider workflows, native input/IME/accessibility, browser
routing and automation, PDF rendering, package installation and update recovery
on supported platforms. Keep correctness, physical input and presentation checks
separate from resource measurements. Whole-application measurements include
runtimes, browser children and retained GPU resources.

Every process emits bounded structured diagnostics with build, runtime epoch,
operation and resource correlation. Shells own crash reports and an allowlisted
usage-event channel. Exclude credentials, workspace contents and full browsing
URLs; scrub user paths. Telemetry delivery and crash flushing are bounded and
cannot delay workspace work or process shutdown. Persist delivery queues only
with explicit size and retention limits.

[The implementation test plan](rust-rewrite.md#test-system) defines suites,
fixtures and release gates. Operational setup, exact API references, theme data,
provider-specific instructions and historical experiments live outside this
architecture document and must conform to it.
