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

### OpenCode transcript storage

The Unix engine pins `rusqlite 0.42.0` and its bundled SQLite 3.54.1 through
`libsqlite3-sys 0.40.0`. Cargo.lock records archive digests for both crates and
their newly resolved dependencies. Their upstream notices and SQLite's public
domain notice are retained under `docs/licenses/`.

The host launch profile supplies `OPENCODE_DB`. Cate opens the database and its
WAL index read-only and reads one SQLite snapshot per request. Bound queries
use [OpenCode's indexed timestamp and message ID order][opencode-v1-page] for
legacy messages and sequence order for projected messages. Workspace binding
uses the authenticated session ID and the top-level session's directory.
The same verified snapshot can supply a bounded session title for the
Conversation heading. A title-only read lets the runtime update the
automatic caption on a terminal without loading its messages.

Durable OpenCode resume records the configured database's file and directory
identities and a fingerprint of the authenticated top-level session ID,
workspace path, and creation time. The runtime rechecks that evidence before
restoring the terminal and again before launching OpenCode with `--session`.
SQLite's main file and WAL stamps must remain stable across the observation.
A cleanly checkpointed WAL-mode database can be read without creating
sidecars. Conversation paging uses the same checkpoint validation as resume
and preserves its cursor across the transition from a live WAL. Existing
terminal incarnation, trust, and operation fences apply.
OpenCode creates the next resume record after fresh authenticated activity
in the resumed process. Database reads use the existing path-based SQLite
access with file and sidecar observations before and after the query.

The terminal Conversation toolbar can query OpenCode usage through the same
live RPC as Codex and Claude Code. Compatibility 149 enables the action for
OpenCode. The runtime checks the authenticated database and top-level session
and reads completed model steps from the same SQLite snapshot. The reader
uses assistant message usage for entries without step records. A changed
database or WAL restarts the bounded scan and replaces prior totals because
OpenCode can update or remove existing records.

Compatibility 150 adds OpenCode to workspace Usage. Its historical reader
uses the same token normalization as the live reader. Discovery admits
top-level sessions from the primary checkout and verified linked
checkouts. The continuation keeps one database and WAL image through the
final checkout verification. Refresh opens a new image.

[opencode-v1-page]: https://github.com/anomalyco/opencode/blob/v1.18.30/packages/opencode/src/session/message-v2.ts#L402-L442

### Desktop conversation view

Conversation opens from a terminal pane and binds to the displayed runtime
epoch, panel session and terminal. The desktop drives one active conversation
feed per workspace connection alongside its other requests. Load Older
cancels the live poll and uses the exact current page cursor. The terminal
screen subscription closes while its transcript is displayed. Returning to the
terminal, changing terminal identity, losing trust or disconnecting retires
the request and clears the displayed conversation. Existing client limits
bound retained pages and message text.

The sidebar's running agent threads read a one-line activity from their own
conversation watches (`AgentThreadWatches`): at most four, only while the
sidebar shows them, each retired when its thread stops running or hides. The
runtime keeps six conversation feeds per connection. Each feed numbers its
revisions in its own range, so `after` names the feed that issued it; any
other poll gets a snapshot from a free feed. A seventh concurrent poll still
fails with Conflict, and a refused watch shows no activity.

Compatibility 217 adds `agent.hookTrust` for one live agent terminal. For a
Codex agent launched with Cate's hooks the runtime runs `codex app-server`
(`initialize`, `hooks/list` for the agent's checkout) with the agent's launch
environment minus Cate's own `CATE_*` variables, the limits probe's deadline
and output bound, and nothing trusted or started. Only Cate's hooks in that
checkout's `.codex/hooks.json` count: any untrusted or modified one answers
`approvalRequired`, all enabled and trusted or managed ones `trusted`,
anything else `unknown`; other agents answer `unknown`. One read per
connection at a time; a second gets Conflict. The desktop asks for each
current silent Codex agent (status Unknown, Codex hooks not off), one at a
time and again every 15 seconds, and the thread reads "Hooks need approval"
with legacy's hint to review them in Codex's `/hooks`.

### Desktop prompt queue

Compatibility 133 adds exact terminal prompt reads, polling and mutations.
Requests bind the runtime epoch, panel session and native terminal identity.
The runtime checks that resource under the queue owner's lock before reading
or changing the revision. Replacing a terminal invalidates requests for its
predecessor even when the session slot and queue revision coincide.

The desktop terminal's Prompt Queue view uses the same runtime queue as the
CLI and agent API. It displays the confirmed state and supports enqueue,
editing queued items, and withdrawing queued or failed items. The composer
clears only after the corresponding mutation receipt. A conflict or timeout
keeps the draft available for review and refresh.

After a Pi submission times out, an authenticated start consumes the failed
head only if Pi reports the matching prompt text. A different manual turn
leaves the failed head and its queued successor in place.

Compatibility 151 adds text attachments to the Codex composer, and
compatibility 152 enables them for Claude Code. Enter one checkout-relative
path per line. A queued prompt owns up to four private snapshots of 32 KiB
each, and editing the prompt preserves those snapshots. Codex and Claude
Code receive generated paths when the authenticated submit text matches
the queued prompt. On the same match, the runtime reads Pi's snapshots
through their retained file descriptors. Pi adds each as a transient user
text part in its model context. The active turn owns the files
until it finishes. A failed queue head keeps its files until withdrawal
or terminal teardown.
Compatibility 154 lets the local composer offer a native multi-file picker
when the exact terminal queue reports its verified checkout path. Picker
results are admitted only to the same composer and checkout. Files enter the
editable list as checkout-relative paths and use the ordinary runtime capture
when the prompt is queued.
Accepted snapshots have an ownership receipt for the stage and each staged
file. Startup recovery runs after acquiring the workspace writer lease and
reclaims receipt-backed files that still match their captured identities.
Incomplete or changed stages stay available for review.

### Claude Code resume

Claude Code resume requires an authenticated turn-start, turn-end or
permission-wait event with a transcript bound to its workspace and canonical
session UUID. SessionStart alone cannot publish a resume record. The runtime
checks the bounded transcript prefix and file identity again before restoring
or relaunching the exact terminal session. Claude Code can report the turn
before its transcript or first prompt record reaches the file. The runtime
then retries the same verified source for 30 seconds, on each process tick
and on each usage request.

### Claude Code interrupts

Claude Code sends no hook when Escape interrupts a turn. After it has
streamed part of an answer, it appends a user record whose text starts with
`[Request interrupted by user` (with `interruptedMessageId`) to the session
transcript. From each authenticated turn start, the runtime reads only the
complete records appended to that pinned transcript. A top-level record of
the same session with no prompt source and that marker ends the turn as
interrupted, and the prompt queue advances. A replaced or truncated file is
never a witness. Escape before any answer restores the draft and writes no
marker; the turn and queue stay held until the next authenticated event.
Kiro reports neither a hook nor a marker for Ctrl-C, so the runtime ends a
hook-proven Kiro turn on the Ctrl-C written to its PTY. Enter written to an
agent PTY resumes a turn waiting for approval.

### Confined file read dependency review, 2026-11-19

The Unix foundation pins `cap-std =3.4.6` without default features, resolving
`cap-primitives 3.4.6`. This is the patched maintenance release named in the
[upstream confinement advisory](https://github.com/sunfishcode/cap-std/security/advisories/GHSA-hp8f-xmx4-4qrg).
The published manifests, Unix resolver and trailing-slash handling, file options,
platform dependencies and compiler feature-detection build scripts were reviewed.
The [upstream project](https://github.com/sunfishcode/cap-std) provides maintained
capability-based filesystem primitives used by Wasmtime. The selected build is
Rust-only and uses the workspace's existing Rustix version; it adds no native SDK.
This review does not claim a complete independent audit of upstream unsafe code.

The ten new Unix dependency identities are `cap-std 3.4.6`, `cap-primitives 3.4.6`,
`ambient-authority 0.0.2`, `fs-set-times 0.20.3`, `io-extras 0.18.4`,
`io-lifetimes 2.0.4`, `ipnet 2.12.2`, `maybe-owned 0.3.4`, `once_cell 1.21.4`
and Linux-only `rustix-linux-procfs 0.1.1`. MIT is elected for each, with unmodified
notices retained as `docs/licenses/<package>-<version>-LICENSE-MIT`. Cargo.lock
pins archive digests. `reports/file-access-dependency-review.json` records source
URLs and notice digests. The lock also retains Windows-only metadata dependencies
of this Unix-only subtree; they are absent from every selected artifact graph.
No license allowance, duplicate-version skip or advisory ignore was added.
Release packaging must retain compiled dependency notices; the full distribution
inventory remains pending.

`ConfinedDirectory` opens one caller-authorized canonical root as a descriptor.
Reads stay relative to that capability, retain native names, reject explicit
parent traversal and special files, and enforce a caller-provided byte limit.
Relative symlinks may resolve inside the root; absolute symlinks, even pointing
inside, fail closed. Root identity is checked before and after reads; changed
file size/timestamps fail rather than publishing an apparently stable result.
These checks do not provide an atomic filesystem snapshot against arbitrary
concurrent writers. Reads are synchronous and require a bounded blocking worker.
The primitive does not grant access, expose its handle or implement a runtime RPC.

Five native tests cover bounds/Unicode and native-byte OS behavior, direct and
indirect trailing-slash escape regressions, stale roots, FIFO/directory refusal
and concurrent link replacement. APFS on the current macOS host rejects creation
of the invalid UTF-8 name; that case verifies an error without lossy substitution,
while Linux can exercise an actual non-UTF-8 file. Linux/iOS execution and Windows
file capabilities remain unverified. Runtime admission is composed below;
worktree/grant scopes, range reads, writes, shared buffers and watches remain
pending. Paginated directory primitives and runtime composition are described below.

### Admitted runtime file reads, native compatibility 12

The local runtime opens one file owner for its canonical workspace root during
startup. `files.read` is a workspace-scoped typed method returning a `BulkHandle`
for raw file bytes; it never encodes file contents as JSON. `files.release` revokes
a handle owned by the same control session. Document and file methods share one
admitted `BulkSession`, its two-resource/24 MiB budget, expiry and disconnect
revocation. Dedicated download streams still require the admitted device and
exact descriptor/ticket. Pending, recovery-only and incompatible peers cannot
start file work. Safe reads do not execute content or imply workspace trust.

A read carries a positive connection-local read ID, an explicitly encoded runtime
path and a caller-selected limit from zero through 8 MiB. Paths use UTF-8, Unix
bytes or Windows UTF-16 without client-local path interpretation; the current
Unix owner rejects Windows encoding. Paths have at most 4096 encoded units.
The native confined-directory adapter rejects traversal, absolute paths, absolute
symlinks, special files and changed roots. Relative links inside the root work.
File size/timestamp changes during capture reject the result; this is not an
atomic filesystem snapshot or a shared editor buffer.

One read may be pending per control session. The latest successful capture and
its exact request are retained. An exact retry returns the same immutable bytes
and handle even after disk changes. Changed or retired IDs conflict; release,
expiry and a newer successful capture retire the previous one. Failed requests
consume no read ID. Clients release a capture after downloading; when another
resource already fills the session budget, a replacement requires releasing the
previous handle first. New resource publication never exceeds the common budget.

The existing four-worker capture semaphore covers file I/O and hashing, including
canceled RPCs. Native work retains its permit, root descriptor and runtime lease
until it actually exits. A dropped waiter revokes an unobserved publication;
shutdown freezes publication, stops transfers and drains actual workers. This
uses no detached filesystem service or unbounded queue. Private worker fixtures
verify cancellation/late-result accounting, not admission. Three native socket
tests exercise real runtime composition, large binary downloads, retry/release,
peer scope and device isolation, disconnect revocation, confined paths and stale
roots. A protocol test checks bounds, strict contracts and native encoding.

Only the configured root is readable. Registered worktree/grant integration,
range reads, writes and persistent editor buffers remain pending. Client reads
and runtime directory browsing are described below. Linux/iOS execution and Windows native
file access remain unverified; native application surfaces remain unfinished.

### Client file read composition

The portable `FileConnection` owns one active read, one result and one cleanup
handle. Construction performs no I/O. Callers supply a runtime `FilePath`; no
client filesystem path conversion occurs. Each attachment has a checked
monotonic generation; stale replies and transfer completions cannot install
content. The controller validates grant length against the requested bound and
independently verifies length and SHA-256 before returning owned `FileBytes`.
Content and result types deliberately have no Debug implementation.

`LocalDocumentSession` composes file requests on the existing control connection
with document and optional presence requests. All three controllers share one
bounded wire-ID router and writer. File downloads use the same native dedicated
bulk implementation as document snapshots, with an 8 MiB cap, 30-second total
and five-second idle limit. The actual transfer future remains owned by the
session across canceled `step` calls. Explicit file cancellation drops a known
transfer and orders release before another capture can start. Cancellation before
a grant keeps resolving the same read ID until its ticket can be released, or
bounded deadlines force disconnect; it never abandons an unknown capture.

Read and release requests permit three attempts. Retry control IDs change while
the logical read ID and exact payload remain fixed. Retired responses are ignored.
A file RPC deadline does not expire the document projection; exhaustion closes
the transport to revoke uncertain resources. Operation rejection and download
failure become typed file results, followed by release when a handle is known.
Malformed replies and independently detected corrupt content fail the transport.
Fatal controller errors require its adapter to disconnect. Reconnect retains no
file read intent and does not automatically fetch old paths. Disconnect invalidates
unconsumed successful captures; callers owning a taken capture can identify its
attachment and treat it as immutable historical data. This does not replace
shared editor buffer/conflict semantics.

`LocalReconnectSession` exposes explicit read, cancel and result operations. File
reads do not delay document/presence readiness. Tests include four pure state
and integrity cases, two native socket tests for transfer cancellation and late
responses across a declared deadline, and an actual engine-process test combining
binary reads with document persistence, presence, release, missing-file rejection
and explicit fresh reads after reconnect. Native fixture transports test adapter
behavior; they do not substitute for the actual engine admission tests above.
Native application file views, browsing, multi-file editor buffers, save/conflict
handling and non-Unix adapters remain pending.

### Paginated runtime directories, native compatibility 13

`files.list` and `files.closeListing` extend the admitted file service with one
connection-owned directory cursor and one cached page. A list request names a
positive listing ID, a runtime-encoded relative path (`.` for the root), and
`after: null` to start or the preceding page number to continue. Each native page
contains at most 128 entries and 32 KiB of native name bytes; iteration examines
at most one additional lookahead entry. The total directory size is not capped
or scanned in advance. Native enumeration order is retained. Entry types report
file, directory, symlink or other without following entry symlinks. Names use
native Unix bytes, including backslashes, with no lossy conversion or ambient
absolute paths. `FilePath::join_name` converts a discovered name to a scoped
runtime path using its declared encoding, not the client's OS.

The foundation cursor shares its root capability, retains its opened directory
and iterator, and verifies root identity plus the current directory's identity,
mtime and ctime before and after each page. Moving the directory outside scope,
replacing a path/symlink or changing directory entries rejects continuation.
Clients must restart and reconcile; the checks do not promise an atomic snapshot
against arbitrary concurrent filesystem writers. Explicit parent traversal and
outside-root links remain refused. Symlink entries may be displayed even when
their targets cannot be opened.

Page numbers increase within a listing. Only the latest exact request/page is
retryable; mismatched, skipped or retired cursors fail. Starting a newer listing
retires the old cursor after a successful first page. Failed starts consume no
listing ID and preserve the prior cursor. Completion closes native iteration
while retaining the final page for retries. Explicit close retires both cursor
and cache; compatibility 14 also fences queued work for that ID and older IDs,
even when close returns false because no cursor has opened yet. Disconnect
retires the entire session. Cursors do not have a detached
expiry task: retention is bounded to one per control session and the existing
64-session limit, plus actual bounded workers finishing after cancellation.
Directory cursors and their small page cache are separate from the two-resource
bulk-payload budget.

Listing/open/close work uses the existing four-worker capture permits. Native
iteration and page-cache publication occur in the same worker, so cancellation
after advancement cannot skip a page on retry. Jobs retain actual runtime/session
leases and are drained by resource shutdown. Closed sessions cannot publish late
pages. Page serialization is bounded and checked against the full control frame;
no binary publication or whole-directory allocation is needed.

Two foundation tests cover count/name bounds, complete enumeration, symlink
classification and authority changes. A pure protocol test covers native joining,
strict fields and bounded inline responses. Two admitted native socket tests walk
more than a thousand entries, retry/close pages, read a discovered path and verify
peer scope, reconnect isolation, directory changes and stale roots. Separate
private cache/worker fixtures verify cancellation recovery and endpoint/permit
drain; they are not device-admission evidence. The client controller is composed below. Native file tree/dialogs,
sorting/filtering, watches, grants and write/buffer semantics remain pending. Non-Unix native directory execution is unverified.

### Directory client composition and fenced close, native compatibility 14

The portable `DirectoryConnection` retains one current page, one active cursor
and one latest queued navigation intent. Callers explicitly consume a page and
request the next; no whole-directory allocation or automatic prefetch is hidden
inside the controller. Pages must have the exact listing ID and next page number,
bounded unique native names and a valid completion marker before publication.
The view receives its requested runtime path and a checked attachment generation,
so a discovered name can be joined with `FilePath::join_name` and opened through
the same runtime's file service. Malformed or obsolete responses cannot restore
a retired view.

Navigation cancels the previous list RPC, orders close of its known listing ID,
and starts only the latest requested path after close acknowledgement. Closing
an unopened ID now advances the runtime's retirement high-water mark: a queued
worker cannot subsequently open that ID or older work. The boolean close reply
says whether it matched the cached listing, not whether the ID remains reusable.
Closing an older ID cannot affect a newer active listing. This uses one checked
integer rather than an unbounded set of tombstones. The original behavior was
reproduced in `reports/directory-client-close-reproduction.log`: close returned
false, then delayed work successfully opened the same ID. The regression now
requires Gone and is also exercised through an admitted native RPC fixture.

List and close operations allow three attempts; retries preserve exact listing,
path and page parameters while allocating new control request IDs. A close that
encounters a still-running worker can retry Conflict. Deadline or uncertain
cleanup exhaustion disconnects the transport to retire resources. Ordinary list
rejections become typed directory failures and retire the cursor without losing
the document projection. A changed directory requires an explicit fresh open;
old pages are not silently appended to a new listing. Disconnect clears pages,
cursors and navigation intent, and reports the interrupted visible request.
Reconnect does not automatically revisit paths.

The native document session and reconnect driver expose open, next-page, close,
page and failure operations. Directory, file, document and optional presence
controllers share the existing bounded wire-ID router and writer. Directory
RPC deadlines remain separate from document liveness; directory loading does
not delay document/presence readiness. No extra control socket or native task is
created by enabling the passive controller.

Four pure tests cover demand, page validation, rapid navigation, exact retries,
cleanup and stale generations. Two native socket tests verify cancellation/close
ordering, late replies and declared directory deadlines. An actual engine-process
test discovers a folder, walks three pages, reads a file, persists a document edit,
publishes presence on the same control connection, rejects a changed-directory
continuation and requires explicit fresh intent after reconnect. The native close
regression is a separate test. These do not verify a native file view, dialog,
physical input, remote transport or non-Unix execution. Those integrations and
sorting/filtering, grants, watches and editor buffers remain pending.

### Shared trust decisions, native compatibility 15

The Unix local runtime opens one trust decision owner per endpoint epoch before
serving clients. Missing state is unresolved and untrusted. A strict owner-private
`trust.json` (format 1, at most 4096 bytes) records an explicit trusted or untrusted
choice. Invalid schemas, duplicate fields, oversized/unsafe files and symlinks fail
startup without quarantine, replacement or a default grant. The runtime's injected
data namespace and endpoint lease supply writer isolation; a second authority in
the same epoch is refused even after shutdown.

`trust.snapshot`, `trust.change` and `trust.poll` are typed workspace-scoped
methods. Public/version-only and incompatible peers cannot change decisions.
Snapshots include the runtime epoch, an observation revision, `trusted`, `decided`
and Ready/Changing/Blocked/Stopped health. Only Ready, decided snapshots can report
trusted. A missing record has decided=false; explicitly choosing untrusted writes
a record and survives restart. Revisions describe this epoch's observations, not
persistent document sequence numbers. Restart restores the choice with a fresh
epoch, so old compare-and-set requests cannot change the new owner.

Changes carry the exact expected trust cursor. The owner verifies disk evidence,
publishes Changing with trusted=false, stops and reaps registered native children,
durably saves through `JsonStore`, then
publishes Ready and acknowledges. It never publishes a pending grant. One exact
last decision request/reply is cached for idempotent retries; conflicting cursors
are rejected rather than silently rebased. Storage failures and external semantic
edits permanently block the current owner and clear its observed trusted flag.
Raw-byte publication conflicts also block without a durable acknowledgement.
Failed revocation is not reported as durably completed: the last disk record may
remain unchanged and startup revalidates whatever record actually exists.
Observation exhaustion blocks without wrapping or reporting a trusted state.

Snapshot requests verify current disk evidence, including cached/no-op updates.
Polling coalesces in-memory changes and has a 25-second idle response, with one
pending poll per control service. It is not a filesystem watcher; external edits
are detected by explicit verified snapshots and changes. Native security I/O has
one immediately admitted worker, with no unbounded queue. Cancellation retains the
actual worker's permit and runtime lease. Shutdown stops publication/admission,
wakes observers and drains actual I/O before allowing teardown. Invalid state and
publication failures remain visible as Blocked; stopped handles cannot grant.

Five admitted native tests cover shared decisions and retries, persisted grants
and refusals, restart epochs, peer scope, external edits, publication conflicts
and invalid startup evidence. Private tests cover actual canceled-I/O accounting
and revision exhaustion. A pure protocol test covers strict inputs and valid
health/decision combinations. Safe document/file reads remain separate.

`TrustHandle::current` remains observation, not an execution permit. Registered
native child starts use the serialized execution port described below. Repository,
search, skill and executable-preview owners, native prompts, API token invalidation
and full process-tree containment remain pending. Non-Unix native trust persistence
is unverified.

### Registered trusted native children

`TrustHandle::start_process` verifies persisted trust evidence and requires an
explicit Ready grant on the same single native worker and state lock used by
trust changes. It checks the canonical workspace root's device/inode identity
before spawning. Missing or replaced roots block the authority and stop existing
registered children. The command port accepts an absolute executable, bounded
native arguments and an explicit environment; it clears inherited environment,
uses the workspace as cwd, supplies null stdio and creates a Unix process group.
This is an engine composition port, with no new wire method or compatibility
change. It does not provide a filesystem sandbox or prevent external filesystem
changes racing native command startup.

The registry owns each actual `Child` until `wait` or `try_wait` confirms exit.
Checked IDs never wrap or reuse, and at most 64 entries include retained exit
receipts. A `TrustedProcess` lease requests stop on drop; dropping an unobserved
start result also requests stop. A request is not exit evidence. The runtime
reaper performs native cleanup and releases activity only after reaping. Explicit
result consumption cannot forget a live child. Cached status remains available
after shutdown without probing or signaling a reaped PID.

A trust transition publishes Changing, signals registered child groups and joins
the directly owned children before saving the decision and acknowledging Ready.
Cleanup errors block trust and prevent a successful decision acknowledgement.
Revocation from an admitted RPC uses the same owner as in-process starts. Shutdown
stops admission and joins registered children on the native worker. Emergency owner
drop synchronously attempts kill/wait, which may block; it is not a bounded-latency
or crash-cleanup guarantee. Group signaling assists ordinary descendants while
the leader PID is still owned; it is best-effort and a refused group signal is
not direct-child exit evidence. Successful direct-child kill/wait is required.
This does not contain or join arbitrary daemonized descendants. Full process-tree revocation and token invalidation remain pending.

Registered active children retain an otherwise idle runtime after clients leave.
Idle shutdown checks child activity and freezes process admission on the same
serialized owner before closing client admission. If a client wins that race,
process admission resumes. Canceled async callers do not release an actual native
worker or endpoint lease early.

Eight native tests spawn isolated fixture children and cover denied/invalid starts,
start/revoke ordering, actual exit evidence before acknowledgement, natural exits,
abandoned start results, receipt capacity, shutdown and emergency drop, idle
retention, changed/missing roots, edited trust evidence and admitted RPC revocation.
The ignored child entry is executed by these parent tests. Native PTY ports are
composed below. Terminal/agent resources, process RPCs, native prompts, descendant
containment and engine-crash cleanup remain pending. Native execution beyond this
macOS host remains unverified.

### Client trust resolution

`TrustConnection` is a portable observer/decision controller with one observed
snapshot, one pending explicit choice, at most one observation RPC and one change
RPC, and one retry timer effect. It never reads native state or grants execution
permission. Ready snapshots distinguish AwaitingDecision, explicit Untrusted and
Trusted. Changing, Blocked, Stopped and disconnected states cannot resolve an
interactive workspace open. Each attachment binds one runtime epoch, including
across explicit refresh; invalid health/decision combinations and contradictory
same-revision snapshots are rejected before publication.

A choice retains the exact expected cursor until it succeeds or fails. Conflicts
produce a typed result and fresh verified observation, never an automatic rebase
or repeated grant against the new cursor. A newer observed revocation wins over
an older acknowledgement: a decision result is a historical receipt, while the
current snapshot controls displayed state. Terminal authority observations retire
pending choices. Disconnect clears observation and intent; reconnect queries the
actual decision and does not replay the user's previous choice.

Busy responses use bounded exponential backoff (100 ms through 6.4 seconds,
eight capacity failures maximum), with one generation-tagged timer. Deadline
retries are limited to three failures and preserve exact parameters. The native
session owns the absolute timer deadline across canceled `step` calls; stale
callbacks cannot release a newer wait. The shared writer queues at most 24
outbound effects, while the wire router retains its existing 16 pending-route
bound. This accommodates cancellation effects across document, presence, files,
directories and trust without unbounded queues.

`LocalDocumentSession::enable_trust` supports read-only transport compositions;
raw sessions without it never report `workspace_ready`. The actual workspace-open
path enables trust observation automatically. `workspace_ready` requires a live
document, any enabled presence projection, an epoch-matching resolved trust
choice and no pending choice. Native decision submission waits for the initial
document and matching trust epoch. Both an explicit refusal and a grant resolve
opening; untrusted views still have only safe behavior. Client readiness is not a
runtime execution permit. The reconnect driver exposes explicit choice, refresh
and result operations and remains synchronizing while the decision is unresolved.
No native UI or default path silently chooses to trust a workspace.

Four pure tests cover explicit decisions, newer observations versus old receipts,
conflicts, reconnect, bounded backoff/timers and invalid epochs/states. Three native
socket tests cover readiness after refusal, a real retry timer and cross-projection
epoch rejection. An actual engine-process test composes two trust clients with
document persistence, presence, file reads and directory browsing, observes shared
grant/revocation and verifies reconnect without replay. Existing actual workspace
boot fixtures now explicitly choose untrusted when they need a resolved fixture
workspace. These client tests do not render a prompt or verify native input,
process/token revocation or non-Unix adapters. Registered child starts and joined
cleanup have separate native coverage above; token and UI integration remain pending.

### Native identity dependency review, 2026-11-18

Device identities use the architecture-required AWS-LC provider through
`aws-lc-rs =1.19.0`, with only `alloc` and `non-fips`, resolving `aws-lc-sys
0.47.0`. The [upstream release](https://github.com/aws/aws-lc-rs/releases/tag/v1.19.0)
and exact published crate contents were reviewed. An isolated native probe
created/restored PKCS#8 keys, signed a challenge and verified it. The original
policy audit passed advisories, duplicate-version bans and sources; licenses
required ISC and BSD-3-Clause in these two packages. Those exact package versions
receive scoped license allowances after retaining their full license notices,
including Fiat Crypto's notice, under `docs/licenses/`. Other packages keep the
original allowlist; no advisory ignore or duplicate-version skip is added.
The combined workspace graph required unifying the existing OS-entropy adapter
with build tooling on `getrandom =0.4.3`; its narrow `fill_random` port now uses
the reviewed `getrandom::fill` API. Native runtime-epoch/restart tests still
exercise that port.
AWS-LC's composite license elects the already-allowed Apache-2.0/MIT alternatives
where available; ISC and BSD-3-Clause preserve their copyright/permission and
non-endorsement notices. This is a dependency review, not a FIPS-validation claim.
The package archive digests are recorded in Cargo.lock; the review/probe and
notice digests are retained in `reports/identity-audit-*.log` and
`reports/identity-audit-summary.json`. Release packaging must include these
notices with the rest of the dependency distribution inventory.

Retained notice digests (SHA-256):

| Notice | SHA-256 |
| --- | --- |
| `docs/licenses/aws-lc-rs-1.19.0-LICENSE` | `b50b376e7d24a0598488b730c3034ffcd0b58dd36c0913a24b9903a3cfd04bf7` |
| `docs/licenses/aws-lc-sys-0.47.0-LICENSE` | `728536b4160e051f86d7c9c388f704866b3d512cd7df97ac3516c65279523c4e` |
| `docs/licenses/aws-lc-sys-0.47.0-FIAT-LICENSE` | `43e358d7b6eb109d0f51f7b3a090fd82607965767c25fadee39e922475de2061` |

Native key primitives now live behind foundation's narrow signing interface.
The Unix desktop owns `DeviceIdentity::open` with an injected directory, a short
exclusive creation lease and strict bounded identity JSON. A new key is returned
only after file/directory sync; a persistent creation inode distinguishes first
initialization from a missing established key. Invalid/mismatched key material,
unknown formats and incomplete creation fail without regeneration or quarantine.
Public identity bytes are canonical Ed25519 SubjectPublicKeyInfo DER; private
material uses PKCS#8 and redacted debug types, with owned serialized bytes cleared
on drop. Foundation exports the unchanged `cate-device-v1` SHA-256 identity
function so engine registration and document ClientId use exactly the same key
identity. No wire compatibility bump is needed. RFC 8032 vectors verify signing
and canonical-public-key handling. The real process-crash scenario uses persisted
native identities across its four clients, while network TLS possession proofs,
key rotation/recovery UX, Windows ACL storage and native app boot remain pending.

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
`editor_settings` own their pages' inputs). A view
that needs a new settings page adds a `SettingsPage` with its search keywords.
To open a page from a canvas or panel (legacy `openSettings(id)`), dispatch
`window.dispatch_action(Box::new(shell::OpenSettingsPage(SettingsPage::Providers)), cx)`
(Hooks off and "Set up agents" go to `Providers`, the first Agents page); the
shell's root handles it while a workspace shows. The sidebar width and the
version whose What's New was read are this device's `ui-state.json`. For
input-free screenshots, `cargo xtask dev --native --fresh --trust` trusts only
the run's disposable project, and under development control
`CATE_DESKTOP_DEV_SHOW=settings:<page>|palette|whats-new` opens that view once
the workspace shows.

### Native dependency evaluation, 2026-11-18

An isolated, non-shipping evaluation under `target/native-audit/` resolved
[GPUI Kit 0.10.0](https://docs.rs/crate/gpui-kit/0.10.0/source/Cargo.toml) with
default features disabled and `syntect` enabled. Its matching registry snapshot is
`gpui-pre`/platform 0.3.12; Syntect resolved to 5.3.0 with `regex-fancy`, not Onig.
The selected macOS normal/build closure had 464 packages and no banned
Tree-sitter/Onig/LSP-server package. This confirms the needed feature boundary,
not approval of the dependency graph or native application readiness.

| Candidate registry package | Version | Cargo archive SHA-256 |
| --- | --- | --- |
| gpui-kit | 0.10.0 | `228cc61c0a71c4908af2e903807a81d2deabc03ec0be7f22189d43cf552af098` |
| gpui-pre | 0.3.12 | `29db89613527079737f53752eab27fb65c9a7dd94979256c65a0e590c9fd34d8` |
| gpui-pre-platform | 0.3.12 | `d2b785bdcbd229f762096aebf4f9ae913bdaa9db49794907cabaf516eb55227b` |
| gpui-kit-assets | 0.10.0 | `655474e0a0069db561d7d4029f84de59e41c0f1afff2301b23e00329968d3148` |

With full Xcode selected per process, this dependency-only build compiled using
its `runtime_shaders` path. No window was opened and the scratch executable is
not an application test. A separate real offline shader compile failed because
the downloadable Metal Toolchain is missing, despite `xcrun --find metal`
returning a launcher path. Full Xcode/macOS SDK availability therefore does not
certify either the offline compiler or a working native render surface.

The unmodified repository cargo-deny policy, against pinned advisory revision
`02e2517f457a359fc6d3440ea4560c8ea188fee8`, rejected the candidate. There were five
unmaintained-dependency advisories, 22 duplicate-version errors and 14 unsatisfied
license requirements; source policy passed. No advisory ignore, duplicate skip,
license allowance, shipping dependency or root lockfile change was added.

| Maintenance advisory | Candidate dependency | Relevant path |
| --- | --- | --- |
| [RUSTSEC-2024-0384](https://rustsec.org/advisories/RUSTSEC-2024-0384) | instant 0.1.13 | GPUI Base/Component |
| [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436) | paste 1.0.15 | GPUI Component |
| [RUSTSEC-2025-0141](https://rustsec.org/advisories/RUSTSEC-2025-0141) | bincode 1.3.3 | Syntect/two-face |
| [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192) | ttf-parser 0.25.1 | GPUI and SVG/font dependencies |
| [RUSTSEC-2026-0206](https://rustsec.org/advisories/RUSTSEC-2026-0206) | rustybuzz 0.20.1 | usvg/resvg |

The candidate remains unadopted until these findings are addressed through
reviewed dependency updates/isolation and license inventories. Its bundled
Lucide icon license (`LICENSE-LUCIDE` in the pinned assets archive) also needs
explicit distribution inventory; the crate's Apache declaration alone does not
replace the embedded asset notices. The evaluated notice is ISC, with SHA-256
`b495047bd93a9b06913511076f504daba17d5bbeb3e0650f3bb53a4220329c57`.
Evaluation metadata, exact temporary lock
hash, build/Metal logs and the failed audit are under `reports/native-audit-*`
and `reports/native-ui-audit-summary.json`. Those diagnostics are not a second
shipping Cargo workspace or a native gate success.

### Native maintenance remediation, 2026-11-19

A non-shipping repair under `target/native-remediation/` removes the remaining
`instant` imports from Base/Component in favor of [web-time 1.1.0](https://docs.rs/crate/web-time/1.1.0), already used
by Base. Native `web-time` reexports standard-library time types; this experiment
does not certify Wasm behavior. Component's private palette macros now take
explicit function identifiers, preserving the public color functions without
`paste` or a replacement procedural-macro dependency. Both normalized registry
and original upstream manifests are retained in the repair patch.

The native build succeeds. A probe compiled against the unmodified packages and
the repaired packages compares all 242 fixed palette accessors and 22 unknown-scale
fallbacks; output matches exactly. No unrelated HSL/hex conversion change is made.
The unchanged policy against the pinned advisory snapshot reports:

| Native audit | Maintenance advisories | Duplicate versions | Rejected license requirements |
| --- | --- | --- | --- |
| Original 0.10.0 candidate | 5 | 22 | 14 |
| Clock/palette repair | 3 | 22 | 13 |

`instant` and `paste` are absent from the actual compiled macOS package set.
Inactive optional dependencies in Cargo metadata are not compilation evidence;
the recorded Cargo compiler-artifact messages establish that scope. Bincode,
ttf-parser and rustybuzz remain rejected. SVG/font updates and Syntect's dump
codec/assets still need repair, along with duplicate-version and license review.
No shipping dependency or policy exception is introduced.

Source inputs are the digest-verified published `gpui-base 0.10.0` and
`gpui-component 0.10.0` archives (digests retained in
`reports/native-remediation-summary.json`). Their VCS metadata names upstream
commit `f697c3133d55c64fa8a5b67926147fb3dadd276d`. A registry-source patch and
an upstream-layout patch are under `target/native-remediation/`; replay against
fresh archive extraction reproduces every changed file. The repair, manifests,
palette result, compiler artifacts and failed deny logs remain review artifacts,
not adoption approval or a published upstream change.

The original SDK recheck failed the offline Metal compiler probe. A separate
experiment used Kit's runtime-shader feature. In the Xcode 27.2 recheck, its
signed bundle registered an on-screen native window. The inspection bridge
failed to start, so the window listing provides evidence of window creation.
Presented pixels, native input, and AppDriver integration remain unverified.

The Xcode 27.2 Metal compiler and linker produced a macOS shader library with a
workspace-local module cache. SDK-qualified lookup selected a launcher that
reported the toolchain missing, while the default lookup found the downloaded
toolchain. The native doctor now compiles and links a shader and verifies its
library signature. The toolchain check and the graphical integration gate report
their outcomes independently.

The workspace now selects the evaluated candidate's Bytes 1.12.2,
signal-hook-registry 1.4.8 and serde_json 1.0.154. The signal registry uses the
existing `errno` package. The JSON upgrade changes finite float spellings even
when parsed values round trip exactly. The document owner explicitly retains
the old Ryū encoding for compact batch receipt digests, so existing committed
edits can be recognized after restart. The new encoder handles ordinary JSON.
Its `zmij` runtime is `no_std` numeric conversion with no enabled dependencies.
Its build script queries the Rust compiler version for configuration. The pure
crate allowlist selects `zmij`, and the runtime's receipt code owns Ryū.
Source URLs and verified notices are recorded in `reports/gpui-patch-alignment.json`.
The workspace now resolves Syn 3.0.10 after selecting Clap 4.6.7, Serde 1.0.229,
Thiserror 2.0.21 and Tokio macros 2.7.2. Tokio's runtime version stays at 1.54.1.
The vendored Automerge source uses explicit tracing spans for the six previously
annotated functions and keeps the original span names, fields and error events.
Its tracing dependency selects `std` without the attribute macro. Thiserror's
pin in vendored Filedescriptor follows the same selected version. Both vendor
patches replay against pinned archives. The merged native dependency audit is
still pending.

Alacritty's terminal clipboard codec uses Base64 0.23.1 with `std` enabled and
the default SIMD feature disabled. In a scalar comparison with 0.22.1, both
versions agreed on encoded bytes and decode acceptance for the sampled valid
and malformed payloads. Automerge uses the observed GPUI candidate's Itertools
0.14.0 release. The vendored patches retain these selections. The remaining
observed macOS version differences are Rand and Rand Core.

The isolated GPUI core and scheduler ports select Rand 0.10.4 and its
`sys_rng` feature. Core uses `RngExt` for sampling and passes 420 library
unit tests with two timing benchmarks ignored. The test overlay restores
the two font fixtures from the pinned Zed revision and runs three style tests
with ordinary test attributes. The scheduler passes all 31 upstream tests.
The separate PHF generator probe uses `StandardUniform` and `RngExt`, verifies
5,518 lookups and reproduces the Rand 0.9 hash layouts for eight sampled tables.
The macOS GPUI core normal/build graph selects Rand 0.10.4 and Rand Core 0.10.1.
The pinned policy audit still fails on two unmaintained dependencies, five
duplicate crate names and seven license requirements. The merged GPUI Kit
build, graph and native verification remain pending. The replayable patches,
archive provenance and audit evidence are in `reports/gpui-core-rand-port.json`
and `reports/gpui-rand-candidate.json`.

The arm64 macOS composition probe adds GPUI Kit 0.10.0 with only `syntect`
enabled to a copy of Cate's desktop manifest. The published packages introduce
Rand 0.8 and 0.9 alongside Cate's Rand 0.10. Applying the core, scheduler and
PHF generator ports leaves Rand 0.10.4 and Rand Core 0.10.1 as the only selected
versions in the merged normal/build graph. Adding the Base/Component clock and
palette patches brings the graph to 473 name/version pairs and preserves all
167 original lockfile package identities. The copied workspace passes
`cargo check --workspace --locked --target aarch64-apple-darwin`, and the
window prototype links as an arm64 executable with runtime Metal shaders.

The pinned macOS audit of that composition passes source policy and reports
three maintenance advisories, 19 duplicate crate names and 13 license failures.
The real window check used the prior signed audit bundle. macOS reported an
on-screen window, and both window-only capture methods failed. The native
inspection bridge also failed to start.
Frame presentation, input and AppDriver remain pending. The merged probe's
lockfile, source patches and logs are indexed in `reports/gpui-merged-probe.json`.

### Native SVG/font remediation, 2026-11-19

A second isolated repair under `target/native-font-remediation/` builds on the
clock/palette patch. GPUI's Resvg/Usvg dependencies and Component's Windows-only
Resvg dependency move to 0.50.0. That maintained SVG stack uses Harfrust/Skrifa
instead of Rustybuzz/ttf-parser. GPUI's direct glyph-presence lookup now uses
Skrifa 0.49.0 with the database's face index. Existing SVG text, system-font,
memory-mapped-font and raster-image features remain enabled. This is an
archive-source repair for review, not a published upstream change or shipping
dependency adoption. [Resvg's release notes](https://github.com/linebender/resvg/blob/v0.50.0/CHANGELOG.md)
describe the font-stack and rendering changes.

The macOS candidate compiles with 413 compiler-artifact package identities;
`instant`, `paste`, `ttf-parser`, `rustybuzz`, Tree-sitter, Onig and lsp-server
are absent from that actual compilation. The unchanged pinned audit still fails:
one maintenance advisory (Bincode through Syntect), 20 duplicate-version errors
and 13 rejected license requirements. Inactive target/feature dependencies in
the lockfile are not certified by this macOS result. Windows/Linux compilation
and rendering remain unverified, including the changed Windows dependency.

The font experiment uses seven archive-pinned Cosmic Text font fixtures with
their original OFL notices. Across 7,784,448 Unicode scalar/font comparisons,
the only presence differences are seven U+FFFF mappings: ttf-parser returns
glyph zero (`.notdef`) as present, while Skrifa correctly reports no glyph.
The repair deliberately retains Skrifa's missing-glyph behavior. Another
21,803 lookups execute the exact old/new helper source against the injected font
database. A generated two-face collection checks face-index handling, and
missing IDs, out-of-range faces and truncated fonts do not produce glyphs.
These checks are finite fixture evidence, not exhaustive font-format coverage.

A separate probe executes GPUI's public SVG renderer without a window: explicit
dimensions, width-constrained aspect ratio, all 1,152 expected BGRA pixels and
malformed-SVG rejection pass. Injected-font SVG samples produce visible pixels
for Arabic, Hebrew and combining-mark text; visual typography review remains
pending. Palette output remains unchanged. No user font database is needed for
the text experiment, and no native input/window outcome is claimed.

The combined 29-file registry-source patch replays byte-for-byte against fresh
digest-verified archive extraction. Source URLs, archive/patch digests, retained
licenses, dependency versions and verification results are in
`reports/native-font-remediation-summary.json`; the patch and font-fixture
provenance are under `target/native-font-remediation/`. GPUI's published archive
does not supply VCS revision metadata, so the archive digest is the proven source
identity. The remaining codec/assets migration, duplicate versions, licensing,
SDK and native-window gates still prevent adoption.

The SVG/font repair also passes `cargo check --workspace --locked --target
aarch64-apple-darwin` in the merged Cate candidate. Its selected normal/build
graph contains 470 name/version pairs and excludes ttf-parser and rustybuzz.
The pinned audit reports one maintenance advisory through Syntect's Bincode
codec, 17 duplicate crate names and 13 license failures. An isolated GPUI
core suite passed 421 tests with two timing benchmarks ignored. It uses the
two pinned Zed font fixtures and includes eight SVG tests, one of which checks
all 1,152 BGRA pixels in an opaque raster. Windows and Linux compilation,
native presentation and input remain pending. The replayable patch, locks,
fixtures and logs are indexed in `reports/gpui-merged-svg.json`.

### Native syntax-codec remediation, 2026-11-19

An isolated continuation under `target/native-codec-remediation/` adds explicit
JSON dump/parsing features to Syntect 5.3.0 and a matching Fancy Regex feature to
Two-face 0.4.5. GPUI Component selects those features. Existing Bincode features
and assets remain available for their existing consumers; selecting both codecs
fails compilation explicitly. This is a review experiment, not an accepted
upstream interface. JSON currently covers the selected parsing/default-syntax
and theme paths; combinations with legacy metadata, YAML and HTML features are
unsupported. General upstream feature composition still needs design/review.

The migration converts both the outer syntax/theme sets and their compressed
lazy contexts/themes. Seven generated assets have source archive/asset digests,
output digests and retained license notices; reconversion reproduces all seven
digests. A separately pinned, non-shipping conversion tool uses the original
Bincode reader to decode trusted published assets. That reader is absent from
the candidate compilation, rather than hidden by an advisory exception. No
Cate protocol or persisted workspace format changes.

The candidate compiles with 412 compiler-artifact package identities and no
Bincode, instant, paste, ttf-parser, rustybuzz, Tree-sitter, Onig or lsp-server in
that macOS compilation. The unchanged pinned advisory gate passes for this
candidate. Overall cargo-deny still fails with 20 duplicate-version errors and
13 rejected license requirements; adoption remains blocked. Optional legacy
codec dependencies remain in the lockfile and are not certified for other
feature selections or platforms.

Four syntax catalogs (548 entries across newline variants) match the original
catalog metadata and all 6,028 sampled line-parse results, with no parse errors
or unresolved contexts. Rebuilding every set through its builder and parsing
again also matches. The same regression passes for the candidate's preserved
legacy codec. This samples three small texts per syntax, not full grammar or
application workflow coverage. All 36 themes and 70 embedded license
acknowledgements match. Compression write-error propagation, 63 truncated
prefixes and invalid/trailing JSON checks pass. Palette and public SVG checks
continue to pass; real native rendering/input is still unverified.

JSON syntax assets are approximately 3.2 times the original size. Size/startup
performance, feature ergonomics and upstream acceptance remain review work;
passing the advisory gate is not a shipping decision. The combined 45-file
source patch replays against fresh pinned archive extraction. Source/asset
provenance, retained notices, patches, converter and finite probes are under
`target/native-codec-remediation/`, with results in
`reports/native-codec-remediation-summary.json`. The shipping workspace's
dependencies, lockfile and security policy remain unchanged.

The codec repair now composes with the merged Cate workspace candidate on
arm64 macOS. The copied workspace passes its locked compile check, and the
macOS normal/build graph excludes Bincode. The pinned audit passes advisories
and sources, with 17 duplicate crate names and 13 license failures still
blocking adoption. The separately locked converter uses Bincode to read the
published assets and regenerates all seven JSON dumps byte for byte. Their
combined raw size increases from 2.64 MB to 8.40 MB. The converted data matches
the published catalogs across 6,028 sampled parses and 6,028 parses after
rebuilding contexts, all 36 themes and all 70 license acknowledgements. The
published and converted no-newlines catalogs both stalled on an empty input
to the Command Help grammar. The parity suite uses nonempty input for that
case. Asset size and startup budgets, other platform builds, and native
rendering and input remain pending.
The patch, converter, asset hashes and audit are in
`reports/gpui-merged-codec.json`.

### Native utility/build dependency alignment, 2026-11-19

An isolated continuation under `target/native-duplicate-remediation/` aligns
Base/Component and rust-i18n-support on Itertools 0.14.0, Flume on Spin 0.10.1,
and zed-font-kit on Dirs 6.0.0. These versions already occur in the evaluated
graph. Apple's build dependency moves to Cbindgen 0.29.4; Cbindgen and
rust-i18n-support use the existing TOML 1.2.1 line. The changes are manifest
updates in pinned source archives, not substituted APIs or removed features.

The complete macOS candidate compiles with 400 compiler-artifact package
identities, down from 412. The unchanged pinned audit still has zero maintenance
advisory failures; duplicate-version failures drop from 20 to 10. The remaining
duplicate classes are bitflags, getrandom, hashbrown, miniz_oxide, objc2,
objc2-app-kit, objc2-foundation, rand, rand_core and syn. All 13 license failures
remain rejected. No policy exception or shipping dependency change is made.

The Cbindgen update changes the order of independent enums in `scene.h`.
All ten enum definitions and every remaining declaration token match the
previous header, including struct fields; the headers are not byte-identical.
This is generated-definition evidence, not a native Metal render result.
The selected Dirs macOS/Linux implementations are byte-identical across the
old/new versions, and the dirs-sys source difference affects Windows only.
No account directory lookup is used as a verification shortcut; other platform
behavior remains unverified.

A probe compiled against the original utility packages and the candidate
matches exactly: 8,000 messages across eight producers/four consumers, 1,000
async messages, rendezvous/disconnection, three I18n configuration locations,
invalid/duplicate TOML keys and injected TOML v1/v2, JSON and YAML locales.
Palette, public SVG and codec failure probes also pass. The seven nested JSON
syntax/theme assets are unchanged from the previous codec experiment.
The full syntax regression also passes in this composed candidate: all 6,028
sampled parses, rebuilt contexts, 36 themes and 70 acknowledgements match.

The combined 55-file source patch replays byte-for-byte against fresh pinned
archive extraction. Source URLs, digests, retained licenses, declaration/utility
comparisons and native audit results are under
`reports/native-duplicate-remediation-*` and `target/native-duplicate-remediation/`.
Accessibility/Objective-C migration, the other duplicate classes, licensing,
codec size/features, SDK, upstream acceptance and observed native input/rendering
remain adoption work.

The same manifest changes compose with the merged Cate candidate. Both the
baseline and aligned workspace copies pass the locked arm64 macOS compile
check. The aligned normal/build graph contains 457 name/version pairs, with
one version each of Dirs, Itertools, Spin, TOML and Cbindgen. The pinned audit
passes advisories and sources, reports 13 license failures and reduces the
duplicate crate names from 17 to seven: bitflags, hashbrown, miniz_oxide,
objc2, objc2-app-kit, objc2-foundation and syn.

The utility parity probe matches 8,000 synchronous deliveries, 1,000 async
rendezvous deliveries, disconnection, three configuration locations and
three locales read from injected TOML, JSON and YAML files. Both generated
headers have the same ten enum definitions and other declaration tokens.
The Xcode Metal compiler and linker produce macOS shader libraries from both
stitched sources when invoked directly with the selected SDK. The Xcode
launcher reported a toolchain discovery error on this run. Window presentation
and input remain unverified. Replayable manifests, provenance, parity and
shader evidence are indexed in `reports/gpui-merged-utility.json`.

### Native common dependency alignment, 2026-11-19

An isolated continuation under `target/native-graph-remediation/` aligns
LSP-types/Fluent URI on Bitflags 2.13.2, AccessKit consumer/macOS maps on
Hashbrown 0.17.1, and PNG/EXR on Miniz Oxide 0.9.1. Bitflags' previously implicit
traits are derived explicitly. Rust-i18n and its support library both move their
existing Globwalk dependency to 0.9.1, removing the remaining Bitflags 1 path.
No LSP process or native adapter API is introduced or removed.

The complete macOS candidate compiles with 397 compiler-artifact package
identities. The unchanged pinned audit has zero maintenance advisory failures,
seven duplicate-version failures (down from ten), and the same 13 license
failures. The remaining duplicate classes are getrandom, objc2, objc2-app-kit,
objc2-foundation, rand, rand_core and syn. The shipping graph/policy is unchanged;
this candidate remains unadopted.

All 205 archived AccessKit consumer tests pass with the updated Hashbrown.
The detached test workspace uses the candidate's Rust source unchanged, with
only workspace metadata added to run it independently. This exercises pure
accessibility trees and text/selection behavior; the native accessibility cache,
AX events and window/input integration remain unverified.

Original and repaired PNG/EXR versions encode synthetic 64×32 images and decode
each other's outputs with exact expected pixels: three PNG compression modes
and EXR ZIP1, ZIP16 and PXR24. Truncated PNG samples are rejected. This is finite
format evidence, not arbitrary-image or all-codec coverage. Every watch-flag
byte value (256 cases, including rejected unknown bits) and 12 URI parse/wire
cases match the original. Debug formatting is not a wire-format assertion.
Palette, SVG, codec failure and channel/locale probes continue to pass.

The combined 71-file source patch replays byte-for-byte against freshly
extracted, digest-verified archives, preserving original line endings. The seven
nested syntax/theme assets remain identical to the prior codec experiment.
Source pins, retained licenses, image/wire comparisons and failed native audit
are in `reports/native-graph-remediation-*` and `target/native-graph-remediation/`.
The remaining dependency/license gates, codec review, upstream acceptance,
other platforms and real native surface verification remain pending.

The common dependency repairs also compose with the merged Cate candidate.
The arm64 macOS copy passes its locked workspace check and resolves 454
normal/build name/version pairs. Only objc2, objc2-app-kit, objc2-foundation
and Syn remain duplicated. The pinned audit still reports 13 license
failures, with advisories and sources passing.

On this composition, all 205 AccessKit consumer tests pass. The PNG and
OpenEXR readers cross-decode the six baseline and candidate samples with
exact pixels, and all six encoded pairs match byte for byte. Watch-flag
and URI results and the earlier locale/channel probe also match. The
AccessKit macOS archive omits notices referenced by its source. The retained
notices come from the recorded upstream revision, where all nine published
Rust files match byte for byte. Native accessibility and input remain
unverified. The replayable patch and evidence are in
`reports/gpui-merged-graph.json`.

### Native dependency license review, 2026-11-19

The thirteen license-rejected versions in the macOS candidate have a scoped
review bundle under `target/native-license-review/`. Every published archive is
checked against its recorded Cargo/review digest. The bundle retains those
archives, complete current source, 16 license/copyright files and 21 distinct
source-attribution comment blocks. This includes Encoding RS's mandatory
WHATWG data notice and the Android/Google/author notices in Skia-derived files;
the package's top-level license identifier alone is not the notice inventory.

The candidate-only `deny-reviewed.toml` adds exact-version allowances:

| License | Reviewed versions |
| --- | --- |
| BSD-2-Clause | arrayref 0.3.9 |
| BSD-3-Clause | encoding_rs 0.8.44; exr 1.74.3; lebe 0.5.3; tiny-skia/tiny-skia-path 0.12.0 |
| 0BSD | enum-iterator 2.3.0; enum-iterator-derive 1.5.0 |
| Zlib | foldhash 0.2.0; slotmap 1.1.1 |
| CC0-1.0 | notify 8.2.2 |
| MPL-2.0 | cbindgen 0.29.4; option-ext 0.2.0 |

The original global allowance is unchanged. BSD notices/conditions/disclaimers
and non-endorsement terms are retained; Zlib origin/alteration notices remain
intact. Encoding RS still needs its BSD notice alongside its Apache/MIT
alternative. The terms were checked against the published files and
[SPDX's license texts](https://spdx.org/licenses/BSD-3-Clause.html), including
[Zlib](https://spdx.org/licenses/Zlib.html),
[0BSD](https://spdx.org/licenses/0BSD.html) and
[CC0's primary text](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en).

Cbindgen is a build dependency, absent from the normal-edge tree; option-ext is
present in that tree. Both MPL packages have complete covered source and license
texts in the bundle, with the candidate's Cbindgen manifest modifications
explicitly recorded. EXR's manifest modifications are recorded too. The source
notice identifies these local source locations and the retained original
archives. [MPL sections 3.1–3.4](https://www.mozilla.org/en-US/MPL/2.0/)
and [Mozilla's distribution FAQ](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)
require preserving notices and making covered source/modifications available
to recipients when the corresponding software is distributed. A local bundle
does not prove that a future release includes or exposes it.

The verifier checks 2,063 retained files, source against original archive members,
recorded modifications, replay of both modified-package patches, combined notice
contents and exact policy scope. Altered notices, archives, modification patches
and policy, plus missing MPL source, all fail verification. Bumping one allowed
version restores the corresponding license rejection. The reviewed policy passes
licenses/advisories/sources; full cargo-deny still fails its seven duplicate-version
bans. The original strict policy continues to report thirteen license failures.

This is a candidate policy/source review, not a shipping policy change, published
source offer or complete product distribution certification. Root `deny.toml`,
Cargo manifests and lockfile remain unchanged. Other dependency/asset notices,
release packaging, upstream acceptance and native integration retain their
existing pending gates. Results and integrity probes are recorded in
`reports/native-license-review-summary.json`.

The composed arm64 macOS GPUI candidate also passes all four Cargo Deny
checks with the 13 reviewed rules above and the exact AccessKit macOS 0.26.3
BSD-3-Clause rule. The repository's policy still reports 14 license failures.
Changing the AccessKit exception to 0.26.2 restores its license failure
without affecting the three other checks.

The merged review bundle retains all 14 published archives, their exact
candidate sources, 24 distinct per-package source-attribution blocks and the
combined notice. It includes the current Cbindgen and option-ext covered
sources, Encoding RS's WHATWG notice and AccessKit's Chromium notice. The
verifier checks all 2,033 payload files against a pinned manifest and
replays the AccessKit, Cbindgen, enum-iterator-derive and EXR patches.
Altered archives, notices, patches, policy and manifest, omitted covered
source and additional unlisted files fail verification. The bundle and
audit evidence are indexed in `reports/gpui-merged-license.json`. Product
release packaging and complete product notices remain pending.

The reviewed candidate also builds an ad-hoc signed macOS window probe
containing the scoped source-review archive and notices. The probe joins a
GPU readback and the Metal presentation callback for the same drawable.
In both direct and LaunchServices runs, the 960 × 640 drawable contained the
expected BGRA sample. Metal reported a presentation time of zero. The
logged-in console's main display was asleep, and the native inspection
bridge failed to start. A drawable readback verifies rendered content at
the sampled point. On-screen presentation, compositor capture and input
remain pending. The signed probe, exact patches and logs are indexed in
`reports/gpui-native-frame.json`.

### Native random dependency alignment, 2026-11-19

An isolated continuation under `target/native-random-remediation/` moves
PHF Generator 0.11.3's build-time RNG to the existing Rand 0.9.5 line, using its
`StandardUniform` distribution API. Rand Core 0.9.5 uses the existing Getrandom
0.4.3 provider. GPUI's runtime Rand version and RNG implementation stay at 0.9.5;
there is no runtime Rand 0.10 migration or Cate device-identity change.
The modified packages declare Rust 1.85 to reflect the selected provider's
requirement. Only the workspace-pinned Rust 1.100.0 has been tested.

The complete macOS candidate compiles with 394 compiler-artifact package
identities and only Rand 0.9.5, Rand Core 0.9.5 and Getrandom 0.4.3 among its
compiled random-number packages. Optional dependencies in other targets are not
covered by that result. The reviewed exact-version license policy still passes
advisories/licenses/sources; duplicate-version failures drop from seven to four:
objc2, objc2-app-kit, objc2-foundation and syn. The original strict license policy
continues to reject thirteen versions. The reviewed source bundle still matches
the candidate's thirteen scoped packages exactly.

Original/candidate probes agree on all 9,854 HTML entity-table entries (including
2,231 complete entities), eight serialized HTML parse trees, and 320 seeded
runtime RNG draws. PHF table layouts change, while 1,319 synthetic key lookups
remain correct and repeated generation remains deterministic within the new
version. These tests establish sampled behavior and the packaged lookup data,
not byte-identical generated source or every possible HTML/RNG input.
All thirteen Rand Core library tests pass with `std,os_rng`, as do four actual
macOS entropy operations through its public APIs. OS-entropy failure injection
and other platform providers remain unverified.

Rand Core's `try_from_os_rng` exposes its provider's concrete error type; this
proposal changes that dependency type and makes no source-compatibility claim
for other consumers. Upstream API/MSRV review remains required. Palette, SVG,
codec-error and channel/locale probes also pass. The combined 76-file source
patch replays against fresh pinned archive extraction; archive URLs, digests,
retained licenses, compiler evidence and finite probes are under
`target/native-random-remediation/` and `reports/native-random-remediation-*`.
The shipping graph/policy, native-window gate and remaining adoption work are
unchanged.

### Native Syn macro migration, 2026-11-19

The first Syn migration stage under `target/native-syn-remediation/` moves
fourteen evaluated macro/build callers to the already selected Syn 3.0.10.
Cbindgen remains on Syn 2 pending a separate FFI AST review. The complete macOS
candidate still compiles with 394 compiler-artifact package identities; Cbindgen
is its sole compiled direct Syn 2 caller. The reviewed audit still reports four
duplicate-version failures, with advisories/licenses/sources passing. No ban
exception, shipping dependency or shipping policy change is introduced.

The source ports use explicit AST variants, initialize new attribute/modifier
fields, preserve attributes when rewriting inferred types, and handle the new
receiver/safety representation. Tracing and pinned-drop paths reject unsupported
item modifiers instead of silently discarding them. The pinned-drop transform
continues to require a typed `Pin<&mut Self>` receiver and rejects user-declared
unsafe implementations/methods. [Syn's release notes](https://github.com/dtolnay/syn/releases/tag/3.0.0)
describe the AST changes; these local ports are not upstream acceptance or a
claim of compatibility for every feature or language extension.

Twelve upstream tracing integration suites pass (74 tests), and seven upstream
Pin Project behavior suites pass (37 tests). Test source is retained unchanged;
detached manifests select the candidate macros. The tracing crate's published
archive omits its unpublished test helpers, so those helpers come from its
embedded VCS commit, with URL/archive digest and unchanged-Rust-source checks.
Only helper manifests are detached from the upstream workspace. Compiler
diagnostic snapshot suites have not been certified.

Pure-data derive fixtures match the original macros for generic refinements and
defaults, enum sequences/all 256 conversion inputs, generic arithmetic, and
byte layouts/short-input rejection. Both original and candidate compile a valid
pinned-drop fixture and reject three invalid receiver/safety fixtures with the
expected errors. These tests exercise generated behavior without a native
window. Palette, SVG, codec and channel/locale probes also pass.

The combined 115-file source patch replays against fresh digest-verified archive
extraction. Retained licenses, test-support provenance, caller/compile evidence
and results are under `target/native-syn-remediation/` and
`reports/native-syn-remediation-*`. Cbindgen's retained MPL source is unchanged;
the updated 0BSD enum-iterator derive source/patch must join the final source
inventory. Modified packages with older declared Rust floors now require at
least Syn's Rust 1.71 floor; verification uses only pinned Rust 1.100.0. Cbindgen,
the Objective-C duplicate classes, other features/platforms, release packaging,
upstream review and actual native surfaces remain pending.

### Native Cbindgen Syn migration, 2026-11-19

The next isolated candidate under `target/native-cbindgen-remediation/` ports
Cbindgen 0.29.4 to Syn 3.0.10. Receiver kinds, raw-pointer mutability, function
pointer types and generic defaults use the new AST representation. Newly retained
type attributes and item modifiers enter the existing unsupported-declaration
paths instead of being silently discarded. These paths may skip declarations or
produce opaque types; this is not a claim that every unsupported input causes a
fatal generation error.

The full macOS candidate compiles with 393 compiler-artifact package identities
and only Syn 3 in the compiled set. Reviewed policy passes advisories, licenses
and sources; the three remaining duplicate-version failures are objc2,
objc2-app-kit and objc2-foundation. Strict policy still rejects the thirteen
previously reviewed license requirements. Shipping dependencies, lockfile and
policy remain unchanged.

For all 139 archived root Rust fixtures, the candidate and previous generator
produce byte-identical output in both C and C++ (278 generated headers, no
failed generations). Both runners use the same explicit source inputs and
name-sorted configuration; fixture-specific configurations, Cargo expansion and
the full upstream integration suite are not covered. Four library unit tests
pass, including two new attribute/pointer/function-pointer checks. A focused
receiver/pointer/callback fixture also matches byte for byte in both languages;
Xcode Clang accepts both versions with type, size and field-offset assertions.
The generated native shader header retains all ten enum definitions and all
remaining declaration tokens, allowing independent enum-definition order only.
These checks do not certify native rendering, input or accessibility.

The combined 121-file source patch replays byte for byte against digest-verified
published archives. A refreshed thirteen-package review bundle under
`target/native-cbindgen-license-review/` includes current Cbindgen MPL-covered
source and the updated enum-iterator derive source, complete modification
patches, original archives and retained notices. Its source/hash/notice verifier
passes, including replay for all three modified covered/reviewed packages. This
local bundle does not certify release packaging or the full product inventory.
Evidence is retained in `reports/native-cbindgen-*`. Objective-C migration,
other feature/platform coverage, upstream acceptance, actual native surfaces
and release distribution remain pending.

The Syn 3 ports also compose with the merged Cate candidate, including the
Objective-C alignment below. The locked arm64 macOS workspace compiles, and
its 449 compiler-artifact package identities include Syn 3.0.10 only. The
pinned audit passes advisories, duplicate versions and sources. The 14
license-policy failures remain under the unchanged workspace rules.

All 139 archived Cbindgen inputs produce byte-identical C and C++ headers
under the tested name-sorted configuration. The seven Pin Project suites
pass 37 tests, and the twelve Tracing suites pass 74 tests. The native
window prototype links against the composed graph. Its generated shader
declarations preserve all ten enums and the other declaration tokens, and
the stitched shader compiles and links using the installed Metal tools.
Native window presentation and input remain pending. The replayable
sources, lockfile and evidence are in `reports/gpui-merged-syn.json`.

### Native Objective-C alignment, 2026-11-19

The isolated `target/native-objc-remediation/` candidate ports AccessKit macOS
0.26.3 to the existing objc2 0.6.5 and AppKit/Foundation 0.3.2 bindings. Its two
custom classes use the current class-definition API and explicit main-thread
ownership; constructors receive an existing main-thread marker. Retained/weak
objects, borrowed dictionary insertion, array construction, C-string runtime
names and C-unwind callbacks use the new public interfaces. The local downcast
and CGColor declaration shims are replaced by the bindings' supported APIs.
[The binding changelog](https://docs.rs/crate/objc2/0.6.5/source/CHANGELOG.md)
describes the underlying API migration.

The full macOS candidate builds with 389 compiler-artifact package identities,
using one version of each Objective-C binding. Its scoped reviewed audit passes
advisories, duplicate versions, licenses and sources. This is the first clean
reviewed dependency audit in this native evaluation; it does not authorize
shipping adoption or certify a usable application. Root dependencies, lockfile
and policy remain unchanged.

The source review found that the published AccessKit archive omits the license
files referenced by its headers. Its embedded upstream revision supplies the
Apache, MIT and Chromium notices; every published Rust source file matches that
revision. Chromium-derived source carries additional BSD terms beyond the
published package's MIT/Apache expression. The candidate declares
`(MIT OR Apache-2.0) AND BSD-3-Clause`, and the scoped review adds only that exact
AccessKit version. The [BSD terms](https://spdx.org/licenses/BSD-3-Clause.html)
retain source/binary notices and prohibit unapproved endorsement. Strict policy
now reports fourteen license requirements; the prior thirteen-package reviewed
policy correctly rejects the newly declared AccessKit terms. No global license
allowance, advisory ignore or duplicate-version exception is added.

Paired command-line probes execute real Objective-C accessibility objects on
the main thread without creating an NSView or window. Five nodes have matching
roles, titles, values, identifiers, focus and selector eligibility, and dispatch
five matching actions. A styled four-unit UTF-16 string has matching nine text
attributes, four font attributes and retained color components. Cache identity,
release after autorelease-pool drainage, unexpected-value rejection and retained
objects with expired contexts pass. These probes use the original and candidate
Rust modules unchanged, appending the same test entry point; they are not native
view, screen-reader, notification, subclassing or window/input certification.

The combined 128-file patch replays against digest-verified archives. A refreshed
fourteen-package bundle under `target/native-objc-license-review/` retains the
current reviewed sources and patches, original archives, omitted license files
and source copyright blocks. Verification includes exact upstream/published
source comparison and omitted-notice contents. A version-drift negative audit
still fails, demonstrating the exception remains version-scoped. Results and
source/test provenance are under `reports/native-objc-*` and the candidate
root. Native surfaces, other platforms/features, upstream acceptance and the
complete product/asset inventory and release packaging remain pending.

The Objective-C port also composes with the merged Cate candidate. The locked
arm64 macOS workspace check passes. The normal/build graph has 450
name/version pairs, with one version of each of the three Objective-C
bindings. Syn is the sole remaining duplicate crate name. With AccessKit's
complete license expression, the pinned audit reports 14 license failures
and passes the advisory and source checks.

Paired command-line probes attach the public `SubclassingAdapter` to a real,
detached `NSView`. They exercise native accessibility child lookup, activation,
focused object identity, button action dispatch and restoration of the original
view class on teardown. Both probes also return the same four UTF-16 units,
font family and retained CoreGraphics color for attributed text. These checks
use direct Objective-C messages with no attached window or physical input.
The patch, notices, lockfile and probe results are in
`reports/gpui-merged-objc.json`.

### Native control icon inputs, 2026-11-19

The source asset manifest now pins 94 Lucide SVGs required by the evaluated
GPUI Kit 0.10.0 default control bundle. The published asset archive is verified
against its Cargo checksum, and its pinned Lucide 1.43.0 archive matches the
recorded digest. These 94 SVGs and the complete combined Lucide/Feather notice
match both archives byte for byte. They are retained source inputs under
`assets/icons/lucide/`, with source URLs, content hashes and a pinned notice in
`assets/licenses/`. Aggregate ISC/MIT terms and the full upstream notice are
retained; this is not a replacement notice or a grant of different terms.

The default bundle contains 106 icons. Twelve custom files remain explicitly
pending attribution review in `assets/icons/provenance.json`, together with
application/provider/platform icons still needed by the product. The seven
asset groups remain pending; the release-completeness command still fails.
Schema 2 verifies notice contents as well as asset contents, and confines both
paths to the checkout. Isolated tests cover asset/notice corruption, escaping
symlinks and the partial-inventory release gate.

A command-line probe loads all 106 icons through the public asset-source API
and renders each visibly at 24 by 24 pixels using the evaluated SVG renderer.
The probe explicitly enables `debug-embed` and requires borrowed static bytes;
ordinary debug filesystem loading is not treated as embedding proof. All 94
retained sources match the loaded bytes. The contact sheet under
`target/native-icon-review/` was visually inspected; no native view or window
is created. Archive/source provenance, rendering results and checks are retained
in `reports/native-icon-*`. This does not complete custom-icon attribution,
platform icon generation, other assets, release packaging or real native UI
verification, and does not adopt GPUI into the shipping graph.

### Custom control icon provenance, 2026-11-19

Eleven further GPUI Kit defaults are retained under `assets/icons/gpui-kit/`,
bringing the pinned source inventory to 105 icons. All twelve previously pending
custom files match both the published crate and its embedded upstream revision.
Five have geometry matching pinned Lucide sources, with GPUI Kit root styling
and sort-path opacity changes. The filled star's polygon matches Feather 4.29.2.
The other five inputs retain GPUI Kit's declared Apache-2.0 terms. A combined
notice preserves the original Apache, Lucide/Feather and Feather texts; asset
records distinguish the applicable expressions and pin the notice contents.
Archive hashes, canonical shape/source hashes and retained paths are recorded
in `assets/icons/provenance.json`.

The remaining GitHub glyph has the same path as Simple Icons 15.0.0. That
project's disclaimer says its project-level CC0 does not establish every
individual icon's license; its GitHub entry supplies owner source/guideline
links rather than an individual license. The owner's [logo terms](https://brand.github.com/foundations/logo)
include intended-use and permitted-asset conditions. The glyph remains pending
that review instead of being recorded as generally CC0-licensed. Application,
provider and platform icons, the other asset groups and release packaging also
remain pending.

The public asset-source/SVG probe verifies all 105 retained inputs against static
embedded bytes and renders all 106 default icons visibly. Its contact sheet is
byte-identical to the previously inspected output, so pinning changes no image
content. These checks create no NSView/window and do not satisfy native UI gates.
Results and retained source archives are under `reports/native-custom-icon-*`
and `target/native-custom-icon-review/`. Native control icon wiring remains
pending.

Graph policy now recognizes the repackaged GPUI core/platform names and GPUI
Fast aliases, so renamed dependencies cannot enter headless/client/browser
paths. Native test-support features stay out of shipping graphs. GPUI's unrelated
script shell/QuickJS and Wry webview packages are excluded by the existing
no-extension-runtime and isolated Servo-host architecture. Neither comes from
the selected component/Syntect evaluation above. Real GPUI window and AppDriver
gates still fail until an approved graph and actual surface are implemented.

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

The native canvas projects shared panel relations between distinct visible
nodes. It resolves panel IDs through each node's mini dock, uses stored sides
or the closest edges, and routes the curve through an optional stored waypoint.
The shell draws oriented paths below the nodes and positions their labels
from the same projection. Connect Panels selects the source and destination
from different nodes in one canvas. Selecting an existing link's label
opens its kind, label, and removal controls. The worker binds each request
to a trusted live document and submits a compare operation against the
observed relation. It keeps the draft open until confirmed document state
reflects the change. Confirmed relation changes participate in conditional
layout history.

The native desktop exposes workspace layout undo and redo in the canvas and
dock toolbars. Command-Z and Shift-Command-Z reach layout history while the
canvas has focus. Terminal, text and relation input keep their keyboard
ownership. Availability comes from the confirmed client history and the live
trusted workspace epoch. The worker waits for the current inverse and reports
an expired terminal restore by its exact local edit ID.

Dragging a canvas node by its title previews the position in the local
viewport, including the node's relation endpoints. Release inside the canvas
submits one conditional rectangle change. A peer's newer coordinates and
dimensions are preserved, and layout history records only the fields that
actually changed. Escape, release outside the canvas, loss of window focus,
and a retired workspace or node cancel the gesture.

Compatibility 134 adds conditional canvas resize. All four edges and corners
share the local preview and release flow. The preview uses panel definitions
and mini-dock splits for minimum sizes. On an undersized restored node, a
gesture can grow the existing rectangle without jumping to the minimum.
Dragging a top or left edge holds its opposite edge fixed. The corresponding
origin and extent are compared together during the edit, undo, and redo.
The runtime checks the node's current minimum against the gesture before
applying the guarded geometry.

Snap to Grid is a device setting, off by default, with 20 canvas units
between grid lines. Dragging with snapping enabled previews the snapped
origin. Resize tracks the pointer and snaps the moving edges on release,
subject to the node's minimum dimensions. Holding Option bypasses the grid
for the gesture input. At a size limit the resize grab point follows the
clamped edge, so reversing the gesture responds immediately. The device
store saves each toggle before publishing the toolbar state.

Device settings stores load each key on its own: an unknown key is ignored
and an invalid value takes its default, and the next save rewrites both.
Unreadable JSON, a non-object or a repeated key fails with the file intact.
The desktop worker rereads the device settings it shows once per second and
publishes an outside edit once, keeping the shown value when a read fails.

Compatibility 135 adds shared-border resize. A cardinal edge captures
neighbors with positive overlap along that border. The preview uses one
displacement clamped by every participant's minimum. Grid snapping acts
on the shared displacement. Release submits one guarded operation, and
undo and redo retain the same affected nodes while observing the adjacency
at each end of the operation.

Compatibility 136 adds the canvas Arrange menu. Auto Layout sizes a grid
from the current viewport, respects dock minimums, and orders nodes by ID.
Stack in Row, Stack in Column, and Tidy Grid arrange the selected nodes
from their current upper left and retain their sizes. Shift-click a node
title to toggle selection.
Each command records one layout change for Undo and Redo. The runtime
compares every participating rectangle and its dock minimum, and Auto
Layout also compares canvas membership.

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
scene. Maximize is client state for one window stack and one node.

Canvas tools float over the scene as in legacy Cate: the toolbar at the
bottom, the zoom card and minimap at the bottom right, and the canvas
menu on a right press. Each document window other than the main one opens
its own native window, which publishes its shown panels with the canvas.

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

## State and protocol

Share typed IDs, commands, validation and deterministic state changes between
the engine and client. Keep one authoritative workspace model in the engine;
clients hold projections and bounded optimistic commands.

Use ordered commands for workspace structure and Automerge for collaborative text.
Do not make every setting or panel rectangle a CRDT.

The initial shared document model uses typed validated string IDs (1–128 ASCII
letters/digits, hyphen, underscore or dot, excluding `.` and `..`). Map keys own
record IDs. The `main` window always exists and may be empty; other empty windows
and empty canvas mini docks normalize away. Stack tabs have no persisted active
selection. Splits have two or more children with positive finite weights summing
to one; same-axis adjacent splits add siblings, preserving the existing split ID.
A caller-supplied wrapper split ID is used only when a new wrapper is needed.
Placements and their indexes are derived from dock trees, never stored twice.

Document validation bounds panels/windows/canvases/worktrees at 4096 (plus the
main window), relations at 65536, dock depth at 64 and batches at 256 operations.
Titles/labels are bounded to 1024 bytes; panel fields to 128 entries. Rectangle
coordinates/extents must be finite with positive sizes and finite far edges.
Each panel has one placement. Each canvas has exactly one canvas-panel owner,
and a canvas panel cannot be placed on a canvas. Relation/worktree references
must resolve at commit; repository-native path and panel-field validation stay
with their owners rather than depending on the client's OS.

Atomic batches validate the original document, prepare a candidate, validate its
complete final structure and call an injected guard once before replacing state.
Canvas removal includes its contained panels and prunes related edges. Guards
receive before/after documents, the complete removal set and explicit discard
intent. Existing panel IDs cannot be removed/recreated within a batch to bypass
session guards. Model code starts/stops no resources. Runtime ordering and
deduplication belong to the document owner below. Actual resource guards,
additional layout operations and client conditional undo remain separate pending
layers. Native compatibility 7 adds explicit placement-preserving replacement
and the initial registered stateless guards described below.

Runtime document guards now have a prepare/commit boundary after all model,
receipt and persisted-size checks. Default preparation invokes the existing
read-only check once. Stateful owners can reserve bounded session state and
return an owned reservation: dropping it aborts; its infallible commit runs after
acceptance and before publishing the document event/ACK. A composite owner prepares
each distinct resource owner once and drops earlier reservations if any owner
rejects. No rejected batch starts or disposes resources. Commit only updates
bounded owner metadata and signals retirement; actual native children remain in
the process registry until joined by its existing worker. A document close ACK is
structural acceptance, not a claim that native cleanup has already finished.

Terminal composition registers an actual field-free terminal definition and at
most 64 runtime panel sessions, with at most eight managed PTYs as before. Restore
creates idle metadata only; unsupported fields stay blocked/readable and an
oversized restored session set reports unavailable rather than truncation; strict
reductions can proceed in stages until it fits the budget. Explicit
native starts bind epoch/panel/generation and adopt their actual process lease on
the native worker, so canceled observers do not dispose an accepted resource.
Preparation fences new starts across the accepted structural transaction. A live
process that runs a program (or is not a shell) requires explicit discard for
removal/replacement; a shell at its prompt, an idle session and one still starting
close without it, as in legacy, and retirement fences the start's late adoption. Finished
sessions can close after actual reaping/output completion. Moving/hiding/renaming
preserves the same session. Removal/replacement fences late native adoption and
requests retirement without blocking document dispatch; actual worker accounting
continues through cleanup. Terminal RPC start/stop, tokens and native views remain
separate pending composition, not implied by this engine ownership port.
Normal engine boot now composes this owner and advertises its actual registered
panel definitions. A real executable test creates/restores idle terminal panels
without launching programs. Native tests cover canceled-worker adoption,
reservation abort/fencing, replacement generations, discard and finished-output
close, plus explicit overflow reduction. Document/registry contract tests cover
prepare ordering, replay and composite rejection. A separate acquired cleanup flag
preserves dropped exit-lease work even if its count watch notification was already
consumed; the native worker clears it before scanning, leaving later drops pending.
A root-owned lifetime token stops/fences session ports on emergency runtime drop
and releases their endpoint reference even when observation handles survive.
No rendered surface, remote session mapping or program start/stop is claimed.


The initial Unix document owner consumes the unique runtime endpoint before
restoring `document.json`. It inherits the endpoint's typed epoch, and composition
supplies resource guards with read-only checks and abortable prepare/commit reservations. It exposes a bounded 32-command queue, ordered apply,
snapshot, subscription, flush and shutdown ports. Clients identify document
mutations with a stable client ID and increasing counter, independently of RPC
request IDs. New mutations require the current epoch/base revision and the next
client counter. Invalid or guarded batches consume no counter. Recent retries
with identical batch content return their original accepted revision even after
restart; changed content conflicts. A persisted high-water mark prevents an old
retry with an expired receipt from executing again.

The owner retains at most 128 client counters, 256 receipts, 64 subscription
events and 128 subscribers. Batch serialization is limited to 1 MiB and the full
pretty-printed persisted state to 16 MiB before acceptance. Snapshot/receiver
attachment is ordered with writes; receiver lag explicitly requires a new
snapshot. Accepted revisions are published immediately, while durability advances
only after native file/directory sync succeeds. A 50 ms coalescing window starts
with the first unflushed mutation and is not indefinitely extended by later edits.
Explicit flush/shutdown and last-handle disconnect drain accepted state.

Native load/save runs in blocking workers; each worker holds the runtime endpoint
lease even if its awaiting actor is aborted. Kernel fsync itself is not claimed
to be asynchronously cancellable. Before launching owners, Unix runtime boot
uses its writer lease to remove orphaned store staging files in its private
runtime directory. Other directories and files that do not match the private
store staging format stay intact. Corruption recovery exposes a local quarantine
artifact and a retained warning code. At startup the owner checks for private
quarantine files for this document, so clients still receive the warning after a
restart even when a newer document has been saved. A restart after the last
artifact is moved or removed clears the warning. The owner keeps at most
eight quarantine artifacts and removes those quarantined more than 30 days
before startup, ordered by inode change time.

While it runs, the owner is the document's single writer. Once a second it
checks the file's inode metadata against the last observation and rereads it
only on change; a save that finds a changed file does the same check. A file
written or replaced by someone else, including with another mode, moves aside
as a quarantine artifact, never adopted. The owner then republishes its state
with no-replace publication and retains the quarantine warning, as after a
corrupt load. A removed file is republished without a warning. An entry that
cannot be moved aside, such as a directory, blocks persistence. Persistence errors
retain the accepted in-memory state and old durable watermark, publish blocked
health and reject new mutations until reconciliation/restart. Automatic conflict
resolution and actual session lifecycle integration are still pending. This
owner is not the complete engine boot sequence.
Legacy Cate also read `document.json` only at runtime startup and never
adopted a live edit, so hand edits belong to a stopped runtime: the next start
loads a valid file as the document and quarantines an invalid one. As legacy
normalized hand-edited state, the load drops unknown fields and malformed
optional metadata (terminal incarnations, which retires their resume
authority, and last-seen times) instead of quarantining the whole document.
The format, sequence, document, counters and receipts stay strict.

Native compatibility 219 retires idle client counters, as legacy forgot
clients unseen for a week. The stored document records, beside each counter,
the Unix time of that client's last accepted mutation; a record without one
takes its load time. Only startup retires: a client unseen for seven days
with no retained receipt loses its counter, except the reserved runtime
authors. Its counter moves into a persisted `retired` total, so the stored and
snapshot invariant becomes: the sum of client counters plus `retiredCounters`
equals the sequence. The 128-client cap counts active clients only; a new
client past the cap still gets `LimitExceeded` until a restart retires idle
ones. Exactly-once execution does not depend on the forgotten counter: a
mutation names the current epoch and its base sequence, so an old retry fails
as stale before it can execute again.

Because retirement happens only at load, clients see it only in a new epoch's
snapshot. The client keeps checking each counter the snapshot still lists
against its floor (the cached counter minus the non-durable tail). The floors
of the counters it no longer lists must fit, in total, within the growth of
`retiredCounters`, otherwise it reports missing durable history as before. Its
own missing counter counts as retired only when that sum grew; otherwise it is
a rollback of non-durable edits, which replay under their original keys. When
its own counter was retired, keyed edits within its own floor count as
included. A keyed edit beyond the floor has an unknowable outcome, so the
projection stops with `IdentityRetired` and keeps the checkpoint for explicit
recovery. Otherwise new edits restart at counter 1.


On Unix, `cate-engine backup-document <workspace> --data-root <data-root>
--to <absolute-backup>` exports the validated on-disk document while the workspace
is offline. The command publishes a private, versioned backup outside project
and runtime data, binds it to the canonical workspace's runtime ID and reports
the durable sequence. It requires a fresh filename in an existing private
directory. `cate-engine restore-document <workspace> --data-root <data-root>
--from <absolute-backup>` restores a missing document while the workspace is
offline and a private quarantine file remains. Restore checks the bound runtime
ID and also accepts a private plain `document.json` copy selected by the operator.
Restore validates file ownership, permissions, size, schema and document invariants. It
verifies the workspace registration and holds the existing registry and activity
locks through no-replace publication and directory sync. Backup and restore
leave any present socket untouched and proceed only when it matches the
registration. Restore reports the restored
durable sequence as JSON and preserves the backup and existing quarantine files.
Runtime startup is a separate operation, and clients still require proof of
their durable history.

The document owner records a random incarnation for each newly created
terminal in the same durable commit as the panel and operation receipt.
Title and placement changes preserve it. Replacement, removal, recreation,
and changes to the worktree ID or Ready path retire it. The owner
exposes the current ID only after its creating operation is durable. Old
documents without incarnation metadata still load. Explicit recovery from
backup restores layout and receipts while dropping historical incarnations,
so a restored panel cannot inherit earlier resource authorization. The ID is
workspace-private metadata and does not appear in client snapshots or events.
An exited Codex terminal can publish a bounded private resume stamp after its
authenticated hook established the transcript identity. The stamp binds the
native workspace directory and trust grant to that terminal's durable
incarnation, the confined transcript directory and file, and the exact session
header. The next runtime can expose a fresh exited terminal screen for the
configured Codex profile once those bindings revalidate. The screen starts
empty with the original size and palette. Resume remains an explicit action
using the new epoch's screen cursor. It rechecks trust and transcript identity,
retires the stamp before launching, and uses the same receipt as an in-epoch
resume. The runtime records stamps on native process exit after draining the
PTY. An interrupted or forcibly stopped process may have no durable stamp.
Worktree stamps also retain the shared worktree ID, the verified native Git
registration observation, and creation time from the opened checkout directory.
Trusted recovery and explicit resume check those values against the repository
owner's live checkout. Replacing the checkout at the same path and commit
does not revive the previous stamp.

Native compatibility 9 adds workspace `document.prepareUpload` and
`document.applyUpload`. A prepare request carries a positive caller-allocated
increasing upload ID, length and SHA-256; the service retains one grant. Exact
retries return the same live handle, changed metadata conflicts, and retired or
released IDs cannot recreate resources. Only successful preparation advances the
ID and replaces/releases the old grant; capacity failure preserves the previous
grant. Incoming document JSON is limited to 2 MiB; the existing 1-MiB canonical
batch limit and all owner guards remain unchanged. Resource-disabled services
reject these operations explicitly.

Apply takes the current grant handle after verified transfer. It decodes strict
DocumentMutation JSON and uses the ordinary document owner, including operation
key replay/conflict checks. The upload remains available for retry until explicit
release, replacement, expiry or control close. Decode/submit/ack work shares the
four-worker capture budget. A cancelled caller cannot free a permit or incoming
byte charge before actual blocking work exits; shutdown drains those workers.
The interaction executor does not decode uploaded JSON. Lost/late replies still
require the original mutation key; transfer success alone does not apply a
mutation.

Native compatibility 10 adds `document.resume` with a positive subscription ID
and a cached epoch/revision. The document owner atomically attaches the live feed
and either supplies every later retained Applied change or a full snapshot.
History is runtime-local, capped at 64 changes and 8 MiB of serialized event data;
it survives client disconnection, never runtime restart. Wrong epochs, future
revisions and evicted history fall back to a snapshot. A caught-up client still
receives current durability, warnings and persistence health. Live events begin
after the returned head, so concurrent mutations cannot fall between catch-up
and subscription. Resume shares subscription IDs, retry cache, bulk quotas and
release semantics; reusing an ID with different resume metadata conflicts.

On transport attachment, the controller requests resume from its confirmed
epoch/revision when cached state exists, including a restored checkpoint. An
explicit resynchronization after invalid stream state requests a full snapshot
and keeps cleanup queued for any rejected subscription on the current
attachment. A resume reconstructs its candidate snapshot from strictly
contiguous Applied events and validates that candidate through ordinary
snapshot installation before becoming live. Malformed replay
cannot partially replace the cached projection. Snapshot fallback retains all
existing journal reconciliation rules. Fresh attachments never reuse old feed
cursors or resource tickets.

Native macOS tests prove count/byte eviction without connected receivers,
contiguous catch-up followed by live changes, current durability and restart
fallback. Native RPC tests exercise exact retries, metadata conflicts, scope
and compatibility denial, bulk catch-up above the control limit and a write made
while its captured bytes await download. Pure tests reconcile a restored uncertain
operation, preserve state on malformed replay, retry the exact base and ignore
retired/generation-stale replies. Existing actual engine/client crash scenarios
also pass through the new attachment path. Evidence is in
`reports/document-resume-*`; this does not prove graphical application behavior.

The pure controller selects inline apply only when the complete request envelope
fits under the control limit with the largest RPC ID. Otherwise it retains one
immutable serialized mutation, allocates a connection-local upload ID and prepares
a grant. Exact retries reuse that ID/data; echoed length/hash are checked before
emitting a generation-tagged upload effect. Only completion of the current effect
enables apply-from-handle. A failed transfer/resynchronization never guesses an
operation's outcome or allocates a replacement operation key. Transient upload
IDs, tickets and bytes are not checkpoint state; the journal's batch/key is.

The local session owns one upload future alongside its existing download future.
Cancelling a step preserves its actual stream/framing progress; disconnect or
retirement drops it. The session checkpoints newly allocated keys before sending
prepare, transfers over a separately admitted stream with the existing bounded
deadlines, then requests apply. Two known resources can await ordered idempotent
release, covering concurrent event download and upload retirement. Unexpected
cleanup overflow blocks further document work rather than growing a queue.

Native macOS RPC tests apply a canonical batch within its existing limit whose
mutation envelope exceeds the control frame, discard its acknowledgement, and
re-upload the identical operation after reconnect to prove replay without a
second edit. Reservation retries, changed metadata, failed replacement, released
IDs, malformed/unknown/trailing JSON, duplicate conflicts and recovery/resource
mode denial are exercised. Two private worker fixtures prove cancellation keeps
permits/input charges through actual work and releases late unobserved grants.
They test worker accounting, while native RPC tests separately exercise admission
and transfer. Results are in `reports/document-upload-*`.

Controller tests cover upload ordering, exact preparation retries, obsolete
generations, malformed grants and concurrent download/upload cleanup. A native
local-session fixture observes the persisted operation key before prepare and
retains the same transfer after a cancelled step. A separate real engine-process
test submits a supported stateless batch whose escaped mutation exceeds the
control limit, observes upload completion and durable convergence, then reopens
its recovery journal. These are transport/document proofs, not native window or
full product workflow proofs. Results are in `reports/client-upload-*`.

The per-connection document RPC service also declares workspace-only
`document.snapshot`, `document.apply`, `document.flush`, `document.subscribe`,
`document.poll` and `document.unsubscribe`, alongside public version recovery.
Snapshot/apply/flush return a typed `DocumentRpcResult` value or rejection, retaining
domain details such as the current revision or expected counter. Malformed
parameters, scope denial, method deadlines and framing/size failures use the outer
RPC error. A cancelled/timed-out mutation may already be queued or accepted;
retry its original operation key, never allocate another key to guess its outcome.

Each connection retains one document feed. Subscribe takes a positive,
caller-allocated increasing subscription ID and atomically attaches the owner's
snapshot/receiver. Retrying the same ID returns the cached initial snapshot until
the first delivered event; retired IDs cannot recreate a feed. A successfully
attached higher ID stops/replaces the old feed. Unsubscribe is idempotent and can
interrupt a pending poll. Session disposal releases its receiver.

Poll carries subscription ID and `after`, a connection-local delivery cursor
independent of document revision. Starting at zero, acknowledge the last received
cursor to request the next event. The last delivery remains cached: retrying its
previous cursor returns exactly that delivery, including when a cancelled RPC
consumed an event before its response arrived. Cache/cursor publication has no
await after receiving the event. Concurrent polls conflict instead of dividing
the receiver. An idle poll returns after 25 seconds without advancing the cursor;
the declared RPC deadline is 30 seconds. Receiver lag, stopped ownership or an
oversized event produces a cached terminal resync item; acknowledgement of that
item requires a fresh subscription/snapshot rather than skipping missing events.

Control responses are preflighted against the 1-MiB frame limit with space for the
largest RPC request ID. Initial snapshot and last-delivery caches each respect
that bound; the initial cache is discarded on the first event. An oversized
snapshot fails explicitly before replacing the old feed. The model's 16-MiB state
limit is unchanged; this control-only constructor rejects larger output. The
resource-enabled service below supports bulk snapshots/events and compatibility-9
mutation uploads. The pure controller and local session compose those uploads as
described above. Native
macOS tests exercise admitted two-client projection convergence, accepted/durable
ordering, typed rejection, operation replay, feed retries/cancellation, lag,
unsubscribe and explicit size failure. A separate paused-clock test covers idle
cursor behavior and interruption of an observed pending receiver read. Full application
boot and generated client bindings remain pending.

The UI-free client projection keeps confirmed document state separate from its
optimistic view. Local edits receive local IDs; server counters are allocated at
send time, with one mutation in flight per client identity. Ordered changes
advance confirmed state and reapply queued edits. Rejected/rebase-invalid edits
remain visible as issues rather than silently disappearing. Unknown/gapped
stream state requires a fresh snapshot; stale epochs do not mutate the current
projection. Duplicate already-confirmed events do not execute operations twice.

The journal retains at most 256 edits and 8 MiB of serialized batches, with a
1 MiB per-batch bound. Accepted edits remain until both inclusion in confirmed
state and durable proof. Ack-before-event and snapshot-before-receipt ordering
are supported: snapshot membership may supply a conservative revision bound,
later refined by the exact receipt. A changed-epoch snapshot that lost non-durable
edits queues their original keys/batches for replay and preserves the visible
intent. Recovery conflicts and missing previously durable history block replay.
When a valid snapshot from a new epoch cannot prove the previously durable
history, the desktop reports a storage conflict with both durable watermarks
and the quarantine indication. It retains the checkpoint and queued edits.
An explicit retry can resume work once the runtime can prove that history.
Uncertain in-flight or once-accepted edits remain in the journal until they can
be reconciled. Resource commands never enter this journal.

The projection now exports/restores a version-1 JSON recovery checkpoint, bound
to the exact client identity and a caller-supplied stable workspace scope. The
checkpoint retains the confirmed snapshot, pending batches, operation keys,
acceptance/rejection provenance, local ID allocator and durability hints. It
omits derived optimistic state and transport state. Restore validates the model,
IDs, counters, edit-state consistency, 256-entry/8-MiB journal bounds and 1-MiB
batch bound. The whole file is bounded at 32 MiB; unknown versions/fields,
identity/scope mismatches and malformed/truncated input fail explicitly without
inventing an empty journal. Restored state is recovery data: sending and adding
edits require a fresh runtime snapshot or validated history catch-up first. New
connection controllers start
disconnected and discard RPC IDs, feed cursors and bulk tickets. Fresh snapshots
must preserve the observed durability frontier across epochs. Per-client counter
floors conservatively subtract the whole non-durable tail from the latest known
counters; fully durable snapshots therefore protect every recorded counter.
Rejected snapshots leave the cached projection intact for recovery.

The Unix desktop now offers `LocalDocumentSession::open_recoverable` with an
injected workspace scope and private directory. A persistent kernel lock admits
one writer for that directory; strict loads refuse malformed, unsupported or
wrong-identity evidence without quarantine or replacement. Checkpoints retain
their compact version-1 JSON format, with a trailing newline, through the shared
atomic JSON store. Publication syncs the staged file and parent directory and
checks for external edits. JSON's workspace-pinned `raw_value` feature avoids
embedding/escaping the checkpoint or expanding it through pretty-printing.

Several main windows may show one workspace, as in legacy Cate. Each window
stays its own runtime client; there is no process-wide shared client. Because
the runtime orders mutations per operation-client identity, concurrent clients
on one device need distinct identities and recovery writers. The desktop opens
document recovery in a window slot under the workspace's recovery directory:
slot 0 is the directory itself with the device ID, slot n is its `window-n`
subdirectory with client `<device ID>.window-n`. A slot's lease and checkpoint
stay bound to its identity. A free slot holding unconfirmed edits is taken
before the lowest free slot, so a crashed window's edits replay under their own
identity. Slots are bounded (8); when all are held the open reports that the
workspace is open in too many Cate windows. Device resources the windows share,
such as a workspace's browser host, live until the last window releases them.
(Design notes: reports/design/2026-12-03-multi-window-multi-workspace-clients.md,
option A.)

The session persists post-key-allocation state before enqueueing any mutation.
It retains one actual blocking save across cancelled step/persist waiters. New
edits arriving during that save remain dirty and require another publication
before sends resume. Storage failures stop the writer and disconnect the step;
no frame bypasses a failed publication. RPC timers remain active while a save
waits, and request deadlines start when frames are enqueued after the storage
barrier. Offline edits and shutdown use explicit `persist`; submit success alone
is optimistic, and disconnect does not discard pending storage work. Composition
must disconnect and await persistence before releasing the owner. If the owner
is dropped during an unavoidable native write, that actual worker retains the
kernel lease through completion. In-memory constructors have no writer and
`persist` explicitly reports that storage is not configured.

Native fixtures verify pre-wire file contents, cancellation with newer edits,
writer exclusion, refusal of corrupt/wrong-identity evidence, external-edit
failure and RPC deadlines during a pending save. A mandatory Unix process
integration scenario additionally launches the actual engine executable and four
client fixture processes. It kills clients after key publication before sending,
after transmission before reading an acknowledgement, and after offline edit
publication. The initial runtime snapshots/flush verify exactly one surface and
two committed operations. After killing/restarting the engine, a fresh epoch
retains the document and counters, and the restored client reconnects without
inventing pending work. This establishes those process/protocol crash points.
A separate runtime-process test kills a runtime while it keeps applying document
batches and text buffer appends. The restart admits the same registration,
prunes interrupted staging and holds every acknowledged change and at most the
one in flight. Client counters equal the sequence, the last receipt replays
without reexecution, and a second runtime is refused. Publication-step faults
are covered by the store fault tests; native application boot and graphical
surfaces remain unverified. Windows device keys, cross-language connection/RPC bindings,
recovery-conflict interaction and conditional undo remain pending.

Native compatibility 40 adds conditional canvas geometry operations for the
document projection's undo and redo history. It records actual geometry from
ordered confirmations and submits inverses through the ordinary document
journal. A peer's different coordinate or dimension is preserved even on retry.
The in-memory history is cleared when a newer snapshot bypasses the ordered
evidence. Native compatibility 41 extends that history to single panel moves,
including collapsed splits, detached windows, and canvas nodes. Inverses compare
and restore both affected roots atomically, preserving canvas geometry when a
node survives the move. A newer dock edit on either root causes the inverse to
skip the move. Layout history retains move inverses up to 64 KiB each.
Native compatibility 42 extends the same rule to batches of panel moves.
The runtime compares all affected roots before restoring any of them. It
validates that the inverse preserves the dock layout of unselected panels.
Native compatibility 43 adds conditional split resizing and combines placement
and canvas geometry inverses in one history entry. Split sizing is restored only
while the expected child order and weights still match. Where a resize and move
touch the same split, the ratio inverse runs first when the split structure is
compatible. Inverses that cannot preserve unselected dock layout are omitted.
Resource lifecycle undo and rendered controls remain pending.
Native compatibility 44 records title changes and relation additions and removals
in the same history. An inverse compares the confirmed title or complete relation
record. Relations with missing endpoints are skipped, and redo records only
changes the inverse actually applied.
Creating only stateless Surface and Canvas panels records a conditional
closure as its inverse: undo closes them unless a peer changed them, and redo
reopens them. Creating a panel that owns a resource records no inverse, because
undo never stops resource execution. Native compatibility 224 adds
`ComparePanelRecord` and `CompareWorktree`. Replacing a panel record whose
before and after kinds are neither Terminal nor Editor records a conditional
replacement as its inverse; the model refuses one that names a session panel,
so undo never stops or starts a terminal or editor session. A worktree edit
that changes only color or label records a conditional metadata restore; a
change of path, status or pull request, or an added or removed worktree,
belongs to the runtime's worktree lifecycle and has no inverse. A peer's later
change to the same record leaves the inverse without effect.
Native compatibility 45 adds close undo for stateless Surface and Canvas
panels, including detached windows whose contents have no sessions. The
conditional inverse retains panel records, dock roots, child canvases and
relations in client history. It preserves newer dock or relation records.
Terminal screen visibility now follows panel-session lifetime independently of
native process cleanup. Retirement hides the screen from discovery and
captures, invalidates cached frame replies, and wakes waiting subscribers.
Native compatibility 46 adds explicit recoverable close for one finished
terminal and an inverse bound to its runtime epoch and close sequence. The
runtime retains up to four joined terminal leases in memory. Reopening restores
the panel and screen under a fresh session generation. The terminal screen
identifier continues to identify the retained screen, while previous views
remain retired. Ordinary closes still release their leases. Runtime restart,
trust changes and eviction can invalidate retained output. Durable terminal
retention, recovery for other session types, and rendered controls remain pending.
Restored command sessions retain eligibility for one explicit shell continuation.
They start with fresh receipt counters. Successful screen transfer retires the
source view lifetime so its cached frames cannot be replayed.
Native compatibility 47 extends recoverable close to detached windows
containing stateless panels and finished terminals. All terminal leases in a
window share one close receipt and are admitted, restored and evicted together.
Any running terminal or unavailable retained member prevents the respective
close or reopen. The existing four-lease limit applies across groups.
The Unix reconnect owner exposes the same history submission as the underlying
document session. If the feed can only return a fresh snapshot, the client
keeps conditional layout inverses when the runtime epoch and local operation
counter are unchanged. A new epoch or unseen local operations clear the history
on snapshot fallback. History remains in memory.
Native compatibility 48 reports expired terminal close receipts as a typed
document rejection. The undo or redo entry for that receipt is removed from
the client's history, and the rejection leaves the document and operation
counter untouched. Older history remains usable after eviction. Ordinary
resource guard rejections retain their existing handling.

The pure document connection controller owns one projection per stable client
identity, document RPC request bookkeeping and the current feed cursor. Native
adapters supply negotiated transports, route generation-tagged outbound messages
to the matching connection, deliver decoded replies and report transport loss.
Connection IDs are scoped to that controller's lifetime. Each attachment starts
with a new subscription and validated snapshot or retained-history catch-up;
old-generation replies and loss notifications cannot change the new attachment.
No document state is live before that validation. Local structural edits remain available offline after that initial
snapshot, and the optimistic journal survives every transport replacement.

The controller permits one subscription request or one poll plus one mutation,
with bounded cancellation/close effects for retired work. Subscription and resume deadline
retries retain the requested subscription ID and resume metadata, and poll retries retain the delivery
cursor. Events advance a cursor only after projection validation; idle replies
leave it unchanged. Malformed payloads/cursors block sending, lag/gap requires a
fresh subscription. Oversized events use the verified bulk path below when
composed with a resource session, otherwise they block until explicit recovery.
Response IDs already retired/completed require no growing tombstone
collection. Unknown future/zero IDs and unexpected frame directions are invalid.

The adapter's declared-deadline callback retires and cancels timed-out RPCs.
Cancelled/timed-out mutations remain uncertain and require a fresh snapshot
before the original operation key can be replayed. Counter-only snapshot
membership never clears a definitive rejection: that counter may identify a
different batch. Exact matching ordered content or an acknowledgement may clear
rejection provenance. A lost ack can instead be
proven included/durable by that snapshot; it must not create another operation.
Definitive document rejections stay visible and permit safe withdrawal where the
projection allows it. Persistence/limit/stop failures and authorization/protocol
errors stop automatic sends instead of repeatedly resynchronizing. An explicit
resynchronize action can retry after conditions change. Generated requests are
preflighted against the protocol-owned control payload limit; oversized edits
remain in the journal rather than being silently dropped.

The Unix desktop `LocalDocumentSession` now supplies the document transport port.
It owns negotiated control framing, protocol-declared RPC timers, a five-second
write deadline and one bounded verified bulk download with a thirty-second total
deadline. Dropping a `step` future retains partial I/O and transfer progress;
resynchronization drops an abandoned bulk stream, and disconnect disposes all
native I/O while retaining the controller journal. Oversized binary control
headers fail before payload buffering. Network work is owned by the session;
recoverable storage uses the retained worker/lease described above. Reconnect/
backoff are composed by the native driver below. Runtime launch, identity port
wiring and UI publication remain composition work.
Native socket contract fixtures cover these guarantees without claiming native
window coverage or replacing real engine admission/persistence scenarios.

The UI-free `ReconnectController` now owns retry episodes with injected monotonic
time and a bounded jitter sample. Attempt IDs never repeat within its lifetime;
retired callbacks cannot change state or even advance its clock. A transport
handshake enters synchronization; only a validated document snapshot is ready.
Short-lived successful handshakes/snapshots do not erase flapping history.

| Retry limit | Current bound |
| --- | --- |
| Consecutive failures per episode | 8 |
| Exponential base delay | 250 ms, capped at 8 seconds |
| Jitter | Up to 20 percent around the base, capped at 8 seconds |
| Verified live interval to reset failures | 30 seconds |
| Successful wake-hint acceleration interval | At least 5 seconds |
| Exhausted episode eligible for a new wake episode | 60 seconds since episode start |

An exhausted episode does not dial on its own. Explicit user retry may reset it;
a later wake/network hint may start a fresh episode only after the eligibility
window. Stopped and permanently blocked states ignore hints. A Stop
acknowledgement exposes its epoch on the native reconnect driver. After a
disconnect, a dial that finds the workspace absent can learn the stopped epoch
from durable evidence. Generic EOF follows the normal reconnect policy.
Cold local and selected machine opens consult a
durable stop record before starting a runtime. Machine startup retrieves a
bounded report from the authenticated bootstrap for the selected canonical
folder. Explicit Start carries the reported epoch to the selected verified
engine, which clears the record after restoring workspace state. A terminal
`runtimeStopped` control frame also transitions a live client to Stopped
when its epoch matches.

The Unix `LocalReconnectSession` composes this policy with the existing native
document adapter. It retains a single dial future across cancelled steps, drops
it on explicit stop/retry, and leaves the document/storage owner available during
dial/backoff. It never starts an engine. OS entropy supplies jitter; failure to
obtain it blocks retries rather than inventing a fallback. Control RPC liveness
expiry closes that transport and requests a fresh snapshot on retry. Permission,
version, protocol, resource-limit and storage failures block automatic sends;
a typed stopped document owner is transient availability, not an inferred
deliberate workspace stop.
Explicit retry does not silently repair invalid storage or authorization.
Readiness alone clears the last transport error. A stable timer can cancel an
individual document step without discarding partial frames or pending saves.

Four pure tests and three native socket contract tests cover bounds, flapping,
stale callbacks, permanent errors, hint/stop behavior and actual dial ownership.
The real engine process test additionally queues/persists a third edit, kills the
engine while the same reconnect owner stays alive, verifies cached confirmed and
optimistic state during backoff, then restarts the engine explicitly and checks
fresh-epoch convergence to exactly three operations and one surface. Stopping
that client ignores later hints and leaves the runtime serving independent RPC.
This does not supply runtime launching, discovery, TLS or native-window boot.

The controller contains no sockets, clock, UI, native storage or engine link.
Adapters still own framing, cancellation-safe writes, actual deadline timers,
transport disposal/retry backoff, keys/admission and device persistence. Native
macOS tests drive its actual RPC effects against the admitted document server,
with deliberately lost acknowledgements, snapshot proof and offline edits sent
after reconnect. Pure tests cover ack/event ordering, typed rejection, cursor
retry, old attachments, epoch rollback, injected deadlines and bounded blocking
failures. Cross-language capability bindings and full shell boot remain pending.

Pin JSON's `float_roundtrip` feature at workspace scope. Native geometry and
batch identity must survive finite-float serialization/deserialization exactly;
the default parser's occasional one-bit drift is not a valid document change.

Use [Serde](https://docs.rs/serde/latest/serde/) for typed control messages and
[Bytes](https://docs.rs/bytes/latest/bytes/) for binary payloads. Start with
readable control messages and separate binary streams. Preserve operation
identity, acknowledgements, cancellation, reconnect snapshots and runtime epochs.

The initial byte-stream framing uses a one-byte kind (`1` control JSON, `2`
binary) followed by a four-byte big-endian payload length. Control payloads are
limited to 1 MiB and binary payloads to 8 MiB. Binary payloads use `Bytes`.
Decoders validate the header before buffering payload bytes and yield one frame
at a time so the connection can apply backpressure. Unknown kinds, invalid
control envelopes, oversized frames and truncated EOF terminate decoding;
connections must close rather than attempt resynchronization. The pure protocol
crate declares hello, request, response and cancellation envelopes; admission,
compatibility negotiation, RPC dispatch and stream lifecycle remain separate
transport/runtime responsibilities. Framing alone provides no authentication.

Protocol JSON decoding first walks the bounded original bytes to reject duplicate
object keys at every depth, including inside generic Values. Keys are compared
after escape decoding. A per-object ordered set retains only member names; the
validation pass discards values and shares serde_json's nesting limit. A second
pass decodes the original bytes into their declared type, preserving numeric and
string interpretation without building an intermediate whole JSON tree.

Control decoding treats duplicates as terminal InvalidControl before admission
or RPC dispatch. Verified document snapshot/event/resume downloads and uploaded
mutations use the same codec before installing/submitting data; valid hashes do
not excuse ambiguous JSON. The already bounded native engine metadata probe also
rejects duplicate identity fields. Every caller keeps its existing byte limits,
resource/worker leases and failure/cleanup behavior. This tightens malformed
input rejection without changing emitted shapes or native compatibility 10.
A retained failing regression proves the prior last-value behavior. Pure tests
cover escape-equivalent names, nested maps/arrays, distinct object scopes,
Unicode/numeric preservation, trailing data and excessive nesting. Native tests
prove a previously admitted control connection closes before either a malformed
mutation or its following valid frame is dispatched, while another client stays
usable. Verified upload/download cases reject ambiguous opaque fields without
committing state. Metadata tests reject duplicate artifact/build identities.
Evidence is in `reports/strict-json-*`.

The Tokio byte-stream adapters retain read buffering and pending write offsets
on the connection, across cancellation of individual read/flush futures. A
writer accepts one frame synchronously and rejects another until flush completes;
resuming a cancelled flush continues that frame without retransmission. I/O
errors permanently fail that direction. Callers own deadlines, shutdown and
connection admission; these framing adapters do not spawn background tasks.

Native compatibility 3 adds a finite binary-resource transfer protocol on a
dedicated, already-admitted stream. Its descriptor carries a positive owner
resource ID, exact byte length and SHA-256 digest. The receiver must obtain that
expected descriptor from its resource owner, rather than trusting an incoming
offer to authorize work. Both sides enforce an injected maximum resource length
and positive, clock-representable progress timeout. Source/sink handles and
cancellation come from the owner; the transfer code opens no paths and grants
no admission. The local supervisor can route ticket-backed download channels as
described below, including document subscription snapshots. Ordinary RPC sessions
reject bulk controls/binary frames.

The exchange is offer, ready/window, binary chunks with cumulative byte acks,
finish and verified completion. Chunks use a 16-byte big-endian resource-ID/offset
prefix and at most 64 KiB of bytes. The byte window is positive and at most
256 KiB; no source read can exceed remaining credit. Acks advance monotonically
only through offered bytes. The receiver acknowledges each chunk after writing
and flushing its staging sink. The sender reads acknowledgements concurrently
with data writes so small duplex buffers cannot deadlock. Hashes, identity,
contiguous offsets, exact finite-source length and final completion are checked;
EOF, malformed controls, replayed credit, overrun, mismatch or stall fails the
transfer. Empty resources still perform verified finish/completion.

Resource readers lower control limits to 1 KiB and binary limits to 64 KiB plus
the prefix before buffering declared payloads. Limits can only be lowered, at a
complete frame boundary. `BulkChannel::from_parts` retains bytes prefetched by
negotiation/admission, and the byte-stream convenience functions use the same
channel. Cancellation is terminal; discard partial staging and the stream rather
than resuming framing. Only successful verified completion returns a sink to its
owner. Generic flush is not durable publication: owners still perform validation,
native sync/atomic replacement and retain leases through actual native I/O.
For incoming resources, `receive_bulk_and_commit` / `receive_and_commit` let the
owner consume verified, flushed staging before the transport sends Complete.
The callback transfers publication to the owner and returns only success/failure;
it cannot return a publication guard whose disposal could revoke acknowledged
bytes. Complete is sent only after the callback succeeds. Once committed,
cancellation or an acknowledgement failure does not undo owner state; an error
can have a committed outcome. Callers retry ambiguous application operations
with their original operation key. The callback
shares the progress timeout and cancellation, and remains responsible for leases
and actual native work that cannot be cancelled. This transport primitive does
not itself allocate tickets or authorize peers; the owner below supplies those
ports. Compatibility-9 document RPCs, the pure controller and the local session
compose those ports for document mutation uploads.
Overall deadlines, concurrent-resource limits and continuous streams belong to
the resource/channel owners. No detached transfer task or global transfer queue
is created by these adapters.

Tests cover tiny duplex buffers, spare-capacity byte-credit blocking, cancellation
with another resource progressing, offsets/digests/length failures, stalled peers,
lowered header bounds and coalesced hello/offer preservation. A native macOS
fixture transfers a multi-window file over an owner-private OS-user-verified
socket into private staging, then explicitly syncs and checks the resulting file.
It tests transfer/filesystem behavior, not application ticket/device admission.
The commit-aware path also has four deterministic tests covering deferred
completion, corruption, commit error/timeout/cancellation and lost acknowledgement
after publication. A second native fixture syncs a private file, renames it into
place and syncs its directory inside the owner callback; sender completion is
followed immediately by a content/mode check before joining the receiver. Upload
ticket/RPC/client integration is still pending.

The initial Unix memory-backed resource owner claims one registry per runtime
endpoint. A local admission proof is bound to that exact endpoint instance, so
proofs from another workspace/runtime cannot create a session or claim a payload.
Each control service must own one explicit bulk session; cloneable publishers
hold weak session references. Dropping the owner closes the session, revokes its
tickets and signals active transfers independently of registry cleanup. Publishers
cannot keep a closed session alive or commit a late capture after it closes.
The local resource supervisor supplies a session owner to each admitted control
service factory. That service must retain it for its connection lifetime;
application composition still wires document capture/installation. Creating a
session is not automatic on a raw socket.

| Initial memory-resource limit | Bound |
| --- | --- |
| Immutable payload | 20 MiB |
| Retained payload bytes per session | 24 MiB |
| Retained payload bytes per runtime | 64 MiB |
| Resources per session/runtime | 2 / 128 |
| Live control-session owners | 64 |
| Ticket/transfer lifetime | 60 seconds |
| Ticket collision attempts | 4 |
| Concurrent JSON captures per runtime | 4 |

Publication reserves capacity before hashing and native entropy. It creates a
128-bit OS-random opaque ticket and a monotonic positive descriptor ID; there is
no clock/PID fallback. Hashing, allocation and entropy run outside registry
state locks and belong off the interaction executor. Failure restores the byte
and resource charges. Typed ticket debug output is redacted; ticket bytes travel
only through the authorized resource protocol and must never be logged.

Claims require the admitted device, exact descriptor and a live session/ticket.
Only one read lease is active per ticket. Immutable bytes remain charged, and
retain the runtime's endpoint/registry exclusion, until the final read lease ends,
even after ticket release, expiry or owner drop. Reusing an expired/released
random token cannot reuse its descriptor ID. Release, session close, lifetime
expiry and caller cancellation interrupt active stream work. Claims/publication
sweep expired tickets; composition must drive the explicit expiry port when idle.
An unstarted retained read lease remains charged until dropped. No background
cleanup or unbounded capture queue is invented by the constructor.

Incoming memory resources reserve the same byte/resource budget before allocating
staging. An upload ticket fixes length/hash and is bound to its control owner,
device and runtime; read and upload directions are distinct. One receive lease
may fill a pending ticket. Verified bytes are installed under the registry lock
before Complete, only while that exact ticket/session remains live. Completed
uploads are immutable and available only through their owning publisher. Returned
byte guards retain the allocation charge through release/expiry/session close;
no uncharged Arc escapes. Failed transfers may retry while the pending ticket is
live. Compatibility-9 document RPCs and the client/local-session composition use
these reservations; other-platform verification remains pending.

The native supervisor routes allocated upload handles into the receive path using
the same separately admitted resource connection. Wrong direction, descriptor or
device fails before staging allocation. This does not create another control
service. A native fixture reserves through test-only declared RPCs, transfers
more than one control frame, and immediately reads the completed length/hash
through the owning control connection after sender success. Another control owner
cannot obtain those bytes, even for the same admitted device. No production
document upload methods have been declared by this fixture.

Three owner fixtures additionally exercise write exclusivity, immutable completed
uploads, retention of quota/endpoint ownership through returned byte guards,
shared incoming/outgoing quotas, global incoming quota, entropy failure and token
collisions, cancellation/revocation/expiry and retry after failed transfers.
Results are in `reports/bulk-upload-owner-*`. Actual document apply-from-upload,
bounded decoding workers, application retry/cleanup, generated adapters and
other platforms remain pending.

Native macOS tests use real device admission proofs and assert device/runtime
binding, immutable transfer, exclusivity, expiry/release cancellation, actual
allocation accounting, limits, entropy failure/collision and stalled publication
isolation. Fixtures assert all resource/endpoint leases end before directory
cleanup. JSON capture reserves one of four shared permits before the caller
obtains its snapshot. Serialization, hashing and entropy run in a blocking worker;
its permit and endpoint lease survive cancellation until actual work finishes.
Each worker has a 20 MiB output buffer and rejects excess bytes while encoding.
Serialization and worker failures are explicit. The returned publication owns its
ticket: dropping a cached reply, or discarding a cancelled worker's output,
revokes it without freeing active read allocations prematurely. Native fixtures
exercise cancelled workers on both open and closed sessions, shared capacity,
output bounds and publication lifetime. Resource shutdown freezes new sessions,
claims, captures and publications, revokes all tickets and acquires every capture
permit before returning. The composition first stops/joins its stream peers;
cancelled capture workers retain permits until actual completion. Native tests
observe a blocked serializer, cancel its waiter and prove shutdown still waits
while new work is refused. Direct synchronous publication remains the owning
caller's actual native-job responsibility. The incoming reservation/staging owner
above supplies the corresponding upload lifetime and accounting.

Native compatibility 5 adds the `bulk` document-result variant and the
workspace-scoped `document.releaseBulk` operation. `DocumentService::with_bulk`
retains the admitted control session and captures every subscription snapshot as
JSON `DocumentSubscribed` on a bounded worker. It reserves the capture permit
before atomically obtaining the immutable snapshot and its following event
receiver. No full snapshot clone or JSON encoding runs on the RPC executor.
The cached initial reply owns the ticket; replacement, unsubscribe, first event,
expiry or control close revokes it. Initial-response retries reuse the same
live handle; released/expired handles require a higher subscription ID.
Explicit release is idempotent and leaves the ordered event receiver attached.
The control-only constructor still rejects oversized snapshots explicitly.

The pure client emits a generation-tagged `DocumentBulkFetch` for an adapter to
fetch over a separately admitted resource stream. It remains synchronizing until
length, SHA-256, strict JSON, subscription ID and projection validation succeed.
Obsolete callbacks cannot change a new attachment; failed fetches preserve edits
and request a fresh subscription. Successful installation queues release before
polls/mutations; release deadlines retry idempotently. Malformed payloads block
and queue cleanup. Resource transfer already verifies bytes; the core also checks
them so an adapter cannot bypass integrity before installation. A native macOS
test transfers a snapshot larger than the control limit, changes the document
before downloading it, then proves the original snapshot and following ordered
event converge through the actual controller. Pure tests exercise corrupt data,
cleanup ordering, stale fetches and retained edits. Unary snapshot responses
remain control-only and size-bounded. The engine accepts compatibility-9 uploaded
mutations; the controller selects inline or uploaded apply by complete envelope
size, as described above. Generated adapters and full application boot remain
pending.

Native compatibility 6 adds `DocumentFeedItem::Bulk`. In the opt-in resource
service, a poll response that exceeds the control limit instead carries a handle
for JSON `DocumentPollReply`, with the same subscription/cursor and an Event
item. Small events, idle and resync messages remain inline. The consumed event
is retained before awaiting a capture worker; cancellation or capture failure
leaves that event/cursor available for retry. One pending event and one cached
published reply are retained per feed. Replacement/unsubscribe interrupts capture
awaits while actual workers retain their existing permits and runtime leases.
An unreleased live handle replays unchanged; released/expired event tickets
require resubscription. Scope and byte quotas still apply.

The client tags each fetch as a snapshot or poll delivery, retaining the poll's
previous and proposed cursor. It pauses new polls/mutations during a fetch,
verifies bytes and the inner subscription/cursor/Event shape, and applies the
event before advancing the cursor. Explicit release precedes subsequent sends.
Bad payloads cannot advance the projection; failed/obsolete fetches preserve the
existing reconnect and edit rules. Native tests stall actual entropy after an
event is consumed, cancel the RPC while its worker remains active, retry the same
event/cursor, download it over a separate admitted socket, and observe subsequent
durability. They also verify live handle replay and Gone after release. Pure
tests check cursor/subscription/kind/hash mismatches and duplicate completion.

Native compatibility 4 adds an optional `bulk` handle to the dialer's hello
metadata, alongside its declared client. The outer version-recovery envelope
remains readable by older version-only parsers. An acceptor never selects this
role in its reply. `connect_bulk` refuses incompatible peers; the server also
rejects incompatible/disabled resource requests before device registration.
Missing declarations or invalid handle IDs fail negotiation. The successful
version exchange alone does not prove admission or a successful ticket claim.

The opt-in local resource supervisor validates that both device/resource owners
belong to its exact endpoint. It permits at most 128 negotiating/active streams
combined, with the resource owner still limiting live control-session owners to
64. Default RPC-only modes retain their 64-stream cap and refuse resource routing
even for an otherwise valid ticket. Each compatible declared resource stream
must pass OS-user verification, durable device admission and the resource
owner's exact device/descriptor/lifetime/exclusive-read checks before any offer
or bytes are sent. Resource streams never invoke the RPC factory, allocate
another control-session owner or dispatch capability methods.

Admitted control factories receive their local client and optional bulk-session
owner; public recovery peers receive neither. Dedicated downloads use the
negotiated reader/writer parts, preserving buffered bytes while lowering resource
frame limits. Session close, ticket release/expiry and supervisor stop cancel
transfer work. The supervisor drives idle expiry once per second with skipped
missed ticks, then joins peer tasks and drains device admission work on stop.
Resource capture/native-worker lifetimes remain the owning composition's
responsibility. This does not turn the executable scaffold into a running app.

Real macOS socket tests exercise repeated multi-window downloads, refusal before
the first offer for invalid claims, wrong devices/descriptors, incompatible or
undeclared peers, RPC-only mode refusal, control-close revocation and shutdown
during an observed credit wait. An expiry scheduling test advances a paused
clock only after native admission/RPC completes. Wrong-runtime owner wiring
fails before an accept loop starts. Document RPC still needs to issue handles
and the client still needs to fetch, verify and install their typed payloads.

Version negotiation uses a dialer-first hello exchange, so bounded stream buffers
cannot deadlock on two simultaneous hello writes. It preserves post-hello bytes
already buffered for the next consumer. The caller's absolute deadline is capped
at five seconds for the whole exchange; failure or cancellation drops the owned
stream. Product-version strings are limited to 128 UTF-8 bytes. Equal native
integer compatibility versions yield compatible metadata; different integers
yield recovery-only metadata, while a foreign protocol or non-hello first frame
fails. Native compatibility 2 extends the hello's existing version metadata with
an optional client declaration, keeping the outer envelope readable by native-1
version-only readers. Declaration-free hellos retain their previous wire shape.
The declaration contains an opaque public-key byte sequence (1–4096 bytes), a
nonempty display name (at most 128 UTF-8 bytes, no controls), and at most 64
feature names of at most 64 bytes each. Recognized client features follow the
closed architecture set; bounded unknown names are ignored. Key format,
canonical key encoding and possession verification belong to native key/TLS
ports, not this untrusted wire record. An acceptor never declares a client in its
response. Negotiation alone does not authenticate or admit a device. Runtime
admission and RPC dispatch must retain
and enforce its scope; incompatible clients may access only version/update
recovery operations.

The initial RPC session consumes a negotiated connection and a trusted admission
result supplied by composition. Peer JSON never selects admission. Pending peers
can call public recovery methods. API callers and admitted workspace clients
receive their declared scopes on compatible connections. On a mismatched
connection an owner-verified Unix runtime can authorize a declared client with
a higher wire version for the local repair scope. That scope permits public
version and local repair methods, with workspace operations still blocked.
The version method currently accepts null parameters and returns `VersionInfo`.
Network-device/token authenticators and cross-language capability/client export
remain pending. Native Rust method generation is described below.

Native Rust method declarations now bind the wire name, parameter type, output
type, scope and timeout in one protocol-owned list. A private declaration macro
generates public method marker types, a typed dispatch enum/decoder, the existing
name constants and immutable method catalogs. The pure `RpcMethod` contract
supplies typed JSON codecs;
request IDs, frame size, admission, cancellation and deadlines remain with their
existing owners. Rust callers cannot encode a method with another method's
parameter type. Generated dispatch decodes parameters only as the type bound to
the selected method; transport enforces admission before invoking that decoder.

The document controller selects typed requests and replies from its pending
operation. Runtime handlers match the generated typed calls and bind their
ordinary outputs to the declared type. Shared snapshot/resume capture uses the
protocol's generic record shapes with private Serialize adapters, preserving
worker ownership without copying entire documents or redeclaring wire fields.
This is native Rust contract generation; cross-language/mobile/API client
export, full capability composition and resource-stream generation remain pending.
It changes no legal wire shape and requires no compatibility increment.
Native socket/resource/process recovery scenarios pass through these generated
contracts. Catalog/codec tests preserve the existing names, scopes, deadlines,
null-only parameters and capture shapes; compile-fail examples reject mismatched
request/reply types. Evidence is in `reports/typed-rpc-*`.

Method declarations supply scope and a positive millisecond timeout. Sessions
accept strictly increasing request IDs (including rejected requests); invalid
IDs or frame directions close the connection. These IDs are not domain mutation
identities and do not implement durable deduplication. Each connection retains
at most 16 handler tasks, four queued responses and one writing response. Control
serialization stops at 1 MiB; oversized results become resource-exhausted errors.
Queueing and writing each have a five-second deadline. Method deadlines and
explicit cancellation drop handler futures; EOF, session cancellation or failure
aborts owned handler/writer tasks. A cancelled/completed race yields one response.
Handlers must propagate future disposal to actual jobs through resource-owner
ports; native process/job cancellation is not implemented by generic RPC tasks.

The initial Unix local supervisor is an explicit composition port on an acquired
endpoint. The composition root supplies its sole acceptor, service and shutdown
future. Its RPC-only modes retain at most 64 peer tasks, including peers negotiating their
hello, and immediately closes excess connections without allocating another
task. Negotiation has a five-second deadline measured from acceptance. Bad
frames, incompatible foreign protocols and failed peer sessions affect that
connection; transient accept/peer-user errors are isolated, while a fatal
listener error shuts down supervision. Aggregate closed/failed/capacity-rejected
counts saturate rather than accumulating unbounded diagnostics or peer content.

The recovery supervisor leaves all peers pending. Its local-device composition
variant admits compatible declared clients after OS-user verification and durable
device registration; declaration-free or incompatible peers remain pending and
may call only recovery methods. Cooperative shutdown interrupts negotiation, RPC reads and
response backpressure, then aborts and joins handler/writer tasks before joining
peer tasks. A service wrapper retains the endpoint in every peer, handler and
writer task. Cancelling the supervisor future still aborts these tasks; they
retain the endpoint until their disposal has actually run. The domain owner
separately orders durable flush and resource shutdown before releasing its own
lease. Native macOS tests cover compatible/incompatible version RPC, malformed
peers, stalled negotiation, capacity, pending-scope denial, active-handler
shutdown and cancellation with endpoint reacquisition. This supervisor port alone
does not publish a running workspace status.

`EngineConfig::start_local` explicitly composes endpoint acquisition, document
restoration, strict local-device records and the memory-backed bulk resource owner.
It requires an injected document guard; no permissive application guard is
invented. Security startup failure drains/joins the document owner before
releasing the endpoint. `LocalRuntime::serve` supervises both the local resource
server and document owner: unexpected owner failure stops serving. Ordered stop
joins peers and device workers, freezes/drains bulk captures, then flushes and
joins the document owner before releasing the remaining endpoint lease.

On Unix, `cate-engine serve ROOT --data-root ABSOLUTE_PATH` runs this composition
in the foreground. Both paths are explicit and runtime data must remain outside
the project. SIGINT/SIGTERM handlers are installed before startup and request the
ordered stop. One flushed stdout JSON line announces local service readiness
only after restoration/admission owners are ready. It includes version, epoch,
runtime ID, socket, `local_only: true` and a `document_mutations` record listing
registered panel kinds plus `requires_supported_document: true`. Output
failure also drains the runtime. Direct invocation stays in the foreground and
opens no network listener or full `runtime.json` workspace status. The native
bridge launcher uses a child-only startup option to begin a new OS session
before threads/resources, with all three stdio handles assigned to null.

The executable registers the actual stateless Surface/Canvas guards. It accepts
their document edits while rejecting mutations of documents containing
unregistered resource types or unsupported record fields. Restored unsupported
documents remain readable; they are not quarantined or silently discarded by
this partial registry. Worktree record changes still require their unimplemented
resource owner. Version, document reads/subscriptions, verified bulk downloads
and flush remain available. The library composition accepts additional kinds
only when their definitions and actual guards are explicitly registered. Native macOS tests launch the real engine binary, restore durable
data across fresh epochs, check OS-user/device scopes and bulk reads, verify
mutation rejection and competing-start failure, and signal both graceful exit
paths before endpoint reacquisition. Invalid security evidence remains in place
with no readiness announcement. Library tests prove guarded writes are flushed
on stop and an injected owner failure shuts down the server. Full domain/session
startup, status publication and other platforms' native boot remain pending.

Unix `cate-engine bridge ROOT --data-root PATH` connects to the existing private
endpoint first. If absent/refusing connections, it launches its exact current
executable once with explicit argument vectors, the same paths and a new OS
session; it never invokes a shell or an executable from project content. Unsafe
pre-existing endpoints fail without launching or replacing anything. During its
own live candidate's bind/chmod publication window it may wait, but every dial
still enforces the private socket/user checks. A separate declaration-free hello
probe confirms real service readiness before opening the opaque client stream;
a bound socket alone cannot hide failed security restoration. An incompatible
Cate version can still negotiate recovery; no client/device scope comes from the
probe. Competing launchers use the one runtime endpoint and do not repeatedly
spawn after a candidate loses. During service startup, the engine can wait up to
three seconds for transient local registry contention without spawning again.
Endpoint/hello startup has a ten-second async budget. Native process creation
and filesystem calls remain synchronous.

The launcher stores the actual child handle in a caller-owned slot before
awaiting readiness. Cancellation/failure cannot lose that job identity; callers
can reap their own candidates. A successful daemon is independently owned by the
runtime lifetime policy, so bridge disconnect does not terminate it. The bridge
process reaps an already-exited child and lets a live daemon continue. Installation,
build selection/update and detailed launcher diagnostics remain pending.

For a verified installed executable, pass `--install-root` to the Unix bridge.
The bridge checks that its running executable belongs to its compiled build
under that private root, then holds the build-use lease through forwarding.
If it launches a detached engine, the child inherits the lease. Remote-machine
orchestration still needs to supply the selected installation root.

The shared launcher now lives in transport as `connect_or_launch_local`, accepting
an injected endpoint, trusted native command and caller-owned candidate slot.
Foundation's `local_runtime_command` constructs the explicit engine invocation
from `WorkspacePaths`, an executable path and a bounded idle grace. It revalidates
workspace/data aliases before use, keeps arguments as OS strings and assigns
private stdio plus the engine's detached-session flag. Constructors launch no
work; executable installation/integrity and user workspace trust remain separate
composition ports. The engine bridge is a thin composition of these interfaces.

Before cold startup the desktop can inspect the same validated active
registrations used by the runtime's overlap check under a shared registry
lock. It returns the requested and active native workspace paths when the
roots overlap. The inspection creates no registry records and the runtime
still decides admission under its exclusive lock. A startup timeout can report
a verified overlap that appeared during launch. A selected machine bridge
uses the same registry proof after its connect-first probe. An overlap returns
a dedicated process status before any install upload. The desktop retrieves a
bounded read-only report from the same machine and checks that the returned
roots match the requested folder and overlap by path component. Graphical
presentation remains pending.

The desktop's `open_local_workspace` opens a strict workspace/client-bound
recovery owner before it can spawn, refuses recovery directories within the
project even through symlink aliases, connects/starts the runtime and performs
real declared-client negotiation. It adopts that connection into the bounded
reconnect driver without discarding its socket. A returned driver is synchronizing;
a real validated snapshot is still required for live state. Native tests use
actual engine processes to prove first launch, detached session/group identity,
reuse with no candidate even when an executable is absent, independent idle exit,
and refusal of corrupt recovery/project-owned state or changed data aliases.
Existing bridge process tests still cover shared startup cancellation, concurrent
starters and endpoint refusal. The startup job's actual `Child` remains in the
caller slot across cancellation/failure and is not killed on client disconnect.
Desktop `LocalRuntimeJobs` now supplies an application-owned registry with at most
128 startup reservations. Unique endpoint-bound leases implement the same launch
slot interface as the bridge's raw `Option<Child>`. Dropping a lease after startup
or cancellation retains its actual child in the registry. The application drives
nonblocking `reap` or async `step`; exit events are reported once and periodic
poll deadlines survive cancelled waits. An active exited slot retains its cached
status, preventing repeated launch after a losing candidate. Closing admission
freezes reservations and startup, then `handoff` transfers remaining handles only
after active leases close. Neither connection closure nor registry polling kills
live runtimes. Four native lifecycle tests cover cancellation, actual exit and
reaping, bounds/endpoint checks, and explicit ownership transfer. The first-launch
engine test now retains and reaps its candidate through the registry after client
closure. Application-root integration, final-exit wiring and automatic local
relaunch after later crashes remain pending.

CLI inspection/readiness metadata no longer serializes native paths as required
UTF-8. Existing text fields retain their strings when representable and are null
otherwise. `inspect.native_paths` and `serve.socket_native` carry tagged
`unixBytes`/`windowsUtf16` records. A Unix subprocess regression verifies exact
non-UTF-8 inspection without creating state; readiness fixtures verify exact
socket bytes. This fixes the prior JSON macro panic rather than inventing a
lossy endpoint. Filesystem support for particular names remains an OS decision;
inspection alone does not establish native creation support for such names.

Auto-started engines use a thirty-second client-free grace (configurable from
one to 3600 seconds). Direct `serve` remains available until signalled unless
`--idle-timeout-seconds` supplies a grace. Admitted control-session owners retain
this initial runtime; pending/recovery probes and resource-only streams do not
add owners. Resource transfers depend on their live control owner. Bounded watch
state observes every count change, including coalesced quick connect/disconnect,
and restarts a full zero-client grace. Expiry rechecks/finalizes idle under the
same locks as new admissions, preventing an admitted client from racing idle
stop. Ordered resource/document shutdown still runs. Managed terminal jobs and
text buffers participate in lifetime decisions. Deliberate stop persists its
epoch and sends it to admitted workspace clients before closing their streams.

The bridge forwards opaque bytes, preserving normal and dedicated bulk hellos
and frame boundaries as seen by the normal decoders. Stdout contains protocol
bytes only; no readiness JSON, logs or admission decisions are inserted. Each
direction has two queued 64-KiB chunks plus bounded in-flight buffers. Actual
upstream writes and acknowledged stdout writes/flushes have five-second stall
limits. Either EOF closes the connection and drains queued stdout within the
same finite flush bound. Two process-contained OS threads own only stdio and
queues, never endpoint leases; they avoid Tokio blocking-stdin shutdown hangs.
A failed/stalled pipe ends the bridge process, which also ends any blocked stdio
thread. This adapter is confined to the standalone binary, not a reusable thread
adapter inside long-lived shells.

Native macOS tests launch real engines and bridge processes with actual pipes,
transfer and verify a multi-window bulk snapshot, preserve device admission,
observe remote close while stdin remains open, and bound blocked stdout/upstream.
Other tests prove candidate session/process-group detachment, shared concurrent
startup, existing-runtime reuse, explicit child ownership after cancellation,
failed security restoration and unsafe-endpoint refusal. Workspace paths include
spaces, quotes and shell metacharacters. An admitted client keeps the daemon
alive beyond its grace; final disconnect reaches actual graceful child exit.
The desktop machine workspace launcher now owns the bridge command and its
framed connection. It supplies an absolute startup deadline without changing
the handshake cap for direct local connections. Native macOS tests execute the
SSH command string through a POSIX shell fixture and use real engine pipes.
Authenticated remote-host tests, native credential prompts and Windows WSL
process integration remain pending.

The machine launcher can open the workspace with the shared desktop document
session and reconnect controller. It keeps the negotiated framing state and
owns the bridge process for the life of each connection. Reconnect attempts
and dedicated bulk transfers invoke the bootstrap engine's
`bridge --existing-only` command. That command dials the private workspace
endpoint without starting a runtime or consulting the engine selection.
The primary connection still follows connect-first signed startup. A native
fixture verifies a bulk snapshot, a durable edit sent over the upload
channel, reconnection to the same runtime epoch and refusal to start a runtime
after its idle exit. The native workspace picker remains pending.

Native compatibility 11 adds ephemeral workspace presence. Each admitted control
connection may explicitly publish up to 32 viewed panels, an optional focused
panel within that set, attention and an interaction flag. Identity, display name
and recognized features come exclusively from that connection's admitted device
metadata. Polling alone publishes no presence. Multiple connections from one
device retain separate ephemeral connection IDs; consumers group by device ID
without merging away per-connection features or focus. Stale panel IDs are
presentation hints, never authority to operate on resources.

The runtime epoch admits one presence authority, even after its shutdown/drop;
recreating the authority requires a new runtime epoch so IDs/revisions cannot
reset underneath clients. The owner retains at most 64 published connections,
with no disk state.
Updates carry positive connection-local report IDs. Exact retries return the
original cursor without refreshing activity; changed/retired IDs conflict and
failed reports consume no ID. Updates advance a runtime-epoch revision; higher
IDs with identical non-interaction data do not manufacture changes. Interaction records runtime-monotonic milliseconds;
snapshots include observation time so clients can calculate age with an injected
elapsed duration. Dropping a publishing control owner removes its entry. Runtime
shutdown clears presence and interrupts polls. Counters fail explicitly on
exhaustion rather than wrapping.

`presence.poll` accepts an optional epoch/revision cursor and returns the latest
full bounded snapshot immediately for a new, changed, future or foreign cursor.
An unchanged cursor waits up to 25 seconds; cancellation consumes no update and
one poll per connection may wait. Snapshots refresh observation time even when
idle. This is replaceable state, so intermediate revisions may coalesce without
inventing lossless event history. `presence.update` returns the accepted cursor.
Both are workspace-scoped typed contracts. The local runtime composes them with
document methods on the same control endpoint; resource-only streams do not
publish presence. The pure client projection validates whole snapshots before
replacement and clears online state explicitly on disconnect. The desktop
composes presence polling with its admitted connection.
Compatibility 181 identifies the requesting device in every presence snapshot
from the runtime's admitted connection. Mobile can filter its own overlapping
connections before its current attachment publishes, including when all
publication slots are occupied.

The pure presence connection controller owns one poll and one report in flight.
Report IDs are allocated internally; deadline retries retain the exact report,
while newer view state coalesces behind it and interaction flags are accumulated
only for the current attachment. Publication at the runtime bound leaves the
validated poll live. The controller resumes with the latest view once a newer
snapshot shows a free slot and discards activity recorded during the refusal.
A new attachment first validates a snapshot,
then reannounces the latest view without replaying prior activity. Update
acknowledgements never roll back the projection's polling cursor. Malformed
replies and permanent failures block and retire pending effects; old generations
cannot restore online state.

The Unix document session optionally composes presence on its existing admitted
control connection. A bounded adapter maps each controller's logical request IDs
to one increasing wire sequence, routes responses/deadlines/cancellations back
to their owner and ignores retired wire replies without unbounded tombstones.
Queued requests cannot receive a reply before actual enqueue. One existing
reader/writer retains partial progress across cancelled steps; there is no second
control connection or detached presence task. Document recovery still checkpoints
operation keys before any queued frame crosses the storage barrier. Presence
stores no checkpoint. Disconnect clears online state and drops queued activity;
reconnect retains only the latest view. When enabled, readiness requires both
validated document and presence state from the same runtime epoch; an epoch
mismatch closes the transport while retaining the document journal. The desktop
enables presence during workspace opening, before exposing the interactive
workspace. It uses the same connection for collaborator indicators, active-window
attention and viewed panels from the rendered canvas or dock. It reports canvas
or terminal focus only when the window and the relevant focus target are active. Mouse and
keyboard input record activity. The native view associates reports with its
current attachment and groups peer connections by device for display.
Feature-broker composition remains pending.
Pure tests verify snapshot gating, report/cursor retries, coalesced interaction,
late acknowledgement ordering and attachment retirement. Native fixtures cover
shared wire IDs, report deadlines, canceled steps, late replies, epoch mismatch
and readiness waiting for both projections. A real engine-process test enables
presence before/after document connection, interleaves a large stateless upload
with presence, checks control IDs despite separate bulk streams and reconnects
without replaying activity. Existing document checkpoint/crash tests also pass
with the shared request router. Results are in `reports/presence-client-*`.

Native local-runtime tests verify admission-derived metadata, two connections
sharing a device identity, exact/retired report handling, failed-report retries,
disconnect removal, document coexistence and empty presence after a new epoch.
Owner tests obtain clients through actual native admission and cover poll
cancellation, idle observation-time refresh, coalescing, shutdown, capacity,
wrong-runtime wiring and the largest permitted snapshot fitting a control frame.
An epoch-ownership test refuses a second authority even after shutdown/drop.
A private arithmetic fixture separately forces counter exhaustion; it makes no
authentication claim. Pure tests reject malformed/stale snapshots without partial
replacement and ignore callbacks from retired attachments. Results are in
`reports/presence-*`.

The initial pure `PanelRegistry` holds explicit immutable definitions and rejects
duplicate kinds, multiple placeholders, invalid sizing and unregistered kinds.
Surface and Canvas declare their labels, default titles, logical default/minimum/
drop sizes, placement/creation flags and field validators once. Both declare no
custom record fields and have no session state, matching the legacy definitions;
Canvas nodes/docks remain document data. The model checks common record/document
invariants, and definitions check their declared fields/placement constraints.
No default definition makes Terminal/Editor/Browser/Review appear implemented.

`PanelDocumentGuard` pairs each definition with an injected read-only resource
guard plus an explicit document-wide owner guard. It validates both original and
proposed documents before calling owners; shared owner instances run once with
the whole change, including across global/panel registrations. The executable's
stateless owners have no native resources, while its global guard rejects changes
to worktree records. Native resource factories, session channels/operations,
settings/API/keyboard/feature metadata, retained removed-session state and actual
dirty-buffer guards remain pending. Registry routing tests use fake owner ports
only and do not claim native buffer/resource coverage.

`Operation::ReplacePanel` keeps the ID, placement, dock/node geometry and relation
edges, while replacing the record. Only an ID present before the batch can be
replaced. Replacing an empty Canvas removes its canvas record; a new Canvas gets
a new empty record, subject to normal ID and no-nesting validation. Nonempty
canvas replacement fails atomically, so contents cannot disappear implicitly.
A batch guard receives disjoint final `removed` and `replaced` sets; their union
names old resources being retired. Explicit discard can name either, but cannot
name an unrelated panel. Replacement followed by removal appears only in the
removed set. Same-ID remove/recreate is still rejected; explicit replacement
cannot bypass guards. Model code starts/disposes no sessions.

Native macOS tests drive actual engine mutations through the picker/Canvas/child
lifecycle, reject resource-backed kinds and unknown fields without consuming
operation counters, then prove six accepted edits durable across signal shutdown
and a fresh-epoch restart. Pure tests cover identity/placement/edge preservation,
canvas alias/nesting/content rejection, discard checks, shared guard invocation
and optimistic replacement replay after a lost non-durable acknowledgement.
These are backend/model contracts; native panel views and full session ownership
are not claimed by them.

Native compatibility 8 adds `SetSplitRatios` and `CloseWindow`, and extends split
placement to existing split groups. Split IDs resolve across window docks and
canvas mini docks. A weight update must match the current child count and contain
positive finite values; normalization scales by the largest weight before
summing so large valid inputs cannot overflow. Unrepresentable positive results,
wrong types/counts and missing IDs reject the complete batch before guards.
Only weights change: tree identity, panel placement and unrelated docks remain.

For split placement, the `stack` target field can identify a stack or whole split
node. A matching-axis target group gains a child at its edge while preserving its
ID. A matching-axis parent can add a sibling beside a differently oriented child
group. Either way every sibling of that split then gets an equal share, as in
legacy (three panes take a third each), and the requested ratio applies only to
a new wrapper. Otherwise placement wraps the target with the caller's new split
ID. Explicitly targeting an inner same-axis group preserves that inner identity.
Removal renormalizes the remaining weights without subtracting nearly equal
values to zero.

Closing a detached window removes its docked panels, any owned canvases and their
contained panels, and related edges. The main window cannot be closed; absent
windows fail explicitly. The single whole-batch guard sees every retired panel
and its discard intent before any state is committed. Other windows and their
resources remain in the document. These operations edit shared existence/layout,
not device window bounds, canvas viewport or terminal resource dimensions.

Model tests cover numeric extremes, malformed resize atomicity, window/mini-dock
lookup, equal same-axis group insertion and complete close/discard sets. Pure client
tests replay a lost non-durable resize across an epoch change, then converge a
window close. A native macOS subprocess test submits actual RPC mutations,
restores a persisted three-child mini dock after signal shutdown, closes its
window and verifies all contents/relations gone with durable proof. This proves
backend document behavior; native OS windows, rendering and actual dirty-buffer
resource guards remain pending.

The Unix local-device owner holds the endpoint lease, claims one writer per
endpoint and stores format-1 `devices.json`. Device IDs are lowercase SHA-256 of
`cate-device-v1\0` followed by the declared public-key bytes. Records retain that
key and the device name; actual client features belong only to the live
connection. Reconnection preserves identity and can durably update the name.
The registry holds at most 128 devices in at most 4 MiB. It opens with strict
JSON schema/domain/private-file validation: corrupt evidence stays in place and
startup fails, without quarantine, deletion or a fresh security default. Missing
state is distinct and is created only on the first successful registration.

Serialized native admission work runs off the executor. At most eight submitted
workers retain permits through actual completion, even if async callers cancel
or the five-second admission deadline expires. Workers retain the endpoint and
single-writer claim throughout native I/O. Before admitting an existing device,
the owner checks that disk state still matches its in-memory authority; write
publication also uses the store's optimistic conflict check. An external edit,
I/O or uncertain-durability failure blocks further admissions until owner restart;
capacity rejection alone does not block known devices. External changes racing
the final check still need watcher reconciliation. Local records do not supply
network authentication, pairing, revocation or native key generation/storage.
Registry shutdown freezes all handles against new admissions and acquires all
worker permits before returning, draining native work even after waiter
cancellation. The local-device supervisor performs this drain after peer shutdown
on both normal stop and listener failure. Abrupt supervisor cancellation still
retains ownership through the actual worker lifetime.
The local service factory receives an unforgeable admission result with device
ID/features, or no client for recovery, while the supervisor selects access scope.
Native macOS tests cover registration-before-dispatch, restart, name/feature
changes, security evidence, external-edit blocking, ownership, capacity and
bounded native workers and draining shutdown after cancellation. Full domain boot
and network security composition remain pending.

Keep configuration and workspace structure in hand-editable JSON with one
writer per file, debounced atomic writes, external-edit handling and corrupt-file
quarantine. Give terminal history, buffer recovery and recorded changes explicit
retention policies.

The Unix JSON storage primitive is single-owner and requires an injected
owner-private directory and explicit positive byte limit. Load returns missing,
a validated value or a quarantine warning; it never substitutes a default.
Regular input files must be owner-owned mode 0600 with one link. Symlinks,
special files and unsafe permissions fail without repair. Reads/serialization
are bounded; malformed/schema-invalid, domain-invalid and oversized files move
to uniquely named quarantine siblings without replacing earlier evidence.

Save requires a prior load, validates the value, writes a private exclusive
staging file in the same directory, syncs it, atomically replaces the destination
and syncs the directory before success. Staging cleanup checks inode identity.
The last loaded/written content fingerprint is checked both before staging and
before publication; observed external creation/edit/deletion requires reload.
When the loaded slot was missing, publication also uses an atomic no-replace
rename so a file that appears after the final check survives.
These are optimistic checks, not filesystem compare-and-swap against concurrent
external writers. Owner watchers must reconcile edits during the publication
window. A post-publication directory-sync error means uncertain durability:
invalidate the write baseline and issue no durable acknowledgement.

Storage uses descriptor-relative Unix operations and performs blocking sync I/O;
owners must schedule it off the interaction executor, supply runtime writer
exclusion and retain quarantine warnings. The document owner supplies coalescing
writes and runtime warning retention. `quarantine_external` moves an external
change aside for owners that keep their in-memory authority, and
`expire_quarantined_artifacts` bounds evidence by count and age. The document
owner uses both as described above. Other owners load strictly and fail startup
on invalid evidence instead of quarantining it. The runtime document adopts a
valid hand edit only at startup, as legacy did. A subprocess fault test kills
the writer after the staged bytes are written, after the staged file sync,
before and after rename and after directory sync, then reloads strictly. Further
fixtures construct the disk images a power loss can leave (a torn or empty
staged file, or a rename that never reached the directory) and verify the
previous committed value survives and staging is pruned. These model the
outcomes; they do not cut power to a disk, so kernel write ordering itself is
unverified, as is the equivalent Windows ACL/durability implementation.

## Terminals

Use [portable-pty](https://docs.rs/portable-pty/latest/portable_pty/) for
PTY hosting and
[alacritty_terminal](https://docs.rs/alacritty_terminal/latest/alacritty_terminal/)
for parsing and screen state.

The pinned Unix PTY adapter uses a reviewed source patch to portable-pty 0.9.0
for explicit command construction. Its `new_explicit` path never inherits the
parent environment, consults the OS account database, resolves a default shell,
adds SHELL, searches PATH or substitutes a home directory for a missing cwd.
Existing upstream default-shell behavior is unchanged and unused by Cate. Retain
the upstream archive digest, MIT notice, exact patch and per-file digests under
`third_party/portable-pty`; the root workspace owns dependency resolution and lock.
Application crates forbid unsafe code except for the Desktop's private macOS
browser broker binding, which owns the native C ABI boundary. PTY descriptors are duplicated
through the reviewed filedescriptor safe API and set nonblocking before startup.
This primitive does not implement shell/login environment discovery.

The pinned portable-pty patch also provides the macOS process identity edge
for detached Claude Code, Codex, and Grok hooks. It ties the peer's kernel
audit token to a current process incarnation. The runtime checks live
ancestry to the owned PTY child and revalidates the chain immediately before
admission. The installed Codex
gate uses a reviewed hook, a confined account-free CLI and an isolated
Responses service to verify the terminal association and unrelated-peer denial.
The installed Claude Code fixture exercises the same identity checks with
the signed CLI and an isolated Messages service. Its transcript traversal can
follow internal attachment parent links on the selected branch while keeping
the visible conversation limited to user and assistant text.

### Terminal parser ownership and bounds

The engine uses alacritty_terminal 0.26.0 without default/serde features. A pinned
VTE 0.15.0 source patch bounds std OSC storage to 64 KiB, discards oversized OSC
commands without dispatch and exposes a sticky overflow observation. The runtime
blocks a managed screen on overflow rather than continuing from truncated control
commands. Source/patch/license inventories use the same setup/check verification
as portable-pty. No external clipboard action is performed by parsing output.

A managed screen and its actual PTY belong to the same runtime process entry.
Read and parse complete together on the retained native worker; caller cancellation
cannot consume managed output before parsing. Raw byte reads cannot compete with
a managed screen. Screen cells, history, combining marks, metadata and generated
replies have explicit limits; exceeding a limit blocks the managed screen and
stops its child. This native composition is extended by the portable records and admitted feeds
below; client feed composition and rendering remain pending.

Compatibility 162 adds `terminal.scrollback` and `terminal.setScrollback`.
The terminal process owner serializes changes with screen operations. An
epoch and revision guard the write to `terminal-history.json` and an exact
retry returns the same receipt. A committed override is applied to the
existing screens before acknowledging the request, and restored on runtime
startup. A missing preference or a cleared override uses each terminal's
launch value. Managed screens recompute the effective capacity on resize
within the existing wire and cell budgets.
The desktop Terminal Settings control reads the active workspace preference
and saves or clears it against the displayed epoch and revision. A conflict
refreshes the displayed value. A reconnect retires a stale editor snapshot.

### Native PTY implementation status

`NativePty` owns a portable-pty master and a safely duplicated nonblocking
filedescriptor handle. The owning trust registry starts PTY children through the
same atomic grant/root checks as ordinary native processes and retains their
actual `std::process::Child`. The registry cap of 64 includes PTYs and reaped
receipts. Explicit engine composition ports read or write at most 16 KiB per call,
report WouldBlock separately from EOF and preserve partial-write counts. There
are no I/O threads or application input/output queues. Kernel buffers provide
backpressure; the caller must drain output concurrently with process completion.
These raw engine ports have no byte-delivery retry protocol: the future terminal
owner must retain in-flight read results across cancellation until parsed, since
canceling after the native read can discard returned bytes.
Reads do not resize. An explicit validated resize updates kernel dimensions;
rows/columns are nonzero, at most 4096 each and at most 1,048,576 total cells.

Stop/revoke/shutdown signal the directly owned child, close every PTY master
handle, then wait for actual exit before releasing activity. Closing first is
required on macOS: a child exiting with unread output can otherwise remain in a
kernel drain while the owner waits indefinitely. Natural exit retains the master
for output drain until the receipt is consumed, abandoned or explicitly stopped.
Linux PTY EIO after slave closure is normalized to EOF. No cached PID is signaled
after reaping. Process-group signaling is best-effort assistance, with no claim of
full descendant containment.

Three native PTY tests verify real controlling terminals, all three terminal stdio
handles, isolated cwd and absent inherited HOME, Unicode input/output, explicit
resize, size/input bounds, output drain through natural exit, unread exit-output
cleanup and revocation with a full output buffer. The prior macOS drain hang and
native stack capture are retained in reports. These ports do not yet implement
terminal RPCs, tokens, shell/login resolution, logs,
restore, suspension, client rendering or terminal/agent panel resource guards.
Managed parsing is described below. Native PTY execution on Linux/iOS/Windows
remains unverified; the non-Unix adapter
is not enabled by this Unix-only integration.

The enabled Unix graph adds eleven dependency identities: portable-pty 0.9.0,
filedescriptor 0.8.3, nix 0.29.0, serial2 0.2.39, shell-words 1.1.1,
downcast-rs 1.2.1, cfg_aliases 0.2.2, anyhow 1.0.104, log 0.4.35,
thiserror 1.0.69 and thiserror-impl 1.0.69. The pinned source's PTY allocation,
controlling-terminal setup, session creation, stdio duplication, child ownership,
environment construction, descriptor duplication/nonblocking I/O and native
platform dependencies were inspected. The build uses native OS APIs and no new
SDK. This is not a complete independent audit of upstream unsafe code. MIT is
elected for ten identities and Apache-2.0 for serial2; unmodified notices are in
`docs/licenses`, with URLs, archive and notice digests in
`reports/pty-dependency-review.json`. Cargo.lock pins registry packages; the
patched portable-pty archive and all source/patch/notice digests are pinned in its
provenance file. `xtask setup/check` verify its complete source inventory; exact
patch replay against the upstream archive was separately verified. Windows-only
metadata dependencies remain absent from shipping graphs because this adapter is
Unix-only. No license exceptions, duplicate skips or advisory ignores were added.
Full distribution notice packaging remains pending.

The direct Quinn graph uses the same build-time `cfg_aliases` version as the PTY
adapter. The portable-pty patch pins nix 0.29.0 to align the resolved graph, and
the native PTY test verifies explicit process execution failures at that pin.
[nix 0.29.0 MIT license](licenses/nix-0.29.0-LICENSE)

### Managed terminal screens

`TrustHandle::start_terminal` creates an Alacritty screen and real PTY under the
same serialized trust/root authority. At most eight managed screens, including
retained exit receipts, share the existing 64-process registry. Configuration
injects history and a complete ANSI/default palette. Screen sizes are nonzero,
no larger than 256 rows/512 columns or 16,384 visible cells; visible plus configured
history is limited to 65,536 cells and history to 4096 lines. Invalid size/history
is rejected before PTY creation. Resize validates both screen and PTY dimensions
before changing either; reading/observing never resizes.

The existing runtime native reaper reads and parses at most four 16 KiB chunks
per entry per pass. These actions run together on its retained worker: aborting a
pump caller cannot consume bytes without installing them in the authoritative
screen. Managed screens exclude raw byte reads. Natural exit keeps activity and
the master until EOF/output parsing completes, and receipt consumption cannot
forget that drain. Synchronized output is flushed after its 150 ms parser timeout
or EOF/explicit stop, so a final update survives exit. The runtime drives this
without a client or a test-side byte reader.

Generated terminal replies have a 16 KiB bound and preserve partial writes. They
are sent before more output is parsed or user input is written; the owning screen
retains any unwritten suffix. Cursor/device/size replies and palette queries are
handled in the engine. Clipboard load/store events are counted and denied without
OS or client clipboard access. A future declared client policy must mediate any
clipboard support. Metadata is limited to a 4096-byte title, 64 pending events,
256-byte link ID and 4096-byte URI. Retained cells/history are checked after each
bounded parse for at most 64 combining characters per cell and 1 MiB of combined
extra-cell/link bytes. VTE synchronized buffering has its upstream 2 MiB bound.
An exceeded limit or native pump failure blocks only that screen, closes its PTY
and joins its child; it does not revoke trust for unrelated workspace work.

Native snapshots preserve cells with styles/colors, combining/wide-cell flags,
shared hyperlinks, cursor, modes, dynamic colors, injected palette, title,
history length, revision and blocked status. They are engine composition values
using upstream cell types, not wire records or client-ready DTOs. Four parser unit
tests cover chunk boundaries, Unicode/styles/links, alternate screen, modes,
history, explicit resize, bounded OSC/combining/events, query replies, clipboard
denial and synchronized expiry. Four new real-PTY tests cover query delivery and
canceled observations, resource fault isolation, runtime-owned final synchronized
output through exit, and the retained-screen capacity. Tests execute isolated
fixture programs and never resolve account shell/home state.

This step does not implement compact screen deltas, scrolling operations or
shared-client screen subscriptions, terminal RPCs, selection/search/link-opening
policy, log/restore/suspension, tokens, panel guards, rendering or real agent TUIs.
Bandwidth/throughput, full-grid validation CPU cost, wakeups and memory acceptance
remain unmeasured. Native execution beyond this macOS host remains unverified.

### Portable screen records and client projection

Screen records are pure protocol data, separate from upstream parser types. Each
cursor binds runtime epoch, terminal ID and revision. Snapshots encode repeated
cells as runs, retain explicit attributes/modes, Unicode text, link tables,
cursor/blinking, palette, title/history and blocked state. Bounds cover dimensions,
cells, run expansion, strings, tables, patches and the serialized packet.
The standalone screen record format is version 1; it adds no RPC and does not
change admitted native compatibility until transport composition is implemented.

A delta names its exact base and next cursor, may shift the whole viewport by
rows, and carries changed cell runs and only changed metadata fields. Resize uses
a snapshot. Producers compare encoded sizes and fall back to a snapshot when a
delta is larger. Clients validate and build a candidate before installing any
change; an invalid patch never partially mutates the live grid. Reconnect clears
the old baseline. A snapshot or delta from a retired attachment cannot replace
current state, and repeated exact packets are harmless. A missing/conflicting base
requires explicit fresh synchronization in the future transport adapter. These
records do not authorize PTY starts, resizing, clipboard or link-opening actions.

### Screen record implementation status

The protocol crate now implements format-1 bounded snapshots/deltas and strict JSON
encoding/decoding without parser or native dependencies. Sizes are nonzero, at
most 256 rows/512 columns and 16,384 cells. Cell text is at most 65 Unicode scalars
and 260 UTF-8 bytes; HT is retained as the parser's tab-cell sentinel, other
control characters are refused. Attribute and mode bit assignments are owned by
the format and explicitly mapped from upstream names. Named/indexed/RGB colors,
underline color, cursor shape/blinking, 269 palette entries, title/history,
blocked state and denied clipboard counts are preserved. Link tables contain at
most 256 distinct ID/URI pairs (256/4096 bytes each). Strings, references, RLE
counts, flags, expansion lengths and sorted non-overlapping patch ranges are
checked. Invalid native projections return an explicit error; they are not
silently truncated or acknowledged. Projection limits can be stricter than native
screen storage; transport-level resource error presentation remains pending.

A standalone packet is at most 8 MiB, with unknown/duplicate JSON fields refused.
This is not permission to exceed the 1 MiB control-envelope limit: bulk/stream
framing is described by the admitted binary bulk feed below. Records were
introduced at compatibility 15; admitted feed methods advance it to 16.
`Frame::apply` validates into a separate candidate, including metadata/link
rebinding, and installs nothing on failure. Blocked state and denied clipboard
counts cannot roll back. Epoch, terminal identity and exact base revision bind
every delta, while coalescing may skip intermediate revisions.

The pure client `ScreenProjection` keeps one expanded grid and one exact delta
receipt. An attachment binds epoch/terminal, reconnect discards its baseline,
retired attachments cannot deliver or disconnect current state, and equal-cursor
conflicts never overwrite it. Exact retries are harmless. It parses no PTY bytes,
resizes nothing and performs no clipboard/link actions.

`ScreenPublisher` keeps one acknowledged baseline and one immutable pending packet.
Only the matching acknowledgement advances that baseline; an old acknowledgement
cannot retire a newer packet. The owner retains latest screen state independently,
so slow observers do not queue updates or block parsing. A producer selects a
full-viewport row shift using bounded row-hash comparisons, then computes exact
cell patches; hash collisions affect only candidate selection, never correctness.
It chooses the smallest encoded result among snapshot, direct patch and one scroll
candidate. Resize uses a snapshot. Per-connection subscriptions, aggregate viewer
memory/admission budgets and transport cancellation still require implementation.

Four protocol, three client, three publisher and one parser-to-client measurement
tests exercise strict validation, atomic failure, reconnect, retries, scrolling,
resize, coalescing and exact reconstruction. A deterministic 148-update sequence
compares every reconstructed grid and bounds each update by its snapshot size.
The real PTY scenario also converts colors/styles, combining/wide cells and
hyperlinks into pure records, JSON round-trips them into the portable client and
repeats after explicit resize. This is native composition evidence, not an
admitted terminal RPC, subscription, screen renderer or agent TUI test.

Debug synthetic payload measurements (100 updates each, initial snapshot excluded)
show 207,900 PTY bytes versus 33,686 screen bytes for a full-redraw workload;
echo uses 100 versus 39,429 bytes and scrolling 800 versus 95,663 bytes. All 100
scroll updates contain scrolling operations. Results include parser/conversion,
publisher, JSON codec and pure client application, but exclude PTY/transport/UI.
Timings and exact workloads are in `reports/screen-records-measurements.json`.
The redraw reduction is about 84%; JSON echo/scroll overhead remains a material
optimization requirement. These debug measurements do not pass shipping
bandwidth, CPU, memory or native rendering acceptance gates.

### Binary screen payload design

A separate binary codec version 1 represents the same validated format-1 screen
records. It keeps absolute epoch/terminal/revision binding and does not depend on
implicit connection state. The `CTS` plus version header identifies one packet;
unknown tags/versions, trailing bytes, overlong/overflowed integers and invalid
UTF-8 are refused. Counts and lengths are checked before allocation. Unsigned
integers use canonical unsigned LEB128; scroll rows use a bounded zigzag value.
Delta scope is stored once, with base and next revisions. Cell fields equal to
format defaults are omitted behind a checked field mask. Metadata patches use a
checked presence mask. Run encoding and all record bounds remain unchanged.
Decoder canonicality is verified against the encoder after semantic validation.

Encoding is an explicit publisher choice, with JSON preserved for diagnostics and
comparison. Packet selection compares sizes using that chosen codec. No new
compression or serialization dependency is introduced. This adds no admitted
method or control-envelope exemption; stream framing, subscription budgets and
shipping bandwidth/performance acceptance remain pending.

### Binary screen implementation status

The pure codec now implements the binary design without new dependencies. Binary
version 1 starts with `CTS` and byte 1, followed by snapshot/delta tag 0/1. The
scope contains bounded UTF-8 epoch, terminal ID and revision; deltas add only the
next revision because both cursors must share the same scope. Scroll uses zigzag
LEB128. Snapshot size, metadata and canonical cell runs follow; deltas contain a
metadata mask and sorted patch ranges. Length-prefixed strings retain the record's
existing limits. RGB values are three raw bytes, palettes have exactly 269 RGB
triples, booleans are exactly 0/1 and shape/color tags have explicit checked values.
Cell mask bits 0..4 indicate non-default foreground/background, underline, flags
and link; bits 5..7 are reserved. Metadata mask bits 0..7 indicate caret, modes,
palette, links, title, history, blocked state and denied clipboard count.

`ScreenEncoding` makes encoding/decoding explicit. Existing publisher callers keep
JSON by default; future screen stream composition should select Binary at its
composition root. A publisher's encoding is fixed at construction and survives
reset. Its size comparisons and `pending_bytes` use that choice, reproducing exact
packet bytes until acknowledgement. A test exercises a state where JSON selects
a snapshot while binary selects a delta, proving selection uses the chosen codec.
The real PTY test reconstructs the same rich screen and explicit resize using
both codecs, without interpreting terminal output in the client.

Four new protocol tests cover rich scalar/tag/default round trips, all truncation
points, a literal golden delta, signed scroll boundaries, maximum IDs/revisions,
all metadata fields, invalid UTF-8/tags/booleans/counts, integer overflow/overlong
representations, trailing data and explicit-default noncanonical encodings. A
2000-case deterministic mutation corpus asserts no panic and canonical re-encoding
for any accepted packet. Record validation and the 8 MiB bound apply to both
codecs. Unknown codec/format data is rejected rather than guessed or downgraded.

The same debug synthetic 100-update workloads use 3000/3301/5028 binary bytes for
redraw/echo/scroll, versus 33,686/39,429/95,663 JSON bytes: approximately
91.1%/91.6%/94.7% less. Redraw PTY payload is 207,900 bytes, echo 100 and scroll
800, with initial snapshots excluded. Binary therefore remains larger than raw
PTY echo/scroll payload. Both codecs reconstruct every frame exactly, use 100
scroll operations in the scroll workload and stay below their own encoded full
snapshot size. `reports/screen-binary-measurements.json` includes scopes and debug
timings; no release/native CPU, bandwidth, aggregate memory or UI acceptance is
claimed. Absolute scope headers remain on every record; transport framing,
coalescing rates and viewer admission budgets still require implementation.

### Admitted screen feed ownership

Read-only `screen.next` and `screen.close` are workspace-scoped methods. A control
session supplies positive monotonically admitted viewer IDs, with at most eight
viewers per control and 64 globally. Each binds one existing managed terminal;
these methods cannot execute, resize or write input. Close fences its ID and older
unopened IDs before acknowledging; existing lower active IDs remain independent.
Control disconnect fences every viewer. Actual canceled workers keep their slot,
endpoint, bulk capture and scratch permits until completion.

The native screen owns a revision watch, including a final notification only after
child exit and output drain. An idle `screen.next` waits on that watch, with a
25-second idle reply, holding no capture/snapshot worker. `after` acknowledges only
the exact pending cursor and releases its bulk publication. Retries retain the
same handle while available; an expired publication requires a fresh viewer ID.
Each update publishes binary through the existing admitted shared BulkSession,
retaining device/control ownership, immutable digest, quotas and disconnect
revocation. Final exit status is tied to the same update cursor.

Viewer retained state has a 128 MiB global capacity-accounting budget, excluding
allocator overhead/native parser state, and one globally admitted preparation job
has a separate conservative 64 MiB scratch reservation. Publication is prepared
transactionally: quota/capture errors do not advance the acknowledged baseline.
The shared bulk owner independently enforces its 64 MiB global, 24 MiB per-control,
two-publication and four-capture bounds. These limits are resource accounting,
not proof of total process RSS or shipping memory acceptance. Native compatibility
16 composes these methods into the admitted catalog.

### Admitted screen feed implementation status, compatibility 16

The Unix local runtime now composes the two typed workspace methods with the
shared document/presence/file/trust service. Version-only and incompatible peers
cannot subscribe. Existing managed terminals are selected by their runtime ID;
there is no execution, input, resize or terminal discovery method in this step.
Updates return a small typed cursor/bulk handle/optional final exit envelope;
only the binary payload travels on a separately admitted resource stream. This
preserves the 1 MiB control cap and existing bulk device ownership, content digest,
quotas, expiry and control-disconnect revocation.

Viewer IDs are client-assigned, immutable and strictly increasing when admitted.
Known active lower IDs remain independent of higher close fences. Each control
has at most eight viewers, the runtime at most 64. Close marks a viewer closed and
fences late/unopened IDs before replying. It does not claim that in-flight work
has already ended: leases, capacity accounting, native endpoint and bulk capture
permits follow actual canceled work. Preparation inputs drop before their scratch
reservation; retained publisher state drops before its capacity charge/slot.

A revision watch wakes `screen.next` only when screen state changes, closes or
exhausts its cursor. Idle replies use 25 seconds and hold no capture/scratch
worker. One request per viewer may be pending. The exact `after` cursor commits
a pending observation and releases its publication; the preceding baseline then
supports coalescing to latest state. Without that acknowledgement, retries return
the same available handle. A lost/expired publication cannot be silently replaced
under the same cursor. Higher peer capabilities do not bypass session ownership.
A final revision/exit is exposed only after direct-child reaping and either output
drain or explicit master closure during stop. Revision exhaustion returns unavailable without wrapping or inventing exit.

Retained allocation accounting includes frame/packet structs, vector capacities,
cell strings, palettes, links and metadata, with conservative bounded epoch
padding. It has a 128 MiB global cap; each preparation reserves one globally
admitted 64 MiB scratch allowance. Native frame capture, transactional publisher
cloning/encoding and bulk publication retain the scratch lease across canceled
waiters. Quota/publication failure does not install a candidate or advance a
baseline that the client has not explicitly acknowledged. The bulk owner still
independently applies its two-publication/24 MiB control and 64 MiB global byte
bounds. These are capacity estimates and counts, excluding allocator overhead,
parser/child memory and the rest of the application, not a process RSS gate.

Five real PTY/Unix-socket tests cover two-viewer changes, exact retries and native
binary reconstruction, foreign-device download denial, close fences/waiter wakeup,
final joined exit, control disconnect, shared file/bulk quotas, per-control/global
viewer caps, canceled open cleanup and actual 25-second idle/document concurrency.
Two unit tests cover transactional capacity and lease release, and a protocol test
covers strict typed request/exit fields and workspace scope. Fixture programs use
isolated roots/environment and actual controlling terminals. The server is the
native LocalRuntime inside the test process; no separate engine executable's
terminal creation, native view or agent TUI is claimed.

The shared native-session feed controller, bulk fetch/ACK/reconnect composition
are implemented below. User-facing terminal views remain pending.
So do terminal discovery/panel guards, CLI tokens, input/fit, history and
selection/search/link/clipboard policy, shell/login resolution, restore/logging,
suspension/continuation, wider platform execution and shipping performance gates.

### Client screen feed composition implementation

The pure screen controller owns at most eight explicit views, each with one
next/close request, one verified projection and one bounded retry state. A single
native bulk download is selected fairly across views. Metadata, digest, length,
binary canonicality, scope and base cursor are verified before installation and
acknowledgement. Close cancels an outstanding poll/download and fences the known
viewer ID. Final frames remain locally visible after remote close. Reconnect
clears views/intent; engine terminal IDs are not replayed into a new epoch.

Busy replies use bounded per-view exponential retry timers; three request timeout
or download failures stop that view. Close exhaustion disconnects the transport
to revoke otherwise unknown remote state. Timers and download futures belong to
the native session, preserving absolute deadlines/progress across canceled steps.
Screen progress/deadlines do not reset document liveness.
Screen Next capacity replies stagger their retries across a rotating set of
connection slots so views that wake together can make progress independently.
Idle polls, close, and download recovery keep their own schedules.

Six pure lifecycle/failure tests and a private native-queue regression verify the
controller. An engine-owned test composes the public desktop session (dev-only
dependency) with a real LocalRuntime/PTY: eight views, Unicode/style/links, resize,
file traffic, presence/trust readiness, canceled steps, close and reconnect. This
is native transport/PTY evidence, not rendered terminal or separate-executable
terminal creation evidence. Decode/application still runs synchronously with
bounded records; UI latency and shipping throughput/RSS remain unverified.

The shared wire routing map remains at 16 entries. A bounded 48-message logical
queue defers requests until a route is available, assigning wire IDs only then.
Cancellation removes unsent logical/routed requests or sends a wire cancel for a
request already enqueued to the transport. This is backpressure, not a larger
in-flight limit. Recovery publication still precedes mutation socket enqueue.

### Admitted terminal discovery and ordered control design

Native compatibility 17 adds bounded read-only `terminal.list` and explicit
`terminal.control` on the existing admitted workspace control. Discovery returns
only the epoch and up to eight managed terminal IDs, cursors, sizes, blocked state
and final joined exits; it does not expose raw process handles, commands or paths.
It neither starts a process nor resizes a terminal. Terminal panel/session
creation and document resource guards remain separate work.

Control accepts bounded nonempty byte input (16 KiB) or an explicit validated
resize. Each control connection has one ordered sequence, one active native job
and one exact command/reply receipt. Sequence 1 starts a fresh connection;
subsequent commands require the next sequence. Exact last-command retries return
the same accepted-prefix count or resize result; changed/stale/gapped commands
conflict. The receipt is committed inside the serialized trust/native worker,
not by an observer after awaiting it. Caller cancellation cannot lose a write
receipt or release that worker early. Disconnect fences work not yet admitted by
the native worker; an already admitted operation may finish. Connection receipt
state lasts through actual work and is then dropped, never persisted/replayed on
reconnect. Admission capacity errors do not consume a sequence; completed native
failures do, as typed rejection receipts carrying the exact command scope/sequence.
Validation/conflict/capacity RPC errors consume no sequence. An internal worker
failure is fatal with an unknown outcome; reconnect must discard command intent.
One nonblocking write reports the actual accepted prefix, including
zero for temporary backpressure. The caller sends any suffix with a new sequence.

Native input follows engine-generated replies. Mutation re-verifies ready,
explicit workspace trust and the root on the same worker as revocation. Managed,
live, unblocked terminals alone accept control; raw PTYs are not discoverable or
controllable through these methods. Independent clients serialize on the one
native worker, with no inherited input/resize authority on a version-only stream.
No stop/execute/shell discovery RPC, CLI token or rendered terminal is implied.

Implementation uses the existing trust worker and endpoint lease; it introduces no
external dependency or native I/O worker. One protocol test covers bounded/strict
contracts; one actual-native-worker test holds completion after a write, cancels
the observer, verifies retained worker/receipt ownership, then releases it. Two
real LocalRuntime/PTY tests prove exact input retries, cross-client resize retry
ordering, accepted-prefix counts and actual zero backpressure under saturation, version/admission
checks, fresh connection sequencing, root relocation refusal and joined trust
revocation. The separate executable still cannot create terminal sessions; client
control composition is covered below; lifecycle guards are not claimed by this evidence.

### Client terminal discovery and control implementation

The pure client binds explicit discovery to the confirmed document epoch and
validates the bounded catalog before installation. It keeps at most sixteen
intents/results in total, at most 64 KiB of owned input across active/queued
intents, one ordered native command and one discovery request. Result slots are
reserved when accepting intent; unread results apply backpressure. Each input
intent is at most 16 KiB, and resize remains an explicit ordered action.

Only typed matching receipts advance the native sequence. Partial input accepts
only that prefix and sends its suffix as the next sequence before later intents.
Zero acceptance uses a bounded absolute retry delay and eventually reports the
confirmed prefix without submitting the remainder. Busy replies and lost replies
retry the exact command/sequence with bounded timers; timeout/capacity exhaustion
or malformed/uncertain protocol failure disconnects the control, preventing a
new intent from reusing an unknown native sequence. Completed typed rejections
consume their sequence and produce explicit failure results.

Canceling queued or confirmed-not-admitted busy intent reports known zero
acceptance without submitting it again. Canceling an active intent
with an unknown command first resolves its exact receipt, then drops the suffix;
it cannot undo accepted bytes. Disconnect reports confirmed accepted prefixes
and marks any outstanding command uncertain. It discards all input/resize intent,
keeps bounded results for the caller, and clears the catalog. Reconnect does not
replay intent, discovery or engine IDs. Generation/token fences ignore old replies
and timer callbacks. The native session owns the two absolute retry timers and
uses the existing shared routing map; terminal progress is distinct from document
liveness. The application still needs terminal panels and input/rendering views.

Nine pure tests cover bounded intent/result ownership and lifecycle/failure cases.
Two native socket fixtures verify owned absolute retry timers through canceled
steps and exact request deadlines without treating them as document liveness.
A real LocalRuntime/controlling-PTY scenario discovers the terminal, writes
Unicode input, performs explicit resize, observes its screen, shares workspace
traffic and reconnects without replay. This proves the public native session
adapter, not a rendered terminal, separate executable session creation, or a
shipping responsiveness/throughput gate.

### Admitted session lifecycle implementation, compatibility 18

`terminal.sessions` returns a bounded epoch/panel/generation catalog from the
actual session owner, including completed launch and accepted stop operation heads so another
client can choose its next explicit operation without guessing. `terminal.launch` accepts an explicit absolute program,
UTF-8 arguments/environment, native-encoded program path, initial size, history
and palette. It does not resolve a shell, inherit environment or claim CLI token
integration; caller-provided CATE_SOCKET/CATE_TOKEN values are rejected. Worktree-
bound restored sessions were unsupported in this initial implementation. Workspace
trust/root validation remains on the serialized native worker. The session keeps
one latest launch request/result (at most 64 KiB command data) and one stop receipt,
with independent positive increasing operation sequences. Exact retries return
the same completed result, changed/stale/gapped operations conflict, and actual
native completion adopts the lease and records the outcome despite canceled RPC
observers or disconnected clients. A different session generation never replays
an old launch. Completed native rejection consumes a launch sequence; pre-native
admission failure does not. No receipt or launch intent persists across restart. Gone/internal launch
rejections are not proof that no code ran: a generation may have been retired
after native admission. Clients must preserve that uncertainty and never replay
into a replacement generation.

`terminal.stop` requires explicit discard for starting/uncompleted resources.
Acceptance fences not-yet-admitted launch work and requests stop on an owned
resource. An already-admitted launch may finish, but its session immediately
requests retirement and retains the actual lease through reaping/output completion.
Stop replies distinguish pending, no-process, rejected and joined stopped outcomes;
only the final joined result includes native exit proof. Pending replies may
advance to a final immutable receipt on exact retry. Stop is owned by the session,
not the polling caller. Final screen state remains retained until document close.
Stopping idle metadata returns a stable no-process result and does not stop a later
independent launch. Replacement/removal ends the old receipt scope and fences late
native adoption. Ports stay unavailable in a custom runtime without session owners.
A separate executable test proves explicit launch, retry, real Unicode input,
verified binary screen reconstruction and joined stop proof. Native worker tests
hold actual completion across observer cancellation and force admission-capacity
failure to prove prior-receipt/head restoration. Admitted PTY tests cover cross-
connection retry, trust, idle-stop receipts, retained final frames and scope denial.
Client lifecycle intent ownership is implemented below; this does not implement shell/login resolution,
per-PTY CLI credentials, rendered views or shipping performance acceptance.

### Client session lifecycle implementation

The portable session controller owns one explicit launch/stop intent or unread
result, one bounded catalog, one logical request and one retry timer. It shares
the native session's existing control routing and transport rather than opening
a second connection. Discovery binds to the confirmed document epoch; new
operations use the observed independent launch/stop head plus one. No catalog
state is treated as proof of a particular command's execution outcome.

Matching launch receipts and final stop receipts complete the intent. Pending
stop receipts expose accepted progress and poll the exact operation with bounded
delays. Capacity and request deadlines retry exact bodies with new logical IDs;
busy alone cannot prove non-execution because another client may already own the
same pending session operation. The controller preserves that uncertainty.
polling/retry exhaustion returns an explicit result, preserving uncertainty.
Cancellation stops observation, never claims to undo runtime work. A canceled or
disconnected unknown operation retains one recovery body in memory, including
bounded command data; results and diagnostics omit command/environment data.
No lifecycle intent is written to the document journal or device storage.

Reconnect sends no lifecycle mutation automatically. Explicit recovery requires
a fresh catalog naming the same epoch/panel/generation and a head that has not
superseded the retained operation. Only the exact retained body can be retried;
replacement/restart cannot replay it. Forgetting recovery explicitly releases
that body without asserting that the command never ran. Stale replies and timers
are attachment/token fenced. The native adapter owns absolute timer deadlines
across canceled steps; lifecycle activity does not reset document liveness.
An action makes the session catalog stale. It admits no further action until
fresh discovery, but views keep reading it (`last_catalog`), with the acted-on
session marked pending, so terminal screens stay mounted through a launch.
Rendered confirmations, shell/login resolution and CLI credential composition
remain separate work.

Eight pure tests cover bounded intent/result ownership, explicit recovery after
disconnect, restart/replacement/supersession refusal, cancellation, exact retries,
pending stop progress, exhaustion and malformed receipt/catalog rejection. Two
native socket fixtures verify absolute retry timers through canceled steps and
deadline exhaustion that retains unknown stop intent without resetting document
liveness. A real LocalRuntime/PTY test uses the public desktop adapter to discover
a panel session, launch its explicit program, deliver Unicode input, consume its
screen and share file traffic. It disconnects after accepted stop progress and
explicitly recovers the same operation to joined exit proof, then reads the
retained final screen. This is transport/PTY evidence; rendered terminal views,
user confirmation flows and shipping performance acceptance remain pending.

### Session PTY caller credential implementation

Session-owned native PTY starts supply the actual injected local endpoint and a
fresh 256-bit opaque caller token after trust/root/native-capacity checks on the
existing serialized worker. Runtime values replace stale native-port CATE_SOCKET
and CATE_TOKEN entries; wire launch requests still reject caller-supplied values.
Injected entries count against the native command limits, so an overfull final
environment fails before spawn. Raw process/PTY ports without a panel session do
not mint caller credentials. Launch receipts/catalogs never contain the token.

The actual process entry owns only a domain-separated SHA-256 token digest and
the epoch/panel/generation plus its live document gate. No credential registry,
worker, task or persisted secret file is added. The redacted portable token value
has a canonical bounded environment encoding and clears its owned string on drop;
this is not a claim that OS environment copies can be erased. Authentication is
an explicit native owner port on the same worker: it re-verifies stored trust and
root identity, observes actual child exit and rejects revoked/retired/stopping
resources. A successful identity result is not a permission grant or a durable
authorization lease; future dispatch must recheck per operation and enforce CLI
master/area/extra opt-in settings. No token alone admits a workspace client.

Exit observation and every stop path drop the entry's credential before cleanup;
panel removal closes its gate immediately, including while native completion is
still in flight. Trust revocation/storage failure/runtime shutdown revoke through
the same worker/entry teardown. A failed spawn publishes no credential, and
observer cancellation cannot detach token lifetime from the actual child.
Fresh generations and restarted runtimes cannot authenticate old tokens. Caller
admission, CLI policy and panel listing are implemented below. This credential
phase alone did not enable external CLI calls; other API operations, stable
launchers and shell/login environment resolution remain pending.

The protocol reuses workspace-pinned Zeroize 1.9.2 for owned-string clearing.
Its no-std/alloc implementation uses memory operations and compiler barriers;
the selected use adds no platform/I/O port, build script or transitive package.
The pure-package allowlist explicitly permits that reviewed memory primitive;
all dependency boundaries and security checks remain enforced. Source/manifest/
notice digests and the pinned archive check are recorded in
`reports/pty-credentials-zeroize-review.json`. This approval is limited to memory
clearing, not token minting or authentication in pure crates.

One portable test verifies canonical encoding, strict decode and redacted debug/
decode errors. Four actual runtime/PTY tests capture fixture credentials only in
owner-private temporary files, unlink them before assertions and verify freshness,
native stale-value replacement, foreign workspace refusal, natural exit, stop,
removal/recreation, restart, trust revocation/re-grant, corrupt storage, root
relocation and invalid environment/spawn cleanup. Raw ports mint no credentials.
The existing separate-executable lifecycle test now verifies that its real child
received a canonical token and the exact endpoint, recording only a validity bit
and the endpoint in fixture evidence. Existing actual-completion cancellation
tests also pass session credential scope through their real native worker.

Failed-start coverage exposed an upstream pre-exec defect: closing every
non-stdio descriptor also closed Rust's private exec-error pipe, so a missing
program appeared to spawn successfully. The pinned Unix patch now marks those
descriptors close-on-exec, retaining error delivery until exec succeeds while
preventing their inheritance on success. A direct real-PTY regression requires
errors for missing and non-executable programs; session coverage also checks no
credential/child publication and a later successful start after failure. Exact
patch replay against the pinned archive and unchanged MIT notice is recorded in
`reports/pty-credentials-source-replay.json`. No program-existence precheck is used
as a substitute for the actual exec result.

### External caller admission and panel listing implementation, compatibility 19

Caller hellos carry one redacted typed PTY token and cannot also declare a device
or bulk channel. Local runtime composition authenticates compatible callers with
the real native owner before selecting API-only admission; public recovery peers
and workspace clients keep their existing paths. Caller connections never register
devices, presence or document/bulk sessions and never receive workspace methods.
Each API operation rechecks live caller identity, stored trust/root and CLI policy;
authentication during handshake is not a continuing authorization grant.

The runtime owns a private format-1 `cli-policy.json`, loaded strictly with the
trust owner and serialized on its existing native worker. Defaults disable master
CLI access, every area's independent read/control permission, and password/skill
opt-ins. Workspace-scoped `cli.snapshot` and `cli.change` expose typed policy with
epoch/revision compare-and-set and one exact last-change receipt. Writes are
durable before ACK and survive observer cancellation on the actual worker.
Unexpected/malformed/unsafe policy evidence blocks CLI without granting a new
policy or silently repairing files; policy remains independently blocked until
operator repair/restart. A policy update never grants workspace trust. CLI
settings are an explicit typed slice of workspace settings; a rendered settings
surface and the general settings registry are separate work.

The first external method is read-only `api.panels`: bounded explicit pages by
panel ID, at most 128 entries, with runtime epoch/document sequence, calling
session, title/kind and a visible next-page marker. Pages are point-in-time reads,
not a retained snapshot across calls. It uses the actual document owner and
rechecks caller authorization before publishing; it does not change focus or
infer execution from document metadata. Its shared command metadata declares
area, read access, no target, timeout, CLI words/arguments and formatting. The CLI
uses that catalog for help/selection and typed request/reply validation, accepts
only the injected endpoint/token, starts no runtime and performs bounded reads.
Version/help remain path-free host operations; host `serve` refuses PTY context.
Panel targeting is implemented below. Additional API areas/resource mutations,
rendered policy flows, stable launchers
and network sharing remain unfinished rather than exposed as fake operations.

Two pure protocol tests verify policy gates, strict changes and bounded page/
metadata contracts. A real stream negotiation test covers caller identity,
redaction and mixed device/bulk denial. Two native policy-owner tests hold actual
durable work after observer cancellation and force fail-closed revision exhaustion.
Three actual runtime/PTY tests cover master/area policy, live connection rechecks,
forged/incompatible caller refusal, workspace-method isolation, pagination,
unchanged device records, durable restart and corrupt policy evidence. The actual
CLI runs inside a session PTY with inherited fresh credentials, lists explicit
pages, handles version and refuses host sharing. The separate-engine executable
lifecycle test also invokes that Cargo CLI from its real PTY and validates the
typed returned page before continuing Unicode input/screen/stop coverage.
No new external package or security exception is introduced.

### Caller panel targeting implementation, compatibility 20

`api.panel` / `cate panels get` resolve a single eligible current panel using an
explicit exact ID (before prefix), caller sticky selection, containing dock stack,
recent active client focus, then a unique eligible panel. Explicit missing,
wrong-kind or ambiguous selectors never fall through. A stale/ineligible sticky
selection also fails rather than redirecting. A nonempty placement group bounds
focus/uniqueness to that stack; unrelated client focus cannot override it. With
no eligible panel in the caller's stack, focus/uniqueness considers the workspace.
Optional kind filtering narrows eligibility. Results declare resolution source,
runtime/document and presence observations; they never change client focus.

The pure resolver consumes validated document placement, bounded runtime focus
observations and caller state. Presence owns focus recency/order: only real active
reports from attentive connected clients qualify, for thirty seconds; changing
focus without activity cannot transfer an old observation to another panel.
Disconnect removes focus and caller API traffic creates no presence session.

Each real credential entry owns one transient sticky logical panel ID, checked
revision and exact last change receipt. `api.target` observes this caller context;
`api.target.change` explicitly sets by ID/prefix or clears via compare-and-set.
Metadata observation accepts panels read OR control permission so a control-only
caller can obtain its own mutation cursor; panel content still requires read and
selection writes require control. The native worker authenticates and commits
selection/receipt despite canceled observers. Exact retries return that receipt
even if the target later disappears; stale/conflicting cursors cannot overwrite a
new choice. No selection/token is journaled or persisted, and another PTY or new
runtime epoch gets independent state. Sticky IDs name logical document panels;
this read/selection implementation grants no live resource handle. Future resource
operations must bind and revalidate their target session generation in its owner.

Every completed valid selection change, including a typed rejected selector,
advances its revision and retains its exact result. A rejected choice preserves
the previous sticky selection. This makes a lost rejection an immutable receipt
rather than allowing the same retry to select a different prefix match later.

The CLI uses shared method/argument/format metadata for list, get and target,
explicitly handles structured missing/ambiguous/ineligible outcomes and retries
the exact target change on the same connection with bounded deadlines. It does
not automatically retry an uncertain mutation on a new connection. Failed or lost
target changes remain observable through a fresh target snapshot. Terminal input,
resource mutations, broad API targeting and rendered selection flows remain work.

Five pure tests cover precedence, filters, group/focus boundaries, stale sticky
behavior, bounded ambiguity and typed cursors. Two caller-state tests cover exact
receipt retention and rejected choices/exhaustion. A native presence-owner test
checks real-activity ordering, expiry, away/disconnect and non-transfer of old
focus without activity. A real socket/PTY test uses document placement and live
presence, loses a mutation ACK, reconnects to its retained receipt, removes the
target, verifies independent caller state and proves no focus change. Existing
real-CLI and separate-engine fixtures now execute get/current/target/clear via
fresh per-PTY credentials and validate structured results. These are metadata and
selection operations; they do not implement resource control or rendered UI.

### Caller terminal resource operations design, compatibility 21

External terminal inspect/send/resize reuse the panel resolver with terminal-only
eligibility and the actual terminal session owner. New controls bind an exact
epoch/panel/generation and native terminal ID before admission; retries preserve
their first result, and follow-up input suffixes pin that binding. Removal or
replacement closes the binding gate, so stale work cannot write a new process.
The existing serialized native PTY input/resize implementation is shared with
workspace controls; no second process handle or I/O worker is introduced.

Each actual caller credential owns one checked terminal control sequence and
latest exact request/result. The cursor is readable with terminal read OR control
permission; inspection requires read and input/resize requires control. The worker
rechecks live caller/trust/root/policy, caller sticky revision when resolving,
target gate and actual native state, then performs one nonblocking operation and
commits the receipt before observer completion. Typed target/resource rejections
also consume a sequence. Capacity before admission does not. Exact retries survive
control disconnect and return the original binding/accepted prefix even if focus,
sticky selection or target placement later changes. Caller expiry ends the scope;
the runtime never replays an old credential's intent into a new epoch/generation.

CLI send owns at most 16 KiB and tracks actual confirmed prefixes. Remaining bytes
use new sequences pinned to the first binding, with bounded zero-progress and
overall attempt/deadline limits. Unreadable results retain execution uncertainty;
the CLI reports the confirmed count and does not reconnect/replay automatically.
Resize is explicit and cannot be triggered by inspection. Inspect returns bounded
session/native metadata, not terminal contents or a caller bulk grant. Shell/agent
launch, stop/continuation, rendered terminal control and complete API coverage
remain separate work.

### Caller terminal lifecycle design, compatibility 22

Caller prepare/launch/stop use the existing terminal session owner and its exact
launch/stop receipts, rather than a second caller-owned process registry.
Preparation requires terminal control and returns only the bound session identity,
lifecycle state and operation heads (or a typed target rejection), not titles,
screen contents, environment or native screen metadata. Resolution uses the same
terminal-only rules; the subsequent request names the exact session generation.
No target resolution occurs again during mutation. Concurrent intent conflicts
against the existing session operation head; exact retries share the owner's
retained receipt across control connections and authorized callers.

Launch accepts the same bounded explicit absolute program/arguments/environment,
initial size/history/palette as workspace launch, inheriting no service/account
environment. The runtime injects cwd and fresh caller credentials as before. The
actual native spawn worker reauthorizes the initiating live credential and
terminal control policy before starting; canceled observers cannot abandon a
started child or its receipt. Cached launch observations are also authorized.
Pre-admission native capacity restores the previous session head/receipt.

Stop authorizes and applies the existing session stop operation on the same
native worker, using its actual process status without recursively locking the
native owner. No discard means live work is refused explicitly. Pending means
stop requested, never joined success; exact polling returns stopped only after
actual exit, output drain and master closure. Stale generation and policy denial
cannot stop another resource. Stopping the caller's own PTY can revoke its token
before a final observation; that is not proof of failure or joined success.

CLI launch exposes explicit program, argument/environment entries and initial
terminal dimensions. Stop exposes discard and bounds polling of the exact
accepted operation. A stopped launch fence reuses the accepted stop head too,
because its canceled launch may already be stopped before the pending stop
receipt completes. Both prepare once and retain the bound request throughout
retries; they never reconnect to replay uncertain work. Shell/login resolution,
continuation into a shell, installed launchers and rendered lifecycle flows
remain separate work.

### Injected runtime shell profile design

The native composition root may supply one terminal shell profile: an optional
preferred candidate, an ordered bounded fallback list, explicit home/environment,
terminal type and per-candidate arguments. The resolver reads only those injected
paths, never ambient SHELL/HOME/PATH, account records or login files. Candidates
must be absolute supported POSIX shell paths, regular files and executable for
the effective identity; actual spawn remains the final kernel authority. Invalid
profile structure fails rather than falling back to service/account state.
Missing, disallowed or non-executable preferred shells can select an explicitly
supplied fallback, with the chosen source and preferred rejection visible.

Resolution freezes once before terminal ownership is composed. All launches in
that runtime use the same selected path/arguments/environment, so exact retry
mapping cannot change when another executable appears or disappears. Runtime
HOME/SHELL/TERM derive from the injected profile; caller endpoint/token remain
owned by native spawn. Foreign Electron/npm/login-capture markers are removed,
and reserved runtime environment names cannot be supplied as overrides. Profile
arguments/environment have no Debug representation and are not persisted.

Shell launch uses the existing generation/operation request, session receipt,
trust/root checks, native adoption and joined-stop ownership. It does not launch
on restore, attach or profile inspection. Unconfigured profiles and unverified
worktree bindings fail explicitly. Native configuration currently requires UTF-8
home and shell paths because existing launch environment values are UTF-8; paths
are rejected instead of being converted lossily. UI/API profile settings, native
account/default-shell discovery, login environment capture, continuation, installed
launchers and cross-platform shell adapters remain unfinished.

The desktop composition root now resolves the account shell once, as the
legacy resolver did: `SHELL` when it names a supported executable shell, else
the platform fallbacks, with the desktop's `HOME`. Installed local runtimes it
starts receive `--shell`, `--shell-home` and `/usr/bin/env` as the login
environment program (none for fish), so terminals and agent discovery see the
login shell's PATH. Remote and Direct runtimes keep their own configuration.

On Unix, an explicit plain shell or command launch can use a panel's Ready
worktree binding. The runtime reserves its durable document bindings and
verifies that native Git still resolves the managed or adopted checkout to
the recorded identity. The PTY child uses the verified directory descriptor,
so a path replacement between verification and spawn cannot redirect it.
Binding changes retire the idle generation. Agent starts use the same
checkout for the PTY, generated hooks and transcript discovery. A native
continuation must reopen the same checkout as its retained terminal screen.
The desktop Repository panel can open a shell for a verified managed checkout
after the new bound panel is durable. Worktree agent recovery across runtime
restart uses the persisted checkout-scoped resume identity and opens a retained
screen before the user explicitly resumes the agent.

### Configured shell protocol and CLI design, compatibility 23

Workspace `terminal.shellProfile` / `terminal.shell` and caller
`api.terminal.shell.profile` / `api.terminal.shell` expose the frozen runtime
profile and its session-owned launch. Profile metadata names the runtime epoch,
configured program, source and preferred rejection only; it never includes HOME,
arguments or environment. Unconfigured metadata is explicit. Caller profile
reads require terminal read permission; shell launches require control and do
not require a separate read grant.

Pure protocol types validate bounded shell metadata and generation/operation,
initial size/history/palette requests. Shell requests cannot supply a program,
arguments, environment or credentials. Launch maps into the same frozen explicit
request and existing session receipt as native shell launch; exact retries cannot
reresolve another executable or session. Caller authorization runs before receipt
observation and again on the actual native spawn worker. The same terminal control
permission class governs explicit and configured program launch. No second receipt
book, native worker or process handle is introduced.

`cate terminal launch` and `cate terminal shell` check the grid and combined
scrollback budget before opening a caller connection. `cate terminal shell`
prepares once, pins the resulting session and operation,
and retains its exact request for bounded current-connection retries. Lost or
invalid results report the bound scope as uncertain and never reconnect/replay.
`cate terminal shell-profile` is a metadata read. Standalone `serve` accepts an
explicit shell, home, arguments/environment and terminal type; no ambient account
or service environment is consulted. These startup values are not persisted.
Missing/invalid supplied profiles fail startup rather than falling back to account
state. General settings/profile mutation, native account discovery, login capture,
continuation and installed launchers remain unfinished.

The pure session client carries configured-shell intent on the same bounded
lifecycle lane, checks the existing launch head, validates scope and resolved
metadata, and retains one uncertain request for explicit recovery after fresh
catalog validation. Desktop/native routing reuses existing owned deadlines,
connection generations and document-liveness checks; attaching never launches.


### Owned login environment capture design

A bounded nonblocking stdout capture is a resource in the existing trusted
process registry. Native admission verifies trust/root and process capacity;
stdin/stderr are null, cwd/environment are explicit and no caller credentials are
minted for probes. The same worker pumps at most four bounded reads per tick,
keeps runtime activity until both child and pipe finish, closes output before
kill/wait and commits a completion callback only after joined exit. Output is
limited to 64 KiB and deadlines to eight seconds; timeout, overflow, I/O, shutdown
and lease retirement cannot produce a successful capture. Pipe/nonblocking setup
occurs before fork, leaving no fallible capture setup after native spawn. No second worker,
child registry, detached cleanup task or global environment mutation is added.

The terminal owner exposes explicit native login capture before any shell request
has sealed its environment mapping. One checked operation head and exact latest
request/summary own pending work; pre-admission capacity restores the prior
receipt. Once admitted, the runtime owns the probe and result despite observer
cancellation. Pending capture blocks shell mapping. Any mapped shell intent
seals the environment, including rejected launch receipts, so later capture
cannot change the derived request of an exact shell retry.

The frozen supported POSIX shell executes an injected absolute environment dumper
with login/interactive arguments and nonce-delimited framing. Login banners are
bounded and excluded from the payload. The parser requires complete framing,
NUL-terminated UTF-8 entries, unique valid names and a nonempty PATH. It retains
values containing equals/newlines, removes foreign launcher variables and
preserves runtime-owned HOME/SHELL/TERM and credential names. Merge validates the
complete result atomically against existing launch limits; raw bytes/values have
no Debug representation, never enter metadata or persistence and never modify the
service's environment. Failed capture leaves the explicit base profile intact.

Only configured POSIX adapters are accepted; unsupported shells fail explicitly.
Tests inject home/login files, executables, cwd and environment; they do not read
real account state. General capture RPC/API/CLI, startup sequencing, fish/Windows
capture adapters, native account discovery and broader environment contributor
composition remain separate work until their real owners are connected.

### Login capture protocol and startup design, compatibility 24

Workspace/caller login status and capture methods expose only epoch, configured/
sealed state, checked operation head and pending/completed summaries. Pure strict
requests name an injected absolute UTF-8 environment dumper and a bounded timeout;
they cannot supply environment values or shell arguments. Status allows terminal
read OR control; capture requires control before every receipt lookup and again
on the actual native worker, using the same execution class as terminal launch.
One existing owner/receipt/probe lease remains authoritative across connections.

CLI status is a bounded metadata read. Capture derives the next head (or resumes
a pending head), accepts an explicit operation for receipt recovery, polls its
exact request and never reconnects to replay unknown work. Failure/pending is not
successful environment capture. Values never enter replies, diagnostics or storage.

Standalone startup may opt into capture with an explicit dumper. It admits the
probe before serving without waiting for completion or delaying readiness behind
login scripts. Existing native activity keeps the runtime alive. A shell request
waits for an admitted capture before mapping its environment, within the existing
launch deadline. If startup was untrusted, the first explicit shell intent can
retry the configured capture once trust is granted; there is no execution merely
on trust grant. Other capture failures keep the prior profile as best effort and
remain visible in shell receipts. Actual spawn reauthorizes after any wait.

Shell receipts carry the final capture summary so control-only clients can show
what happened without reading private profile data. Once shell mapping seals the
profile, new captures remain forbidden and retry-derived requests stay immutable.
The shared client validates this summary on its existing lifecycle lane. General
capture/settings UI, account discovery, fish/Windows adapters, wider environment
contributors and installed launchers remain unfinished.

### Shared terminal input encoding

The UI-free client translates explicit key, committed text, paste and focus
intents using the installed authoritative screen modes. Native shells supply
unshifted/shifted/base-layout key identity, text and modifier/event state; shared
code does not inspect the platform or read a clipboard. Xterm cursor/function
and application keypad sequences, legacy control/Alt text, and all five negotiated
Kitty enhancements share one bounded encoder. Unknown/invalid events fail explicitly.
Paste normalizes line endings to CR, removes controls other than TAB/newlines,
and adds a single bracket pair when requested; ordinary committed text refuses
control characters. No event reads or writes the OS clipboard.

On macOS, the focused writable terminal handles Command-V as an explicit shell
action. The shell reads bounded text entries and submits one paste intent at
the displayed cursor. The shared encoder applies that view's paste mode and
rejects a payload that exceeds the input limit.

On iOS, the terminal exposes a native Paste control. UIKit delivers one
text item to the selected view. The shell checks that the workspace
attachment, screen cursor and input authority still match when loading
finishes, then submits the shared paste intent.

View input names the exact installed screen cursor. Missing/changed/blocked views
are refused before queuing; catalog/epoch/resource liveness is still checked by the
existing terminal controller. Encoding occurs once at intent admission, so accepted
prefixes and retries retain the same bytes even when later modes change. Empty
release/focus events consume no intent. The desktop session/reconnect wrapper routes
these intents through the existing shared connection, without extra tasks or sockets.
The existing parser now enables Kitty negotiation and its bounded mode stacks;
query replies and mode changes remain engine-owned. Wire compatibility remains 24.
Physical key/IME adapters, renderer bindings and rendered/native keyboard
verification remain unfinished. Shared mouse encoding follows below.

The desktop forwards a Kitty release when the focused writable terminal
negotiates event reporting and the input adapter retained the matching queued
press. The adapter retires its bounded press registry on focus or mode changes,
and a replacement terminal cannot receive releases from the previous session.

Sources: [Xterm control sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html)
and [Kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/).

### Shared terminal mouse input

The same explicit view-input boundary accepts cell-based mouse press/release,
cell-motion with an adapter-selected held button, and one normalized wheel step.
Adapters quantize native pointer movement and own selection/shortcut policy; the
shared encoder reads no physical pointer or global button state. Coordinates are
zero-based authoritative grid cells, checked against the exact observed frame at
admission, never the client's rendered scale. Events outside the grid fail before
queuing; there is no coordinate wrapping, clamping or retargeting.

Normal click (1000), button-motion (1002) and any-motion (1003) tracking use the
already projected mutually exclusive parser modes. Legacy byte, UTF-8 (1005) and
SGR (1006) encodings use checked one-based coordinates and explicit range errors.
SGR preserves which button was released; legacy release uses its defined generic
button code. Shift/Alt/Meta/Control and wheel directions retain xterm encodings;
unsupported modifiers and inconsistent mode combinations fail explicitly. Motion
without tracking or a held button in drag mode emits nothing. Extended buttons
8..11 use their explicit xterm codes. Without mouse tracking, vertical wheel steps
in alternate-scroll + alternate-screen mode use the existing keyboard encoder;
other wheel steps remain local presentation intent. No scrollback row is sent as
an application coordinate.

One event becomes at most one existing bounded terminal intent. Bytes freeze at
admission across mode changes and accepted-prefix retries, using the existing
shared desktop connection and live-view/cursor guards. Wire compatibility remains
24; no new protocol, dependency, worker or native resource is added. Physical
pointer/gesture adapters, local scrollback/selection UI, pixel/highlight/X10-only
tracking and rendered mouse verification remain unfinished. The parser currently
supports tracking 1000/1002/1003 and encoding 1005/1006; wider modes are not claimed.

Reference: [Xterm mouse tracking](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h2-Mouse-Tracking).

### Per-view terminal scrollback, compatibility 25

The existing screen feed can project an explicit bounded history offset without
changing the PTY's shared grid, cursor, size, modes or another viewer. Offset zero
follows the live screen. Requests permit at most 4096 retained lines and clamp to
currently retained history, including zero on the alternate screen. Native work
copies exactly one viewport from the authoritative grid on the existing worker;
it never replays PTY bytes or mutates the grid's global display offset.

Screen cursors include the effective history offset. Format 2 / binary CTS2
snapshots bind that offset to the native revision and history count; deltas stay
within one offset and viewport changes require snapshots. There is no format-1
migration path. Live terminal catalogs always name offset zero. History carets
are hidden. Mouse intents cannot treat history cells as live application cells;
keyboard/text intents still name the same terminal resource and exact observed
viewport. Stale observations fail before queuing.

A remote feed binds terminal and requested offset immutably. The pure client
keeps one stable local view ID, retires/cancels its old RPC/bulk work, closes the
old remote feed, then opens a fresh checked remote ID for the latest desired
offset. Rapid scrolling coalesces while closing. No extra viewer slot is needed,
even at the existing eight-view limit. Late old replies/downloads cannot install
into the new projection. Existing bounded close/retry/deadline and reconnect
cleanup applies; connection loss discards viewport intent. Exited retained screens
can be reopened at a new offset without restarting the child.

Shared desktop session/reconnect ports expose explicit viewport changes on the
existing control/bulk connection. Selection gestures, full-history search, local scrollbar/
gesture UI, stable content anchoring while new output evicts rows, native rendered
verification and shipping performance gates remain unfinished. Offsets describe
distance from the live screen, not a persistent row identity or frozen snapshot.

### Revision-bound terminal text copying, compatibility 26

Explicit copy requests bind a native screen cursor and inclusive cell endpoints
in live-relative rows (negative for retained history). Linear, rectangular and
whole-line selection are read intents, never global terminal selection state.
The existing serialized native worker checks epoch/resource/revision, requested
viewport and actual retained row/column bounds before reading the pinned parser's
text conversion. New output, resize, alternate-screen changes or exit revisions
reject stale observations; successful captures remain immutable afterwards.
Wrapped lines, wide/combining text and tabs retain terminal semantics. Linear
endpoints expand to whole wide glyphs; rectangular copies exclude wrap padding
rather than reading adjacent rows. Whole-line selection follows soft wraps and
appends its final newline.

At most 2 MiB of UTF-8 is captured into the existing per-admission bulk registry;
control replies echo the exact request scope and contain only a bounded descriptor.
One checked latest read/publication and busy guard own exact retries. Native worker
completion publishes/adopts the receipt even if its async observer is canceled;
pre-admission failure restores availability. Explicit terminal text release shares
the existing scoped bulk owner without a filesystem API dependency. There is no
new worker, child registry, clipboard authority or service-global selection.

The pure text-copy controller owns one active request/result and bounded exact
request, download and release cleanup. It verifies descriptor length/digest, UTF-8
and reply scope before yielding text, discards canceled/disconnected content and
never journals or replays copying after reconnect. Shared native session/reconnect
ports route it on the existing control/bulk connections. Pure anchors convert
observed viewport cells into retained-row coordinates and require matching native
revision/epoch/terminal across viewport pages. No text is written to an OS clipboard
by core/runtime code, and copied contents have no Debug implementation.

Compatibility 168 adds exact visible-viewport capture. It uses the same
scoped text transport and validates both endpoints against the confirmed
viewport. The pinned terminal parser masks concealed cells, preserves
visible tabs and soft wraps, and stops at the last visible row. The iOS
shell performs the explicit clipboard write after matching the completed
capture to the current view and cursor.

The macOS canvas uses drag selection across observed cells and highlights the
current range. Shift-drag selects locally while an application is tracking
unmodified mouse events. Double-click selects a word, and dragging from that
selection extends it by whole words. Triple-click selects whole logical
lines and dragging extends the range by whole lines. Highlights follow soft
wraps within the observed frame. The line-copy intent expands the retained
logical lines at the same revision, including continuation outside the frame.
Wide-character spacer cells do not split their glyph. Copy Selection and
Command-C request an immutable
capture. The shell writes it to the clipboard only if the selected range and
revision still match. Native state and real PTY tests cover the request path
while leaving the system clipboard untouched. Persistent row anchors under
output/eviction and broader platforms remain
unfinished. The capture is authorized by source epoch, revision and cells.

The macOS terminal opens an OSC 8 web link when Command-click presses and
releases the same visible link in the same panel, screen revision, and paint
grid. The shell verifies a bounded HTTP or HTTPS URL without embedded
credentials. Literal
loopback, localhost names, and hostnames whose observed answers include
loopback open in the workspace Browser panel. A bounded native lookup runs
away from the UI thread and the result still needs the initiating terminal.
Other resolved web links are handed to the OS using their original URL.
File targets require a separate resolver and capability.

### Revision-bound retained terminal search, compatibility 27

Explicit literal search runs on the existing serialized native worker across the
complete retained grid. Requests bind a source screen cursor, bounded nonempty
UTF-8 query, case sensitivity, direction and optional exclusive origin cell.
Default matching lowercases Unicode scalars on both sides; it does not normalize
Unicode or interpret regular expressions. Combining scalars retain their source
cell, wide spacers are skipped, soft wraps join and hard line breaks reset the
matcher. Empty and concealed cells contribute spaces at their visible width.
Queries cannot cross a hard line break.

A streaming prefix matcher retains only the bounded query, prefix table and a
query-length ring of source cell coordinates. It finds one next/previous match,
wrapping at most once, without copying history into a second text buffer or
changing the shared viewport/selection. Results contain inclusive linear cell
coordinates and a wrap flag, never terminal contents. Origin and source revision,
viewport and actual retained bounds are checked before searching. Successful
latest receipts remain exact after later output; fresh stale requests conflict.
One admission-scoped busy guard and latest receipt follow actual worker completion
even when the asynchronous observer is canceled; no new worker is introduced.

The pure client owns one explicit search and result, checked connection/search/RPC
identities, cancellation and deadline completion. A canceled search cannot yield
content, and reconnect drops successful results and never replays intent. Search
has no side effects and deadline/remote failures finish the intent for an explicit
retry. Shared desktop/reconnect ports use existing control routing. Result-to-
selection/viewport helpers require the current native revision/epoch/resource and
real frame bounds; stale highlights/navigation are rejected even when a successful
receipt arrives after newer output. The native macOS terminal uses the same
contract for literal case-insensitive search, next and previous navigation,
cell highlighting, and per-view scrollback. Closing Find restores the live
viewport. An explicit capacity refusal schedules at most three retries after
100, 200, and 400 milliseconds. Each uses a fresh search ID and the original
query, direction, origin, and viewport observation. Closing Find, scrolling,
changing the observed viewport, or losing the connection retires the retry.
The signed window gate verifies older and live matches and reports wrap
through Accessibility. The search RPC was introduced in compatibility 27.

A focused, writable iOS terminal input accepts hardware Tab and Escape via
the same cursor-bound send path as its buttons. These keys preserve the text
draft and yield to UIKit during marked-text composition.

The iOS terminal uses the same literal search for Find, Previous and Next.
A match can move the selected view to retained output. Closing Find returns
that view to live output. Results revalidate the attachment, terminal and
screen revision before navigating. **Cancel Search** retires an active read
or deferred capacity retry for the exact selection and query. It leaves the
viewport and query available for an explicit new search.
The mobile bridge uses the viewport's cell-to-text projection to return
UTF-16 highlight ranges for the visible part of a confirmed match. Each range
stays within one row and covers whole visible glyphs, including combining
marks. Synthetic line breaks and trimmed cells carry no highlight. UIKit
applies the ranges to the exact displayed frame and clears them when the
query, result, or view is retired.

On iOS, Conversation replaces the selected terminal viewport until Back to
Terminal. A separate view receipt fences one shared conversation connection
to the current trusted attachment and terminal resource. The latest poll
and explicit older reads share the existing request router and pagination
limit. The bridge reports the conversation generation and prepended message
count so UIKit can preserve the visible row and inset. Retiring the terminal
or attachment clears the selected conversation and its pending requests.
Jump to Latest returns the visible conversation to its last loaded message
and is available while newer loaded rows sit below the viewport.
Returning to Terminal starts fresh catalog discovery before restoring screen
input.

The iOS Conversation composer uses the existing queue under the same trusted
attachment, terminal, and observed conversation generation. Queue Prompt
requires the current queue revision and one valid plain-text draft. The
native view clears the submitted draft only after the matching acceptance
receipt. Rejected or uncertain results preserve the draft. A refresh reads
the queue without replaying a submission. Changing generation or retiring
the view clears local submission state.
The same composer surface displays confirmed queued, sending, awaiting
consumption, and failed items. Withdraw requires the exact displayed
generation, queue revision, and item ID. The runtime accepts queued and
failed items. Withdrawal uses the same single mutation lane and preserves
the local compose draft. Rows follow confirmed queue contents.
Edit opens a separate multiline draft for a queued item. Save sends its
exact displayed generation, revision, and item ID through the same mutation
lane. The row changes only after the matching acceptance receipt. Cancel
discards the edit. If the observation becomes stale, the user can copy or
cancel the draft and begin again on the current row.

Interrupt uses the same Conversation receipt and the confirmed generation and
snapshot version. The mobile controller queues one explicit request for the
exact terminal with running or approval-waiting activity. The existing
`agent.interrupt` handler checks the terminal and active turn under the runtime
owner before using the provider's keys. A matching RPC acknowledgement can
display “Interrupt requested.” A deadline or ambiguous result retires the
attempt with unknown outcome and disables another request for that generation.
Changing the generation or retiring the attachment discards pending local
authority. Provider activity remains the source of turn completion.

A selected iOS terminal can precede its independently started PTY. An absent
catalog entry or a confirmed Idle or Starting session without a terminal
leaves the selected view loading. It retries the admitted catalog read
with backoff from 100 milliseconds to one second for up to ten seconds.
The first matching terminal starts normal screen observation. Closing or
replacing the view or attachment retires the discovery timer.

### Explicit command-to-shell continuation, compatibility 28

Only explicit command launches through terminal.launch are eligible to continue;
configured shell launches through terminal.shell and native unclassified starts
stay exited. Continuation is an explicit session operation binding the exited
command's final native cursor and a separate checked operation counter. It requires
joined child/PTY completion, rejects stale generations/revisions, stopped or
blocked resources, and uses only the frozen configured shell profile. It never
reuses the command arguments/environment or reruns its program. Pending login
capture and unavailable shell configuration fail before admission.

On the existing native worker, current trust, root, session lifetime and process
admission are rechecked before spawning. Failed spawn preserves the old entry and
screen. After successful spawn, the finished entry's screen owner moves into
a fresh native terminal entry and the old resource retires. The screen is
not serialized/replayed or reconstructed from cells. Actual size, primary
history, palette, Unicode and retained primary text remain. The transfer exits
the alternate screen, clears negotiated input modes and keyboard stacks, and
starts a fresh escape parser so a partial command escape cannot consume shell
output. Screen subscriptions must attach to the new resource ID. Old
inputs/cursors cannot target it, and fresh caller
credentials bind the new child. Capacity accounts for the transfer rather than
requiring a ninth managed screen. The old process is already joined before any
ownership transfer; clipboard policy remains unchanged.

A session-scoped pending/latest continuation receipt owns the job through actual
native completion even when RPC observation is canceled. Exact retries return
that receipt; changed/stale operations conflict. Stop/removal guards treat an
in-flight continuation as work and explicit discard closes launch admission and
stops any admitted child before joined-stop completion. A successful continuation
cannot itself continue again after shell exit. Catalogs expose continuation state,
eligibility and operation head. Shared client lifecycle retries/recovery preserve
the exact source and request and never automatically replay after reconnect.
Shared desktop/reconnect ports carry the explicit action on existing connections.
The desktop shows Continue in Shell for an eligible exited session once
its final live-position frame settles. The action binds the workspace
attachment and displayed cursor. An uncertain outcome exposes an explicit
retry of the same request. CTS2 is unchanged.

### Caller/CLI continuation, compatibility 29

The external API exposes terminal continuation under the shared terminal control
policy. Admission validates the current caller and epoch; the serialized native
spawn reauthorizes the initiating token under the continuation command metadata.
Workspace and caller paths use the same session receipt/transfer implementation.
Ordinary shell launch and continuation share startup login readiness: explicit
continuation retries an opt-in probe previously refused before trust, waits for
owned capture completion and only then freezes the resulting shell environment.
Session generation is checked before startup work; native source/admission and
caller control authority are checked again before the actual handoff. Exact
continuation recovery does not repeat a completed capture.
A successful old receipt can be read only by a currently authorized caller; retries
never substitute another session, command, cursor or child resource.

Generation-bound terminal preparation also includes an optional observed native
cursor for the bound resource. This is control metadata, not terminal contents;
control-only callers do not need terminal read permission to continue a command.
The reply validates cursor epoch/resource/zero viewport against the bound session.
Unavailable or transitional resources may have no source cursor; the continuation
CLI requires an eligible exited command and a source before building intent.
Caller/target authorization is checked again after preparation and stale generation
or native revision is refused at execution rather than rebased.

`cate terminal continue [--target ...]` prepares once, freezes the next continuation
operation/source and uses bounded exact request retries. `--request-json` is mutually
exclusive with target selection and explicitly retries the original strict request,
including generation, old resource, revision and operation, even after a successful
handoff changed the current resource. It performs no fresh target resolution.
Unknown transport outcomes print the original non-secret request JSON for review;
no automatic reconnect or new operation is attempted. Structured/human output and
failure exit status share the API metadata. Real PTY callers and Cargo-reported CLI
artifacts must verify policy denial, exact recovery, retained history, fresh child
ownership, no command rerun, stop and credential revocation. Native UI, dynamic/
worktree cwd and broader platforms remain pending; CTS2 is unchanged.

### Live terminal palette, compatibility 214

`terminal.control` accepts `setPalette { palette }` (outcome `paletteSet`)
with the launch palette type. The runtime replaces the colors a live screen
answers OSC 4/10/11/12 queries with and publishes a new revision when they
change; program overrides set through OSC keep precedence. Admission is the
ordinary terminal control path (current epoch, trusted workspace, input-ready
screen). The external caller API refuses the action: theme colors belong to
the workspace client. Desktop terminal views send the app theme's palette to
each writable screen they show whenever it differs from the last palette that
view sent, through the existing ordered control queue, so input queued after
a theme change is answered with the new colors.

### Shell working directory across restart

Legacy terminal sessions saved the shell's last working directory in
`sessions/<panelId>.json` and a restored panel reopened there. The runtime
keeps the same per-panel state privately; no client or wire field carries
a path, so the protocol is unchanged.

Recording: the listening-port scan reads the shell process's working
directory with the ports, at most every 5 s while a catalog is observed
(`/proc/<pid>/cwd` on Linux, one `lsof -d cwd` on macOS). For a shell
started for a document panel, the process owner turns it into a path
relative to that shell's launch root: the workspace root, or the bound
checkout. A directory outside the root, a non-UTF-8 name or the root
itself records nothing (the root clears the entry). A changed relative
path is written to `terminal-directories.json` in the runtime's private
directory. Each entry holds the panel, the bound worktree ID and the
relative path; the file keeps at most 256 entries and drops the oldest.

Launch: a shell launched for a panel without a continuation source looks
up its entry. A missing entry or a different worktree binding starts in
the launch root as before. Otherwise the runtime opens the root as a
`ConfinedDirectory` (for a checkout it must have the pinned checkout's
identity) and opens the relative path through it component by component
without following symlinks. The PTY child changes into that descriptor.
A missing, replaced or escaping directory starts the shell in the launch
root. Agent and command launches always use the launch root.

### Idle suspend of hidden terminals (out of scope)

Legacy stopped a terminal's process group with SIGSTOP when no client
showed it and it had written nothing for two minutes, and resumed it on
input or display. The rewrite does not do this. An idle-output process is
often a listening server, a file watcher or an agent waiting on the
network, and stopping it breaks requests other panels and the Browser make.
The runtime parses output without a client, so a hidden terminal costs no
client rendering. A shell at a prompt already uses no CPU. Suspension would
also need a per-viewer visibility declaration on every screen feed and a
shared rule across several clients. Reconsider it if measurements show
hidden terminals cost real CPU or battery.

### One-column terminal parser source fix

The native copy regression exposed an upstream alacritty_terminal 0.26.0 panic
while feeding a wide scalar into a valid one-column grid. Cate continues to accept
one-column sizes. A minimal pinned source patch writes the scalar into the sole
cell without creating an out-of-bounds second-cell spacer; the cell spans one
physical column and retains its original Unicode text. Narrowing existing wide
cells removes their spacer footprints and remaps the cursor before reflow,
preventing repeated wide-cell reinsertion at width one.
Those clipped cells retain their one-cell footprint when later widened; original
text/attributes are preserved. Wider fresh input keeps upstream wide-cell
behavior. This avoids replacement/lost text and invalid cursor indices.

The existing registry dependency is patched to reviewed vendored 0.26.0 source,
excluded from workspace membership. Original manifests/licenses remain intact;
Apache-2.0 is elected as in the original dependency review. The source URL/archive
digest, complete retained file/patch/notice inventory and exact patch replay are
verified. No new dependency identity, version, feature, unsafe code or license
exception is introduced. Root setup/check verify this source alongside PTY/VTE.
The copy endpoint normalization and narrow-grid regressions remain Cate tests;
rendered one-column glyph clipping and wider-platform execution remain pending.

### Terminal parser dependency review, 2026-11-19

Alacritty terminal 0.26.0 is pinned without default/serde features. It is the
maintained Alacritty project's parsing/grid library; its GPU/window frontend is
not linked. Its Unix graph adds 18 identities: alacritty_terminal 0.26.0,
vte 0.15.0, aho-corasick 1.1.5, arrayvec 0.7.8, base64 0.22.1,
cursor-icon 1.2.0, home 0.5.12, lock_api 0.4.14, parking_lot 0.12.5,
parking_lot_core 0.9.12, polling 3.11.0, regex-automata 0.4.19,
regex-syntax 0.8.12, rustix-openpty 0.2.0, scopeguard 1.2.0,
signal-hook 0.4.6, smallvec 1.16.6 and unicode-width 0.2.3. Source review covered
term/grid allocation and resize/history, cell extras/hyperlinks, VTE OSC/UTF-8 and
synchronization buffers, event/query/clipboard paths, feature/platform manifests
and native I/O dependencies. Alacritty's own PTY/event-loop/account-discovery APIs
are unused; Cate keeps portable-pty and the existing explicit runtime owner.
No new native SDK or unsafe Cate code is required. This is not a complete
independent audit of upstream unsafe code.

Apache-2.0 is elected for alacritty_terminal; MIT for the other 17 native
identities. Unmodified notices are in `docs/licenses`, with source URLs, archive
and notice digests in `reports/terminal-parser-dependency-review.json`.
`third_party/vte/provenance.json` pins the upstream archive and complete patched
source/notice inventory. The exact OSC-limit patch replay was verified against
the upstream archive and recorded in `reports/vte-source-replay.json`.
Setup/check verify all three source forks. Full-lock advisory/source and all eight
advertised target bans/licenses pass without new exceptions/skips/ignores;
Windows-only metadata dependencies of this Unix adapter are absent from shipping
Windows graphs. Full distribution notice packaging remains pending.

Parse terminal output once in the engine. Clients receive a screen
snapshot followed by compact changes and render cells natively. The engine
answers terminal-generated queries; client input uses the terminal's current
modes. Fit and resize remain explicit operations.

Send scrolling operations and changed regions rather than repeated full grids.
Measure the screen-change protocol against byte replay as a bandwidth and
throughput acceptance check. Preserve configured history while allowing
intermediate display frames to coalesce. A slow viewer must not create an
unbounded queue or block other viewers.

Validate actual agent TUIs, Unicode width, alternate screens, resizing, mouse
reporting, paste, selection, search, links, clipboard policy and reconnects.

## Text editing

Provide open, edit, save, selection, undo, find and replace, wrapping, Markdown
preview, collaborative buffers and conflict handling. Keep view state separate
from buffer state so several panels can show one file.

Use [Automerge](https://github.com/automerge/automerge)'s Rust core for
collaborative text. The engine owns the durable buffer; each editing participant
has a synchronized replica and its own undo history. Keep the workspace structure
outside the CRDT. Apply local edits immediately, synchronize through the
workspace engine and preserve operation
identity across reconnects. Persist Automerge changes with bounded recovery
journals and checkpoints. A checkpoint does not discard causal history needed by
live replicas or pending edits. Resynchronize before retiring an old history;
retain disconnected unsynchronized edits as recoverable drafts. Bound the journal
and loaded working set separately from Automerge's durable document history.

### Initial bounded replica adapter

Pure text contracts belong to cate-model; the Automerge implementation is a
private module of cate-foundation with narrow exports. Native composition creates
adapters with explicit buffer/participant identities. Automerge construction and
loading can obtain entropy internally; neither model nor client core links that
native adapter. No file or network authority follows from holding a replica.

The initial adapter covers a trusted seed, local UTF-8 byte splices, convergence
between validated in-memory replicas, immutable generated checkpoints and exact
participant recovery. A seed creates one shared text object once; joining does
not independently recreate the schema. Active actor identity is explicit and is
restored before any edit. Local edits bind exact causal heads and UTF-8 boundaries;
failed or over-limit edits/merges preserve the previous state. Actor sequence
collisions and cross-buffer merges fail rather than silently losing edits.

Visible bytes, edit bytes, historical operation/change/actor counts and raw
uncompressed change bytes have separate injected limits and bounded hard ceilings.
A candidate is checked before adoption. Merge admission accounts only for missing
changes, so exact duplicate/ancestor delivery does not spend another quota. A
checkpoint retains causal history; it is not a text-only compaction or history
retirement. Checkpoint contents have no Debug representation.

Only checkpoints generated by the adapter can be recovered in this first stage.
Unauthenticated serialized bytes cannot be admitted. The authenticated private
recovery path below restores native-generated checkpoints; general hostile
Automerge decoding, append-journal admission and wire synchronization still need
implementation and verification before those inputs are accepted. The native
file registry below composes these adapters. Shared buffer RPCs, Save As,
disconnected durable drafts, selective per-participant undo, incremental
visible-line rendering and editing UI remain pending. These
limits are admission bounds, not shipping RSS/latency measurements.

Automerge 0.12.0 is pinned with UTF-8 indexing and without its Wasm or slow-path
features. Its SHA-2 requirement is unified with the workspace's SHA-2 pin rather
than adding duplicate package versions. Resolved source/dependency/license review,
root advisory/target checks and actual replica tests are required before adoption.
A manifest-only source patch selects flate2's MIT-compatible `rust_backend`
in place of Zlib-licensed zlib-rs. CRDT implementation bytes are unchanged; a
generated compressed reference from the original backend verifies decoding
compatibility. The archive omits its declared MIT notice, so a separately pinned
canonical upstream project notice and its exact origin are retained with the
source inventory.
The existing filedescriptor 0.8.3 source is pinned unchanged except for aligning
both manifests to thiserror 2.0.18 and spelling out two existing descriptor-borrow
lifetimes for the pinned compiler. That release retains Syn 2 compatibility with
the existing Serde derives; newer thiserror 2 releases require Syn 3. Native runtime
behavior and the original MIT notice remain unchanged. Exact verified archive/
patch replay and complete source inventories join the existing three source
checks; duplicate-version/security/license policy is not relaxed.

### Native shared file buffer ownership

The existing file owner composes one bounded native text registry per runtime.
Its native handle grants only that already-authorized workspace root; no client
core or wire method links the adapter. Open resolves paths through the directory
capability, captures regular-file UTF-8 bytes with stable identity, and unifies
canonical aliases and hard links. Bounded metadata/link traversal avoids opening
a FIFO during canonicalization; actual reads remain nonblocking and confined.
A buffer resource ID retains its original path;
retargeting an alias never redirects an existing editing participant. External
replacement linking two existing owners fails with conflict instead of silently
combining histories. Immutable merge proposals leave participant edits owned by
their caller after native rejection or cancellation.

Participants branch the validated current CRDT with an explicit actor and merge
back into the owned buffer. Disk refresh of a clean buffer edits the same CRDT,
preserving buffer identity and causal history. A dirty external change retains
both current and captured external text. Resolution binds exact current heads and
external content identity and explicitly chooses reload, keep, supplied merged
text, or three-way merge. Native compatibility 37 adds the three-way command.
The runtime compares the draft and fresh disk capture against the accepted disk
text, combining nonoverlapping line changes and identical edits. A replacement
of the original unterminated final line can merge with a pure append that
starts at a line boundary. Overlap or an exceeded work limit leaves the
conflict open. A new disk observation invalidates stale resolution. File
writes require an explicit save.

Per-buffer limits and aggregate visible/external/history bounds apply before
adoption. Admission permits one actual blocking worker and no queued native work;
cancellation retains its permit and runtime endpoint until that worker ends.
Open buffers retain the runtime through idle grace; closing requires a clean,
nonconflicting observed version. Owner shutdown closes admission and drains actual
work; surviving handles cannot retain or revive the endpoint. Private full
checkpoint recovery below preserves native drafts across restart. Append journals,
client offline drafts, new-file saves, wire admission/synchronization,
watches and UI remain pending.

### Private durable buffer recovery

The native file owner publishes a bounded full registry checkpoint before adopting
an open, merge, refresh, resolution or close. Checkpoints retain causal history,
resource/actor identities, disk baselines and captured conflict text. Baseline
distinct from the draft has a separate aggregate budget equal to the
visible-text budget and counts against the checkpoint limit. A digest-only
checkpoint can recover the base from a matching draft or disk observation. If
neither matches, explicit manual resolution remains
available. This initial
publication path writes full checkpoints rather than an append journal; journal
segmentation and shipping latency/memory measurements remain pending.

Recovery selects its key from owner-private injected runtime data, never from a
checkpoint or peer. A domain/context-bound signature authenticates the complete
registry payload before entries are interpreted. Each generated CRDT checkpoint
also has a bounded signed envelope; identity, causal heads and history usage are
verified before decoding its native-generated bytes. This is authenticated private
recovery, not a general hostile Automerge decoder or wire admission contract.
A first key is sized/signed in memory and written only after candidate admission,
so ordinary quota refusal leaves no partial vault. Existing state without its key,
a key without its registry, invalid signatures, changed keys, malformed state and
limit violations fail closed
without replacing or quarantining recovery evidence into empty defaults.

Publication uses the existing private atomic JSON store with file/directory sync
and external-edit checks. An uncertain or conflicting publication blocks further
writes until restart/reconciliation; the previous memory state and participant
proposal remain available. Worker cancellation retains actual native publication
ownership. Startup restores the registry without reloading over dirty text; later
explicit open/refresh reconciles disk observations. Native discovery/join by buffer
ID supports recovered or deleted-file drafts. Closed native handles release their
checkpoint key along with retained buffers. This does not authenticate rollback by
an actor who controls all private runtime files and keys. Cross-runtime transfers,
key rotation/retirement, append journals, disconnected client draft persistence,
new-file saves, wire synchronization and editing UI remain pending.

### Connected text buffer commands

The workspace file protocol exposes open, head, immutable capture, splice,
refresh, conflict resolution, save preparation/commit/reconciliation, and
explicit buffer close. These commands use the existing workspace device
admission. A splice is evaluated atomically by the engine on a branch for the
admitted device. A splice made against an earlier version the buffer still knows
is applied at that version and merged with the later changes, so concurrent
typing from one frontier converges as in legacy collaborative editing. A splice
against an unknown version, and stale replace or undo, are refused and callers
observe the latest head before deciding whether to resend. A lost reply
does not cause automatic edit replay. Participant-native replica transport,
offline synchronization and filesystem watches remain separate work.

New UTF-8 buffers separate one leading byte-order marker from logical
editor text. Signed text-registry format 4 stores its presence. Save planning,
staging, and receipt recovery use the encoded bytes, including for Save As.
Disk comparisons and external capture descriptors also cover the encoded
bytes. Reload and merge use logical text and adopt the observed marker when
the external capture becomes the disk baseline. A legacy checkpoint keeps
its literal representation and pending save evidence through recovery.
An invalid UTF-8 file opens with a bounded replacement-character preview
and a read-only head. Save and edit commands require a writable buffer.
Signed registry format 5 records read-only mode across recovery. Registries
containing only writable buffers continue to use format 4. A successful
explicit close and reopen admits editing once the file decodes as UTF-8.

Captures bind a buffer ID, causal head and lengths to a connection-owned bulk
descriptor. The bytes are the current UTF-8 text followed by optional captured
external UTF-8 text. One recent capture is retained per file service and the
existing release method retires it. Control bodies never inline whole snapshots.
Save operation counters and receipts use the previously defined native semantics.
Close explicitly retires a workspace buffer at the observed clean head; other
participants can reopen it, and their old buffer IDs cannot retarget later edits.

Native compatibility 38 adds connected literal find and replace. The desktop
can locate case-sensitive, nonoverlapping UTF-8 matches in a verified capture.
Next and Previous wrap at the ends of the capture. Return and Shift-Return
operate from the Find field, which keeps the editor selection highlighted.
Replace binds that capture's causal version and selects either one match by
byte offset or all matches. The runtime recalculates matches on the observed
draft and publishes all splices as one participant change. Unmatched text keeps
its CRDT identity, and stale or over-budget operations leave the draft intact.
One operation may replace up to 4,096 matches within the existing edit budget.

The desktop maps each view's own caret and selection between acknowledged
captures. It uses unchanged lines as anchors, then compares Unicode scalars
within changed sections. This retains selections around unchanged text between
separate replacements. A bounded comparison falls back to shared prefixes
and suffixes for larger rewrites. This mapping uses captured text only.

Compatibility 160 adds case-sensitive Whole Word to native editor Find,
Replace and Replace All. The desktop and runtime use the same Unicode word
boundaries and literal query text. The runtime rejects a requested offset
inside a word and continues to require the exact causal version. Without the
option, the replacement request retains its literal-substring behavior.

Compatibility 161 adds Match Case to the same editor actions. Turning it off
uses Unicode simple case folding and can be combined with Whole Word. Matched
ranges retain their original UTF-8 offsets. Replacement skips occurrences
that already contain the requested bytes, so a case-only edit changes only
the occurrences that need it. Match Case remains on by default.
The native Find status exposes the rendered match count or search status as
an accessible label.
Replace buttons carry the displayed buffer, version, query, options,
replacement and match target. A click only submits from the current Find
view while its intent still matches. A pre-admission capacity retry keeps
that exact request and checks it again against the current settled draft.

Native compatibility 39 adds a revision-bound inverse command for a confirmed
change authored by the admitted participant. It identifies surviving inserted
characters using their CRDT identities, so later peer insertions are preserved.
Restoring deleted text requires unchanged surrounding anchors and an unchanged
affected range, and refuses a competing deletion in the retained history. The
accepted inverse records its target in the durable change. A participant can
reverse its inverse for redo. The desktop session keeps bounded per-buffer undo
and redo stacks of acknowledged changes for the current workspace and device.
It retains them across reconnects within that scope, moves a target only on
acknowledgement, and drops the affected history if a text mutation's outcome
is uncertain. A successful new edit clears redo. Editor keyboard bindings and
undo-stack presentation remain pending. Each inversion examines at most
8,192 operations in its target change and uses the existing edit and history
budgets.

The desktop workspace session drives one editor command at a time alongside
document, terminal and file work on the same admitted control connection.
The pure controller correlates replies, validates capture metadata and UTF-8,
and releases bulk resources after download. A disconnected queued command
reports that it was not sent; a command already handed to transport retains
its original intent with an unknown outcome. It is never replayed on reconnect.
Callers can explicitly inspect the head or reconcile a durable save operation.
Desktop retires prepared writes and retryable acknowledgments when the file
control attachment changes, including a replacement in the same runtime
epoch. Recapture exposes the retained save journal for explicit Check Save.

Native compatibility 31 adds a bounded text head watch. One long poll per
admitted connection compares the full observed head, so changes to conflicts,
save state and persistence health wake the observer even without a text splice.
The owner keeps only current metadata for each open buffer. A waiting observer
uses no native text worker or bulk slot. The desktop session watches one buffer
alongside explicit commands, coalesces observations, and retires the watch on
disconnect or close. If capacity is exhausted, it holds the same observed head
and retries only the read-only poll after a bounded exponential delay. It
never automatically downloads text or replays a write. A returned head
describes the latest observation, not a history of events.

Native compatibility 32 adds bounded disk reconciliation for open text buffers.
One runtime loop checks one buffer per 500 ms in round-robin order using the
existing confined worker. No checks run without open buffers. A busy worker is
skipped, and a pending save retains control of its file. Unchanged disk captures
do not rewrite recovery state when the buffer still agrees with the last
reconciliation. An unchanged peer reopen can join the retained draft without
rewriting its checkpoint. When edits or undo return a conflicted buffer to its
accepted baseline, the next recheck adopts the external content and clears the
conflict.
Dirty content divergent from the external text retains its conflict evidence.
Missing and unavailable observations are ephemeral head metadata and preserve
the last accepted buffer and baseline. The runtime verifies that an apparently
missing path is absent before reporting it as eligible for recreation. A
dangling symlink occupying that path is unavailable.
On reconnect, Desktop captures the buffer previously admitted for the editor.
This keeps the retained draft and its explicit Recreate action available if
the source file is missing. A newly opened editor resolves its supplied path.
The runtime also watches the canonical parents of open buffers with Notify.
Parent watches catch atomic file replacement. The owner coalesces relative
paths and bounds overflow recovery using the same confined reconciliation
worker. A new or replaced parent watch schedules a confined recheck after
registration, covering changes between the last read and the first event.
The editor retains nonrecursive watches on surviving ancestors. A structural
change at an interested parent or a backend rescan triggers debounced
re-registration and reconciliation. A missing parent can reappear without
waiting for the periodic registration retry.
The rotating check remains available for lost events and failed registration.

Compatibility 116 adds `files.watchListing` on a connection-owned listing.
Native nonrecursive hints are shared by directory identity and coalesced.
Bounded confined metadata checks reconcile missed hints. A changed response
stays set until the caller obtains a fresh cursor. Closing, replacing, or
disconnecting retires the pending poll. Native Files starts watching after
the first page while the browser is visible. This observes membership changes,
while open text buffers continue to reconcile file contents.
A disappeared directory or an ancestor replaced by a regular file invalidates
the listing. An exact page retry uses the cached page while its listing is
current. After a watch confirms a change, both a cached-page retry and a
pagination request return `Gone`. The change stays set until a fresh cursor
opens.
Fresh list, read and scoped search requests under a regular-file ancestor
report that the descendant is gone. They can be retried after the directory
is recreated.

Compatibility 122 adds `files.watchPaths` for bounded file observations.
A missing preview path keeps native hints from an existing unaliased ancestor.
Each recheck observes the file through the current workspace capability and
registers the closest available parent within a bounded search. Replaced roots
or aliased watch directories cannot establish a registration.

Compatibility 163 adds `files.createDirectory` for admitted workspace
clients. The request supplies the displayed workspace-relative parent and
one native name. The runtime creates an owner-private directory exclusively
through the existing parent descriptor, synchronizes the parent, and
returns the exact joined path. Missing or aliased parents and occupied
names produce explicit errors. Desktop Files refreshes the current listing
after a reply and surfaces mutation failures beside the directory controls.

Compatibility 164 adds `files.createFile` to the same admitted entry workflow.
It creates an empty regular file exclusively and synchronizes the file and
parent before acknowledging it. The Files pane uses the same inline name
prompt for New File and New Folder, then refreshes the displayed parent.
The listing exposes its current loading, empty, or failure status to native
Accessibility.

Compatibility 165 adds `files.renameEntry` for regular files and directories
within one displayed parent. The runtime verifies the entries through the
parent descriptor and publishes with an atomic no-overwrite rename. It
serializes the operation with text edits and saves, rejects affected drafts
and pending saves, and retires affected clean buffers before publication.
If publication is refused and the original entry still matches the prepared
identity, the runtime restores those exact buffers to the persisted catalog.
An error after the native move leaves their old IDs retired.
Desktop Files refreshes the current directory after the reply.
Compatibility 180 lets Rename carry the exact connection-local source page.
Desktop Files always supplies it. The file owner accepts an observed Rename
or Move only for a listed file or directory with a native identity. The
text owner rechecks that identity and the directory observation before
publication. Callers that explicitly address a path can omit the observation.
Compatibility 213 adds `files.removeEntry`, legacy Files Delete: a permanent
removal of one regular file or directory with its contents, never a move to
the Trash. The runtime prepares the exact entry through its parent descriptor,
unlinks symlinks inside a removed directory without following them, and syncs
the parent. Like Rename it serializes with text edits and saves, refuses
affected drafts and pending saves, and retires affected clean buffers. An
observed request binds the listed identity and directory observation. Desktop
Files asks `Delete "name"? This cannot be undone.` before sending it, from the
row menu or Command-Backspace on the tree cursor row.
Compatibility 215 lets `files.removeEntry` unlink a symlink: the link
itself, by its own lstat identity, never its target. Directory listings
now carry a symlink's own identity, so an observed request binds the
listed link; Rename, Move and capture still refuse symlinks. Desktop
Files offers Delete (and the Copy Path items) on symlink rows, which are
never opened or followed.

Notify 8.2.2 uses CC0-1.0. Its exact Linux Inotify 0.11.5 and Inotify Sys 0.1.8
dependencies use ISC. Cargo.lock pins the registry archives and the upstream
notices are retained under `docs/licenses/`. The two macOS framework archives
omit license files. The notice generator uses the digest-pinned license from
their published source revision. [Notify source](https://crates.io/crates/notify/8.2.2)
[Inotify source](https://crates.io/crates/inotify/0.11.5)
[Inotify Sys source](https://crates.io/crates/inotify-sys/0.1.8)
[Objective-C framework license](https://github.com/madsmtm/objc2/blob/7b1abfd750a2cacaea71d6a56ecfb83cb7de560b/LICENSE.md)

Native compatibility 33 exposes a compact catalog of retained buffers, including
recovered drafts without a source file. One admitted request observes one page,
ordered by buffer ID. A continuation binds the runtime epoch and last observed
ID; pages are observations and can be affected by concurrent opens and closes.
The catalog uses the retained native path and current disk, dirty, conflict and
save indicators. It carries no text and does not read files or open buffers.
Clients explicitly capture verified text or watch a discovered buffer by ID.

### Native existing-file save transactions

The file owner explicitly composes a separate confined writer. Read capabilities
and CRDT replicas alone grant no write authority. Saving an existing regular file
binds exact current CRDT heads, the disk baseline and a persistent per-buffer
operation counter. Reused counters require the same original request/receipt;
older retired operations cannot execute again. A pending save freezes owned
mutation, while participant proposals remain independently owned.

A signed durable intent precedes workspace staging. A separate durable started
flag precedes the first write attempt; a repeated started operation only observes
and reconciles, never forwards its write again. The writer creates an
owner-private same-parent directory with a plan marker, writes/syncs a complete
replacement, and atomically exchanges it with the target. It never truncates the
target or follows a target/staging symlink. The actual preimage remains staged.
Post-exchange checks verify the expected original content/identity and current
replacement; directory sync precedes marking the new baseline committed. That
committed recovery record precedes removing the verified preimage; retirement of
the intent follows cleanup. The local recovery registry format advances to 2 and
can read format 1 records without save metadata. Wire compatibility is unchanged.

Exact retries observe the journal/artifacts and do not exchange twice. Explicit
reconciliation can finish a verified publication or abandon verified uncommitted
staging; restart itself does not replay file writes. Unexpected preimages, changed
parents, partial staging and uncertain I/O retain the journal/artifacts and report
that reconciliation is needed. No definitive no-write claim is made after staging
begins. Full directory-sync fault injection and manual recovery of divergent or
partial artifacts remain pending. Filesystem checks are observations, not a global
transaction with noncooperating writers. Native capture/exchange uses capabilities;
there is no ambient write fallback.

Native compatibility 34 adds an explicit recreate mode for the buffer's
original missing path. It uses the same observed heads, baseline, operation
counter, and journal as an existing-file save. A fully synced staged inode is
linked into the original parent without overwrite. The staged link remains
until the receipt is recorded, allowing restart reconciliation to verify inode
identity rather than accepting an unrelated file with identical bytes. A
competing path never gets overwritten. Recreated files use mode 0600. Missing
parents and automatic recreation remain unsupported.

The native editor offers Recreate File when the retained source is observed
missing. The selection binds the exact buffer revision and next save counter
and is retired if the draft or disk state changes before a safe retry.

Native compatibility 35 extends create-only saves with an explicit Save As
destination. The source buffer, baseline, conflict evidence, and history stay
bound to the original path. The saved receipt names the new file so the client
can open a distinct buffer. Exact retries bind the destination and operation.
After a busy response, the editor resubmits Save As only while the same file
attachment, source revision and baseline, and next save operation remain current.
On macOS, the focused editor binds Command-S and Command-Shift-S to the same
Save and Save As actions as the toolbar. Invoking Save As again focuses the
open destination field and leaves its draft in place.
Ordinary Save carries the displayed attachment, draft, and disk baseline.
The editor can queue that Save while its own pending edit is in flight or
waiting for a busy retry.
Acknowledgment of the pending local edit can advance the causal head for
that Save. A newer draft retires the request, and a busy prepare retry must
still match its causal head, baseline, and next operation.
A pending Save As reserves its canonical destination among open buffers and
other Save As operations. The target must be absent, with an existing confined
parent for a create-only operation. Native compatibility 36 adds explicit
overwrite confirmation bound to the destination byte length and SHA-256 from
an admitted preview. It reuses durable atomic exchange, rechecks destination
contents and identity before publication, and keeps the preimage for recovery.
Another open buffer or pending Save As cannot share the overwrite target,
including hard-link aliases.
Disk reconciliation and save preparation enforce the same reservations against
the currently observed inode. A pending ordinary save also reserves its observed
preimage until the save is retired.

Compatibility 143 adds `create_parents` to the Save As prepare request
and receipt. The editor offers Create Copy and Folders for a nested path.
Ordinary Save As and overwrite keep their existing intent. Prepare changes
no destination entries. The create-only transaction publishes a missing
subtree under the verified existing ancestor without replacing a competing
entry. Recovery observes the retained staged file identity before accepting
publication.

Replacement preserves ordinary permission bits, clears privilege bits, and
requires write access to the original file. Atomic replacement affects the owner's
original canonical path: other hard-link names continue referring to the old inode
and become distinct files. Ownership/ACL/xattr
preservation, filesystem watches and rendered controls remain
pending. Accepted unsaved CRDT history remains in private recovery throughout.

Use GPUI Kit's basic editing components for input, selection and visible-line
layout, with Cate's buffer adapter as the text authority. Keep component-local
text synchronized with the shared buffer without introducing a second save or
undo authority. Render visible lines and update layout incrementally.

Use [Syntect](https://github.com/trishume/syntect) for lexical syntax highlighting
in source views, diffs and Markdown code blocks. Enable its pure Rust
`regex-fancy` backend with default features disabled. Bundle precompiled syntax
definitions and load them on demand. Cache line-start parse states, invalidate
from the edited region and process highlighting in cancellable background jobs
with bounded work per update. Long lines and files beyond the highlighting
budget render as plain text while editing remains responsive. Unknown languages
also render as plain text. GPUI Kit editing and Markdown integration use this
coloring path without enabling their language-server or Tree-sitter facilities.

Highlighting supplies colors only. Do not run language servers, semantic
indexing, diagnostics, completion engines or background project parsing.

## Documents and previews

Support Markdown (`.md`), images and PDF inside Cate. Source views include the
lightweight syntax highlighting defined above. Word and other Office document
rendering are outside the rewrite's scope; open those files through the native
system application action after an explicit authorized export to a client-local
temporary file. The export works through the file service for remote workspaces
too, and its temporary copy is cleaned up under the device retention policy.
The native Files list and search offer Open in Default App for supported Office
extensions. An owned file read binds the selection to the current attachment.
The desktop stages the verified bytes under its private device root and
launches the system opener with that local path. Exports use the existing
8 MiB read limit. The device keeps up to 16 copies for the app run, removes
them on exit, and reclaims reserved files from an interrupted run under an
exclusive lease before the next export.
The device owns one staging and opener task at a time. Workspace controls
remain available while it runs. Device shutdown joins the task before
removing the copy.

### Markdown

Render Markdown natively with GPUI Kit's Markdown components. Support headings,
paragraphs, lists, tables, task lists, block quotes, links, images and fenced code
blocks. Use Syntect for code blocks. Resolve local resources through workspace
file authorization and keep large documents virtualized. Markdown source and
preview share the same buffer and update incrementally.

An ordinary Desktop open of saved Markdown starts with the split preview
visible. A recovered draft or an open directed to a source line starts in
source. Preview visibility is local to that editor attachment. Switching
files or reopening an editor uses the new attachment's default.

An authorized native Markdown preview opens document-relative file links
through Files. The click binds to the displayed text snapshot and the
current editor attachment. The worker resolves parent components within
the workspace root and percent-decodes each path component, preserving the
exact bytes of native Unix filenames. A retired preview cannot switch files.
The runtime authorizes the resulting open
through the same confined file path as a Files selection.
HTTP and HTTPS links use the same preview observation and enter the
workspace Browser through its normal panel and tab path. The worker
checks the normalized address against the proposed Browser operation
before submitting it. Loopback addresses use the Browser's workspace
routing.

Native macOS Markdown preview resolves document-relative PNG, JPEG and static
WebP images through the authorized file service and watches the admitted paths.
Each image has a 512 KiB encoded limit, a 1536-pixel side limit and a
1,048,576-pixel total limit. WebP preflight checks the RIFF extent, single-frame
structure and declared dimensions before decoding. At most four images are
retained. A replaced draft or path observation retires its captures and decodes.
[WebP container format](https://www.rfc-editor.org/rfc/rfc9649.html)

Opening a listed PNG, JPEG or static WebP in Files uses the same authorized capture,
path observation and bounded static decoder in a standalone view. This
flow creates no text buffer. Replacing or closing an image releases the
previous image from the native texture atlas.
Fit Image sizes within the available viewport. Actual Size maps each source
pixel to one physical display pixel. Step zoom keeps the image scrollable
and preserves the scale across same-path replacement within the size bound.

Render Mermaid diagrams and mathematical notation in on-demand Servo surfaces,
using bundled [Mermaid](https://github.com/mermaid-js/mermaid) and
[MathJax](https://github.com/mathjax/MathJax). Keep those surfaces under the same
visibility, input and resource policies as other preview content.
Route generated diagram links through the preview's navigation owner.
Mermaid strict mode can still emit an ordinary SVG anchor. The offline
candidate fixture makes links inert before attaching generated SVG and
verifies the flowchart, sequence diagram, and source fallback using only
local assets.
The opt-in browser host control pipe verifies the pinned candidate stage,
grants each diagram a fresh document origin, and serves bounded ranges
from its source and the selected renderer's local scripts. A close is
bound to the exact origin and cannot release its replacement. The desktop
workspace admits the Markdown block through its trusted attachment and
retires reads from an older attachment after reconnect. A retained editor
selection compares the same parsed fence and source snapshot before
opening renderer resources. The parsed and decoded fence language selects
the supported renderer, and the selection retains the original fence span.
The desktop's Render diagram action is bound
to one visible trusted preview and its attachment. Closing the preview,
replacing the draft, or reattaching retires the selection. Source stays
visible when the browser host or renderer is unavailable. The action
shows the result on the selected fence. In an app bundle with a sibling
`Contents/MacOS/cate-browser-host` and an admitted `Contents/Resources/diagrams`
stage, a valid selection can launch the private host on demand. The host
verifies the pinned stage before reporting renderer readiness. It can
also verify `Contents/Resources/pdf` in the same process when that stage
is present. A stale selection leaves the unopened host untouched. The
native preview surface and release packaging remain separate gates.

### PDF

Render PDF files with bundled [Mozilla PDF.js](https://github.com/mozilla/pdf.js)
inside Servo. Reuse the existing browser host, page lifecycle, rendering surfaces
and input integration. PDF.js interprets the document and draws its pages;
Servo executes the viewer and renders its web content into Cate's canvas. Do
not add a separate PDF engine or rely on a browser-native PDF plugin.

Ship a Cate-styled viewer, PDF.js worker, fonts, character maps and decoder
assets with the application. Load the viewer only when a PDF is opened, and load
pages around the visible range. Support page navigation, continuous scrolling,
zoom, fit-to-width, text selection/copy, text search, links and password-protected
documents. PDF editing, form submission and annotation authoring are outside the
scope. Embedded document JavaScript is disabled.

Files offers Open in Default App for a PDF on the displayed directory page
or among current search results. The desktop checks the captured header,
hands the system viewer a bounded private copy, and retains the workspace
original. This uses the same explicit document export as other file types.

Serve the viewer from an isolated application origin, separate from website
cookies and credentials. Deliver PDF bytes through an authorized, document-scoped
resource endpoint with byte-range access. It grants access to that document
only, not arbitrary workspace paths. The viewer and its worker use bundled
assets without a CDN. External links go through Cate's normal navigation policy.

The browser host's private launcher connection can opt into PDF resource
mode with the pinned offline asset stage. It captures an admitted document
snapshot from the pipe and issues an opaque `cate-pdf` origin. The host
serves bounded ranges from that document and the verified viewer assets.
Close and replacement retire the previous origin. The resource gate
rejects external URLs and cross-origin access. The desktop workspace
admits a confined snapshot through its existing browser host and releases
it when the workspace closes. The remaining PDF controls and rendering
acceptance remain shipping gates.

The audited candidate acceptance probe uses a dedicated offscreen WebView
with a document-scoped HTTPS origin. It serves the pinned viewer and captured
document from the private resource reader and denies unrelated loads. The
probe verified a real PDF.js worker, exact colors from a scanned page and an
exact byte-range response. The isolated host uses this route for its native
PDF frame operations. Files admits Preview PDF from the exact displayed
listing, captures the document on the shared brokered host, and paints the
copied surface in its local preview. The viewport generation scopes wheel,
click and keyboard input. Browse Files and attachment retirement close the
capture. Open in Default App keeps its explicit export path.
[Native PDF.js viewer probe](../reports/rewrite-395-servo-viewer-native.log)

The desktop launcher now provides explicit open, range-read, and close
operations on the private host pipe. A cancelled partial transfer closes
its pipe and releases the associated capture. The version 3 private browser
bootstrap requires a PDF close request to carry its exact origin. The host
rejects a stale close and keeps the replacement capture readable.

Native PDF frame pulls use the existing frame geometry and sequence records
with a distinct pair of opcodes. The payload is the exact capture token.
Browser and PDF pulls share one presentation generation lane and one frame
lease. A PDF view takes ownership of that lane until the next presentation
or its capture closes. The host retires the view and keeps any published
surface alive until its sequence is released. The private route never uses
the workspace network connector.

The runtime captures the exact displayed Files listing into an unlinked file
and serves it through the existing backpressured bulk stream. Desktop
receives it into an unlinked file, waits for the stream's verified length and
digest, validates the PDF header and uploads the exact length to the host.
The pinned interceptor buffers each complete response. The native adapter
limits full responses to 8 MiB and ranges to 1 MiB. Large-document acceptance
requires a Servo response path with backpressure through JavaScript consumption.
The pinned PDF.js worker allocates a document-sized typed array even for range
loading and can request the full document during recovery. Verify renderer
memory, cumulative response buffering and cancellation before raising either
limit.

The Servo Net overlay verified response headers before demand, one outstanding
byte credit, short-read errors and cancellation through FetchThread and the
resource thread. A private native overlay connects that demand endpoint to
JavaScript pulls. In the offscreen WebView, an independent range loads while
the full request's reader is paused, queued reads receive one chunk per
credit, and closing the capture revokes the paused reader's file access.
The signed Desktop gate also verified first and last page pixels and preview
close at the current limits. Measure large-document memory across the host,
renderer and worker before raising the limits.
[Servo Net fixture](../fixtures/servo-svg-alignment/pull-interceptor.md)
[Native PDF fixture](../fixtures/servo-svg-alignment/pull-native.md)

A large read-only preview needs two independently testable pieces. The
viewer can bootstrap `PDFDataRangeTransport` from an exact initial
`206` range on the private document route. Its immutable content length,
range response lengths and cancellation are independently observable. The
worker needs a bounded store shared by substreams and clones, with finite
resident and in-flight bytes and separately bounded contiguous reads.
The pinned worker currently lets a two-byte substream retain the whole
document backing array. Recovery, data export, save and signature extraction
can request all document bytes. The large preview needs explicit outcomes
for those operations before enabling it.

Native compatibility 182 adds `files.pdf.capture` on the existing admitted
control connection. It requires the current directory page, an exact
regular PDF entry, and a valid PDF header. The runtime keeps the capture
in an unlinked file and publish it through the existing bulk transfer
protocol. Allow one PDF capture of up to 32 MiB per control session under the
shared 64 MiB runtime limit and existing resource-count limit. Existing
ordinary read, upload, and generic bulk byte limits continue to apply to
their current operations. The Desktop receiver uses a file-backed sink
for this operation and verifies the declared bytes before opening the host
capture. The development bundle enables this route after verifying the
exact bounded host and asset manifest.

The admitted Files fixture verifies the transferred digest, rejects stale
listings and cross-kind retries, retains the immutable capture after file
replacement, and revokes the ticket after release and disconnect. The
signed development app verified first and last page pixels, native wheel
input and preview close using a 25 MiB document.

Cancel obsolete page renders after scrolling, zooming or closing. Bound page
canvases, decoded images, worker memory and retained textures. Release the
worker and page resources when their view is closed. Keep parsing and rendering
off the GPUI event loop.

Validate the bundled PDF.js build inside the pinned Servo version as a release
acceptance check: scanned and text PDFs, embedded and CJK fonts, transparency,
large documents, search, selection, encrypted files, worker startup, offline
assets and repeated open/close. Implement the required web-platform integration
in Servo as part of this rendering path.

## Browser

Use [Servo](https://servo.org/) directly through its
[Rust embedding API](https://doc.servo.org/servo/struct.WebView.html) in a separate
browser host. Use this host for websites, PDF viewing and web-rendered preview
content. Implement required embedding and web-platform features upstream in
Servo. Keep Cate's integration as a narrow adapter to its pinned engine version.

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
  host may reveal a password, after the person confirms, or save one from a
  page it drives. No caller method exists.

The workspace document owns logical browser tabs. A browser panel starts at
the new-tab page or a supplied initial URL. Typed document operations open,
select, pin, close and navigate tabs. Tab IDs increase within the panel and
survive runtime restart. Closing the last tab creates a fresh new-tab entry.
Navigation checks the exact tab ID and its expected navigation generation.
The document can store or clear a tab title for that generation. Navigation
clears the title, and updates for an older generation are rejected. A title
report is a single document operation carrying the reporting connection's page
lease. The runtime validates the lease at the mutation's exact document head.
The compatibility document operation uses the ordinary journal. The runtime
acknowledges an already committed operation on retry. After a title operation
advances the head, the driver needs a new lease for further reports. Older
queued reports still decode and require a current lease to change a title.
Generic panel replacement preserves existing tab state. The engine advertises
these document operations independently of browser-host renderer readiness.

Compatibility 176 stores a browser viewport on its panel. Existing documents
default to Compact. The admitted edit compares the displayed setting before
changing it. Mobile and Desktop use fixed dimensions and Custom validates both
integer sides. Desktop exposes the setting with the other Browser panel controls.
Applying the dimensions to a live surface follows the Servo renderer gate.

The desktop canvas and dock can create a Browser panel and edit the stored
tabs. Selection is personal to the view. New tab, close, pin and address
changes use the admitted document session. Each tab's close control targets
that tab and preserves any other tab displayed by the view. Opening a tab
selects the ID assigned by the exact workspace change for that view's request.
An intervening projection or a peer opening the same address leaves the
view's selection alone. The intent survives a reconnect to the same epoch.
Explicit selection or a newer queued open retires pending automatic focus.
The address editor binds the workspace epoch, tab and displayed navigation generation.
It submits on Enter or Go and accepts bare domains as HTTPS and `localhost`,
`127.0.0.1` and `[::1]` as HTTP when no scheme is supplied.
The panel shows that live rendering is unavailable while renderer integration
is pending.

An admitted connection declaring `pageDriver` can claim a lease for one exact
tab and document revision. At most one live connection owns a lease for that
tab at that revision. Releasing and reclaiming issues a fresh generation.
Disconnect retires ownership, and a different document revision requires a
fresh claim. The runtime uses the lease to authorize driven history visits
and takes their URL from the matched logical tab. The desktop workspace session
exposes explicit claim, release and visit commands on its existing control
connection. The session admits a claim or visit against its confirmed document
and reports interrupted commands without replay on reconnect. Manual history
recording remains available. A history-capable host can mark its frame receipt
with a successful main-document load for the current exact URL. The first
automatic visit path uses the confirmed local address submission or the
confirmed navigation that adopts a foreground top-level document. The
admitted frame receipt supplies the load evidence for the committed URL.
If the viewport demand changes before the visit is submitted, the replacement
requires its own admitted receipt.
It submits once under the current lease. A repaint,
viewport change, or frame retry cannot consume the same navigation twice.
A title-capable renderer includes the bounded UTF-8 title with its numbered
successful main-document frame, including a new frame for a title-only
change. The foreground view admits the title with the exact frame and gives
an outstanding visit priority so its lease remains current. A visit can use
the admitted title at submission. Later title changes use the leased title
operation through the page driver's explicit report command. The runtime
checks the connection's exact lease through the document actor and uses a
reserved author for the feed event. The page-driver connection retires a
report with unknown outcome. An empty observation clears the tab title.
Earlier hosts can still supply load-confirmed frames and record visits. Native title acceptance
requires a title-only page change without a reload or a second visit.
Page actions have separate acceptance gates.

The Unix workspace runtime serves typed bookmark list, add and remove methods
to admitted clients. It keeps bookmarks in its private
`browser/bookmarks.json`, with newest additions first and idempotent mutations
keyed by the exact URL. One bounded native worker verifies the file and
serializes writes with atomic publication. Corrupt files stay in place and
return an error. The 512 KiB storage limit leaves room for the list in a
control reply. Admitted clients can keep one bookmark poll pending per
connection. The poll returns the current snapshot when its content cursor
differs from the caller's cursor, or returns an empty reply after 25 seconds
without a change. Runtime mutations notify pending polls after publication.
Pending polls share a disk recheck at most once per second to observe manual
edits. The native fixtures verify sharing, restart restoration and live updates
after both an RPC mutation and an on-disk edit. The desktop session can opt in to
the feed on its shared control connection and issue one explicit add or remove
at a time. Client core clears the snapshot on disconnect and resubscribes without
a cursor on the next connection. In-flight mutations with unknown outcomes are
reported to the caller and never replayed automatically. The desktop Browser
Library uses this feed for its bookmark list and explicit changes.

The runtime also owns `browser/history.json`. Admitted callers can record a
visit, query by URL or title, remove an exact URL and clear history. Visits
merge by exact URL, retain the most recent nonempty title, and increment a
visit count. Queries return at most 32 newest matching entries. Retention
keeps at most 2,000 entries and a 512 KiB aggregate record budget, evicting the
oldest entries when either bound is reached. History mutations use the same
bounded worker and durable file publication as bookmarks. Each query attaches
a cursor for the exact history snapshot it read. A connection can wait for a
different cursor with one history poll. Pending polls share a disk recheck at
most once per second and observe both committed changes and manual edits.
Automatic recording from the browser host remains pending.

The desktop session runs one short history operation alongside the change poll
on its existing control connection. Replacing or closing a search cancels
its pending reads. History edits and change notifications refresh the
active search. Retry History resubmits the search field after a read failure.
Reconnect to the same workspace
with the same device identity repeats the search, clearing the prior results
until the refreshed page arrives. A different endpoint or device identity
discards the previous search. Unresolved mutations are reported to the caller
and never replayed automatically.

The History view confirms a workspace-wide clear before submitting it. Clearing
applies to the entire history store even when a search hides some entries.
Leaving History or starting a new search cancels the pending confirmation.
Bookmark and history row removals carry the displayed list and row index. The
view checks the current section and visible bookmark page. The desktop session
checks its current section and exact list before submitting the URL-keyed
mutation. Starting a new history query retires the previous row list.
Adding a bookmark from History carries that same row receipt. The desktop
session derives the URL and title from the current exact History page and
refuses rows retired by a refresh, query, or navigation.

Opening a bookmark or history result uses the workspace's browser layout edit.
Opening carries the displayed row and list. The view and desktop session
check the current section and exact list before using the row's URL. The view
also checks the visible bookmark page. The session accepts bounded HTTP or
HTTPS URLs without embedded credentials. It closes the Library after the
document projection confirms the edit. A rejected edit keeps the Library open
and displays an error.

The runtime owns completed download packages under `browser/downloads`. An
admitted workspace connection prepares a download with a session-local upload
number, source URL, display filename, byte count and SHA-256. For downloads
attributed to a tab, the runtime checks that the preparing connection holds
the current page driver lease. The lease binds the workspace epoch and
revision, tab ID and navigation generation. That revision also prevents a
recreated panel from inheriting an old origin. The grant retains its historical
attribution through commit even if the tab later closes. The published record
contains the origin without the lease. Untagged uploads remain valid, and live
browser-host delivery remains pending. The native bulk
channel receives the bytes in bounded chunks into a private, unlinked file.
An exact prepare retry returns the existing grant. After metadata, origin,
and capture admission succeed, a newer upload releases the previous upload
reservation before charging the new one. A rejected metadata or origin
request leaves the previous grant available.
Only the control connection that prepared the exact download grant can commit
after transfer verification. Commit copies and verifies that snapshot. The
runtime stages the payload and its metadata together in a private directory,
then publishes the pair under
an opaque ID. Retrying the latest commit on the same connection returns its
receipt and creates no additional package. The next package write recovers an
abandoned staging directory.

Admitted readers can list completed records newest first and obtain a
session-scoped bulk read ticket for a selected ID. Opening a package checks
its length and digest against the record and captures a private, unlinked disk
snapshot. The runtime streams that snapshot in bounded chunks under the same
ticket and worker quotas. Each claim starts at offset zero, and any native
read still running after cancellation retains its lease until it exits. A
session holds one current read publication. The runtime stores up to 64
completed downloads per workspace and caps each package at 16 MiB. An admitted caller can remove a
completed package by ID to recover its slot and reclaim the runtime copy.
Removal durably detaches the package before deleting its contents. The first
subsequent listing, retry, or package write finishes an interrupted cleanup
under the download worker. Existing bulk
read tickets retain their verified snapshot for their remaining lease.
Browser-host delivery, browser-host progress and cancellation, and desktop UI
remain pending.

The desktop workspace session can publish a completed payload supplied by its
caller. It computes its byte count and digest, verifies that the upload grant
matches, and commits only after the bulk transport confirms receipt. The
session checks the returned record against the submitted metadata. A transfer
interrupted before commit leaves no completed record. Losing the control
connection with a commit outstanding reports an unknown result and requires an
explicit list refresh. The session never resubmits that publication on reconnect.

A caller can prepare an open regular file on a native worker by hashing it
with a bounded reader. The desktop keeps that file handle through grant
validation and streams it in bounded chunks. The transfer verifies the
prepared length and digest before the desktop issues a commit. A source
modified before or during transfer therefore cannot become a completed
record under its old manifest. This file path and direct-to-file saves support
the runtime package limit. APIs that take or return a byte buffer have a
2 MiB limit.

A cursor poll returns the completed collection initially and whenever its
snapshot changes. The runtime coalesces disk checks across watchers and
publishes a fresh snapshot after mutations when a poll is waiting. A desktop
session may refresh once or follow the list with one poll alongside its
short operations. Following resumes on reconnect to the same endpoint and
device. Acknowledging a local mutation retires the older poll.

The desktop reads a selected record through the current workspace connection. The bulk
descriptor must match the selected record's size and digest. The existing
native bulk channel verifies the transfer before returning bytes, then the
session releases the ticket. A disconnect clears the cached list and
unclaimed bytes. An interrupted read reports failure and requires a new
selection after reconnect. Removing a selected download updates the desktop
list after acknowledgement. An unresolved removal is reported and leaves
the selection cleared on disconnect. The desktop never replays it.

A desktop workspace session can stream a selected download directly to an
explicit local save destination. The bulk transport uses bounded chunks and
verifies the transfer. The desktop also verifies the private staging file
on the destination filesystem before publishing it atomically. An existing
destination remains in place. Disconnect before publication leaves the
destination vacant. The desktop reports an unresolved outcome if disconnect
interrupts observation after native publication work has started.

The workspace session can cancel a read, save or upload before native save
publication or the workspace commit begins. Cancellation drops the transfer
and releases its ticket. If a grant is still pending, the session drains the
reply and releases the returned ticket without starting the transfer. The
workspace connection and its downloads watch continue running.

The desktop reports the latest byte count and total for an active transfer.
Reads and saves count bytes flushed to the receiving sink, and uploads count
bytes the runtime has acknowledged. These counts track byte movement.
Digest verification, local save publication and runtime commit report their
own results. Cancellation and completion clear the active progress snapshot.

### Rendering and input

Integrate Servo's rendering context with GPUI through a Cate-owned surface
adapter. Render into owned offscreen targets and transfer completed frames
across the browser-host boundary using platform GPU resource sharing and explicit
completion synchronization. Use IOSurface/Metal on macOS, shared Direct3D
resources on Windows and DMA-BUF with explicit synchronization on Linux. The
adapter bridges Servo's rendering backend to these platform resources. Copy on
the GPU into application-owned surfaces; avoid CPU readback in the display path.

The audited candidate's browser host runs the isolated renderer acceptance
with `--servo-frame-probe --profile <private-directory>`. The probe requires
an HTTP request to its private IPv4 endpoint and two exact RGBA samples from
the same rendered 64 by 64 frame. The loopback server can be tested separately
with `rustc --edition 2024 --test` against `servo/frame/loopback_page.rs`.
See the [approved candidate replay](../fixtures/servo-svg-alignment/release-source-evidence.md#approved-servo-release-candidate).

The renderer is product code in `cate-browser`: `src/servo/host.rs` serves the
private control protocol and `src/servo/frame.rs` with its `frame/` modules
drives Servo. The Servo features compile only in a composed candidate, so the
repository workspace and the desktop never link Servo. A reviewed host build
first reproduces the audited v4 composition from pinned archives and patches
(lock, patched Servo source evidence and first-party digests), repins the yanked
`pin-project-lite`, then replaces the first-party crate sources with a
repository commit. The archive digests, the license review and the eight-target
cargo-deny audit of that lock stay mandatory. Changes to first-party manifests
need a new composition and audit.

Use a bounded surface pool with frame generations, completion synchronization
and explicit release after consumption. Present the newest completed frame and
retain the last valid frame during browser stalls. Neither a browser response
nor unfinished browser GPU work may block a canvas frame.

The macOS native transfer fixture exercises a CGL framebuffer blit into a
BGRA IOSurface, explicit producer completion, a private Mach send right,
kernel-authenticated child identity, and Metal import. Its launcher controls
endpoint inheritance for a single producer. An embedded application XPC
broker launches the audited Servo candidate through the normal profile and
nonce bootstrap. The explicit surface probe can pull successive numbered
frames from one WebView. A frame number agrees across the control pipe and
Mach message, and the host refuses another pull until the exact release.
The Metal receiver verifies both pages and the retained first image. The
broker reaps the browser host after pipe EOF. Keep launcher isolation,
frame ownership, and the GPUI consumer independently testable as the
normal Desktop browser path is integrated.
[Native transfer fixture](../fixtures/browser-surface/launch/README.md)

The page control record carries a host-local navigation generation, the
physical viewport, and the requested URL. The macOS workspace worker owns the
broker and control pipes. It passes the authenticated IOSurface and frame grant
to GPUI, which copies the pixels into Desktop storage. Only the completed
copy can acknowledge the producer's frame. The canvas still verifies that the
same attachment, panel, tab, navigation, and viewport want the result.
Once a page pull admits a generation, subsequent pulls for that generation
must keep its canonical requested URL. A new viewport can use the same
generation. The host reports Stale for an older generation or a reused
generation with another URL, without asking Servo for a frame.
If the WebView commits a different top-level URL, the pull returns the
bounded canonical URL without a sequence or grant. Desktop checks the
original attachment, tab, epoch, and demand before submitting the
existing guarded navigation edit. It can adopt only after exact acceptance
and confirmation of the replacement URL and generation. Adoption keeps
the current WebView. The worker holds the offer while the canvas retires
its old frame request and measures the replacement, provided the same panel
remains visible on the same foreground workspace attachment.
If the host can no longer adopt the exact offer,
Desktop requests a fresh frame for the confirmed URL.
Each new visible demand requests a complete snapshot. Later pulls use the
advertised change-only operation and retain the last copied frame while the
host reports no repaint. That reply carries no sequence or native surface.
An unavailable snapshot can be requested once more on the same control pipe,
using the exact original request. Each exchange has its own frame deadline.
A Busy reply grants no frame and leaves the control pipe usable.
Native broker startup has a 15-second aggregate deadline. This allows for
signed-code validation and the two independently bounded XPC exchanges
used by the development broker.
The serialized profile slot retains the exact owner of a pending startup
when a caller cancels its wait. A replacement consumes an unrelated failure
and starts its own host. Successful earlier launches still go through the
normal profile reuse and shutdown checks.
Servo can request a paint before it reports load completion. The host paints
internally during load. If completion arrives without a new frame notification,
the host requests Servo's display-list readiness fence for the matching URL
before exporting a surface. A new load or viewport clears the remembered paint.
The session keeps one pull and copy outstanding. Hiding the page stops new
pulls and stale imports can be released before they reach the GPU.
The canvas shows that a first frame is pending while the worker is trying to
render it. A terminal failure offers Retry for the exact visible demand. Retry
attaches a new viewport demand to the same confirmed tab and navigation, and
the canvas ignores a failure or Retry action for a retired demand.

Page mode uses a mandatory pre-TLS dialer for HTTP and WebSockets. The pinned
Servo patch supplies that dialer before the WebView starts. The private dial
record carries the original web scheme and canonical authority with an
explicit port. The client broker gives each child its own authenticated local
listener. The Desktop workspace opens matching loopback connections through
the current control session, and dropping that control or listener retires
the streams. Servo keeps the original URL for HTTP authority, TLS, cookies,
and WebSocket negotiation. The initial connector admits loopback only. Public
address resolution and upstream proxy policy remain open. The private macOS
development bundle has verified this path through the actual Browser panel,
including an in-place repaint and scrolling.

Routed pages store persistent cookies and localStorage in the injected
private workspace profile. Host replacement closes the control pipe and
waits for orderly exit within the existing shutdown deadline. The profile
lock remains held while Servo shuts down. IndexedDB remains behind Servo's
disabled-by-default preference in the pinned release.

Canvas zoom scales presentation independently of the page's layout viewport.
Desktop maps wheel input and an unmodified primary click into the viewport
shown by its painted frame. Both ends of a click must belong to the same
painted page generation. The workspace worker waits for the outstanding
frame release, rechecks the active demand, and passes a complete primary
press and release to the host. The host advertises click support before
Desktop sends the command.

The focused page also receives ordinary UTF-8 key text and named editing
keys. Desktop keeps a bounded queue in press order for the exact focused
page. The host sends a complete key down and up to Servo after any frame
release. The macOS adapter uses AppKit's characters for ordinary printable
key events and uses the layout to identify shortcut keys. Platform shortcuts
and input method composition keep their existing Desktop handling.
A viewport size change for the same page preserves the panel's focus while
retiring queued input for the old viewport. New input requires a frame
painted for the replacement demand.

Explicitly implement and
verify clipping, overlapping panels, menus, popups, cursor changes, keyboard
focus, IME, text selection, clipboard, drag-and-drop and accessibility. Agent
operations must not take the person's keyboard focus; direct user input must
cancel conflicting agent work.

### Automation, networking and lifecycle

Implement Cate's page operations against Servo's embedding, accessibility and
automation facilities. Use its WebDriver implementation for page actions and
Cate's embedding adapter for observations and lifecycle events. Keep observations,
locators, screenshots, actions, dialogs, uploads, console/network observations,
deadlines, cancellation and stale-document detection in Cate's own typed page
contract. Implement engine hooks for the full page contract. Expose accessibility
both to agents and to native assistive technology.

Implement runtime-localhost routing before general browsing. Requests must keep
their original URL and origin, including cookies, redirects, frames, fetches
and WebSockets. Establish an engine-level routing/proxy hook that covers all
relevant network paths; script injection or URL rewriting is insufficient.
Enforce the restrictions on reaching the client's private network in Servo's
networking integration, including redirects, DNS resolution and connection reuse.

Use native OS bridges for passkeys, dialogs and file selection, with trusted
requesting origins, cancellation and explicit capabilities. Implement WebAuthn
provider integration with the password and passkey security requirements,
including platform entitlements.

The sandboxed page host never reads the person's files. When a page opens a
file chooser, the host holds it and the desktop shows the native picker,
reads the chosen files (bounded size) and passes their bytes to the host
through the broker. The host stores them in its own folder and gives the
chooser those paths. `cate browser upload` takes workspace files the runtime
grants through `browserData.prepareFileUpload` and answers the chooser the
same way. Page dialogs (alert, confirm, prompt) wait in the host until the
desktop or `cate browser dialog` answers them.

Start browser infrastructure only when needed. Separate display scheduling from
page lifetime: automation, unsaved input, media and active transfers can keep a
page alive while offscreen. Bound retained resources and recover from renderer
and host crashes. Sandbox web content and broker access to OS resources. Enforce
that boundary on every shipping platform, including content-process creation,
file access and network routing.

Compatibility 220 adds `api.browser.tabs`, the first `cate browser` command.
`cate browser tabs [--target <panel>]` resolves one Browser panel with the
ordinary caller targeting rules restricted to Browser panels. It needs the
caller policy's Browser read permission. It returns the stored tabs, their
navigation generations and titles, and the active tab at the replied document
sequence. These are logical tabs and navigation intent from the workspace
document. Whether a page has loaded is the driving client's state, which the
command does not report. Page operations such as snapshot, find and click need
a page driver in the browser host and remain pending.

Compatibility 223 adds `api.browser.edit` for `cate browser goto <url>`,
`new-tab [url]`, `select-tab <tab>` and `close-tab`. Each needs Browser control
and resolves one Browser panel with the same targeting rules. `goto` accepts an
HTTP(S) URL or a bare host under the address field's scheme rules and refuses
embedded credentials. It navigates the requested tab, by default the active
one, at the navigation generation the caller resolved. The runtime applies the
edit under the reserved `cate-browser-caller-owner` author, and only if the
panel's tabs are unchanged since resolution; otherwise the reply is `changed`
and nothing is written. A missing tab or a full tab strip is refused. The
reply carries the resulting tabs at the new document sequence. It records
navigation intent; the driving client loads the page, which the command does
not wait for or report.

Compatibility 226 adds `api.browser.drive` for `cate browser back`, `forward`,
`reload`, `click <x> <y>`, `type <text>`, `press <key>` and `scroll [--dy N]
[--dx N] [--x X --y Y]`. Each needs Browser control and resolves one Browser
panel; the operation targets its active tab at the navigation generation the
caller resolved. A page-driving client declares the tabs it renders with each
`browserData.nextPageOperation` long poll (at most one per panel, bounded by
the host's page slots). The newest declaration of a tab holds its operation
lease. The runtime hands the operation to that connection only and waits up
to ten seconds for `browserData.reportPageOperation`. The reply is `done` when
the driver's browser host accepted the input, or a refusal: `noDriver` (no
connection renders the tab), `stale` (the declared or reported navigation
differs), `leaseMoved` (another connection declared the tab before the
report), `noRenderer` (the driver stopped rendering the tab or its host is
unavailable), `refused` (host busy, or a point outside the viewport) or
`timeout`. Nothing is queued for a tab without a driver and an operation never
moves to another connection. The Desktop routes an operation to the page
slot showing that tab and reuses the host's history, reload, click, key and
wheel opcodes; text goes in 64-byte pieces. Effects such as a loaded URL or a
title arrive later through the workspace document. Screenshots, element
targeting, snapshots and other page operations need the Servo host rebuild
described in reports/browser-lane-r3/page-driver.md and remain pending.

### Browser acceptance checks

Validate the Servo/GPUI integration on macOS, Windows and Linux. Exercise
live pan/zoom and overlays during navigation, a busy script and a host crash.
Test representative localhost apps, GitHub, authentication, forms, uploads,
downloads, cross-origin frames, media, PDF viewing and agent operations. Measure
1, 4 and 8 active pages, multiple workspaces, idle behavior and repeated
open/close cycles. Compare total
CPU, memory, GPU resources, input latency and presented frame age with today's
app. Require correct output, fresh page frames and responsive input throughout
the measured workload.

## Networking, security and Cate Connect

Use [Quinn](https://github.com/quinn-rs/quinn) for direct QUIC connections and
[Tokio](https://github.com/tokio-rs/tokio) for local sockets and TCP relay streams.
Use [Rustls](https://github.com/rustls/rustls) with TLS 1.3 and the AWS-LC provider
for authenticated encryption. Authenticate paired devices by pinned public keys,
verify possession during the handshake and enforce revocation before admitting
workspace operations. Disable 0-RTT for workspace commands.

Pairing uses an explicit, short-lived invitation binding the expected device
identity and workspace to the authenticated connection. Confirm identities
through the pairing UI or QR flow, then persist the approved keys. Apply bounded
handshake timeouts, invitation expiry, replay prevention and admission limits.
The relay cannot grant workspace access.

The opt-in direct listener loads its approved pins from `direct-devices.json`
in the runtime-owned workspace directory. The strict record binds the workspace
namespace and the runtime's TLS public key. A missing registry starts with no
approved devices. Host administration publishes an explicit approval or
revocation durably before changing admission. Reapproval creates a new grant,
and connections accepted under the former grant expire. An observed registry
conflict suspends direct admission and disconnects direct clients while the
local service remains available. The host API issues one invitation at a time.
It binds a temporary UDP endpoint on the configured interface for up to 120
seconds. The expected device and runtime authenticate with pinned keys. The
recipient proves possession of the invitation secret using the TLS exporter
for that connection. The runtime acknowledges pairing after committing the
grant in the workspace registry.

Direct hosts can issue a portable invitation. The protocol payload carries
an opaque workspace scope, both Ed25519 public keys, one IP with separate
pairing and workspace ports, and the invitation secret. The desktop wraps
that payload in unpadded base64url with the `cate-direct-v1.` prefix. The
portable proof covers the TLS exporter and all invitation
metadata through a versioned HMAC message. The guest saves the workspace
scope, pins and Direct address after the host acknowledges a durable grant.
The host can issue a fresh code to the same approved device if the client
missed that save. Each code remains single-use. A Direct-only runtime keeps
its opaque scope in a private workspace record so a fresh invitation can
refresh the saved address after a restart. A configured rendezvous scope
takes precedence when present.
This code can be handed off directly or carried by a future link or QR view.
The desktop Join flow and Rust mobile bridge redeem the portable code through
the same pinned transport. The mobile bridge returns only the public binding
after acknowledgement. Shipping iOS enrollment and relay invitation exchange
remain separate integration gates.

The guest's Join screen can explicitly copy a versioned public device key
for the person running the host. The Unix engine's manual serve command
accepts an explicit Direct bind address, that expected guest key, and an
existing owner-private output directory. It loads a strict, durable host
key under the workspace runtime directory. The engine publishes the code
to a new owner-only file and reports the bound address in the readiness
record. The manual listener and invitation live with the workspace runtime.
Starting with the default options serves local clients. Automatic desktop
relaunch and relay use separate configuration.

Native compatibility 129 gives admitted workspace clients the Direct access
snapshot. An opted-in host can bind first and issue invitations later.
Invitation issuance and revocation are epoch-bound methods for compatible
workspace clients admitted through the owner's local socket. The access
snapshot includes public device keys and does not carry the invitation code.
The engine's `direct-access` command uses the saved host identity and local
endpoint to inspect this state, export a fresh invitation, or revoke a device.
Native compatibility 130 carries the per-session management capability in the
Direct access snapshot. The desktop uses it for Share controls and keeps
invitation codes out of view snapshots.
Native compatibility 131 assigns each pending invitation an identifier scoped
to the current runtime epoch. An explicit host-local cancellation targets that
identifier. It withdraws the pending invitation and preserves durable grants.
The identifier carries no invitation secret.

Native compatibility 132 adds `runtime.directNetwork` for admitted workspace
sessions and `runtime.setDirectNetwork` for host-owner local sessions. The
separate policy snapshot reports its epoch and revision, configured mode,
bound endpoint, availability, and the caller's management capability.
The default policy is Off. A managed Direct listener requires an explicit
unicast bind address, a fixed port, and one active local interface with a
contiguous prefix for that address. Before TLS, both the workspace and
invitation listeners admit only source addresses in that prefix. Managed
QUIC sessions disable peer address migration. Periodic interface checks
close the listener, invitations, peers and resources if the bound address,
interface or prefix changes. Peer addresses represent the source observed by
the host, including any upstream translation. IPv6 link-local requires a zone
representation the portable invitation format does not yet have.
The runtime persists the setting in a strict private `direct-network.json`
record under its endpoint lease. An ordinary launch restores the setting and
reports a configured endpoint in readiness when it binds. A failed bind,
unavailable host identity, or unreadable store leaves local access available
and exposes the startup failure through the policy snapshot. An explicit
manual `--direct-bind` remains session-scoped and immutable through the policy
method. Its explicit advertisement controls remain available. A managed
invitation uses the listener's address. The existing `runtime.directAccess`
method still reports pairings.
Unix interface discovery uses the existing `nix 0.29.0` pin with the `net`
feature. Its socket bindings enable `memoffset 0.9.1`, with the existing
`autocfg` build dependency. Cargo.lock pins both registry archives. The MIT
notices for [nix](licenses/nix-0.29.0-LICENSE) and
[memoffset](licenses/memoffset-0.9.1-LICENSE) accompany the review.
Changing managed Direct to Off shuts down the listener, withdraws pending
invitations, and drains its peer control and resource tasks. The local
workspace epoch, admitted local sessions, durable grants and host TLS key
survive the change. Invitation identifiers remain monotonic across listener
restarts within an epoch, so an old cancellation cannot withdraw a new code.
Share reads the separate policy snapshot alongside the pairing snapshot. An
owner can enter the runtime's listen address and explicitly turn Direct access
on or off. The view reports the bound endpoint or unavailable status and
the worker binds replies to its current workspace connection.

An admitted direct workspace connection carries one control stream and up to
two concurrent resource streams. A resource hello must match the negotiated
control declaration and present a ticket issued on that connection. This
also fences separate connections using the same approved device key. Streams
have independent credit windows. Revoking the grant closes control and active
resources, and a later grant cannot reuse its predecessor's tickets.

Cate Connect uses authenticated rendezvous to exchange reachable endpoints.
Attempt direct QUIC, then use an outbound TCP relay connection when the direct
path cannot be established. The relay forwards an end-to-end TLS byte stream;
only the client and workspace engine terminate its inner TLS connection. Use
separate outer TLS connections to authenticate access to the relay service.
Run rendezvous and relay services in Rust using Tokio and
[Hyper](https://github.com/hyperium/hyper). Use HTTPS requests and streaming
responses for service signaling.

The first rendezvous contract uses pinned mutual TLS and bounded JSON over
HTTP/1.1. A runtime registers up to eight QUIC endpoints for an opaque
32-byte workspace scope at `POST /v1/runtime/register`. The service derives
the registering runtime key from TLS and checks its registration grant for
that scope. Advertisements expire after 60 seconds. A new registration
replaces the endpoints for that key and scope. A device posts the pinned
runtime key and workspace scope to
`POST /v1/workspace/lookup`. The service returns current endpoints only
when the authenticated device has a grant for that pair. An absent,
expired, or ungranted advertisement returns the same HTTP 404. The device
still pins the runtime during QUIC authentication. Pairing grants and relay
route delivery use separate service operations.

After Direct reachability expires, a device requests one relay route at
`POST /v1/workspace/relay`. It uses the same pinned runtime key and workspace
scope as endpoint lookup. The service checks that device's grant and creates
one expiring route for the two authenticated peers before returning it. The
runtime receives its side at `POST /v1/runtime/relay/next` with its workspace
scope. The service derives the runtime key from TLS and delivers each offer
once. Both replies identify the route and the requesting device. An empty
poll returns HTTP 204. A denied request reveals no route. Both peers use
separately configured relay address and key pins. The runtime checks that
the requesting device still has a live local grant before joining and uses
the same grant to fence the inner connection.

An explicitly configured runtime publishes its bound Direct endpoint when
the listener starts serving. It refreshes after 30 seconds on success and
retries after five seconds on a registration failure. The serving runtime owns
the publication, so shutdown ends refresh and the previous lease expires at
the service. A wildcard listener needs an explicit reachable advertised IP.

The desktop reconnect owner tries the saved address before discovery. It
bounds the time reaching each candidate's TLS independently of the workspace
hello and remembers an address only after pinned negotiation succeeds. An
authenticated pin or hello failure stops the attempt. Exhausted reachability
probes permit a configured relay. A failed lookup or an unavailable scope
ends the attempt before relay admission.

The relay data connection negotiates `cate-relay-admission/1` over pinned
outer TLS. Each peer sends the same 32-byte route identifier supplied by the
authenticated rendezvous service. Registration binds the route to two distinct
peers and an expiry before either peer can join. The relay accepts one join per
peer. Once both have joined it sends byte `1` to each and forwards opaque
bytes until closure. A failed join closes the connection. Inner workspace TLS
starts after this receipt and retains its independent key checks. The route
table is bounded. A parked join retires its route on disconnect, cancellation,
or when its handshake deadline or the route expiry arrives. The service owns
registration, listener concurrency, and route identifier issuance.

The transport forwarding operation accepts two already-admitted bidirectional
streams. It copies opaque bytes with an 8 KiB buffer per direction, forwards
half-closes, and drops the pair on cancellation or I/O failure. Its loopback
fixture establishes inner TLS between pinned device keys and exchanges a
negotiated workspace RPC through the transport endpoint adapters. The
adapters use a dedicated relay ALPN and a single bounded TLS and workspace
hello deadline. The runtime side binds the declaration to the authenticated
device key before returning the control connection. The loopback rendezvous
and relay exercise offer delivery and both outer connections together.
Production service deployment remains separate. Once outer admission
delivers a stream, the network-enabled runtime attaches it to the workspace
control service. It admits the authenticated device against the live workspace
grant, counts the connection for idle and update decisions, and closes it when
the grant changes.

Keep the workspace command and stream model identical over local, direct and
relayed connections. QUIC uses independent streams. The TLS/TCP path uses bounded
length-delimited frames with stream IDs, per-stream flow control and cancellation.
A slow stream must not create unbounded buffering. Reconnect using runtime epochs,
acknowledged operations and fresh subscription snapshots.

The relay transport includes a frame codec and credit state for one control
stream and up to two resource streams. Each direction has a 32 KiB window,
with 8 KiB maximum data frames. Stream IDs increase without reuse, and reset
acknowledgements retire in-flight state. A pinned TLS loopback fixture verifies
that exhausting one resource window leaves its sibling and control traffic
responsive. The async driver negotiates a distinct multiplexed relay ALPN,
opens the control stream before the workspace hello, and exposes bounded
resource streams that can reset independently. A separate control-only
adapter remains available. The engine accepts host-supplied multiplexed
streams, binds bulk tickets to the issuing control connection, and applies
the same declaration and live grant checks to every resource stream. The
headless desktop reconnect owner can take a pinned Direct endpoint or a
caller-supplied multiplexed relay stream. A combined route tries Direct
first. Only a reachability timeout before authenticated TLS permits relay
fallback. Trust, identity, and workspace negotiation failures remain
connection errors. Bulk requests stay on the control connection that issued
their ticket. Native pairing, endpoint entry, and relay service delivery
still need desktop integration.

Compatibility 159 adds the workspace loopback tunnel. The admitted control
requests a nonzero TCP port and receives a short-lived, one-use ticket.
Local Unix and machine bridges claim the ticket as the same admitted device.
Direct and multiplexed relay streams bind it to the exact control session.
All routes terminate when the issuing control retires. Pending and active
tunnels share limits of two per control and 32 per workspace.

The runtime dials only `::1` and `127.0.0.1` with one deadline. It tries IPv6
first and opens IPv4 only on fallback, so a dual-stack service receives one
connection. It confirms readiness after TCP connects. Data uses bounded 8 KiB frames.
Each direction sends its own logical FIN before physical stream shutdown,
so the existing stdio bridge can carry a reply after request EOF. The
desktop workspace session opens this channel through its existing resource
route. It can also return an owned opening after ticket issuance, so the
workspace control can continue serving other requests while the resource
connects. Retiring the control cancels or refuses an outstanding opening
and closes active desktop forwarding even before the runtime drops its stream.
Browser destination classification follows normalized web URLs and one DNS
resolution snapshot. The pinned Servo source review identifies separate
HTTP and WebSocket socket paths. Both need to use the selected route while
preserving HTTP authority and TLS identity.

Discover nearby runtimes through OS DNS-SD services: Bonjour on Apple platforms,
Windows DNS-SD APIs and Avahi on Linux. The Rust transport owns the registration
and typed candidate subscription. On macOS, it starts an injected native
helper that uses the system DNS-SD APIs and ends its session when the owner
closes its input. A `_cate-direct._udp` advertisement uses a generic instance
label, the system's DNS-SD host and port, and a TXT field containing only the
SHA-256 digest of the runtime public key as a selection hint. The candidate
must complete pinned Direct authentication and
workspace admission before it can enter an address cache. Linux packaging
depends on the system Avahi service. Manual endpoint entry and Cate Connect
work independently of local discovery.

## Repository and review

Use [gitoxide's gix libraries](https://github.com/GitoxideLabs/gitoxide) for
repository discovery, configuration, objects, refs, status, history and diffs.
Use a typed Git subprocess runner for push, merge, rebase, reset, branch
switching and deletion, stash save and pop, commit creation with hooks, worktree creation/removal, the
scoped public PR object fetch,
and a typed `update-index --index-info` operation in a private repository.
These are the explicit subprocess
operations; all other repository reads use gix. Preserve cancellation, output
bounds, credential handling and workspace path authorization.

Compatibility 195 adds Create and Switch Branch to Repository's Branches
view. It binds the selected checkout, displayed symbolic branch or detached
HEAD and full start commit when one exists. The trusted runtime initiates
the native switch and the Desktop separately refreshes branch inventory.
Compatibility 196 adds Switch and Track and Switch on the displayed branch
rows. The runtime verifies the captured target ref and commit before
invoking Git. Tracking preserves the configured upstream mapping.
Compatibility 197 adds confirmed Delete Branch for local branches. It
revalidates the displayed branch and uses Git's merged-branch deletion
from the primary repository.
Compatibility 198 adds confirmed Clean Up Merged Branches using the same
primary-repository merge rule for the displayed candidates. The runtime
reports partial progress and the Desktop refreshes the inventory.
Compatibility 199 restores Stash and Pop Stash for the selected checkout.
Both actions use an observation of HEAD and the shared stash tip. The
runtime delegates apply and conflict handling to native Git.
Compatibility 200 adds Repository Fetch for the configured remote and
refreshes the branch inventory. The first transport support covers
anonymous HTTPS and workspace-confined bare repositories. It scopes
updates and pruning to the selected remote's tracking refs. A workspace
runtime with an explicitly injected GitHub credential can use the same
Fetch path for its authorized HTTPS repository.
Compatibility 201 adds Pull (Fast-Forward) for the selected local branch
and its configured upstream over the same Fetch transport. It refreshes
the working comparison and branch inventory even when integration fails
after Fetch.
Compatibility 202 adds Push of an attached branch's captured commit to
its configured upstream. The runtime uses a single non-forcing refspec
and the authorized GitHub or workspace-confined bare transport.

Compatibility 203 adds Merge (Fast-Forward) to local branch rows. The source
ref and its exact commit come from the displayed inventory. The destination
is the attached HEAD of that inventory's checkout. The runtime uses local
Git objects and the isolated fast-forward path.

Compatibility 204 restores confirmed Merge into Primary from a verified
linked worktree. The runtime binds both attached branch observations and
refuses a dirty primary checkout. Git previews the merge before changing
the primary checkout, and a clean divergent history can produce a commit
with the primary and worktree tips as ordered parents.

Compatibility 205 adds Update from Primary. It confirms the local primary
and linked branch tips and integrates into the clean linked checkout.
Native conflicts remain there for local resolution. Fetch can be invoked
separately.

Compatibility 116 records explicit adoption of a verified reciprocal Git
worktree registration in private runtime state. Creation needs confinement
across both the checkout and Git's administration path. Stage checkout and
registration under private storage using a controlled Git configuration, then
publish through retained directory capabilities with no replacement. Record
both publications so the runtime can reconcile interrupted creation.
The Git fixtures verify staging for SHA-1 and SHA-256 repositories.
Compatibility 118 admits creation through the serialized trusted workspace
worker. Before publication, the runtime verifies copies made in private
staging directories on the final destinations' devices. Recovery compares
the recorded directory identities and resyncs an observed rename before
advancing the journal. Real Git and admitted local RPC tests cover creation
with workspace and runtime storage on distinct mounted filesystems.

Compatibility 119 binds adoption to an observation of the reciprocal
registration and checkout identities and the canonical checkout path.
The runtime rechecks that observation before recording adoption. The native
creation form captures the full current HEAD commit and carries the same
name and commit through an explicit retry.
The form can also start from a finished commit or branch comparison. The
session rechecks the displayed comparison and checkout before opening it.
A branch comparison starts the new managed worktree at the target tip.
The Branches list can open the same form directly. The session validates
the selection against the current inventory and checkout. Confirmation and
retry carry the captured commit even if the branch moves afterward.

Compatibility 156 adds `repository.worktreeStatus` and
`repository.worktreeDiff`. An admitted, trusted primary workspace connection
selects an observed managed or adopted registration from its inventory. The
runtime does not accept a checkout path on these calls. It rechecks the live
registration and checkout identity before returning the selected status or
diff. The existing root status, diff, and monitor continue using their
workspace checkout.

Compatibility 157 adds `repository.watchWorktree`. Its cursor binds the
runtime epoch, exact checkout selection, and opaque digests of status and
content. The runtime validates the live selection before each reply and
shares native events among overlapping polls of one checkout. Idle polls
release their native watchers, and a periodic check covers missed events.
Desktop Review selects managed or adopted checkouts from Worktrees. Working
Tree and Staged use the selected scope, and Primary Checkout returns to the
root comparison. Switching scopes retires queued rows, diffs, and watch
cursors from the old selection.

Compatibility 178 adds bounded History pages and commit file lists to the
selected linked checkout. Each page and lazy diff uses the verified checkout
registration. The history cursor binds HEAD and the shallow boundary.
Desktop commit selection uses the immutable ID from the displayed page.
Commit selection and Older Commits reject actions for a retired page or
checkout. An unchanged refresh keeps the current page's identity.
The commit file list supports the existing Ignore Whitespace control.

Compatibility 179 also offers Branches from the linked checkout. The
inventory reads the selected checkout's current branch and HEAD. Comparing
a displayed branch uses the captured tips to find the merge base. Desktop
rejects an action from a replaced branch inventory or retired checkout.
The resulting file list, whitespace filter, and lazy diffs retain the
selected checkout for both immutable commit IDs.

Compatibility 174 binds prepared index edits to the selected checkout and
one-path diff. Review matches the prepared diff to the displayed comparison
and retires the action when its checkout, selected path, observation or
connection changes. The linked index owner retains the verified native
administration directories and rechecks durable checkout ownership during
publication. The mutation leaves the primary index and working files intact.

Compatibility 175 carries the source and destination of an exact rename in
the prepared comparison. Working Tree pairs unique unaliased raw blob and
executable-mode matches within an 8 MiB cumulative read budget. Staged
pairing uses the HEAD and index entries. Stage writes the destination blob
and replaces both index entries under one lock. Unstage restores both paths
from HEAD. The repository compares all unrelated index entries before
publishing either operation.

Compatibility 184 adds `repository.combinedDiff`. Desktop **Changes** groups
staged and working rows from one status response by their shared index path.
A partially staged file remains visible when its working bytes cancel the
net change relative to HEAD. Each area's paths and rename orientation bind
its own index action.

An expanded row captures HEAD, index and working sides together. Both
patches reuse the captured index, and net line counts come from the same
outer sides when available. The runtime verifies checkout authority and
rechecks the captured identities before replying. Stage and Unstage each
prepare a plan for their displayed patch and retire on observation change.

Compatibility 185 adds `repository.combinedStatus` for net counts before a
file is selected. It computes HEAD-to-working counts from the captured
inventory inputs within an 8 MiB aggregate read budget, then rechecks the
observations. Unavailable counts leave the corresponding rows visible.
The Desktop watcher retires stale counts while preserving exact row identity
and the selected checkout.

Admitted runtime tests cover mixed staged and working inventory, canceled
net changes, chained renames, an unborn HEAD, separate index actions and
verified linked-checkout authority. The legacy runtime inventory cases are
mapped to these passing tests. Signed graphical acceptance remains pending.
[Runtime tests](../reports/rewrite-425-engine-combined.log) ·
[Linked-checkout test](../reports/rewrite-425-engine-linked.log)

Compatibility 186 adds `repository.prepareDiscard` and
`repository.applyDiscard`. In Working Tree and Changes, Desktop binds the
confirmation to one displayed patch and checkout. Cancel and a changed
observation retire the plan. Apply restores a modified tracked text file
from its index entry through confined atomic exchange, preserving ordinary
permissions. It recreates a deleted tracked text file through no-replace
publication in its existing, verified parent directory. Recreated files are
owner-private and retain the Git executable bit. Both operations hold the Git
index lock during publication, serialize with the text owner, require identity
working-tree conversion, and keep the index intact. An existing target must
have a single link.

Admitted tests verify primary and linked isolation, refusal of stale plans,
symlink replacement and retained editor drafts, and restoration of staged
bytes. The deleted-file cases check competing file creation, parent replacement,
and restoration from the selected checkout's index. The native fixture checks
Cancel and Confirm for modified and deleted files in the selected linked
checkout. Its signed graphical replay remains pending.
[Primary runtime tests](../reports/rewrite-427-engine-discard-final.log) ·
[Linked runtime test](../reports/rewrite-427-engine-linked.log) ·
[Desktop connection test](../reports/rewrite-427-desktop-live.log)

In the primary checkout, a Working Tree or Changes summary can open its
working file through the workspace Files session before loading any diff. The
action revalidates the displayed row and the trusted repository connection.
Changes uses the current destination of a working rename. Files opens the
workspace-relative path and takes over the view. Compatibility 187 adds
`files.text.openWorktree` for linked text files inside the workspace. The
runtime verifies the selected registration, reads the same unaliased file
under the checkout and workspace roots, and compares the file identity
before attaching through the existing text owner. Desktop uses the returned
workspace path and buffer for editing and saving. Compatibility 188 adds
`files.readWorktree` for bounded image and document captures under the same
checkout authority. Captures share the connection's read sequence, bulk
integrity checks, and release flow. An exact replay rechecks trust and the
selected checkout. Desktop decodes linked images as snapshots and sends
documents through the existing private export.

Compatibility 189 adds external worktree file handoff. The trusted source
resolves the selected adopted checkout and checks its unaliased regular file.
Desktop carries the native directory and file identities through the normal
destination workspace admission. The destination checks both identities in
its text or bulk file capture. Local paths retain native bytes. SSH
navigation uses the same machine and its supported UTF-8 folder paths.
Opening an external checkout from Direct requires separate access to its
workspace.

The Desktop worker replay uses a loopback OpenSSH daemon with disposable
keys. It verifies a second SSH admission on the same target, a separate
workspace trust decision, and a save only in the adopted checkout.
[SSH handoff replay](../reports/rewrite-432-ssh-worker.log)

Repository shows the full returned inventory in one scrollable summary
list. Working Tree, Staged, immutable comparisons, and Changes request
diffs as individual files expand. Up to 16 expansions and cached diffs
are retained for the active comparison. Collapse All retires unfinished
requests and preserves completed diffs for the same checkout observation.
Focus controls which of the expanded patches can prepare a repository
mutation.
Review Changes on a listed regular file in Files opens the combined Changes
view. Repository expands the matching staged or working row after the runtime
confirms it in the current checkout inventory. Text patches start with three
unchanged lines of context. Full File Context reveals the bounded source
already in the patch.

Compatibility 190 adds `files.readRepositoryImages` for expanded raster
comparisons. It captures the exact old and new sides from Git or the
confined working file, bounded to 512 KiB per side. The file connection
checks and releases the bulk capture. Desktop decodes PNG, JPEG, and WebP
off-thread and retains thumbnails up to 384 pixels on a side. An absent
Git side is shown independently of a side that exceeds the preview limits
or cannot be decoded.

Compatibility 191 extends `repository.combinedStatus` with optional
Ignore Whitespace. The runtime compares the bounded HEAD and working
text with the same line matching used by the split and unified views.
Zero-net content-only rows disappear. Untracked, binary, structural
and unverified rows remain visible. The result retains exact Index and
Working Tree descriptors for expanded patch reads. Mutations accept plans
from the unfiltered view.

Worktree lifecycle operations can reserve the document owner's durable
binding snapshot. The reservation prevents worktree metadata changes and
new or reassigned panel bindings while allowing unrelated document edits.
It retains the workspace endpoint lease through native work so a new
runtime cannot admit competing mutations. The owner refuses reservations
while persistence is blocked or the original document is in quarantine.

Compatibility 192 adds `repository.prepareCommit` and `repository.createCommit`.
The staged preview binds the checkout generation, trust revision, Git
administration identity, HEAD, branch, and exact index. The runtime assembles a
commit from staged entries and checks the preview under Git's index and
reference locks. A commit advances only its selected branch or detached HEAD.
The index and working files keep their exact bytes. Desktop shows the staged
count and keeps one draft per observed checkout in Changes and Staged.
The staged transaction reads its author and committer from repository-local
Git config with an optional runtime-device fallback. The runtime reads
`device/git-config` once at startup, without processing config includes.
Repository values override host values per key.

Compatibility 193 preserves the symbolic HEAD history of the selected
checkout. The runtime checks the log path and identity while holding the
checkout's HEAD lock. It writes the companion entry after publishing the
observed branch. The receipt distinguishes a committed reference from a
failed companion log write. Desktop can retry the staged preview while
retaining the current draft and previous commit status.

Compatibility 194 runs the selected checkout's Git hooks for an explicit
staged commit. The runtime invokes `git hook run` with the resolved author
identity, a bounded process group and a private index containing the reviewed
bytes. The pre-commit, prepare-commit-msg and commit-msg hooks must finish
before publishing. Message changes are retained, and changes to the
private index require a fresh review. The post-commit hook receives a
separate trust admission after publication and release of Git's locks.
Its failure becomes a warning on the successful commit receipt.

SSH commit signing uses the host runtime's dedicated private
`device/git-signing-key`. The runtime signs the final commit content
after the message hooks and before reference publication. Git's SHA-1
and SHA-256 signature headers use the corresponding repository hash.
Repository settings may select this path with `commit.gpgSign` and
`gpg.format=ssh`.

OpenPGP signs the same commit content through a host-configured GnuPG
executable and the private `device/git-openpgp` keyring. The device Git
config pins the full key fingerprint. A repository can choose OpenPGP
and repeat the approved key and signer settings. The host primary key can
use a signing subkey. X.509 uses the host-configured GpgSM executable,
an approved certificate fingerprint, and the private `device/git-x509`
keyring. It stores the detached CMS signature under the repository
hash's commit signature header.

Managed checkout creation now publishes a durable Ready document record using
the generation from the repository's verified creation journal. Archiving an
unbound checkout retires that record and restoring the archive republishes the
same identity. Identical retries return the current receipt without adding a
document revision. Native checkout paths without a UTF-8 representation remain
available through the repository inventory. On trusted startup the runtime
verifies ready native checkouts and sealed archives from the journal and
replays missing document publication under its binding reservation before
serving clients.

Compatibility 138 adds `repository.checkoutPullRequest`. The runtime verifies
the configured origin, PR repository and number, and selected head against
GitHub. The verified PR number is bound to the managed generation and survives
replay, archive and restore. [GitHub pull request API](https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request)

Compatibility 147 adds the provider to `agent.historicalUsage`. Codex
and Claude Code use their separately configured stores. Claude history
deduplicates stable responses across admitted sessions after applying the
date range. The desktop provider picker retires progress and totals from
the previous selection.

Compatibility 152 adds Grok to the same historical usage RPC and picker.
The reader uses the configured Grok store and admits only session directories
from the workspace's exact checkout buckets. It reports per-model tokens
and provider-reported costs from completed turns.

Compatibility 158 adds Pi to historical Usage. An explicit
`PI_CODING_AGENT_DIR` supplies the confined store. The checkout's bucket
and exact session header must agree. A continuation rechecks the transcript's
file identity and header and retains the original day and pricing scope.
Completed records use upstream provider and model names. The reader skips
inherited fork entries and deduplicates stable response identities.

Compatibility 221 adds Kiro to historical Usage. Kiro records credits, not
tokens, so a completed Kiro scan has no buckets and reports `creditMicros`,
the credits its turn summaries spent in the window, with the count of
sessions that spent them. An explicit `KIRO_HOME` supplies the confined
store. Only sessions in the checkout's canonical bucket whose metadata names
that checkout are admitted.

Compatibility 153 adds Grok to terminal **Usage**. The authenticated Stop
binds the exact checkout, provider session, and transcript to the live
terminal. History and live usage share token normalization. Live scans
deduplicate completed prompt and model pairs and reject transcript replacement.

Grok resume uses the existing terminal resume operation. An authenticated Stop
binds the exact checkout and provider session to the confined updates file
and a digest of its bounded companion chat history. Grok can replay that
history independently of updates. A later authenticated Stop can refresh the
proof. The existing private terminal stamp binds the retained evidence to the
terminal incarnation, trust grant, and workspace. Resume rechecks those inputs
before launching with the same provider session ID.

Compatibility 146 adds trusted `agent.usagePriceSettings` and
`agent.setUsagePrice`. The runtime reads the existing private price file
and applies one override against the observed revision of all its rates.
It preserves known rates and other overrides. The desktop workspace Usage
panel edits or removes an exact model override and refreshes history after
a confirmed change. A stale revision requires reloading the settings.

Compatibility 145 adds optional historical Codex cost estimates in USD
microdollars. The trusted runtime loads the workspace price file when a
scan starts and uses that snapshot across continuations. Estimates distinguish
a configured zero rate, missing prices, and partial totals. The file format is
documented in [Development](development.md).

Compatibility 142 adds `agent.historicalUsage`. A trusted workspace
connection can start or continue a bounded scan of configured Codex
history. Compatibility 144 adds explicit timestamp boundaries for an
exclusive civil end day and range length. The desktop Usage panel derives
seven- and thirty-day ranges in the device time zone, including short and
long days at daylight-saving transitions. If the device time zone is
unavailable, the desktop uses UTC cutoffs. The runtime compares the
timestamps directly. It accepts UTC grouping when the request omits
boundaries, and a continuation must carry the original range and cutoffs.
Verified Ready worktrees are included in the trusted workspace scope.

Compatibility 141 adds `skill.catalogInstallations`. It returns the verified
managed targets for one skill in the trusted workspace, including bundled
and external ownership. The desktop reloads the selected skill's inventory
when reopening or completing an operation.

Compatibility 140 adds `agent.liveUsage`. A trusted workspace client
identifies the exact live agent terminal and reads token totals grouped by
model. Codex and Claude Code use the same RPC. The connection retains
verified scan progress for that terminal. A partial read can continue on
the next request. Claude Code counts repeated content blocks once per
assistant message and request identity and keeps thinking tokens within
the output total. The desktop conversation offers a Usage control and an
explicit refresh. Historical usage, provider limits and pricing views
have separate acceptance gates.

Compatibility 139 adds `repository.inspectPullRequest`. In desktop Worktrees,
Open Pull Request accepts a direct HTTPS GitHub PR URL and displays the
observed commit before the checkout starts. An explicit retry uses the same
commit and managed name. For a missing head, Git fetches the PR ref into
a private bare repository using isolated Git configuration. The selected ref
must match before Cate imports the verified pack and index. The fetch has a
20-second subprocess deadline and pack limits of 64 MiB total and 32 MiB per
file. The ordinary worktree staging limits still apply to the checked-out tree.
New checkouts use a local writable branch beginning with `cate-pr-<number>`.
The worktree journal reserves an available name and publishes the ref with
create-only semantics. An exact retry reuses the owned generation. Archive
retains the branch and requires its original tip. Restoration also requires
the branch to be free of other active checkouts. Existing detached PR
generations retain their stored layout through archive and restore.

The Unix engine accepts `serve --github-credential-file` for an explicit
repository-scoped credential. Supply an absolute canonical path outside the
workspace to an owner-only regular file with mode `0600`. The JSON contains
`repository` (the GitHub `owner/repository` name) and `token` (a GitHub
credential with read access to that repository's pull requests and contents).
Restart the runtime with the changed file to rotate the credential. HTTP and
Git send it only for the matching trusted origin. Fetch and Pull reuse that
scope and keep other remotes anonymous. Push over HTTPS requires a matching
credential authorized to write the upstream. Git receives the token over
an anonymous subprocess pipe. Desktop account enrollment remains pending.

Compatibility 127 adds `repository.verifyWorktreeArchive` for one exact
archive observation. The trusted worktree worker checks the quarantined
checkout against the recorded commit using the same bounded private stage as
restoration. The worker also verifies the registration, index, and sealed
retention ref, then reopens the Git and journal state before returning the
observation. The check preserves both archive trees and the retention ref.

Compatibility 117 adds an immutable comparison addressed by a single commit
ID. The runtime resolves its first parent from the commit object and uses
the empty tree for an initial commit. Both changed-file inventory and lazy
file diffs use that comparison. The native History view excludes known
shallow boundaries where the parent may be unavailable.

The read service pins gix 0.90.0 with status and both object hash formats.
Retain a single Hashbrown 0.17 and Syn 3 in the dependency graph. Use Gitoxide's
existing standard-library tempfile registry, align its CLRU dependency with
Hashbrown 0.17, and align its proc macros with Syn 3. The pinned source patches
and licenses are covered by the existing vendor verifier.

The Gitoxide graph also uses encoding_rs 0.8.44 (WHATWG BSD-3-Clause notice),
foldhash 0.2.0 (Zlib), and zlib-rs 0.6.8 (Zlib). Retain those exact licenses and
notices with the compiled engine. The BSD terms require the notices in source
and binary distributions and prohibit endorsement by rightsholders. The Zlib
terms require preservation of the notice and identification of altered source.
The license allowances apply only to these exact registry versions.

Use [reqwest](https://github.com/seanmonstar/reqwest) with Rustls for GitHub API
operations. The workspace engine owns authentication and request policy. Implement
device-code sign-in, account status and revocation without reading gh's private
credential files. Keep the token in workspace secrets; apply pagination,
rate-limit backoff and cancellation. Git subprocesses use the engine's scoped
credential helper for authenticated remotes, with secrets passed through a private
channel rather than argv or logs.

The curated skills refresh uses pinned reqwest 0.13.5 with Rustls, AWS-LC and
the platform certificate verifier. The license exceptions are limited to
rustls-webpki 0.103.17 (ISC), subtle 2.6.1 (BSD-3-Clause) and untrusted 0.9.0
(ISC). The published crate notices are retained under `docs/licenses/`.
The full lockfile continues to use the existing advisory and duplicate-version
checks. Engine notice generation includes the resolved TLS dependencies.


Render review diffs natively with virtualized rows, lazy expansion and bounded
caches. Use gix's diff facilities for both repository and in-memory buffer
comparisons. Preserve recorded agent attribution, selections and review state
independently of layout.

Compatibility 123 adds `agent.editHistory` and `agent.editDiff` for trusted
workspace clients. Authenticated Claude `Edit` and Codex `apply_patch` reports
can supply text fragments attributed to the exact terminal session, provider,
conversation and turn. Captured fragments remain independent of the live
checkout and terminal lifetime. The runtime keeps up to 128 records under a
1 MiB storage bound, lists up to eight summaries per page, and returns one
captured file on demand. The result identifies tool-reported fragments and
files whose reported evidence is insufficient for a diff.

Native macOS Review uses the ordinary layout mutation to add and close a panel.
The active panel lists live terminal sources and closed sources from retained
history. It groups loaded records by conversation and fetches the selected
file's fragment on expansion. Replacing the source or selection cancels the
exact outstanding request. History pagination applies to the exact displayed
history page, and row pagination applies to the exact displayed capture and
diff page. The signed fixture verifies a closed source's
rename and captured text after the underlying file changes independently.

Compatibility 124 adds `agent.pollEditHistory`. A poll binds the requested
history page to an epoch and durable edit revision. The runtime wakes polls
after persistence and rechecks workspace trust before publishing. The
desktop can observe history and fetch a diff concurrently. A new page
keeps its current source filter and expanded capture.

Compatibility 128 adds the optional `matchingCommit` to retained edit
summaries. For a complete Codex addition, the runtime captures a named HEAD
baseline only after checking the live file bytes inside the primary checkout.
It can match the current first-parent child when that commit introduces the
same regular-file bytes and retained evidence is unambiguous. A match advances
the history observation revision without changing the record ID. The desktop
groups matching records within the loaded page and keeps the selected diff.
While an active poll has unambiguous candidates to check, the runtime rechecks
once per second so a later commit can wake the poll without another agent edit.
Polls with no candidates keep the ordinary history heartbeat.

Compatibility 137 adds `pullRequest` to retained edit summaries. At capture,
the runtime associates an edit with a unique Ready worktree that records a
PR number, matches the authenticated hook's reported capture directory, and is
verified as the linked checkout containing every edited path. The association
survives checkout removal; previously captured records keep their original
metadata. Review groups commits and conversations within the captured PR and
shows edits with no recorded PR in their own section. Grouping preserves the
selected diff and row page. The fixture starts with persisted worktree
metadata. The managed public PR checkout RPC supplies that shared metadata
for new verified checkouts.

## Other systems

| System | Implementation |
| --- | --- |
| Files and watches | Scoped filesystem service, symlink-aware validation, shared watches using [notify](https://github.com/notify-rs/notify), and reconciliation after missed events |
| Search | On-demand Rust search using ripgrep's [grep and ignore libraries](https://github.com/BurntSushi/ripgrep); bounded results and cancellation |
| Agents | Provider CLI adapters, hooks, explicit prompt state machines, incremental transcripts, resume and usage tracking |
| Skills | Declarative provider targets, manifests, atomic publication and protection of edited copies |
| Relations | Typed graph, validation, prompt context and native curve drawing |
| Notifications and push | Engine events, encrypted push payloads and native client display |
| Native OS integration | Rust adapters for menus, dialogs, clipboard, capture, passkeys, power, discovery and lifecycle |
| CLI | [clap](https://github.com/clap-rs/clap) backed by shared API metadata; commands reach the same domain operations as the interface |
| Packaging | Native application bundles and engine binaries; signed update manifests and platform signing, atomic installation, installation locking and rollback |

Agent CLIs keep their own authentication and configuration. Port their workflow
semantics, including prompt queues, hooks, resume and cancellation.

Catalog skill mirrors reconcile at trusted startup and after Cate creates,
adopts, or restores a linked checkout. While an open trusted workspace has
managed catalog work, a bounded observation loop checks registered checkout
identities every two seconds. It reconciles structural changes through the
same trust and confined-writer checks. Idle workspaces wait for a trust or
catalog mutation signal. Removal records are bounded by provider
and target. Remove a record after a complete inventory confirms no archived
or unavailable checkout still needs it and every ready checkout acknowledges
safe removal or verified absence. Recheck the inventory before compaction.
When a reinstall replaces an outstanding removal, record a fingerprint of
its expected commit and managed file digests before source publication.
Trusted startup can then settle a matching reinstall after interruption. A
conditional clear removes only the exact observed record.

For iOS, use the same Rust client core through
[UniFFI](https://github.com/mozilla/uniffi-rs). Keep Swift in the native UI shell
and batch high-volume updates across the interface. Device features determine
which browser and document operations a client can serve. The desktop rendering
implementation does not become a dependency of the mobile client core.
The Swift workspace controller reserves its Rust scene open before starting
Direct negotiation. Closing or forgetting the workspace in another scene can
then withdraw the exact pending open. The controller adopts the negotiated
transport only when that receipt is still current.

## Code organization

Use one Cargo workspace in the isolated rewrite checkout. The layout below is
the target repository layout; do not build a second production application in
the current TypeScript tree. Cargo workspace dependencies, editions and lints
are declared at the root. Commit Cargo.lock and a pinned rust-toolchain.toml.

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
`contract`, `runtime`, `client` or `platform` modules only where those sides exist;
do not repeat all sides for every feature. Model/protocol own the shared contract
and clients never import an engine feature's runtime module.

### Crate boundaries

The table lists allowed direct production dependencies on Cate crates. External
libraries are governed by the technology policy. Test-support and xtask are not
production dependencies.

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

The desktop, browser, mobile and CLI never link cate-engine. The desktop never
links Servo or cate-browser: it launches the browser host and exchanges local
messages and surface handles. The engine and CLI never acquire a UI dependency.
Browser-host IPC declarations live in cate-protocol, so linking the host is not
needed to send it commands. Native socket/handle transfer belongs to transport
and foundation; GPU API ownership stays in the two platform surface adapters.
Test-support launches engine, browser and desktop fixtures as child executables
rather than linking their implementations. Headless engine tests therefore do
not build a UI through a shared test helper. xtask uses model/protocol metadata
and foundation's artifact primitives; application crates never depend on xtask.

Use private Rust modules with narrow `pub` exports. Share deterministic reducers,
validation, IDs and declarations; do not share mutable application singletons.
Declare capability and API metadata once and generate typed handler signatures,
client methods and clap arguments from it. Registries for providers, panels,
settings, actions and required client features are complete at build time.

### Process entry points and boot

Unix engine installation uses a format-1 JSON manifest (at most 16 KiB) signed as
exact bytes with Ed25519 over `cate-engine-release-v1\0` followed by the manifest.
The caller injects the trusted release SPKI key and the selected build/target;
neither downloaded metadata nor a project chooses that trust anchor. The strict
manifest names one build, version, compatibility, target, exact binary length
(at most 512 MiB)
and lowercase SHA-256 digest. Build identifiers are single safe path components.
This is the native binary installation primitive; archive extraction, release-set
publication, platform signing and production root-key distribution are separate
release tooling requirements.

Before signing, `cargo xtask prepare-engine-release` copies a trusted local
engine into a private directory on the native target. It checks the probe's
artifact, build, target, product and compatibility against the checkout inputs,
then publishes the binary, exact manifest and the domain-prefixed signing
input together. Publication is atomic and refuses a duplicate build. A
detached signer consumes those bytes. Release verification and installation
continue to require the independently pinned public key and raw signature.

An injected, already-existing durable owner-private installation root holds an
exclusive installation lease. A new build is copied and hashed with bounded
memory into a private staging directory, with its exact signed manifest and
signature. Files and directory are
synced before atomic no-replace publication and parent sync. Existing builds are
verified and reused, never repaired or replaced in place. No pruning occurs here.
Installed executables are reverified against the caller's signed release before
launch; invalid or unsafe evidence fails intact. A failed post-publication sync
reports uncertain durability rather than a successful installation. These blocking
operations belong on a native worker, never the UI executor. Tests use injected
roots and generated fixture signing keys, not release credentials.

Foundation uses the pinned AWS-LC SHA-256 implementation for streamed release
hashing. Installation still checks the signed byte length and digest when
copying an engine, and startup still checks the installed bytes before launch.

Foundation exposes `VerifiedEngineRelease::verify` and `install`, then
`InstalledEngine::verified_executable`. Desktop's
`open_installed_local_workspace` probes the existing runtime first, without device
admission. A ready runtime remains usable when the selected local artifact is
missing or invalid. When startup is needed, the port refuses project-owned
installation roots and verifies bytes, engine identity and exact signed metadata
before recovery creation or runtime start. `InstalledEngineVerifier` is an
application-owned four-worker budget shared across workspace opens. Cancelled
waiters cannot release an admitted worker's slot or its exact short-lived probe;
the worker retains ownership through actual exit or deadline cleanup. Release
tooling and desktop boot share the pure protocol metadata verifier. The raw-path
boot port remains an explicit caller-trust port used by
launcher contracts. Native filesystem/crypto tests cover signature and
selection enforcement, malformed/oversized manifests, atomic publication/reuse,
failed source cleanup, tampered/incomplete installs and unsafe filesystem/lease
evidence. The desktop's actual-engine boot test signs with a generated fixture
key, installs the Cargo-built engine, then launches it through the verified boot
port and observes real negotiation and idle exit. A separate test rejects
tampering and project-owned installations before client state. Production signing
keys, archive transfer, release publishing, platform signing, installation
pruning/in-use pins, abrupt-crash staging cleanup and full application-root wiring
remain pending. Ordinary failed source/copy operations remove their own staging;
unproven crash artifacts are retained.

Desktop `LocalWorkspaceHost` composes one runtime job registry and one shared
engine verifier for the application. Unique startup leases bind their workspace
paths; returned document drivers remain caller-owned. The application drives its
reaper step. Committed quit freezes startup and verification admission, cancels
and drops startup leases, drains all admitted verification workers, then hands
remaining actual runtime children to the final process-exit/other-reaper owner.
An active lease or undrained worker prevents synchronous handoff. Cancelled drain
waits preserve the closing state and do not invent cleanup success. Dropping the
host freezes admission but does not kill live workspace runtimes; explicit
reaping and ownership handoff remain required. The Unix `DesktopDevice`
composition loads identity and pins from an injected data root and derives
local recovery paths from the canonical workspace runtime identity. When startup
needs a build and the device has no selection, it can verify and stage the
desktop's own bundled archive using the compiled build identity, native target,
product version and compatibility. The ordinary archive probes and atomic
installation run under the device pin lock before publishing the selection.
Startup retries short contention on that file lock for up to 250 ms, then
revalidates the installation and reads the pins under the lock. The bundled
archive selection deadline also bounds its wait. Maintenance calls retain
immediate contention reporting.
Existing workspace attachment and saved engine selection remain usable without
the original bundle or a release feed. The device shares one workspace host
and an optional configured feed poller. The shell can drive
the two owners concurrently. Exit closes startup admission, drops the feed and
drains outstanding pin publication before handing off runtime children. The
graphical event loop and window/browser state flush remain pending.

- `cate-desktop` loads device state, creates native ports, boots cate-client and
  opens the selected workspace. It installs engine artifacts before local dials.
- `cate-engine serve <root>` acquires the workspace endpoint, validates nesting,
  loads state, composes services/sessions and accepts clients. `bridge <root>`
  connects or starts it and forwards protocol frames over stdio.
- `cate-browser-host` accepts only its launching client's private authenticated
  local channel. Create it lazily per workspace. Broker OS requests to the
  desktop with page identity; no application credentials are exposed to web code.
  The Unix bootstrap passes only inherited control pipes, an explicit working
  directory and a fresh launch challenge. The host takes an exclusive lock in
  the injected private profile before acknowledging the channel. A competing
  launch reports contention. The child holds the lock until its control loop
  exits, including when the launcher loses its handle to a stalled child.
  Closing the parent pipe releases the host. The bootstrap has no page operations
  and physical isolation still requires the platform sandbox.
  Unix desktop composition keeps a child per workspace,
  including machine runtime scope. Browser requests reuse an active host.
  Workspace close releases its host, and desktop exit joins the remaining hosts.
  Cancelling a close leaves the original graceful shutdown deadline with the
  child. A resumed close reaps a stalled child once that deadline expires.
  Status uses the same private channel and a per-workspace operation slot. A
  cancelled query leaves its reply for the next caller. Renderer availability
  is independent of the launch handshake. The current host reports unavailable.
- `cate` reads metadata to parse commands and connects using its per-PTY token.
  Its host-level `serve` command bootstraps the engine, trusts the workspace and
  prints the invitation. Stable per-panel launchers refresh executable paths and
  tokens before a restored PTY starts.
- cate-mobile boots cate-client through UniFFI, provides device/native ports and
  forwards app foreground/background transitions. It has no hidden JS client core.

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

Windows uses a per-user ACL-protected named pipe in place of runtime.sock. Use
OS application-data locations for device files. Workspace secrets and device
private keys are restricted to the owner; writes of security state are durable
before acknowledgement. Removed-session, artifact, log and cache retention is
owned by the module, declared in one limits table and exercised in cleanup tests.
Never retain disconnected CRDT edits merely by keeping unbounded live replicas.

Detached Unix engines append lifecycle diagnostics to the workspace's private
`runtime.log` after acquiring its runtime lease. On launch, a log at or above
5 MiB rolls over to `runtime.log.previous`, replacing one prior generation.
The readiness stream retains its existing format. Log records contain the
runtime epoch and lifecycle outcome.

Unix local endpoints require an existing directory owned by the effective user
with mode 0700. Bind prepares a mode-0600 socket at a private staging name and
publishes it atomically without replacement; concurrent dialers cannot observe
the bind/chmod permission window. Both dial and accept verify the peer's OS user.
The canonical final address is validated against the native socket path limit
before staging, so a short staging name cannot publish an unusable endpoint.
The 62 single-byte staging names stay within that limit; collisions are retained,
and exhausted staging capacity fails explicitly. A native boundary test verifies
rejection leaves no staging entries and the longest valid address connects. Cleanup removes
only the socket inode this listener owns. The
transport never removes an existing endpoint to make a bind succeed; runtime
stale-owner recovery must first prove that the previous owner exited. OS-user
verification does not replace runtime device registration or compatibility
negotiation. Tests use short, explicitly injected private directories for Unix
socket path limits, without changing the process environment or account paths.
Outbound local callers use the transport's `LocalClientStream` through the
launcher, desktop sessions, standard I/O bridge, Direct control and CLI.
The Unix accept path supplies the native peer identity to the engine.

Runtime IDs are 32 lowercase hex characters: the first 16 bytes of SHA-256 of
`cate-runtime-v1\0` followed by the canonical workspace path. Unix hashes native
path bytes; Windows hashes native UTF-16 units in little-endian order. They are
machine-local identifiers, not network identities or secrets. Path discovery
resolves existing data-path ancestors without creating missing directories and
rejects dangling symlinks or any runtime data location inside the workspace.
The runtime directory is `<data-root>/workspaces/<runtime-id>`; its status file
is `runtime.json`, with `runtime.sock` on Unix. Discovery and inspection never
acquire an endpoint or create state.

Endpoint acquisition obtains one 128-bit OS-random epoch before creating data
directories or binding a socket. Encode it as 32 lowercase hex characters and
share it with every service started under that endpoint lease. Never derive it
from workspace paths, build versions, wall clock or process IDs. OS entropy
failure aborts acquisition; there is no weak fallback. The declared epoch-source
port permits deterministic testing, while normal boot uses the native OS source.
Document startup inherits this epoch rather than accepting another arbitrary ID.
Epochs identify runtime starts; they are public identifiers, not network keys.

Unix engine endpoint acquisition is an explicit operation after configuration.
It revalidates path resolution, prepares private data/workspaces/runtime
directories and holds the bound socket in an owned lease until resource shutdown
finishes. Existing directories with unsafe ownership/mode or symlink leaves fail;
startup does not repair their permissions. Generated runtime directories cannot
alias outside their configured namespace. Setup may leave private directories
and registration artifacts after failure, but acquisition does not publish a
running status. Service composition, device admission and protocol negotiation
must follow before a workspace is served. Windows acquisition remains pending
until the equivalent ACL-protected pipe lifecycle is implemented and verified.

Within one injected data namespace, Unix startup holds an exclusive nonblocking
lock on `workspaces/registry.lock` across registry inspection, socket binding and
registration. The endpoint lease holds a shared kernel lock on `activity.lock`
until after its listener drops. An exclusive probe on an existing activity lock
proves that a registration is inactive; a missing activity file is also inactive
for nesting checks, but is insufficient proof for stale socket recovery.
Persistent lock inodes must never be unlinked or replaced. This lease does not
replace socket binding for same-root exclusion. Independent injected namespaces
remain isolated, including tests and development runs.

Active registrations name their canonical root using native Unix path bytes in
`workspace-root.json`. Format 2 also records the private socket's device, inode
and ctime; format 1 root-only records remain readable for nesting checks.
Startup checks the recorded canonical identity and runtime hash before comparing
path components. Different active ancestors or
descendants reject startup with the active root; similarly named siblings are
allowed. Active metadata is read without a write baseline or quarantine; missing,
malformed or mismatched active records fail closed. Own corrupt registration
metadata is quarantined explicitly and aborts that startup. Registry inspection
is bounded to 8,192 total entries and 4,096 directories with activity locks.
An interrupted startup before lock creation consumes only the total scan budget.
Before binding, startup accounts for any directory or activity lock it will
create. Read-only inspection and reuse of an existing registration can reach
the exact limits.
Records are at most 256 KiB and root bytes at most 16 KiB.
Explicit offline maintenance can remove abandoned atomic
state-write staging for one registered workspace. It holds both registry and
activity locks and inspects at most 4,096 directory entries. The existing
registration, lock inodes, committed and quarantined state, and endpoints are
retained. An explicit empty-directory command can reclaim the exact private
workspace directory left before registration. Its removal runs under the
registry lock and requires kernel-verified emptiness. Retention for populated
runtime directories remains pending. Lock contention
returns WouldBlock; launchers must implement bounded retry before application
startup is usable. Native macOS tests include concurrent and cross-process
exclusion and kernel lease release after forced process exit; native Linux and
Windows verification remain pending.

After an occupied socket bind, runtime recovery holds the registry lock, acquires
an exclusive probe on the existing activity lock and reads the existing root
record without mutation. It removes only a mode-0600 socket owned by the runtime
directory's owner, with one link and matching root, device, inode and ctime.
The registry lock remains held through rebinding and durable registration of the
new socket identity. A live activity lease, missing or invalid proof, root-only
legacy record, symlink, regular file, unsafe socket or replacement inode is never
removed. Failed connections and PIDs are not liveness evidence. A crash between
socket binding and registration publication leaves an unproven endpoint requiring
explicit inspection; no automatic fallback deletes it. Native macOS tests cover
forced process exit and restart, preserved workspace data, competing recoveries
and retained invalid/replacement evidence. The transport binder itself never
removes existing sockets.

Engine archives contain the native engine, CLI and bundled skills; browser assets
ship with the desktop. Engine-only hosts need neither a GPU nor browser libraries.
The native Unix assembler consumes a verified engine manifest and exact binary,
a matching CLI, the build's dependency notices and the pinned skill inventory.
Archive format 3 includes the skill-only catalog in the signed payload. The
verifier checks each skill and license against it even after the checkout
catalog changes. Formats 1 and 2 use their matching external catalog.
Format 2 and newer require the dependency notice file and check its executable
digests. The assembler writes a gzip-compressed USTAR archive with fixed file
order, modes, timestamps and ownership. The
archive digest, build, target and compatibility are recorded in separate
offline signing inputs. The native verifier authenticates the exact compressed
snapshot before decoding and validates normalized archive members against the
expected layout and pinned catalog. It checks the embedded engine release
and the engine and CLI metadata in private scratch space. The native installer
publishes the complete verified payload atomically into the managed build
namespace under the installation lock. It syncs the payload before publication
and reuses an existing build only after matching the full layout and bytes.
The signed engine files still support the ordinary build-use lease.
Activation stays with the device selection flow. Explicit archive retirement
authenticates the complete package again and compares the installed layout
under the installation and build-use locks. It protects the current build and
removes only verified members after atomic unpublication. A retry validates
the remaining subset. Archive-aware pruning uses the same retirement
operation with caller-supplied local signed packages. Legacy formats also need
their matching asset catalogs.
Discovery includes interrupted archive retirements. Builds with missing or
unverified references are retained.
Native desktop targets are macOS x86-64/ARM64, Windows x86-64 and Linux x86-64;
engine targets also include Linux ARM64. Build the iOS library for devices and
simulators. Pin deployment targets and toolchains in release configuration; audit
Linux symbols and exercise the minimum supported host image for every release.
The portable x86-64 engine archive verifies declared mandatory ELF ISA
requirements against x86-64-baseline. The replay rechecks those notes from
the retained diagnostics for the installed executables.
The portable x86-64 engine archive baseline is Ubuntu 24.04 with glibc 2.39.
The native runner verifies its OS and libc against the checked-in baseline
before exercising an archive. Replay binds that configuration and the
observed OS release, and checks each executable's glibc requirements against
the configured floor. The first passing native run on that baseline is
still required for acceptance.

Use one release manifest for version, compatibility version, build identity,
artifact digests and signatures. Build engines first and bundle those exact
artifacts into installers. Install with a staging directory and completion marker,
never overwrite an active build, and retain builds held by live processes. Engine
updates implement the shared/busy guards and epoch checks in architecture 7.10.

For managed Unix desktop launches, the verifier acquires a shared build-use
lease before checking and probing the installed executable. A detached engine
inherits that same lock at spawn and marks the descriptor close-on-exec before
starting workspace work. The lease survives launcher exit and is released by
the kernel when the last launcher or engine descriptor closes. Its inode lives
beside the immutable build directory and must never be removed or replaced.
Explicit retirement takes a verified release and a caller-selected private
installation root whose launch paths all participate in leases. It acquires
the installation lock and an exclusive build-use lease, checks the exact
signed files, and atomically moves the directory out of the launch namespace.
Cleanup removes only the verified entries and is retryable after interruption.
The retired name blocks reinstalling that build until cleanup completes.
Unix pruning discovers signed installed builds under the same installation lock.
The caller supplies the trusted release key, selected target, current build and
pins. The current build must verify, and a private `current` file must agree if
present. Per-build retirement preserves live leases and unknown evidence.
The task reports partial failures without retrying a removal under a different
build or key. The Unix desktop's device pin owner stores a versioned, durable
pin set bound to the installation root's native path, directory identity and
target. Creation is explicit. Later loads refuse missing or corrupt evidence,
and pin updates and pruning use the same device lock. Selecting a current
build verifies the native artifact and keeps its build-use lease until the
selection is durably stored. Device pruning reads the selection and pins
together under that lock and uses the caller's trusted release key. An
explicit local archive cache enables archive pruning through the shared
foundation verifier on the same blocking worker. The Unix desktop can
provision that cache from caller-selected HTTPS assets. It authenticates
metadata before streaming, checks the signed bounds and pinned catalog,
and atomically publishes a private package. A verified cache hit can be
used offline. Explicit archive selection stages the package in the managed
installation root, checks the native engine and CLI identities, and saves
the selected build under the device lock with its build-use lease. Workspaces
continue to use their existing readiness and approval checks for replacement.
Older pin records can still be read before a selection has been set. A
device-level feed poller takes the configured endpoints, release trust, cache,
interval and deadline from desktop composition. It retains one check across
canceled waits and delays the next attempt after success or failure. It makes
the durable selected build visible to subscribed local workspaces, including
when the configured feed is temporarily unreachable. Production feed
configuration, graphical application wiring and native remote credential
prompts remain pending.
On Unix the machine-side `cate-engine install-engine` host command receives an
engine from the connecting machine. It takes the workspace, data root, private
installation root, exact build, and pinned release key as explicit arguments.
The input starts with a four-byte big-endian manifest length, the exact manifest
bytes, and a 64-byte detached signature. The target comes from the host's native
build. After verifying the header, the command emits a JSON `upload` status if
it needs the binary. At that point the sender streams the raw binary and closes
stdin. The receiver bounds reads by the signed length and a transfer deadline.
It emits a JSON `ready` status with verified version metadata only after durable
install and a native probe. If the build is already verified, it skips upload.
The Unix desktop sender owns a caller-supplied machine command and its stdio
pipes through a deadline. It preserves the exact signed header, opens and
verifies the local file only after an upload request, and hashes the transmitted
bytes. It accepts readiness only for the signed build, product and target,
followed by EOF and a successful process exit. Cancellation kills the owned
command. The installation remains separate from workspace startup. The Unix
desktop opens a bridge first and uploads only after the machine command exits
with its explicit missing-build signal. An incomplete or invalid installation
fails without prompting another upload. On successful installation the desktop
opens a new bridge within the same startup deadline.

Machine command construction validates the SSH destination, optional port,
identity file and jump chain. It passes one quoted remote command to system
SSH with PTY allocation disabled. Host configuration and verification stay
with SSH. WSL command construction uses distribution and exec arguments with
each Linux argument passed separately. Native Windows WSL process integration
and native UI prompts remain pending.

First-time setup probes a Unix host without an installed runtime. The shell
reports its home, operating system, CPU and GNU libc availability, allowing
the desktop to choose a matching release. The desktop checks the release
against the pinned key before sending bytes. The authenticated host stages
the exact binary length, checks the signed digest, and runs its version
command. After the desktop validates that metadata, the staged engine
receives the signed release and publishes itself through the native
installation store. A verified existing build skips the upload. The result
provides the installed path for the folder picker and workspace bridge.

For release downloads, the desktop caller supplies the exact build, asset
URLs, pinned release key, native curl executable and private staging path.
The host target selects the assets. The client fetches the manifest and
detached signature over HTTPS, including redirects, and bounds each response.
Only an upload request triggers the binary download. The client checks its
signed size and digest before streaming it to the host and removes the staging
file after transfer or failure. Production release feed configuration remains
pending.

The Unix desktop picker reads one device-owned history for local folders and
prepared machine workspaces. The client core keeps recent-first navigation
independent from the manually ordered sidebar. Local entries retain native
path bytes. Machine entries retain the validated SSH target or WSL distribution
and the canonical remote folder reported by the host. The desktop records each
open after the document and trust state synchronize. Reopening through a path
alias counts one canonical workspace. Closed workspaces stay in recents and can
be restored without a new visit. Forget removes the history record. Reorder
checks current membership to avoid resurrecting a stale entry. At 64 entries a
new visit can replace the oldest closed record. The desktop can read local-only
records and upgrades them on the next change. Malformed records stay intact and
history failures surface separately from the workspace connection. When history
cannot be read at startup, Welcome reports the error and remains available for
a fresh workspace open. Saved entries and actions requiring committed sidebar
membership require a readable history. The native
history worker retries a busy file lock for up to 250 ms before reporting
contention. It reads current history only after acquiring the lock. The
workspace owner opens saved entries through the same drivers as new opens.
It checks that the entry remains in history, resolves to the original folder
and, on a machine, matches the prepared target. Failed restoration leaves the
stored entry available. Local and machine startup share the same admission
gate and can be driven alongside the release poller. Desktop navigation watches
committed sidebar changes and reconciles each injected window ID independently.
A still-listed selection remains active. Otherwise the first listed workspace
or Welcome becomes active. Window request scopes expire when their selection,
window or workspace membership closes. Restoring the same workspace creates a
new membership, so it cannot revive an old prompt. A separate pending-open
scope belongs to the initiating window, including a window on Welcome. The
first trust prompt is admitted after the initial document arrives and remains
bound to the open, connection attempt and observed trust snapshot. Closing the
window, explicitly switching selection, superseding the open or exiting the
device withdraws the prompt. Start for a selected stopped workspace uses the
same open flow and remains bound to its window, sidebar membership and
displayed epoch. Closing and restoring the same sidebar entry withdraws the
old action. A synchronized open transfers its driver after the history event.
The macOS Workspaces view opens an SSH picker with saved targets and
manual target entry. It prepares a same-target host from the selected signed
engine and binds the open to the exact displayed canonical folder. Canceling a
browse returns to Workspaces and discards replies to that picker generation.
The initiating window makes the trust decision before showing workspace
content. For a different supported host target, the optional device-injected
`CATE_DESKTOP_SSH_RELEASE_CATALOG` supplies one exact build and its HTTPS asset
URLs per target. The catalog names an absolute `curl` path and a `targets`
object keyed by target triple. Each entry supplies `build`, `manifestUrl`,
`signatureUrl` and `binaryUrl`. The bootstrap uses the device's existing release
key, private download staging and the same deferred upload protocol. Same-target
setup uses the selected verified device engine. Native WSL execution remains
pending.

Once the host bootstrap is available, the shell can list or explicitly create
machine folders with the same validated SSH and WSL command builder. The
remote host resolves home-relative and absolute paths and returns canonical
Unix paths. Listings contain directory names, including links to directories,
in stable order with hidden entries last. The reply flags any omitted names
or excess entries. Folder operations do not start a workspace runtime or
create workspace state. Native picker wiring remains pending.

The picker backend carries the verified bootstrap path, SSH prompt scope and
selected release together. It can browse or explicitly create folders before
runtime startup. Selecting a folder passes the canonical remote path and the
caller-owned recovery session into connect-first workspace startup. The same
release can serve subsequent startup and replacement operations. An installer
requests binary bytes only when the selected build is missing on the host.
After synchronization, the picker can record the folder as the machine's next
starting directory. The device composition opens the machine with its own
declaration and a private recovery checkpoint scoped to the target, canonical
folder and configured remote data root. It uses the same release trust for
prepared machines and local engines.

Machine discovery reads SSH config under an injected local home. It collects
concrete aliases in file order, then follows includes with absolute,
home-relative, or SSH-directory-relative paths. Include filename wildcards are
expanded in sorted order, and canonical file identity prevents cycles. Hostname,
user, and port are display hints. Commands pass the alias to system SSH for
effective options and credentials. Discovery skips conditional Match includes
and executes no config directives. WSL discovery runs the injected executable
with `--list --quiet`, bounds output and runtime, and accepts UTF-16LE or UTF-8
names. Real Windows discovery and picker wiring remain pending.

Manual SSH input accepts an alias, a user and host, or the supported fields
from an SSH command. Port, identity, jump and login options become typed
target fields. The adapter rejects other options and extra positional words.
Formatting a target for editing preserves quoted identity paths. The shell
launches only the arguments produced by the machine command builder.

Unix folder, bootstrap, install and bridge commands can use an injected SSH
askpass client. The desktop prompt owner binds a private local socket and
validates a per-owner capability and the peer OS user. System SSH invokes
the desktop executable as a helper. It forwards the prompt and OpenSSH's
prompt kind, then returns the response exclusively to SSH through stdout.
The helper exits if its parent SSH process goes away. The shell can observe
the socket closing and withdraw the prompt. SSH still applies host
verification and configured authentication. Commands in one prompt scope
share a private OpenSSH control socket, with 60 seconds of idle persistence.
Explicit scope close sends `ssh -O exit` only to that scope's socket after its
commands stop. A directory that cannot safely fit an OpenSSH control path
keeps ordinary askpass behavior. The macOS picker displays confirmation and
masked input for the active target. Canceling the displayed prompt withdraws
its exact open and closes the private scope. A later picker selection gets a
fresh scope. The signed fixture exercises these actions through an isolated
launcher and the native helper.

The Unix desktop picker backend persists responding SSH targets in private
device state. Browsing starts at a saved folder when available and falls
back to the machine home if that folder is missing. A synchronized selected
workspace can record its folder as the next starting point. Explicit forget
removes the exact target. WSL distributions continue to come from discovery
and are excluded from this store. Updates use the existing locked atomic
JSON store and preserve malformed state for inspection.

The machine-side bridge accepts a signed build selection through
`--install-root`, `--build` and `--release-key`. It probes the existing
workspace runtime before loading the selected install. Cold startup verifies the
signature, executable digest and native build metadata, and passes the build-use
lease into the detached child. The bridge protocol stays transparent from its
first byte. The pinned key is a hexadecimal encoded DER public key on both
commands. Native tests use separate bootstrap, installer and selected engine
processes to exercise truncated transfer, reuse and connect-first launch.
The Unix workspace startup owner can also load the saved selection. It
defers opening the device store until a readiness probe finds that a launch
is needed. Cold startup authenticates the selected installation's signed
manifest with the caller's trusted key, then uses the existing executable
verification and build lease before creating client recovery or spawning.
The Unix `cargo xtask retire-engine-release` task applies this operation to
explicit signed metadata and reports the disposition of the selected build.

Native compatibility 71 adds `runtime.lifetimePolicy` and
`runtime.setAlwaysAvailable` for admitted workspace clients. Changes compare
the observed epoch and revision, publish private `settings.json` durably, then
update the runtime's idle policy. The default allows configured idle shutdown.
Enabling the setting retains an idle runtime during this and later launches.
Disabling it starts a full grace period once the last client and retaining work
are gone. Deliberate stop and update remain explicit commands. The runtime
rechecks the private lifetime file at most once per second during steady state
and once before an idle shutdown attempt. A valid external change advances the
same revision observed by clients and power policy. A valid rewrite with
equivalent settings refreshes the write baseline without changing the revision.
Missing and invalid observations preserve the accepted policy and its write
baseline. External edits conflict with writes until observed and validated.
Loading keeps each valid key of a hand-edited file: an unknown key is ignored
and an invalid value takes its default. Unreadable JSON or an unknown format
fails startup with the file intact.

Native compatibility 72 adds `runtime.pollLifetimePolicy`. A matching cursor
waits for a durable change or returns the current policy after a 25-second
heartbeat. A previous epoch or revision returns the current policy immediately.
The desktop retires a dropped observation through the normal control-channel
cancel path when it next steps or sends a runtime command.

Native compatibility 222 adds the generic workspace settings service:
`runtime.workspaceSettings`, `runtime.setWorkspaceSetting` and
`runtime.pollWorkspaceSettings`. It gets, sets and subscribes by catalog key
for every workspace key of `cate_model::settings::CATALOG` without a dedicated
runtime owner (`SettingsTable::workspace_service`), such as the browser
homepage. The runtime validates each write against the catalog and stores the
values by catalog name in `workspace-settings.json`. Loading and outside edits
are per key; unreadable JSON moves aside and the workspace opens with
defaults. Every accepted write or outside edit moves the revision by one. A
subscriber one revision behind receives only the moved keys, any other cursor
the full snapshot, and a current cursor waits up to 25 seconds. Keys with a
typed owner (Cate API permissions, lifetime, direct network, agent hooks and
prices, terminal scrollback) keep their endpoints for now.

Native compatibility 73 adds `runtime.powerStatus` and `runtime.setKeepAwake`.
Admitted clients can request an idle-sleep assertion for up to five hours or
until stopped, and can cancel it. The explicit request retains the runtime and
ends with its epoch. The macOS owner starts the system `caffeinate` helper with
the engine PID as its lifetime fence and an OS timeout for timed requests. The
owner reaps expired, replaced and canceled helpers and releases the assertion
on deliberate shutdown. The desktop reads status and changes the setting with
an epoch and revision to reject stale actions. Automatic work-driven assertions,
other platform adapters and rendered controls remain pending.

Native compatibility 74 adds automatic idle-sleep assertions for running
one-shot terminal commands on macOS. The terminal owner classifies launches and
the native process owner publishes whether any classified child is still alive.
The command trigger clears when the last qualifying job exits. The power
snapshot reports the automatic assertion separately from
the manual mode and revision, so canceling an explicit request leaves running
work protected.
The same assertion covers admitted workspace clients that report active attention
and an interaction in the previous ten minutes. Presence supplies the latest
eligible activity deadline and the power owner observes expiry even without a
new report. Away reports and disconnects remove that client's contribution
immediately. The durable Always Available setting also requests the automatic
assertion for the current epoch and applies again when a new runtime starts.
Disabling it releases the assertion once the other triggers clear. Desktop
publishes attention from native window activation. Installing provider hooks
remains pending.

Native compatibility 75 adds `runtime.pollPowerStatus`. An admitted client
can wait for a change to the manual request or the automatic assertion, with a
25-second heartbeat. A previous epoch returns the current state immediately.
Automatic assertion changes leave the manual mutation revision unchanged. The
desktop uses the control session's normal cancellation path for dropped polls.

Native compatibility 76 publishes the scheduled expiry of a timed manual
assertion as runtime-machine Unix milliseconds. Retries and newly connected
clients observe the same expiry. Cancellation, replacement by an indefinite
request, and expiry clear it. The assertion still uses an OS timeout and a
monotonic runtime timer.

Native compatibility 77 adds durable selection of the command and attentive
client triggers with `runtime.setLifetimeActivity`. Both are enabled in a new
workspace and when loading existing settings without an activity selection.
Always Available still applies independently. Disabling commands allows the
runtime's idle shutdown to proceed with a command running after the last client
disconnects. Explicit stop and update continue to check for busy work.
Disabling the attentive-client trigger prevents presence from requesting an
idle-sleep assertion, while connected clients continue to retain the runtime.

Configured and continuation shells contribute command activity while the
kernel reports a foreground PTY process group distinct from the shell's group.
The process owner samples the PTY during its existing reap loop and checks
again before freezing idle shutdown. Returning to a prompt releases command
retention, so an idle shell alone permits runtime shutdown. Shell built-ins
and jobs that do not establish a distinct foreground group are outside this
detection. Login capture and other registered work keep their lifecycle rules.
Native compatibility 206 adds the optional `foreground` program to
`terminal.list` entries from the same sample. The runtime reads the group
leader's name once per group off the process worker (`/proc` on Linux, one
`ps` elsewhere) and lists the program unnamed until then. The desktop titles
default-named terminal tabs with it and asks before closing one that runs it.
Compatibility 207 adds `terminal.resolveLink`: the runtime resolves a path
written in terminal output against its shell's working directory and answers
only a regular file inside the workspace, as a workspace-relative path. The
terminal removal guard now admits a shell at its prompt and still requires an
explicit discard for a foreground program or any other live process.

The agent model includes the seven-provider registry, direct launch and resume
arguments, process-name hints and lifecycle hook normalization. Hook data is
interpreted only as event evidence. Runtime ingress must establish the
provider, process and terminal scope independently before it can use the data
to change session or turn state. The pure activity model consumes ordered
events for one verified process and reports when the conversation needs a new
generation. It distinguishes confirmed human approval waits from ambiguous
checks, orders input responses with hooks, and treats process exit as terminal.
The last replaced or ended turn is fenced when the provider supplies its ID.

Compatibility 166 lets a conversation snapshot carry a provider title.
Kiro reads the bounded one-line title from exact session metadata already
bound to the authenticated session and canonical workspace. Exact canonical
metadata or a unique verified bucket can supply the title before a transcript
exists.
Title-only updates preserve the generation, messages and history cursor.
The desktop displays the title in the Conversation heading.

A path-bearing Codex hook can identify a reverted rollout with the native
`rollout-<timestamp>-<thread_uuid>_<rollout_uuid>.jsonl` basename. The
thread UUID must match the authenticated session and its header, and the
rollout UUID must be distinct. Conversation exposes visible records in that
exact file under the original workspace binding. A native history position
can extend the read into a unique, confined plain JSONL predecessor rollout
with the same thread and workspace. The runtime verifies bounded lineage
depth and discovery, each exclusive ordinal and byte cutoff, and each
retained prefix. The logical history cursor is authenticated against the
verified chain and cumulative offsets. An unavailable predecessor leaves
the current rollout readable and retires cursors into the unverified chain.
A path-bearing, authenticated fork header can extend the chain across one
explicit parent-thread edge in the same workspace. The declared parent
thread and fork cutoff must match the predecessor's owner and retained
history position. Compressed predecessors, indirect parent jumps,
selected-rollout proof for Resume, and usage across the lineage have
separate gates.
[Pinned Codex rollout format](https://github.com/openai/codex/blob/rust-v0.155.0/codex-rs/rollout/src/recorder.rs)
[Pinned Codex fork metadata](https://github.com/openai/codex/blob/rust-v0.155.0/codex-rs/thread-store/src/local/create_thread.rs#L32-L58)

For an authenticated Codex conversation, the disappearance of its active
rollout can resolve to exactly one path in the configured provider home.
Codex moves the same basename into `archived_sessions`. Cate checks the
original pinned file identity and session header digest, plus the exact
canonical workspace, before a read can follow that move. Active-path errors
other than a missing file do not allow archive lookup. The title index remains
at the provider home and history cursors refer to the same logical rollout.
Resume and usage still require their active paths.
[Pinned Codex archive behavior](https://github.com/openai/codex/blob/rust-v0.155.0/codex-rs/thread-store/src/local/archive_thread.rs#L1107-L1150)

Compatibility 167 adds an owner-only terminal caption operation. A verified
Kiro observation can update the current terminal panel without a
Conversation client connected. The document owner fences publication on
the trust revision, terminal incarnation and conversation generation.
An explicit caption edit records `titleUserOverridden` durably, even when
it keeps the same text. Previously stored custom terminal captions keep
their text when no title author is recorded.

Resume Agent uses the exited terminal's authenticated provider, transcript,
and current workspace and panel bindings. Codex reopens its verified session
ID. Pi reopens the exact verified session file and requires the last on-disk
entry to match its authenticated active leaf before launch. Pi's session
loader selects that entry on reopen. Each provider's durable evidence is
retained separately across runtime restart.

The iOS terminal refreshes the catalog when the selected screen settles at
exit. Resume Agent is available only when that trusted, exact session and
terminal report eligibility. The explicit command uses the displayed
confirmed cursor and the next continuation operation. The shared session
controller checks the mutation receipt. Mobile confirms the returned
replacement terminal in the catalog before switching the selected panel's
screen feed. Failed or uncertain attempts preserve the last confirmed
screen, and a replacement selection or attachment never replays the command.

Native compatibility 78 adds `api.agent.hook` for a provider using the native
agent launch port. On each report the runtime verifies trust, the current
terminal credential and the socket peer PID against the live child's
kernel-owned PTY session. The child and hook commands it launches in that
session can use the method even when the general CLI API is disabled.
`cate agent-hook` relays one bounded JSON object from stdin and emits no
successful output. The child contributes to automatic retention and power
during a running turn.

The native hook settings port accepts an injected bridge path and an explicit
provider. It installs or removes Cate entries in the shared Claude Code, Codex
and Cursor workspace files. Grok and Kiro receive dedicated JSON hook files.
OpenCode and Pi receive workspace extensions that relay ordered lifecycle
events through the native CLI bridge. The settings port confines publication to
the trusted workspace, preserves user commands and unrelated settings, and
removes only owned dedicated files. Provider-tagged commands forward from an
agent launch for the same provider. Compatibility 79 lets admitted workspace
clients read and change durable hook preferences with an epoch and revision.
Auto is the default. Explicit provider launches are already in use, so Auto
installs when a bridge is supplied, On requires a bridge, and Off removes Cate
entries and disables hook reporting for the new child. The launch applies the
saved policy on the serialized trust worker. Enabled Codex launches default its
executor to the local process unless the host supplied an override. Standalone
shell discovery, validation against installed providers, and extension prompt
context and tool-detail forwarding are pending.

Compatibility 80 exposes `agent.activity` and `agent.pollActivity` to admitted
workspace clients. The revisioned projection lists hook-enabled providers
bound to current terminal sessions and retains an exited state while its
terminal screen is still attached. Unchanged polls return after 25 seconds.
The projection carries lifecycle status without provider payloads or credentials.

Compatibility 81 lets workspace clients enumerate configured provider IDs and
launch one in an existing terminal session. The engine can load a host-supplied
JSON catalog through `serve --agent-profiles`. The runtime supplies the
executable, environment and optional hook bridge from that catalog and uses the
terminal's ordered launch receipt for retries. The provider receives the
registry's direct arguments, including a prompt when requested.
`{"codex":{"executable":"/opt/cate-tools/codex","hook_bridge":"/opt/cate/cate"}}`
is a catalog with one provider. Each entry can also supply an `environment`
object of string values.

Native compatibility 49 adds `runtime.updateReadiness` for admitted workspace
connections. It reports the current epoch and whether there are other
admitted connections or retaining work. Live trusted processes and open text
buffers count as work. Pending connections and saved pairings do not count
toward sharing. This observational result is used before update preparation.
Native compatibility 50 adds `runtime.commitIdleUpdate`. The commit checks
the expected epoch, flushes the document, then uses the idle shutdown guards
to fence new text work, process starts and workspace admissions. It accepts
only one admitted client and an idle workspace. The runtime runs ordered
shutdown when the commit reply is flushed or the connection discards it.
The caller still owns verified replacement launch and must observe the
requested build in a new epoch before reporting update success.

Native compatibility 51 adds `runtime.commitConfirmedUpdate`. A workspace
client sends it after explicit approval to stop retaining work. The engine
checks the epoch and sole admission before preparing shutdown, flushes the
document, and rechecks sole admission while fencing new text, process and
workspace work. The normal ordered shutdown joins running children and retains
published text drafts for recovery. A shared runtime refuses the commit even
after approval.

The Unix desktop can drive an explicitly requested idle replacement from the
existing workspace connection. It checks readiness before probing the signed
artifact, saves the local recovery checkpoint before commit, then waits for the
old endpoint to retire and starts the verified build through a fresh startup job.
The existing document driver reconnects with its recovery state. Progress covers
checking, verifying, stopping, launching and synchronizing. Pure client
predicates refuse known downgrades and require the exact requested metadata and a
fresh epoch for success. The reconnect also observes the workspace's saved trust
decision. Explicit same-version rebuilds are supported.

The machine workspace launcher can drive the same explicit idle update over
the admitted bridge. It completes the signed install before sending the commit,
keeps the same desktop session and recovery journal, and opens a selected
bridge within the caller's deadline. If the previous engine is still releasing
its endpoint, the launcher waits and retries. It requires the selected build
and a fresh epoch before reporting success.

The machine workspace owner first runs an attach-only bridge. Its dedicated
runtime-absent exit status permits a cold launch; other command failures
surface as connection errors. A selector supplies the signed build for the
host's target. After an older compatible connection goes live, the owner
checks the selection once for that connection and runs an idle upgrade for a
strictly newer compatible release. A busy result exposes the same one-use
prompt as local workspaces. Approval is bound to the connection attempt, epoch
and exact signed build, and sends the existing confirmed commit after another
readiness check. Like the local shell, it retains the update when a caller
cancels a step. Native prompt rendering remains pending.

The Unix desktop workspace loop checks once per live connection for an older
compatible release. It connects first and loads the device selection only for
cold launch or for an older release. The selected signed build must be
compatible and strictly newer before the loop requests the existing idle
replacement. Feed-backed local workspaces also recheck when the durable
selection changes, including on an already-live connection. Signed offers that
leave the selection unchanged do not trigger another restart attempt. A new
selection invalidates a busy prompt for the previous build. SemVer prerelease
ordering permits beta-to-stable upgrades and
build metadata does not influence automatic ordering. Update stages and the
outcome are returned as workspace events, and a canceled step retains the job.
An automatically attempted shared or busy update returns the admitted
connection to the caller. After Busy the desktop exposes a one-use prompt bound
to the live connection, epoch and exact signed target. A decline leaves the
runtime running. Approval schedules a fresh readiness and artifact check and
reuses the restart and synchronization path. A replacement connection or stale
prompt cannot authorize another update. The desktop window adapter also binds
the displayed busy prompt to the current window and sidebar membership. It
withdraws the unanswered prompt when that scope closes. Answers go through the
runtime driver's exact prompt and epoch checks before scheduling a restart.
Native tests use genuine engine processes and verify shared refusal, decline,
joined shutdown and dirty-draft recovery.

Native compatibility 54 adds `runtime.stopReadiness`,
`runtime.commitIdleStop` and `runtime.commitConfirmedStop`. Deliberate stop
uses the existing runtime admission, document flush and joined shutdown paths.
Compatibility 56 adds the client count, membership revision and busy state to
Stop readiness and confirmation. Shared or busy Stop requires explicit
approval. The runtime fences admission under the membership lock, pauses
document mutations, and flushes previously admitted edits. A changed client
membership invalidates the confirmation even when the count is unchanged.
The desktop binds approval to the displayed workspace, window, attempt and epoch and
enters Stopped on a committed reply or when a later reconnect finds a durable
stop. Ordinary process exit follows the normal reconnect policy. The runtime
publishes a private stop record tied to its workspace identity and epoch before returning a
committed reply. Definite storage failure restores admission and preserves the
existing evidence. An uncertain directory sync yields an error and shuts down
without acknowledging a durable stop. Local and selected machine opens surface
the stopped epoch during normal reopen. Explicit Start supplies that epoch,
and the newly started runtime clears the record after restoring services and
before readiness.
A selected machine bridge checks for the exact stopped epoch before
provisioning a build for Start. Compatibility 55 adds the terminal Stop notice
to admitted workspace control connections. It follows the commit reply and
uses a bounded write deadline. Native rendering remains pending.

Native compatibility 52 adds `runtime.repairReadiness` and
`runtime.commitIdleRepair`. A repair connection does not admit a workspace
device and the runtime requires zero compatible workspace connections and no
retaining work when it commits an idle repair. The Unix desktop preserves the incompatible
session in a blocked state. It tries idle repair once per incompatible
connection episode when the client's wire version is newer and the selected
signed replacement is at least the peer's product release. Shared and busy
results leave the workspace blocked. A newer incompatible runtime requires an
application upgrade. An older engine without the repair endpoint can be
stopped from a compatible client and the workspace reopened through signed
cold startup. The replacement must answer at the signed build and a fresh epoch,
with the ordinary trust decision still enforced. Native tests use an older
product build with the repair endpoint backported to the previous wire version.

Native compatibility 53 adds `runtime.commitConfirmedRepair` in the same
local repair scope. A busy incompatible workspace can offer a one-use approval
bound to the failed connection attempt, the observed runtime epoch and the exact
signed replacement. Declining leaves the runtime running and the workspace
blocked. Approval rechecks the epoch and absence of compatible workspace peers,
then uses ordered shutdown to join active children and preserve durable drafts.
Workspace RPCs stay blocked through repair. Engines with idle repair support
only can still be repaired when idle.

Machine workspaces use the same repair policy over a separate attach-only
bridge to the previously observed engine. The runtime receives the repair
requests on its private Unix endpoint under the machine user's identity.
The desktop checks readiness before staging the signed replacement and
commits against the observed epoch. After a confirmed shutdown it verifies
the selected build and fresh epoch before moving the workspace out of repair.
The ordinary trust decision still applies. Native view wiring and live SSH
and Windows WSL verification remain pending.

Native version metadata includes the actual Cargo target and an optional compiled
build ID. Build orchestration accepts an explicit safe build ID through
`--build-id`. With `--derive-build-id`, it hashes the committed Git revision
and tree together with the exact lockfile and bundled asset manifest. It
checks the clean source before and after compilation. Direct/unidentified
builds report no ID. The protocol build script records Cargo's actual target and
validates the injected ID. The optional
version metadata is recovery-compatible with peers that predate build identity,
and does not change integer wire compatibility. Compatibility still depends only
on protocol name and integer version, independently of build, target and product.
The signed engine manifest also records compatibility so release tooling can
compare its declarations with the exact built engine before publication. Release
ID allocation and complete release-set publication remain build-pipeline work.
The native release agreement gate verifies the signed input bytes, installs the
verified artifact into an explicitly injected private root, then runs its
path-free `version --json` command. Only an identified engine whose product,
protocol, compatibility, build ID and actual target agree with the signed release
passes. Cross-target probes require their native build host; this gate never
executes an unverified downloaded binary. Metadata output is capped at 4 KiB and
the probe has a five-second deadline with exact-child termination/reaping on
failure. This gate does not publish a release or certify missing release assets.
The version command includes an explicit engine artifact marker; the CLI's
otherwise matching version fields cannot satisfy this gate. Native tests probe
the actual Cargo-built engine and CLI to verify that distinction.
Desktop document transports expose the current peer's negotiated version and
clear it on disconnect, rather than substituting the selected executable's build.
Build metadata is diagnostic and is not an artifact signature or compatibility
decision. Transport negotiation bounds and validates untrusted identity fields.

### Diagnostics

Use [tracing](https://github.com/tokio-rs/tracing) for structured process logs and
performance spans. Use the [official Sentry Rust SDK](https://github.com/getsentry/sentry-rust)
for bounded shell crash/error reports. Send allowlisted usage events through the
native HTTP client. Scrub user paths and browsing URLs, exclude workspace content
and secrets, and cap event queues and shutdown flushing. Runtime warnings use the
workspace notification stream and remain available to later clients.
The desktop consumes that stream using a cursor on the admitted document
connection. The warning poll and its retries are independent of agent
activity. New retained warnings use the same focus and device settings
as agent notifications. Warnings keep independent dismissal identities,
and the desktop avoids duplicating a warning already shown by the
confirmed document status.

## System coverage

This is the implementation mapping for every current logical module family.
Paths identify existing requirements, not code to translate mechanically. Each
row has an owning crate/module and a behavioral acceptance suite. The only
intentional product reductions are the editor/IDE exclusions and Office preview
scope stated above; browser/protocol implementation technologies are replaced.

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
| workspace/canvas | model/canvas + desktop/layout | Placement, mini docks, pan/zoom, minimap, territory, detachment and culling |
| workspace/files | engine/workspace/files + client/features/files | Path grants, symlinks, CRUD/search/watch, imports, scoped serving and conflicts |
| workspace/repository | engine/workspace/repository + client/features/repository | Git operations, PRs/auth, worktree reconcile, bounded status/diff caches |
| workspace/skills | engine/workspace/skills + client/features/skills | Sources/registry, install/mirrors, trust, atomic publish, edited-copy protection |
| workspace/relations | model/relations + engine/workspace/relations + client/features | Cycle guards, context modes, connected drafts/autosave/prompt flush |
| workspace/notifications | engine/workspace/notifications + client/features | Retained warnings, focus/settings gate, cancellation and banners |
| services/terminal | engine/services/terminal + desktop/panels/terminal | Real PTY, screen protocol, shell/env, cwd/ports, idle suspend, continuation |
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

The API catalog covers version, panel, canvas, terminal, browser, editor, agent
and UI notification methods. Do not reintroduce a Review API or editor-content
API removed from the current model. Review remains recorded agent changes;
repository comparisons and mutations remain separate repository views.

Cate Connect services stay in their separate deployment repository. Define the
new QUIC/rendezvous/TCP relay and push contracts in cate-protocol, export the
service-facing schema and run a local stand-in in tests. Coordinate its release
with the native clients; successful workspace communication must never rely on
the old WebRTC/Noise service protocol.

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
Test-only application control ports can arrange state and inspect models, but
native pointer/keyboard/IME/focus/accessibility checks use actual platform input.
Compile those control ports only into test binaries; production executables
expose no testing endpoint. Page-driver tests exercise web content separately.

Transport scenarios assert semantic equivalence, not identical packet timing.
Use deterministic seeds and controlled clocks for randomized operation sequences,
reordering/disconnect schedules and convergence checks. Always record the seed
on failure. Set up independent temporary repositories and branches; tests must
not depend on this checkout being clean or having a specific branch name.

Every process fixture owns a unique data directory, local endpoint and child
process group/job. Cleanup has a deadline, verifies all children/handles exited
and reports forced termination as a failed graceful-shutdown check. No fixture
kills unrelated developer processes. Tests cannot write provider-global settings;
live suites run in explicitly provisioned accounts and test homes.

Keep public-network website and live-provider checks separate from hermetic PR
checks. Run them on scheduled and release jobs with explicit availability results;
do not turn an outage or missing credential into a passing test. Physical passkey,
security-key, camera and mobile push scenarios have named release acceptance
records rather than simulated-success claims.

### Writing unit and integration tests

Use `#[cfg(test)] mod tests` beside pure implementation modules and ordinary
`#[test]` functions. Assert observable behavior and invariants: rejected document
operations leave state untouched, conditional undo preserves another client's
edits, and stale file hashes reject saves. Exercise boundary cases and actual
failure paths rather than restating an implementation's branches.

Use `#[tokio::test]` for asynchronous services with controlled clocks and bounded
waits. Integration tests in `crates/<crate>/tests/` exercise public interfaces and
real temporary resources. GPUI tests use `#[gpui::test]` with deterministic test
contexts for view state, focus policy and component interaction; they do not
substitute for real native windows. Swift unit/UI tests remain XCTest/XCUITest.

Fixtures expose typed `WorkspaceFixture`, `ClientPair`, `FakeProvider`,
`LocalWebSite`, `ReleaseFixture` and `AppDriver` helpers from cate-test-support.
Each test creates its own initial state or explicitly owns a complete multi-step
scenario; no test depends on a previous test having run. Resource constructors
return ownership guards, and completion verifies teardown as well as assertions.
Golden files record protocol results, terminal cells, document output and
rendered reference regions. Update them through `cargo xtask update-goldens`
and review the diff; never rewrite references during an ordinary test run.

Run a focused test directly with Cargo, for example:

```sh
cargo test -p cate-model document::tests::undo_preserves_remote_edit
cargo test -p cate-engine --test files stale_save_is_rejected
cargo test -p cate-client --test shared_workspace
cargo xtask test-e2e --filter editor_save
```

The named test IDs and fixture helpers are the authoring contract for the new
harness. Implement them with the owning test suites, not as production APIs.

### Native end-to-end harness

Write native E2E scenarios in Rust under `crates/cate-desktop/tests/e2e/`, with
one Cargo integration-test entry point at `tests/e2e/main.rs`. `cargo xtask test-e2e`
builds and launches `cate-desktop-e2e`, the real engine and the real browser host
against isolated device/workspace directories. The test executable shares the
production application's composition code. Its only additional behavior is
instrumentation; it does not replace the runtime, renderer or input pipeline.

The current runner builds the harness and resolves the engine and browser host
from Cargo's artifact output. On Unix, the fixture starts an engine and
synchronizes the desktop through the regular device and workspace owners. The
desktop sends a typed readiness report through a Unix socket inside the private
fixture directory. The runner checks a per-launch nonce and bounds both the
report size and wait time. It compares the epoch and peer version to the owned
engine's readiness message. It reaps the desktop, verifies that the engine
survived desktop exit, and shuts down the engine and checks that its endpoint
is gone. The desktop also launches the resolved browser executable, checks its
private control reply and verifies concurrent reuse. It reaps a browser on
explicit workspace close and another on device exit. The graphical gate fails
after these startup checks. Servo, presentation and native input remain pending.
A named filter must match a compiled scenario. On Unix, the runner relays
harness stdout and stderr live and retains the final 64 KiB of each stream in a
private `reports/native-e2e/run-*` directory when a run fails. Its status file
records the selected scenario, process outcome and any discarded bytes.

`AppDriver` has these fixed responsibilities:

- Launch the process set, open a fixture workspace, connect its private test
  channel and report which native windows are ready.
- Expose stable semantic selectors based on action IDs, panel/resource IDs,
  accessible roles and labels. Tests never depend on DOM/CSS, display coordinates
  alone, localized titles or private GPUI component internals.
- Use typed queries for document/session state, presented-frame generations,
  focus, bounds and resource lifetime. Setup can seed a fixture through ordinary
  operations; assertions about clicking or typing must use the actual UI path.
- Dispatch clicks, drags, scrolling and keyboard input through native OS drivers:
  accessibility/CoreGraphics on macOS, UI Automation/SendInput on Windows,
  X11 input injection and controlled Wayland compositor input on Linux. Translate
  semantic bounds to screen coordinates and assert the expected focus first.
- Capture the actual application window, semantic tree, process tree, logs and
  frame timeline on failure. A state change alone does not prove visible pixels.
- Wait for specific state/revision/frame outcomes with deadlines. Do not use
  fixed sleeps as synchronization or automatically retry failing functional tests.
- Close the app and verify engine/browser/PTY lifecycle against the scenario's
  policy, then remove only fixture-owned resources.

For example, an editor-save E2E scenario opens a fixture file through the file
tree, locates its editor by panel ID, focuses it with a native click, types through
the OS keyboard driver, activates the Save shortcut, and waits for both matching
file contents and the presented clean state. A two-client version verifies the
other window's text and dirty state before and after the save. The test does not
call the editor's save handler to simulate pressing the shortcut.

Build the instrumented entry point only with the explicit `e2e` Cargo feature
and give its binary a distinct name. Declare `required-features = ["e2e"]` on
both the test binary and its integration-test target, so ordinary headless tests
do not launch it. The private channel uses a fixture-owned
local endpoint and launch nonce; it exposes no shell evaluation or unrestricted
file API. Release packaging rejects that binary and feature. Physical permission
prompts, IME, clipboard, passkeys and accessibility run on configured graphical
runners with the required OS permissions. Missing runner support fails the
applicable gate and is never counted as a passed physical test.

GPUI context tests can run headlessly; native E2E tests require a live graphical
session. On macOS, the native probe and E2E runner share an exclusive lock in the
OS-selected per-user temporary directory, including across checkouts. An
occupied console fails explicitly before the fixture starts. Exercise Linux X11
and Wayland in separate jobs, Windows in an interactive desktop session and
macOS in a logged-in GUI session. Containers alone do not prove native focus or
IME correctness.

### Coverage of existing tests

Port behavior, fixtures and assertions from the current tests into these suites;
do not retain the old implementation to run them. Keep a behavioral inventory in
`fixtures/coverage/workflows.json` with an ID, owner, suite, scenario/test names
and supported targets. During the rewrite, inventory every existing test file and
its scenarios; each maps to replacement coverage or the explicit product scope
exclusions in this design. No scenario silently disappears when a framework is
removed. CI checks inventory completeness and that referenced tests are present.

The inventory records static registrations from the digest-matched legacy
sources with their file, line and column. Repeated registrations and computed
titles still require review against the source before assigning replacements.
Each replacement in `scenarios` links a source location to a test or a documented
product-scope exclusion. Existing lower-level tests are kept in
`foundation_tests` until their equivalence to specific scenarios is established.
The regular Rust check validates the inventory and its references.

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
and LLVM `llvm-profdata`/`llvm-cov`, orchestrated by `cargo xtask coverage`.
Report uncovered core/protocol branches alongside test results. Coverage numbers
do not replace required scenario coverage. Keep native screenshots and golden
pixel checks scoped to stable fixture regions, fonts, scale and color settings.

### Repository commands and CI

Implement `cargo xtask` as an alias for `cargo run -p xtask --`. xtask runs the
following fixed tasks; it orchestrates tools rather than duplicating Cargo:

| Command | Behavior |
| --- | --- |
| `cargo xtask check` | fmt check, clippy with warnings denied, compilation, architecture and dependency checks |
| `cargo xtask test` | Unit, crate integration, hermetic provider fixtures and shared transport scenarios |
| `cargo xtask test-native` | Browser-host integration and native OS component checks |
| `cargo xtask test-native --gpui-probe <app>` | Verify the signed GPUI prototype's on-screen window capture on macOS |
| `cargo xtask test-native --gpui-input <app>` | Exercise an Accessibility press and verify the signed GPUI prototype's counter on an unlocked macOS runner |
| `cargo xtask test-native --desktop-agent-resume-restart <app>` | Open a fresh engine epoch and verify exact Codex resume through the signed desktop control |
| `cargo xtask test-native --desktop-pi-resume-restart <app>` | Use the pinned Pi fixture inputs and verify a fresh engine epoch, the signed Resume Agent control, and retained model context |
| `cargo xtask test-e2e [--filter <id>]` | Real application scenarios through AppDriver in a serialized graphical session |
| `cargo xtask test-installed-agents --agent codex --release <version> --executable <path>` | Pinned arm64 macOS Codex launch and resume against a local fixture service |
| `cargo xtask test-installed-agents --agent pi --release <version> --node <path> --package-root <path>` | Pinned arm64 macOS Pi startup, loopback model turn, and authenticated lifecycle hooks in an owned PTY |
| `cargo xtask test-live-agents [--agent <id>]` | Explicit real-provider suite with dedicated credentials |
| `cargo xtask test-public-sites` | Public-network browser checks, separate from hermetic tests |
| `cargo xtask coverage` | Instrumented core/protocol/service tests and LLVM coverage reports |
| `cargo xtask test-mobile` | UniFFI integration, simulator build and native mobile tests |
| `cargo xtask perf` | Release-build correctness/resource workloads and retained artifacts |
| `cargo xtask package --target <target>` | Native engine/desktop staging, assets, integrity metadata and package smoke checks |


The implemented `cargo xtask test` first builds the headless engine and CLI with
the explicit `cate-test-fixture` ID (also used for the workspace tests), resolves
their executables from Cargo's JSON artifact output, then injects
`CATE_TEST_ENGINE` and `CATE_TEST_CLI` into the workspace tests. It never guesses a
target/profile path or searches release
installations. The desktop process-recovery test fails if that executable is not
provided. Its ignored child test is only a subprocess dispatch entry point; the
mandatory parent explicitly executes it for each phase. Dev-only test-support
owns child handles and bounded status pipes, and kills/reaps them on teardown.
This orchestration links no engine implementation into the desktop. Running that
integration binary directly requires the current Cargo-built engine artifact to
be injected explicitly.

Enforce the crate dependency allowlist using
[`cargo metadata --format-version 1`](https://doc.rust-lang.org/cargo/commands/cargo-metadata.html).
Inspect resolved normal/build dependencies and enabled features per shipping
target, not just direct manifests. Fail if UI/browser/engine dependencies cross
the boundaries above, if test-support becomes a production dependency, or if
language-server/highlighting backends outside the selected design are enabled.
Check capability/API/settings/action/provider/panel completeness through typed
registries and contract tests. Rust module privacy enforces internal entry points.

PR CI runs formatting, clippy, compile, unit/integration and architecture checks
on macOS, Windows and Linux. Run the native/browser suite on graphical runners,
with one serialized UI slot per runner and invoke test-e2e separately from
headless tests. The macOS job also builds the mobile bridge and runs simulator
tests. An installed-provider matrix runs real CLIs against local fake endpoints
without production credentials, including on untrusted PRs. Real-provider jobs
run only in trusted scheduled/manual/release contexts with dedicated accounts;
never expose their secrets to forked PR code. Release CI covers every advertised
artifact and minimum supported OS image, runs provider contracts and native suites, verifies
all bundled viewer/worker/font assets offline, and publishes only a complete
signed release set. Keep symbol files and failure artifacts for diagnosis.

Use [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) in a separate nightly
job for framed input, document operations, path normalization and provider parsers.
Store minimized reproducers as regression fixtures. Performance jobs use release
builds on controlled hardware and do not replace correctness tests.

## Development infrastructure

All commands below are specified implementation work in xtask; they do not exist
in the current TypeScript checkout. Keep local commands and CI on the same task
implementations, with target/feature overrides passed explicitly.

### Setup, build and iteration

`cargo xtask doctor` checks the pinned Rust toolchain, rustfmt, clippy, native
compiler/linker, platform SDKs, Git, browser build dependencies and graphical
runner permissions. On macOS it also checks Xcode, XcodeGen and iOS targets.
Report exact missing prerequisites. `cargo xtask setup` fetches the locked Cargo
sources and verified bundled assets and prepares local build directories. Normal
native development and application runtime do not need Node. Provider CLIs retain
their own dependencies; deliberate viewer/diagram asset refresh can use the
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

`build` and `build-engine` accept `--dependency-inventory`. This mode uses the
host target unless `--target` specifies another target. On success it emits JSON
with the profile, build identity, Cargo.lock digest and exact package IDs from
Cargo's compiler artifact messages, joined to their declared license metadata.
The inventory includes packages used by build tools and cached compilation
units reported by Cargo. It provides input to dependency notice review.

`--dependency-notices` emits a text file on standard output using the same
observed build graph, lock digest and build identity. It collects notices from
each observed Cargo package, the Cate workspace license, and the pinned Fiat
Crypto and SQLite notices. Hexane's published archive omits its license file, so
the collector uses the upstream notice pinned in the source review at
`reports/text-replica-dependency-inventory.json`. The build fails if an
observed package is missing notice text or a retained notice fails its digest
check. The inventory and notice flags each select one output format. The
engine notice report includes the hashes of both Cargo-built executables and
is a required input to release archive assembly. GPUI source distribution and
desktop release packaging remain pending.

`cargo xtask assemble-desktop` accepts an optional `--pdf-stage` from the
pinned PDF.js asset builder. It verifies and embeds the stage under
`Contents/Resources/pdf`, including the provenance manifest and notices,
before publishing the unsigned bundle. The stage includes the original
Liberation source archive and the Debian source archive and copyright notice
for the packaged fonts. Those source files remain outside the viewer's servable
resources. The receipt records the asset count and overlay digest.
`cargo xtask assets --check-pdf` verifies the embedded stage. Native PDF rendering
still follows the separate Servo gate.

The Unix `dev --headless --fresh` mode launches the real local engine in a
new disposable workspace. The foreground supervisor owns the child handle,
publishes a private run manifest containing the executable, paths, PID and
verified readiness, and listens on a private stop socket. The control request
is scoped to that run. Stop signals the supervisor's unreaped child for an
ordered shutdown and confirms its exit. Cleanup requires the exclusive run
lock and a recorded clean exit. The macOS `dev --native --fresh` mode builds and
ad-hoc signs a desktop in the run directory. The desktop opens the disposable
workspace and confirms its readiness through an owned pipe. That pipe requests
an ordered desktop quit before engine shutdown. Closing the desktop also
retires the owned engine. Add `--watch` on macOS to watch desktop sources,
coalesce changes, and build and sign a replacement before requesting a restart.
Pending editor operations and unsaved drafts defer that request. A build error
leaves the current desktop running. If the replacement fails readiness, the
supervisor relaunches the previous signed app. Successful restart and rollback
reuse the running workspace engine and the same isolated data roots.
`scripts/test-native-watch-draft.py` exercises this path on an unlocked Mac
with an isolated prepared Cargo cache. It uses a private checkout to confirm
the signed replacement waits for a real edit to be saved before it restarts.

Use the selected notify library for the watch loop. Rebuild changed crates and
restart the dev desktop after flushing client state. Rust code changes use
rebuild/restart, not a web hot-reload layer. Engine/browser restarts are explicit
operations; surface running work and dirty state before a destructive restart.
Record executable paths, build IDs, data roots and owned process handles in each
dev run manifest. Cleanup never scans for and kills unrelated Cate installations.

Development device/runtime data lives under a checkout-specific ignored
`target/dev/` root, separate from release user data. Test runs get unique roots
and local endpoints. Resolve all roots through injected data-path configuration;
no test relies on changing the parent process's HOME or a developer's accounts.
SSH/WSL tests use disposable host accounts/containers and their own install roots.

Use LLDB on macOS/Linux and the native Windows debugger with symbol-bearing dev
builds. Preserve stack traces and structured tracing spans with process/resource
IDs. Dev profiling uses the same counters as the performance suite; do not infer
page freshness from canvas FPS alone. Browser inspection is an explicitly enabled
local developer facility, separate from the external page API and disabled in
shipping builds. No GPUI automation depends on CDP.

### Assets, generated files and repository hygiene

Pin versions, source URLs, integrity digests and license notices for PDF.js,
Mermaid, MathJax, syntax definitions, icons, fonts and bundled skills. Check all
viewer workers, decoders and fonts offline. Asset refresh is a deliberate
reviewed change; neither setup nor a normal build downloads an unpinned latest
asset. Build generated files into target/staging directories instead of modifying
source during ordinary builds. Generate platform icons and UniFFI bindings through
xtask and verify reproducibility in CI.

The asset manifest uses schema 2: every retained asset records a checkout-relative
path, HTTPS source, SHA-256, license expression, license-file path and license-file
SHA-256. Verification checks both contents and confines both paths to the checkout.
Partial source inventories retain explicit pending groups; they cannot satisfy the
release-completeness gate. Source SVGs and notices are retained inputs, while
rasterizations, generated bindings and platform icon outputs belong under target.

Keep root workspace dependency definitions, Cargo.lock, tool versions, target
configuration and enabled feature sets under version control. `cargo xtask check`
runs rustfmt, clippy, architecture checks and
[cargo-deny](https://github.com/EmbarkStudios/cargo-deny) for advisories, licenses,
banned packages and source policy. Advisory and source checks cover the whole
lock graph; license and duplicate-version checks run separately for every target
in `config/release.json`, plus the host and any explicitly selected build target.
This preserves the deny rules while separating mutually exclusive platform
branches. Release packaging and native target verification remain pending.
Use a dated advisory database snapshot and
record its revision; an unavailable advisory fetch is a visible check failure,
not a clean security report. Review lockfile updates per target and include native
and bundled asset licenses in the distribution inventory.

Ignore target/, reports/, package staging, local signing configuration and
fixture/dev state. Retain source fixtures, golden references and minimized fuzz
cases in Git. Keep secrets in developer-local protected configuration or CI secret
stores. Logs, reports and archives must not contain real tokens or account files.

Keep README, contributor instructions and AGENTS.md aligned with the Cargo
workspace, canonical architecture, development commands and test gates. Add the
platform setup/debugging runbooks and a failure-artifact guide with the first
working scaffold. Architecture stays independent of tool invocation details;
these implementation commands and generated CLI/API references are the developer
reference. Changes to schemas or behavior update their owner, tests and docs
together.

### CI and release automation

Use required workflows for core checks, installed-agent contracts, native/browser
E2E, mobile, packaging, skills-index maintenance and release publication. Pin
workflow action revisions and tool versions. Cache Cargo sources and build output
by OS, architecture, toolchain, lockfile and selected feature set; never cache
signing identities, test homes or credentials. Cancel superseded PR jobs, use
explicit concurrency groups for graphical/signing work and bound every job.

Keep console output, per-suite machine-readable summaries/JUnit results,
crash/process logs and native failure screenshots under reports/. Publish failure
artifacts even after assertions fail, with bounded retention. A test failure
remains failed; repeat/soak jobs record each attempt instead of hiding flakes.

The installed-agent matrix comes from the provider registry, with a versioned
CLI installation manifest. Scheduled jobs additionally test new upstream CLI
versions against the same contracts and propose a manifest update. Keep native
CLI inspection/auth/hook coverage without paid-provider traffic in ordinary CI.
The skills-index schedule rebuilds the index and opens a reviewable update PR;
it never writes directly to protected release branches.
First-party sources with commit pins are read from the declared Git tree and
blob objects in the supplied checkout. Local working tree changes are outside
that snapshot. Failed discovery preserves the published index.

`cargo xtask test-update` serves a loopback-only feed signed with fixture keys.
It exercises check/download/stage/restart, corrupt artifacts, wrong build IDs,
busy/shared refusals and failed reconnects. Test key trust and feed overrides are
compiled only into test executables. The release updater uses production signing
trust and rejects fixture keys. Actual bundle replacement is tested with two
packaged builds; a successful dummy download is not an installation test.

Root Cargo workspace metadata owns the product version. The protocol crate owns
the compatibility integer. Compute build identity from source revision/content,
Cargo.lock and bundled asset manifests. Generate executable metadata, engine BUILD
files and update manifests from these values. Update CHANGELOG.md with the version,
date and user-facing changes before version bumps or release tags.

macOS packaging uses codesign, notarization and stapling, with provisioning and
browser-passkey entitlements verified on the final app and helper processes.
Windows packaging produces a signed WiX MSI and verifies executable signatures.
Linux packaging produces native packages and a portable archive, checks linked
library/ABI requirements and runs the headless payload on its advertised minimum
host image. Native packaging/signing tools are pinned build prerequisites.

Release CI first builds and verifies every engine artifact, then bundles those
same bytes in desktop packages. Publish signed manifests, artifacts, checksums,
license/dependency inventories and symbol files as one completed release set.
Keep development, beta and stable feeds separate. The desktop feed entry binds its
channel and target to the build, product version, wire compatibility, archive
URLs and SHA-256 digest of the exact detached archive manifest. The desktop
verifies the feed with configured release trust before fetching archive assets
and checks the same binding when reusing a cached archive. Automatic selection
checks version ordering against the durable device selection under its lock.
Release tooling prepares the feed for offline signing after validating the
archive layout, pinned contents and native executable identities. The
post-signing verification command checks the feed's channel and binds it to
the signed archive before release publication.

Mac app activation can also use a signed entry for an already staged bundle.
`desktop-app-update prepare-feed` verifies both native app signatures and
targets before printing the channel, target and exact code directory hashes.
The detached Ed25519 signature covers the ASCII domain `cate-desktop-app-feed-v1`
followed by a zero byte and the exact manifest bytes. `activate-feed` takes the
selected channel, manifest, signature and pinned feed key, then uses the normal
journal, readiness and rollback path under the installation lock. Engine
release trust is supplied separately.

`desktop-app-update archive <signed-app> <new.tar.gz>` produces the
archive from the signed bundle. It publishes the finished archive without
replacing an existing file after the native bundle and extraction checks.
`prepare-feed` verifies the archive and includes its HTTPS URL, byte
length and SHA-256 digest in the entry for offline signing. `stage-feed`
downloads that archive through native curl with HTTPS-only redirects and
verifies its exact bytes before extraction. The gzip-compressed tar contains
regular files and directories under `Cate.app`, with directories before their
children. The updater verifies the extracted app's native signature,
code hash and target before a same-volume no-replace publication to
`Cate-next.app`. Automatic delivery and production release-trust configuration
remain pending.

`fetch-feed <channel> <manifest-url> <signature-url> <feed-key> <new-directory>`
retrieves the bounded signed records through the same HTTPS policy. It checks
the chosen channel and target before atomically publishing `feed.json` and
`feed.sig` without replacing an existing directory. `stage-feed` and
`activate-feed` read those exact records. The update fixture serves them over
loopback TLS with a private certificate and release key.

`discover-and-stage <root> <channel> <manifest-url> <signature-url> <feed-key>
<new-directory>` runs discovery and staging in a single updater invocation.
It publishes the verified feed records before fetching the archive. An archive
failure preserves those records for an explicit `stage-feed` retry. Staging
can run while Cate holds its running lease. Activation uses the saved records
after the running app exits.

The macOS update port in `cate-foundation` takes a release channel, pinned feed
key, explicit URLs, and injected paths. Only the signature-verification path
can construct a verified feed, and staging consumes that verified object.
Packaging commands use the same port and print its outcome. The desktop
application owns update scheduling and presentation.
For an owner-managed macOS installation, startup reads the optional private
`app-update.json` under the injected desktop data root. Its fields are
`channel`, `manifestUrl`, `signatureUrl`, and `feedKey`. The URLs use
HTTPS and `feedKey` names the pinned release public key.
Verified records are retained per installed product version. When staging
finishes, Welcome offers an explicit Restart to Update action. The app quits
the window and drains the workspace worker, releases its running bundle lease,
and then activates the exact staged feed through the existing readiness and
rollback transaction.
If a staged pair fails the restart recheck, Welcome offers Retry Update.
The updater repairs the stage from the retained signed receipt while the
installed app stays open. An occupied unverified stage is preserved. A
successful retry restores the Restart to Update action for that same receipt.
After a rollback, discovery uses a new record slot keyed by the failed
candidate's code hash. Keep the original signed records. Publish a fresh
record pair only after checking that the signed transition applies to the
installed app and has not already completed. An old feed or a mismatched
signature leaves the new slot available for the next check. A verified feed
survives an interrupted archive transfer and can be retried after app restart.
Welcome reads the completed rollback journal while holding the running lease.
If the installed bundle still has the restored directory identity, it shows
the rollback outcome while discovery continues. This observation works while
the relaunching updater owns the transaction lock.
The new desktop's initial discovery waits for a briefly busy transaction lock
inside its existing check deadline. It continues the same scheduled check once
the relaunching updater releases the lock.
Candidate and rollback launches clear the environment and restore the
explicit desktop paths for bundles, legacy assets, and SSH configuration
alongside the required device, engine, and release key paths.

New signed app feed entries bind the installed and candidate
`CFBundleShortVersionString` values as well as their code hashes. Automated
staging requires a strictly increasing SemVer release transition. It checks the
signed installed version before downloading and the candidate's signed version
before publication. Activation checks the same claims against the verified
pair. Older hash-only signed entries remain available to explicit staging
and activation commands.

For a later online release, the updater first verifies the new archive and
the current installed bundle. It then preserves the completed transaction's
inactive bundle under a name derived from the previous and candidate code
hashes. The move requires the recorded directory identity and a vacant
destination. A separate staged-slot lease protects any app running there
while the installed app continues to hold the installation-wide lease.
The completed journal still resolves the same pair after this
move, so a retry can publish the new candidate if staging was interrupted
between the two no-replace renames. A foreign staged bundle or occupied
retention path is preserved.

Preserve immutable installs,
in-use build protection, failed-update recovery and shared/busy guards. Build the
mobile core/XCFramework before generating the native Xcode project and running
Xcode tests; the mobile app and notification extension share only their declared
Keychain entitlement and generated core interface.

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
responsiveness. Rust alone does not establish that outcome.

- Set explicit limits for queues, scrollback, conversations, diffs, images and textures.
- Avoid periodic work when no subscriber or active resource needs it.
- Load optional engines, renderers and parsers when used.
- Measure the desktop, workspace engines and browser children together.
- Track frame presentation, input latency, terminal backlog, memory, GPU resources and idle wakeups.
- Verify that repeated open and close cycles release resources.

Compare release builds on identical workloads: empty and multiple workspaces,
24 and 48 mixed panels, busy terminals, large text files, long conversations,
large reviews, cold browser navigation, idle, wake and reconnect.

At 120 Hz, rendering work must fit within an 8.3 ms frame budget. Lower CPU
caused by delayed terminal output or stale browser frames is not a performance
win. Establish memory budgets from the first prototypes rather than promising
unmeasured savings.

`cargo xtask perf --terminal-screen` runs the existing screen projection
workload in the release profile. It verifies frame equality and acknowledgement
for redraw, echo, and scroll with both screen encodings. The report records
elapsed time and payload bytes for the parser, frame conversion, publisher,
codec, and client projection, including frame verification. Native PTY,
transport, rendering, and total process memory have separate workloads.

`cargo xtask perf --terminal-pty` times the admitted eight-view fixture in
the release profile. It uses a private native PTY and local socket, and
records the elapsed time to open all eight views alongside a file read,
observe a resize, close the views, and reconnect after discarding pending
view work. Each measurement comes from the fixture's validated lifecycle.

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
to the new application. Do not build migration layers or maintain two
production implementations behind feature flags.

### Parallel workstreams

The implementation order governs integration and release. The workstreams
below can implement and verify their respective components concurrently.
Each changes its own modules and fixtures. The integration owner lands shared
protocol changes, compatibility bumps, dependency pins, and composition.

#### Independent assignments and verification

These assignments start on existing contracts. Each owner can submit
implementation and focused evidence independently. The [setup status](setup-status.md)
records the latest verification.

| Assignment | Owned scope and first test | Native or integration dependency |
| --- | --- | --- |
| iOS relation creation and editing | Extend the mobile workspace bridge and iOS Relations controls with the existing document operations. In the installed Direct fixture, a second client observes the exact new relation and its later kind or label edit. Duplicate pairs and stale actions are refused. | Run the default and Worktrees fixture modes in the Simulator through the Mac build queue. |
| Desktop collaborative editing | Extend the signed editor probe to open one file in two signed Desktop clients. The second client joins the first through authenticated loopback Direct with its own data and engine roots. Exercise convergence, a delayed local edit, and continued saving after one client closes. | Compile the probe locally and use the unlocked macOS console. Multiple windows in a single Desktop process also require native window composition with distinct navigation and view sessions. |
| OpenCode queue withdrawal | Own the installed OpenCode attachment fixture. Queue two captured files behind a held loopback model reply, withdraw one, and verify that the model receives only the remaining prompt and its captured bytes. Check cleanup and stored transcript contents. | Use the pinned OpenCode 1.19.3 executable, a private PTY, and the installed-provider test gate. |
| Servo Fontconfig dependency | Test an isolated alignment of `fontconfig-parser` to the `roxmltree` version already used by Usvg. Verify representative Fontconfig files and compare the locked Linux and iOS dependency findings. | Compose and audit the candidate separately. A real frame still depends on the eligible renderer graph, including disposition of the Servo license. |
| Windows private IPC | Own the native pipe workflow and its evidence. Run the existing suite on native x86-64 Windows and replay the retained JSON and test executable against the exact checkout. | The native result is required before shipping transport integration. |
| Linux engine archive | Own the signed archive workflow. Run install, tamper rejection, forced exit, and recovery on native x86-64 Ubuntu with a disposable signing key. Replay the report and record the measured GNU loader floor. | Run schema 8 on the declared Ubuntu 24.04 and glibc 2.39 baseline, then verify the report against the exact checkout. [Baseline configuration](../config/linux-engine-archive.json) |
| Legacy coverage | Verify declarations against the pinned legacy source and map exact scenarios to named passing tests as each owner produces evidence. Run `cargo xtask inventory`. | One owner updates the inventory and retains unresolved entries. |

Run source work and lightweight verifiers concurrently. On the shared Mac,
queue heavy Cargo and Xcode jobs through one bounded queue and signed
graphical tests through one console queue. Each test run uses private state.
Retain reports and remove completed intermediate caches. Send the exact
source to the Windows and Linux runners before their workflows can run.

The in-process multi-window integration needs window-keyed navigation and
editor view generations. A workspace owner sequences buffer commands and
publishes confirmed updates to each view. A closed window retires its view
while the other view continues through the same buffer.

#### System ownership

| Workstream | Independent implementation and verification | Integration checkpoint |
| --- | --- | --- |
| Desktop window and canvas | Keep GPUI dependency alignment and signing with the desktop owner. Exercise canvas placement, focus, and panel lifecycle against recorded workspace snapshots. Run AppDriver against the real window on an unlocked Mac. | Desktop workspace composition and signed native test entry point |
| Repository and review | Test checkout registration, mutations, and reconciliation against temporary Git repositories. Build review row selection and navigation against recorded changed-file and diff responses. | Checkout identity and revision contract, then native view actions |
| Files and editing | Exercise file-watch coalescing and missed-event reconciliation in temporary roots. Drive editor conflicts and reconnect through two buffer clients. | Shared invalidation for files, editors, and repository consumers |
| Agents and skills | Exercise provider adapters and transcript resume with deterministic subprocess fixtures. Verify skill publication and uninstall in isolated provider folders. | Engine session routing, installed CLI contracts, and provider settings |
| Browser and document host | Exercise browser lifecycle, input, and PDF viewing in the isolated browser host with local fixtures. | Native surface placement, input routing, and lifecycle in the desktop window |
| Transport and discovery | Run the shared workspace RPC contract over loopback direct and relay transports with isolated device state. Verify native discovery through the platform adapter. | Desktop and mobile pairing, revocation, and reconnect through their normal entry points |
| Mobile client | Exercise Swift bindings, workspace state, and navigation against shared client fixtures in the iOS simulator. | Real device input, browser and terminal surfaces, and push delivery |
| Packaging and updates | Exercise two-build install and rollback using signed fixture artifacts and isolated installation roots. | Distribution packaging and signing for each advertised target |

The viewport projection, shared lazy review session, and open-buffer disk
reconciliation supplied stable interfaces for the following implementation
slices. Use `docs/setup-status.md` for their current verification status.

| Slice | Agent ownership | Independent verification |
| --- | --- | --- |
| Agent Review panel | New desktop view module consuming the attributed agent edit history and shared diff row projection. Start with terminal source selection and lazy diff display. | Exercise closed sources, empty source results, rename paths, stale replies, and bounded row windows. |
| Editor panel | New desktop view module consuming the existing editor connection. Start with loading, editing, saving, and conflict state for an existing file. | Exercise loading and conflict states with typed fixtures. Use the engine `text_buffers` and desktop `document_session` suites for real temporary files and client convergence. |
| File browsing and search | New desktop view module over existing directory paging and incremental workspace search. | Test stale pages, query replacement, and cancellation with the shared client fixtures. Connect result selection to the editor at integration. |
| Repository invalidation | Engine repository monitor and its tests. Use filesystem events to invalidate existing watched-checkout state. | Create temporary Git repositories and exercise bursts, missed events, and polling fallback through the existing monitor interface. A linked checkout follows bounded symbolic HEAD chains through its own private refs and the shared refs. |
| Browser host lifecycle | `cate-browser` process tests and private host code. | Start actual child processes against an isolated profile and verify contention, pipe EOF, and reacquisition. Production rendering waits for a Servo dependency graph that passes the pinned audit and a verified offscreen frame. |
| Provider contracts and skills | Provider-specific adapters and fixtures, or a separate read-only skills catalog view over the existing client. | Exercise resume and live transcript cases with deterministic subprocesses. Verify skill catalog and preview from isolated fixtures. Gate installed-provider claims on pinned binaries and isolated provider state. |
| Terminal interaction | A desktop terminal input or selection module and its fixture tests. | Exercise coordinates, scroll, and selection against shared screen fixtures and the existing terminal mouse and text contracts. Run the signed native PTY and interaction checks at integration. |
| Mobile navigation | `cate-mobile` workspace and navigation state over the shared client. | Exercise snapshot changes, navigation, and cancellation with shared fixtures. Coordinate UniFFI pins before the generated-binding simulator smoke. Real device surfaces and push have separate gates. |
| Transport and discovery | Shared stream/RPC conformance fixtures or platform discovery fixtures in `cate-transport`. | Run the negotiated RPC contract over loopback. Exercise discovery with isolated device state. Gate admitted network sessions on identity and invitation policy, including expiry, replay protection, and revocation. |
| Update recovery | Isolated signed two-build update fixtures in the release tests. | Verify interrupted installation, live leases, and rollback without distribution credentials. Use distribution signing and native installation at release integration. |
| State durability | Foundation JSON store tests using private roots and a subprocess. | Interrupt publication around the commit boundary and verify the surviving record and strict recovery behavior. Run power-loss and platform durability gates separately. |
| CLI and legacy coverage | CLI command tests against existing caller methods, and a separate inventory owner receiving mappings from each domain owner. | Check exit status and JSON against an isolated runtime. Run `cargo xtask inventory` and keep unproven scenarios pending. |

Directory subscriptions, worktree adoption, and browser Downloads proceeded
concurrently while the desktop owner completed the signed editor and terminal
gates. The following work can continue in separate modules.

| Assignment | Module ownership | First acceptance gate |
| --- | --- | --- |
| Directory subscriptions | Engine file RPC and workspace file event handling | Socket fixtures cover the cursor race. The signed Files gate confirms Page 2 returns to a fresh Page 1 after an external create. |
| Worktree lifecycle | Desktop Repository, document owner and engine repository service | Use the verified binding reservation when admitting removal. Complete panel-close policy and archive retention using the reversible quarantine fixture. |
| Browser Downloads | Desktop browser view and native save adapter | The signed fixture cancels after a real transfer stages its first chunk, observes cleanup, and retries successfully. The Servo host can proceed independently. |
| Agent Review grouping | Agent edit evidence and desktop Review projection | Bind recorded edits to verified commit or captured PR associations. Verify grouping with retained history independently of the live checkout. |
| Installed provider contracts | Provider-specific fixtures and development-only test support | Use the verified Codex 0.156.1 synthetic turn to extend the installed matrix to additional supported CLI versions and providers. Keep live-account acceptance separate. |
| Direct network transport | Transport network and peer identity modules | Exercise authenticated RPC over loopback, including rejected identity and replay, then integrate durable pairing and relay. |
| Browser renderer | Isolated browser host | Pass the pinned dependency audit and capture a real offscreen frame from a loopback page before desktop surface integration. |
| iOS integration | Mobile bridge and Swift shell | Use the generated-binding simulator probe for navigation acceptance. Resolve binding dependency policy before shipping, then compose the Swift shell with the normal transport. |
| Native CI and legacy coverage | CI workflows, native test orchestration, and the inventory verifier | Run explicit signed native test modes on a runner with an unlocked console and the required permissions. Have domain owners supply scenario-to-test mappings and verify them through one inventory owner. |

#### Independent assignments and integration gates

Recovered drafts, skill source settings, and browser host crash recovery have
baseline native evidence in [setup status](setup-status.md). The assignments
below use those baselines or other existing contracts. Give each active
assignment a single owner and separate fixture roots.

The first batch uses these three lanes.

| Assignment | Owned surface | Independent verification and integration |
| --- | --- | --- |
| Resume Codex after runtime restart | Engine agent and terminal recovery using the committed terminal incarnation and authenticated transcript evidence. | Restart an isolated workspace with a real PTY fixture. Verify the exact resumed session and rejection after panel replacement or transcript identity changes. Integrate through the existing Resume Agent action. |
| Direct pairing invitations | Runtime invitation owner and direct transport authentication fixtures. | Use isolated host and guest keys to test expiry, single use, and rejection for the wrong key or workspace. Verify that success commits the durable approval and that revocation removes access. Desktop and mobile pairing views follow the runtime contract. |
| Native development watch | xtask development supervisor and its source-change fixtures. | Verify a source change yields one replacement after a successful build, a failed build preserves the current run, and stopping the supervisor cleans up owned processes. Signed graphical verification uses the native console. |

The next batch established installed Codex testing, verified Review commit
matches, the same-target macOS SSH picker, and signed staged app activation.
The remaining assignments have their own implementation and test boundaries.

| Assignment | Owned surface | Independent verification and integration |
| --- | --- | --- |
| Installed provider contracts | Provider-specific fixtures in `crates/cate-engine/tests/provider_contracts/` and their release pins. | Prove a second provider launch and authenticated hook under confinement. Give live-account verification its own gate. |
| Agent Review grouping | Retained evidence for captured pull request associations or linked checkout commit matches. | Use isolated Git and retained-history fixtures for valid, missing, and conflicting associations. Keep the selected diff open when its group changes. Coordinate shared API changes with the integration owner. |
| Native remote folder picker | Cross-platform acceptance over the prepared-machine workflow. | The signed macOS fixture covers creation and refresh. Verify the configured catalog and install an actual signed engine on a host with a different target. |
| Worktree archive retention | Engine archive and retention policy in `repository/worktrees/publication/removal/`. | The Git fixture covers candidate selection and preservation of archived objects. Agree on the expiry policy before implementing deletion. |
| Browser renderer | Isolated browser host and loopback renderer fixture. | Pass the pinned dependency audit, then capture a real offscreen frame before wiring desktop surfaces. The existing host crash recovery and downloads fixtures remain independently runnable. |
| iOS bindings and shell | `cate-mobile` and `ios/fixtures/uniffi`. | Test navigation and resource ownership through the existing generated-binding simulator fixture. Resolve the binding graph's license gate before shipping bindings or integrating native workspace transport. |
| Update distribution | App update discovery and delivery over the verified signed staging and activation paths. | Drive discovery, staged download and orderly app restart against an isolated feed. Production trust, signing and publication have separate gates. |
| Legacy scenario coverage | One owner updates `fixtures/coverage/workflows.json` and the inventory verifier. Domain owners supply verified scenario mappings. | Extract individual scenarios with their source identity and validate with `cargo xtask inventory`. Keep any scenario without replacement evidence pending. |

#### Parallel assignments for the remaining rewrite

These assignments can start from the existing contracts. Give each an owner
for implementation and evidence, and record the result in setup status when
the stated gate passes.

| Assignment | Owned surface | Independent acceptance | Integration dependency |
| --- | --- | --- | --- |
| Cate Connect deployment and pairing | Deployed service contract and native pairing controls | Pair a device from the signed desktop, persist the resulting pins and scope, and reconnect through Direct or a service-issued relay. | Coordinate the separate service deployment and native runners. |
| Additional installed provider contracts | Provider-specific fixtures under `crates/cate-engine/tests/provider_contracts` | Use a pinned CLI and isolated provider state to verify turn start, interruption and transcript recovery. Use the verified Pi and Codex fixtures as references. | Coordinate changes to shared queue and PTY code if a provider fixture exposes a runtime defect. |
| Browser renderer | `cate-browser` host and renderer probe | Pass the pinned dependency audit and render a loopback page to a real offscreen frame. | An accepted Servo graph precedes native surfaces and PDF integration |
| iOS binding policy and integration | `cate-mobile` and `ios/fixtures/uniffi` | Pass the existing generator, simulator and iOS device dependency policy checks, then rerun generated-binding navigation and handle cleanup on the simulator. | An eligible binding graph precedes shipping. Normal transport and physical-device acceptance follow separately. |
| Windows local endpoint | Windows named-pipe adapter and its platform fixture | On a Windows runner, acquire a private endpoint, reject a competing owner, and prove that process exit releases the resource. | Shared workspace startup, caller admission, and recovery integrate through the local transport interface |
| Signed desktop update restart | Private desktop updater owner and `xtask` packaged update fixtures | Drive Welcome's Restart to Update action in a signed app against an isolated HTTPS feed. Confirm the app drains its worker, releases its lease, and reaches readiness in the replacement. | Requires an active macOS console. Production trust, signing, and publication have separate gates. |
| Legacy scenario coverage | Inventory and source-to-test mappings | Map proven scenarios to exact Rust tests and run `cargo xtask inventory`. Keep scenarios pending when replacement evidence is missing. | Domain owners supply evidence. The inventory owner reconciles shared mappings. |

#### Notifications, usage, and Skills catalog

These assignments use separate modules and fixtures. Queue their Cargo
checks through one bounded build queue.

| Assignment | Module ownership | Independent acceptance | Follow-on integration |
| --- | --- | --- | --- |
| Notification delivery | Client notification policy and desktop activity requests, preferences, and shell view | Controlled clock, activity request, and desktop view fixtures cover debounce, admitted terminal identity, and cancellation across reconnections. | Verify notification presentation on the native console and add other authoritative alert types. |
| Agent usage aggregation | Engine aggregation, trusted historical and live usage RPCs, and desktop views | An admitted socket fixture covers historical totals, calendar boundaries, continuation, and verified worktree scope. A real PTY fixture exercises live admission and refresh. | Admit additional providers, add price and limit views, and verify the desktop on-screen. |
| Skills catalog | Desktop catalog session, view, and separate read and mutation owners | Fixtures cover search, paging, preview closure, and recovery of managed inventory after runtime restart. | Verify controls and preview on the native console and exercise an actual external download. |

The `xtask` inventory verifier requires evidence from declared tests or
registered native fixtures. The offline Skills builder takes source
declarations and candidate snapshots through `cargo xtask skills-index`.
Its output uses the runtime catalog schema. Feed discovery and publication
have separate credentials and CI gates.

Interrupted state publication and captured PR attribution have passing
fixtures in [setup status](setup-status.md). Installed Claude Code cancels
the held inference in its PTY fixture. After a streamed answer, its
transcript interrupt marker ends the turn and advances the queue (see
[Claude Code interrupts](#claude-code-interrupts)). Escape before any answer
writes no marker, so the queue stays held.

The Windows named-pipe probe, Servo renderer, and iOS binding-policy and
simulator work can run independently on their respective runners. The signed
macOS Welcome restart needs the graphical console. A single inventory owner
can map passing scenario evidence as it arrives. When a lane needs shared RPC
or desktop composition changes, agree on the interface with the integration
owner while the rest of the lane proceeds against isolated fixtures.

Terminal Find keyboard interaction, registered-source skill adoption, and
catalog mirror catch-up on trusted startup, Cate worktree operations, and live
external Git changes have passing fixtures recorded in [setup status](setup-status.md).
The headless desktop Direct and relay fixture, pinned Pi startup and resume,
and the legacy inventory can be exercised independently. The Pi gate validates
the real Cate CLI relay belongs to the owned terminal. Live-account checks have
their own acceptance gate.

Run Servo dependency work and the iOS simulator on separate suitable
runners when available. Their builds and platform gates do not depend on
each other. Coordinate desktop workflows that share shell composition or
native probe files before integrating them.

#### Editor saves, cache scheduling, and provider evidence

Editor saves, engine cache scheduling, and legacy scenario coverage formed a
shared Mac batch with separate owners and fixture roots. Claude's cancellation
signal can be investigated independently of those workflows.

| Assignment | Owned surface | Acceptance before integration |
| --- | --- | --- |
| Save As into a missing subdirectory | Engine text buffer saves and private-root fixtures | Verify a confined destination is created, a competing path is preserved, and retries after interruption recover the same destination. Extend the interrupted Save As tests in `text_buffers/saves.rs`. Agree on the create-parents intent before changing the wire or desktop controls. |
| Engine cache pruning schedule | Desktop scheduler around the existing engine pin and pruning APIs | Use a controlled clock and a private signed cache to verify when pruning runs and that the selected build, pinned builds, and live leases stay protected. Wire the scheduler into application startup after the owner passes its fixtures. |
| Legacy scenario coverage | `fixtures/coverage/workflows.json` and the inventory verifier | Extract scenarios with their source identities and map them to exact passing Rust tests or registered native fixtures. Run `cargo xtask inventory` and leave scenarios with missing evidence pending. |
| Claude queue after Escape | Installed Claude provider fixture | Use the pinned Claude CLI, an isolated PTY, and a held loopback model request to determine whether cancellation produces an authoritative completion event. Change the shared queue only after the fixture can verify that event. |

The following assignments can run alongside those lanes on suitable runners.

| Assignment | Runner and acceptance | Integration checkpoint |
| --- | --- | --- |
| Windows local IPC | Run `python fixtures/windows-local-pipe/run.py` on native x86_64 Windows. Verify private ACLs, exclusive ownership, abandoned-client recovery, and reacquisition after owner exit. | The existing target check and Clippy evidence precede native acceptance. Integrate the eligible adapter into the local transport and startup path after the native gate. |
| Servo renderer | Use an isolated browser runner to pass the pinned dependency audit and capture an offscreen frame from a local page. The existing browser process fixture covers host lifecycle separately. | An eligible Servo graph and rendered frame precede desktop surface and PDF integration. |
| iOS bindings | On an Apple Silicon runner with Xcode, run `ios/fixtures/uniffi/run.sh --candidate-policy` and verify generated-binding navigation and handle release in the simulator with the eligible graph. | Binding policy and native linking precede shipping the Swift shell and its workspace transport integration. |
| macOS native acceptance | Extend the signed two-build update fixture to press Welcome's Restart to Update and observe worker drain, lease release, and replacement readiness. The signed Files probe verified plain-fence clipboard bytes and vertical Markdown preview scrolling. [Signed Files result](../reports/native-window/run-ffc7b2d142ad7c17/desktop-files.err) | Use the unlocked Mac for graphical gates. The updater's existing signed recovery fixture covers rollback. |

Keep one integration owner for `native_ui/{mod,worker,canvas}.rs`, `reconnect.rs`,
shared RPC dispatch, compatibility versions, dependency pins, fixture roots, and
native test entry points. Coordinate changes to the same integration fixture with
that owner even when its individual tests exercise different domains.
Agents can develop leaf modules and fixtures concurrently. Give fixture runs
separate data roots and endpoints. On the shared Mac, queue heavy Cargo builds
with bounded job counts and reuse an isolated build cache until verification
finishes, then clean that cache. If two assignments touch the same crate, use
separate checkouts from a verified base or coordinate when each change enters
the shared build. Run graphical automation serially on the native console. The full
`cargo xtask test` and `setup` use checkout-local scratch and advisory paths.
Serialize full test invocations within a checkout and finish setup before
running checks, or give each runner a separate checkout.

#### Current parallel work

Assign each row to an owner. The first verification uses the lane’s own
fixtures and can run before shared client or application wiring lands.

This batch progressed alongside desktop Files. The Kiro PTY, admitted IPv6
session, and iOS installed panel fixtures pass. Windows and Linux can run on
separate native runners when available. Inventory extraction can proceed
while those tests run. [Setup status](setup-status.md)

| Assignment | Owned code and first test | Integration gate |
| --- | --- | --- |
| Kiro transcript discovery | `cate-engine/src/workspace/trust/processes/conversation/kiro.rs` and its trusted-process fixture. Cover a missing canonical bucket, one verified match, ambiguous matches, and aliases. Run `cargo test --locked -p cate-engine --test trusted_processes kiro_conversation_binds_workspace_metadata_and_streams_visible_replies -- --exact`. | Keep the scan bounded. Require metadata matching both the canonical workspace and the authenticated session. |
| Admitted IPv6 loopback | `cate-engine/tests/direct_runtime/tunnel.rs`. Add a local admitted fixture listening only on IPv6 loopback and verify the bytes, half-close, single-use ticket, and control disconnect. Run `cargo test --locked -p cate-engine --test direct_runtime tunnel::` on a network-enabled runner. | The existing tunnel contract suffices. Browser request routing waits for an eligible renderer. |
| iOS workspace panel presentation | `cate-mobile/bindings/workspace_bridge.rs` and `ios/App/DirectWorkspaceController.swift`. Expose panel identity and kind from the confirmed document through the current attachment and render a read-only list in the Swift shell. Use `WorkspaceControlFixture.swift` to reject retired attachments. In `DirectAppFixture.swift`, use a second admitted client to confirm that a panel change reaches the visible list. | The existing workspace synchronization contract supplies the state. Native rendering, input, physical-device acceptance, and shipping binding policy have separate gates. |
| Platform release acceptance | Separate owners run the Windows private-pipe fixture and the Linux signed-engine archive workflow on their native x86_64 runners. Retain the native evidence and replay it with the checked-in verifiers. | Windows runtime wiring follows native pipe acceptance. Linux publication needs a declared minimum ABI and a pass on that baseline. |
| Legacy scenario inventory | `fixtures/coverage/workflows.json` and its verifier. Extract source identities while domain owners supply passing test references. Run `cargo xtask inventory`. | Keep every unproven scenario pending. One owner updates the inventory. |

Queue Browser Library and Files acceptance on the Mac console once available.
Keep iOS simulator fixtures, installed-provider investigations, and the Servo
build assigned independently. Servo needs a policy-eligible graph and an
offscreen frame before desktop surface integration. Claude queue advancement
after Escape before any answer still has no provider completion event.

The iOS panel list opens a read-only PTY viewport through the shared terminal
catalog and screen cursor on the selected attachment. The installed Simulator
fixture delivers two distinct outputs and retires the view when its panel is
removed. Separate native controls submit committed text or terminal keys using
the exact displayed cursor and the ordered input lane. The installed fixture
verifies UTF-8 text and a separate carriage return. Older, Newer, and Return
Live use the shared bounded viewport. The Simulator fixture checks retained
output, input gating during history, and exact input after returning live.
UIKit lays out wide PTY rows without wrapping. Local horizontal panning
keeps its position across screen updates and clamps it when shorter rows
replace the current output. The Simulator fixture checks both behaviors
using the actual glyph bounds of a live row.
Physical-device acceptance is pending.
Codex, Claude, Kiro, OpenCode and Pi use verified metadata for the Conversation
heading and terminal panel caption. The document owner checks the live
agent scope and preserves user-set captions across restart.

Mobile terminal Find and provider caption sourcing are independent. Find uses
the shared screen search and a selected-view controller, with the native
Simulator fixture as its integration gate. Codex title lookup uses an
authenticated rollout and an isolated PTY fixture that verifies renames and
older-page cursors. The two lanes share a Cargo build queue on the Mac.

| Assignment | Owned code and fixtures | Independent verification | Integration dependency |
| --- | --- | --- | --- |
| Git monitoring | `cate-engine/src/repository/monitor.rs` and `repository/monitor/events.rs` | Use real linked Git checkouts to verify immediate reports and isolation from unrelated events. Run `cargo test --locked -p cate-engine --lib repository::monitor`. | Compatibility 157 adds live scoped watch and the desktop selector. Signed on-screen selection passes on macOS. Native backends beyond macOS have separate gates. |
| Runtime registry retention | `cate-foundation/src/workspace_registry.rs` and the engine socket recovery tests | Verify bounded lookup, locked empty-directory reclamation, and inactive staging cleanup with private runtime roots. Preserve active activity locks, populated directories, and replacement endpoints. | A policy for populated runtime directories must preserve lock identity and retained user data. Native Windows startup follows private-pipe acceptance. |
| Installed provider contracts | Provider-specific files in `cate-engine/tests/provider_contracts/` | Run one pinned provider at a time in an isolated PTY against a loopback model. For Claude, capture an authoritative post-Escape completion before advancing its queue. | Shared queue transitions need a provider completion witness. Live-account behavior has its own acceptance. |
| Terminal interaction | Desktop `terminal_keys.rs`, `terminal_pointer.rs`, `terminal_fit.rs`, and the terminal code in `canvas.rs` | Use client tests for encoding and canvas tests for focus and selection. The signed `--desktop-terminal-keyboard` and `--desktop-terminal-mouse` probes check exact PTY bytes. Use `--desktop-terminal-fit` to verify that window resizing preserves the grid until explicit Fit. | Desktop event wiring and native fixture registration go through the desktop integration owner. Native focus delivery and IME need graphical acceptance. |
| Browser Library | Desktop `native_ui/browser_session.rs`, `native_ui/browser_library.rs`, and the existing bookmark, history, and download fixtures | Run desktop state tests for concurrent operations and the admitted runtime test for opening a bookmark or history result and observing the confirmed Browser panel or tab. | Signed graphical acceptance uses the Mac console. Automatic visit and download delivery requires the live renderer. |
| Collaborative editor | `cate-engine/src/text_buffers/` and `cate-engine/tests/text_buffers.rs` | Verify external edits and drafts survive loss of the native parent watch. Exercise the confined reconciliation and file observation states through `cargo test --locked -p cate-engine --test text_buffers`. | Desktop conflict resolution and any wire changes follow the engine contract. |
| Desktop editor views | Native `editor.rs` and `editor_session.rs` and the desktop `document_session` tests | Verify two views retain separate view state while edits converge. Close one view and verify the other stays attached. Run `cargo test --locked -p cate-desktop --test document_session` before the signed Files probe. | Use the existing buffer contract for the first gate. Follow engine reconciliation for new conflict UI. |
| Document viewer assets | `fixtures/{pdf-viewer,mermaid-viewer,mathjax-viewer}/` and viewer asset staging | Reproduce the pinned bytes, audit ELK and STIX2 source lineage, and run `cargo test --locked -p cate-browser --test host_process` against the private origin. | A renderer is required for native PDF and diagram rendering. Shared asset registration goes through the asset owner. |
| Browser renderer | Isolated Servo candidates and the offscreen browser host probe | The approved Syn-aligned candidate passed advisories, bans, licenses, and sources on eight targets. The audited arm64 host rendered a 64×64 WebView frame from a loopback page and matched both color samples. [Frame evidence](../reports/rewrite-servo-release-first-frame.log) | Next, integrate desktop surface transfer and PDF rendering. |
| Workspace loopback tunnel | Runtime and transport owner for the stream, browser host owner for request routing | Test the admitted port-only stream with IPv4 and IPv6 loopback listeners. Cover half-close, bounded buffering, and disconnect. The browser owner can verify loopback classification independently of the stream. | Renderer integration needs the browser connection hook and the accepted transport. Verify redirects and WebSockets through the integrated route. |
| iOS application | `ios/App`, `ios/Cate.xcodeproj`, and `crates/cate-mobile/bindings` | Run `ios/fixtures/uniffi/run.sh --candidate-app-probe` for device and simulator linking and simulator Welcome. Supply the Direct fixture harness to share the generated bindings and simulator for pairing, authenticated folder lookup, and Keychain restoration. | Shipping needs binding approval, device signing, and physical-device acceptance. Notification delivery needs the iOS extension and a real push fixture. |
| macOS updater and native workflows | `xtask/src/desktop_bundle/update/` and the signed desktop probes | Verify signed staging and recovery in a private install. On an unlocked Mac, exercise Welcome restart, notification activation, and terminal interaction. The signed Files probe verified plain-fence Copy and vertical Markdown preview scrolling. [Signed Files result](../reports/native-window/run-ffc7b2d142ad7c17/desktop-files.err) | Distribution signing, notarization, and publication have their own gates. |
| Windows local IPC | `fixtures/windows-local-pipe/` and its workflow | Run `python fixtures/windows-local-pipe/run.py` on native x86_64 Windows and replay its evidence for private ACLs, exclusive ownership, abandoned-client recovery, and reacquisition. | Wire the adapter into transport and runtime startup after native acceptance. |
| Linux portable engine archive | `fixtures/releases/linux-engine-archive.py` and its workflow | Run `python3 -B fixtures/releases/linux-engine-archive.test.py -v` on any host for evidence replay. On native x86_64 Ubuntu, reject tampering, install the signed archive, and verify endpoint ownership, recovery after a forced exit, and clean shutdown. | Native acceptance is pending on Ubuntu 24.04 and glibc 2.39. |
| Skills index | Skills index `xtask`, maintenance fixture, and workflow | Run `cargo test --locked -p xtask skills_index` and verify a scheduled rebuild preserves the prior index after a failed crawl. | Skills publication depends on its destination and credentials. |
| Legacy coverage | `fixtures/coverage/workflows.json` and the inventory verifier | Map exact source scenarios to passing named tests or native fixtures and run `cargo xtask inventory` as each lane reports. | Scenario acceptance depends on evidence from the domain owner. |

Terminal input, browser library management, iOS saved-workspace lifecycle,
and Linux archive verification can advance in the same batch. Terminal input
and the library share the desktop build but use separate state fixtures.
The iOS lane uses the installed simulator app, an isolated Keychain item,
and a Direct fixture. The Linux lane can replay recorded evidence on any
host and run the archive lifecycle on its own Ubuntu runner.

Provider transcript parsing and confined filesystem primitives have independent
acceptance tests. Cursor transcript pages and live updates use an owned PTY and
an admitted runtime. Canonical file capture uses temporary filesystem roots,
with platform-specific permission tests on each native runner. Changes to the
primitive's public API go through the integration owner because the engine's
provider, editor, and repository services all consume it.

Installed provider contracts, viewer asset provenance, and legacy scenario
extraction are also independent. The inventory owner can extract source
scenarios while domain owners produce test evidence. Linux archive and Windows
pipe acceptance can run on their own runners. Keep Servo on a dedicated builder
and reserve the Mac console for graphical tests.

A shared Mac can host several implementation assignments at once. Queue
heavy Cargo and Xcode builds through one bounded build queue, reuse the
private cache, then remove intermediate files once verification finishes.
Use one console queue for signed macOS graphical tests. Run Windows, Linux,
Servo, and the iOS simulator concurrently when they have separate suitable
runners. Keep one integration owner for shared RPC and compatibility numbers,
composition roots, Cargo pins, and asset and native-fixture registration.

#### Parallel implementation and native acceptance queue

Use this queue across the rewrite and assign each lane its own modules,
fixtures, and test result. The current batch can develop editor disk-watch
reconciliation, offline viewer asset verification, and legacy scenario
extraction concurrently. The editor uses a real temporary file and client
views. The viewer checks pinned inputs and assembled bytes. Coverage ties
scenarios to their original source and consumes test evidence as it arrives.
These assignments can start from the current workspace contracts.

Desktop Terminal Find, iOS Terminal Find, Kiro activity, and offline PDF
assembly have separate owners and first tests. Desktop can exercise its
capacity backoff in the native binary test suite. iOS can cancel an exact
read through the installed Simulator fixture. Kiro uses a private PTY to
separate edit attribution from turn completion. The assembler can embed and
verify the pinned stage with `cargo xtask assets --check-pdf` independently
of the renderer. See [setup status](setup-status.md) for passing evidence.

| Workstream | Owned surface and independently testable result | Later acceptance |
| --- | --- | --- |
| Browser Library | `native_ui/browser_library.rs` and `native_ui/browser_session.rs` retire stale row and picker actions. Download removal confirmation and cancellation now bind to their exact prompt, even when the same download is selected again. [Focused regression](../reports/rewrite-410-browser-library-final.log) | The signed Browser Library verified cancellation, fresh confirmation, and preservation of the exported bytes. [Native result](../reports/native-window/run-805a7528ab078753/desktop-browser-library.json) |
| Automatic Browser History | The isolated Servo host distinguishes a loaded document from a generated error page. Desktop binds a visit to a confirmed local navigation and the page driver lease. The default ad-hoc Browser verified one visit after Go, repaint, and wheel input, and zero visits for a truncated load. The redirect and title fixtures verified the final URL and one visit after a title-only update. [Default Browser result](../reports/native-window/run-2eecff1697914f07/desktop-browser-panel-dev.json) · [Redirect result](../reports/native-window/run-e6e9e47c76c21914/desktop-browser-panel-dev.json) · [Title result](../reports/native-window/run-20e3b21e2e9df1bb/desktop-browser-panel-dev.json) | Team-signed release acceptance remains a separate gate. |
| macOS browser surface transfer | `fixtures/browser-surface/` verifies GPU copying through the private Mach lane. The signed broker fixture receives an actual Servo frame after normal private bootstrap. GPUI's vendored compositor independently verifies BGRA and NV12. | The default ad-hoc Browser loaded, repainted, and scrolled a local page. The native input probe distinguished unfocused Canvas panning from focused page scrolling. [Native Browser result](../reports/native-window/run-526fa121336dcd06/desktop-browser-panel-dev.json) · [Wheel-routing result](../reports/native-window/run-2348460d8d989dc3/desktop-browser-panel-dev.json) |
| Browser Canvas gestures | The desktop Canvas keeps keyboard focus during title-bar drags. Blank Browser tabs show an empty address. Tab close acts on the exact tab identity. | The signed native probes verified a persisted 180-by-120-point title-bar move and live form submission, the held blank-page drag preview with unfocused address, and one-click active and inactive tab close. [Loaded drag](../reports/native-window/run-18cfe2bae63e5601/desktop-browser-title-drag.json) · [Blank drag](../reports/native-window/run-592a58056728c849/desktop-browser-address-drag.json) · [Tab close](../reports/native-window/run-27c0dc80b1601385/desktop-browser-tab-close.json) |
| Markdown preview | `native_ui/editor_markdown.rs` and the editor preview session. Long code lines have draggable horizontal scrollbars and fixed Copy actions. The signed Files probe verified plain-fence clipboard bytes and vertical preview wheel input. [Signed Files result](../reports/native-window/run-ffc7b2d142ad7c17/desktop-files.err) | The signed Canvas gate verified physical Copy and horizontal thumb drags for all three fence containers at 100%, 65%, and 180% zoom. Diagram rendering has a separate native gate. [Signed Canvas results](../reports/rewrite-421-markdown-reveal.log) |
| Markdown opening mode | Desktop Files and Editor sessions. Saved Markdown opens in preview. Recovered drafts and explicit line reveals start in source. The local mode choice belongs to the exact editor attachment and file. | The signed Desktop Files probe displayed the default preview and closed it on request. [Signed preview evidence](../reports/native-window/run-c782e414ee39c2ba/markdown-default.png) |
| Canvas Editor | Native compatibility 183 admits Editor panels with an optional typed workspace-relative `filePath`. Older runtimes reject document mutations containing Editor panels. Desktop mounts the existing Files and Editor views. A worker test opens and saves real Markdown in a Canvas Editor while rejecting a stale close. The runtime test verifies recovery after panel removal. [Desktop worker test](../reports/rewrite-420-canvas-editor-replay.log) · [Runtime test](../reports/rewrite-420-document-owner-socket.log) | The signed native gates verified diagonal Canvas panning after Editor focus, Browser scrolling after refocus, and pointer interaction with Markdown Copy and scrollbars. [Signed Editor wheel result](../reports/native-window/run-cc15a3fe74ef0c1f/desktop-browser-wheel-routing.json) · [Signed Markdown results](../reports/rewrite-421-markdown-reveal.log) |
| macOS file drop formats | The pinned GPUI macOS adapter reads the first advertised file URL or legacy filename format. Its native pasteboard tests cover exact paths, duplicate entries, and refusal of non-file and remote URLs. [AppKit tests](../reports/rewrite-appkit-history-pasteboard-fixture.log) | Use `cargo xtask test-native --desktop-file-drop <app>` to verify both the AppKit copy receipt and the published workspace bytes. The broad Files gate also exercises this drop. |
| Repository History | The Repository session owns the displayed commit and checkout. The signed History probe showed a primary commit, its root commit, and a distinct commit from the adopted checkout. [Native History result](../reports/native-window/run-a751e6aae2ed67dc/desktop-repository-history.json) | The broad signed Repository gate also verified working and staged diffs, whitespace filtering, live adopted checkout updates, and managed archive verification and restoration. [Native Repository result](../reports/native-window/run-090467ae529fabaa/desktop-repository.json) |
| Repository file review | Files admits the exact displayed listing. Repository resolves the path against the current combined inventory, and the view uses the captured text for context changes. | The signed Repository probe opens Review Changes from Files, then checks that the Working Tree patch shows, expands, and restores its surrounding lines. |
| Directory invalidation | `cate-engine/src/file_rpc/listings.rs` and the admitted Files fixture verify that an ancestor replaced by a regular file retires pagination and that a fresh listing reads the recreated directory. | The signed Files gate verifies visible reconciliation of external changes. |
| Registered Skills preview | `cate-engine/src/skill_catalog/preview.rs` revalidates the exact source after a successful or failed fetch. The injected fixture verifies removal, replacement, and the unchanged source's rate-limit error. [Catalog tests](../reports/rewrite-411-skill-tests.log) | Verify external source service behavior in its own fixture. |
| Curated Skills installation | `cate-engine/src/skill_catalog/external.rs` and the curated catalog. Hold a bundle fetch across a curated source change and verify that only the current selection can publish. Use the trusted project writer and a private temporary checkout. | Verify external source service behavior in its own fixture. |
| Collaborative editing | Two admitted editor sessions over the private engine socket verified missing-file state after parent loss, conflict after recreation, and convergence after explicit merge. [Text-buffer suite](../reports/rewrite-409-text-buffers-final.log) | The signed Editor probe verified Merge Changes and checked both disk copies. Two signed clients paired over Direct, converged on exact drafts, retained a stale draft locally, and saved exact bytes after the guest closed. In-process multi-window editing remains a separate gate. [Native editor result](../reports/native-window/run-64528d0b657e12ce/desktop-editor-conflict.json) · [Signed two-client result](../reports/native-window/run-5aef60c7183daa6b/desktop-editor-clients.json) |
| Pairing and transport | Direct and relay conformance fixtures using isolated device state and loopback. Test admitted reconnect with the saved scope and revocation through the existing interface. | Exercise deployed service discovery and pairing through the signed native client when the service and runners are available. |
| Provider contracts | Provider-specific files in `cate-engine/tests/provider_contracts` and trusted-process fixtures. Drive a pinned binary through a private PTY and loopback model. Capture an authoritative Claude completion after Escape before changing shared queue behavior. | Run installed and live-account gates with the required isolated credentials and runner. |
| iOS | `ios/App` and its UIKit fixture own Conversation scrolling, including the retained message anchor and Jump to Latest. Binding policy and source review can proceed separately in `crates/cate-mobile/bindings`. | The installed Direct app validates Conversation and other actions with `--candidate-app-probe`. Physical-device acceptance and the shipping binding graph have separate gates. |
| Windows private IPC | `fixtures/windows-local-pipe/` and its workflow. Replay evidence locally with `python -B fixtures/windows-local-pipe/run.test.py -v`. Use a native x86-64 Windows runner to record ACLs, exclusive ownership, connection cancellation, and reacquisition. | Integrate the adapter into local transport and startup after replaying the retained report and executable. |
| Linux engine archive | `fixtures/releases/linux-engine-archive.*` and its workflow. Replay local evidence with `python3 -B fixtures/releases/linux-engine-archive.test.py -v`. Use native x86-64 Ubuntu for signed installation, tamper rejection, forced exit, and recovery. | Run and replay the archive gate on Ubuntu 24.04 and glibc 2.39 before publishing. |
| Servo renderer | Isolated dependency candidate and browser-host frame probe. Pass the pinned dependency audit, then render a local loopback page to a real offscreen frame on a separate builder. | Desktop surfaces and native PDF and diagram rendering follow the frame gate. |
| Browser Host lifecycle | `cate-browser/tests/host_process.rs` verifies profile reacquisition, retired origins, and exact replacement PDF bytes after an interrupted upload. Use the verified PDF.js stage and the real subprocess. | Native PDF rendering has its own Servo gate. |
| Native PDF panel | The isolated host passed the capture and frame lifecycle fixture. The Files preview uses the shared brokered session and native GPUI surface. The Servo streaming adapter can exercise large responses independently. [Host fixture](../reports/rewrite-396-servo-pdf-mach.log) | The native macOS window gate verified the toolbar glyph, first and last page pixels, and preview close. Document workflows beyond this fixture still need acceptance. [PDF window test](../reports/native-window/run-9d5dd7848bbb975a/desktop-pdf.json) |
| Large PDFs | Compatibility 182 verifies a scoped disk-backed capture through signed development Files. The exact attachment-restricted host and PDF.js assets are included in the verified unsigned Apple Silicon release with matching source and notices. Signed Files painted and scrolled the 25 MiB attachment fixture and preserved the original bytes. | The native WebView verified attachment names and denied their payload reads. Distribution signing and notarization remain release gates. [Signed glyph result](../reports/native-window/run-ca5088f1b92ac02d/desktop-pdf.json) · [Signed attachment fixture](../reports/native-window/run-35a17d96248705fc/desktop-pdf.json) · [Native attachment result](../reports/rewrite-414-servo-attachment.log) · [Release verification](../reports/rewrite-415-release-bundle-proof.log) |
| GPUI HTML parser alignment | Own an isolated Servo candidate with the GPUI Base parser and RC DOM on the same HTML parser family. Compare malformed HTML, inline formatting, entity offsets, whitespace, and code blocks before and after, then replay the frozen eight-target graph. | The Servo license disposition and independent Syn and Synstructure work remain separate. |
| Remaining Servo Syn consumers | Diplomat and JNI share one isolated fixture. Nine independent derives use a second fixture. Both the control and aligned fixtures passed, and the combined candidate uses only Syn 3.0.10. | An independent lock and source replay matched the frozen candidate. All four checks passed on the approved release graph. The isolated arm64 host built and passed the loopback frame gate. [Replay instructions](../fixtures/servo-svg-alignment/syn-owners.md) |
| Servo source and notices | Verify exact upstream archives, package notices, and corresponding covered source for the rejected package identities. Exercise tampered sources and missing notices in a private candidate. | A reviewed license disposition and the frozen graph gate precede a real loopback frame. |
| Legacy coverage | `fixtures/coverage/workflows.json` and scenario extraction. Reproduce source locations while other lanes build. Map exact scenarios to passing named tests as evidence arrives and verify with `cargo xtask inventory`. | One owner reconciles the mappings and retains pending entries. |

Run leaf work and fixture preparation concurrently. Submit Cargo and Xcode
builds to one bounded queue on the shared Mac, reuse one private cache, and
remove the intermediates once verification finishes. Run the signed macOS
graphical fixtures through one unlocked console queue. Windows, Linux, and
Servo can use separate runners while that queue is occupied. The integration
owner coordinates shared RPC, compatibility, Cargo pins, composition, and
fixture registration when a lane reaches those boundaries.

Installed provider and Servo investigations can run alongside Desktop
Repository acceptance. The Claude Code 2.1.311 fixture uses a private PTY
and native Read and Edit tool calls. It verifies the exact checkout bytes
and authenticated Review fragment across runtime restart. The OpenCode
1.19.3 fixture independently verifies the native edit tool's replacement
and creation results across runtime restart. The isolated Servo Itertools
fixture verifies Bindgen output and the Fonts, Layout, Net, and Script
call sites separately from the eight-target audit.

#### Parallel workstreams and test gates

These assignments can start together. Give each agent its own modules,
fixtures, and evidence log. See [setup status](setup-status.md) for completed
work and outstanding native gates.

| Assignment | Owned scope and first verification |
| --- | --- |
| Desktop Markdown links | Give `native_ui/editor_markdown.rs` an action for confined document-relative links. Bind the target to the displayed preview snapshot, open it through the admitted Files and Editor paths, and cover stale links and unsupported schemes with the Desktop `editor_markdown` tests. The signed Files probe provides graphical acceptance. |
| iOS panel relations | Use the existing shared relation records in the mobile workspace bridge and UIKit. Show the confirmed direction and label, open a visible Terminal endpoint, and reject actions after a peer removes the relation or the attachment reconnects. Following a relation to the displayed Terminal preserves its receipt, screen and draft. Run `cargo test --locked -p cate-mobile` and both modes of the installed Direct Simulator fixture. |
| OpenCode queued text attachments | Own the OpenCode installed fixture and its prompt attachment capability. Use a pinned CLI and loopback model to verify exact submitted text, preservation of queued bytes after a source edit, and no context on the next manual turn. Run the engine's `prompt_attachment` tests and the installed OpenCode contract before enabling the capability. |
| Terminal screen fuzzing | Add an isolated nightly target in `fuzz/` for bounded packet decoding, valid round trips, and rejected deltas leaving the frame intact. Replay minimized cases through `cargo test --locked -p cate-protocol --test terminal_screen`. Keep the shipping Cargo graph unchanged. |
| Browser host fixtures | Own `cate-browser/tests/host_process.rs`. Verify startup, forced exit, teardown, and origin-bound preview resources through the real subprocess with `cargo test --locked -p cate-browser --test host_process`. Forced exit must release only the dead host's profile. Actual rendered pixels require an eligible Servo graph. |
| Servo dependency alignment | Give each agent a different dependency owner, such as WebDriver's Cookie and Thiserror edges or SeaQuery Derive's Heck edge. Use isolated manifests, verified source archives, locked metadata across all eight targets, and a focused behavior test. One owner assembles the candidate and runs the full pinned policy audit. |
| Installed provider contracts | Own one provider fixture per agent. Extend the Kiro lifecycle fixture using a pinned CLI, a private PTY and a loopback model. Run the trusted-process lifecycle regression independently. The installed gate requires the pinned binary. |
| Legacy coverage | Extract and verify one legacy source family at a time under `fixtures/coverage/`. Record exact named tests as domain agents supply passing evidence and run `cargo xtask inventory`. |

Use separate native Windows and Linux runners for the private-pipe and signed
archive gates. On the shared Mac, run source work and lightweight checks
concurrently, then queue Cargo and Xcode builds with one private cache. The
integration owner coordinates protocol IDs, composition roots, Cargo pins,
dependency policy, and shared fixture registration.

#### Earlier parallel implementation batch

This batch gave each assignment a separate owner and private fixture using
the existing interfaces.

| Assignment | Ownership and first verification |
| --- | --- |
| Desktop collaborator presence | Own the native presence view and its worker fixture. Use the existing Desktop presence API and two admitted clients on a private engine. Verify that the peer sees the active panel and that disconnect and workspace replacement retire the associated view. Use the unlocked Mac for graphical acceptance. |
| iOS workspace warnings | Own the mobile notification controller, its Swift bridge, and the foreground warning view. Test reconnect and scene retirement with the existing notification poll contract in `cargo test --locked -p cate-mobile`. Use the installed Simulator Direct fixture to verify that an admitted workspace warning appears and disappears when its attachment retires. |
| PDF font reproducibility | Own `fixtures/pdf-viewer/`. Pin the FontForge toolchain, rebuild from the four pinned Liberation sources, compare release bytes, and retain any byte differences. Replay the outline checks and verify the staged assets with `cargo xtask assets --check-pdf <stage>`. |
| Legacy test coverage | Own the extractor and inventory under `fixtures/coverage/`. Work on one source family at a time, match exact legacy scenarios to passing named tests and run `cargo xtask inventory`. Keep pending entries when the replacement still needs verification. |

Run Windows private IPC and Linux signed archive acceptance on their separate
native x86-64 runners. The Windows fixture must retain the executable and the
ACL, ownership, cancellation, and reacquisition results before runtime
integration. The Linux fixture must run on the declared ABI baseline and
retain signed install, tamper refusal, forced-exit recovery, and clean stop
results. Servo dependency work can run on a separate builder. A real
offscreen frame still depends on the candidate passing the pinned policy.

Parallelize source work and fixture preparation. Queue Cargo and Xcode builds
on the shared Mac, use separate runtime state for each fixture, and clean the
intermediates after retaining verification logs. The integration owner handles
shared registrations and protocol or dependency changes when needed.

#### Recent independent assignments

| Assignment | Owned surface and first verification | Integration or native dependency |
| --- | --- | --- |
| Desktop terminal IME | `cargo xtask test-native --desktop-terminal-ime` invokes AppKit text-client callbacks on the real terminal canvas. The fixture checks marked ranges, one exact Unicode request, and refusal of a late commit after attachment retirement. | Use a signed macOS probe with an installed input method and a live PTY for full input acceptance. |
| Browser Library download picker | Browser Library and download fixtures. Hold a save dialog across navigation, verify the late selection is discarded, and use a fresh dialog to publish the selected download's exact bytes. | Seed download records independently of Servo. A real system picker uses the signed macOS console. |
| Repository stage and unstage | Disposable Git fixtures verify SHA-1 and SHA-256, literal paths, clean normalization, index extension preservation, and contention on the real index lock. The admitted Review path verifies paired exact renames in one index replacement. | The signed linked-worktree probe verified both visible actions, the complete Git index entry listing, and preservation of the working rename and primary checkout. [Signed Repository result](../reports/native-window/run-afc2beb22469137f/desktop-repository.json) |
| LAN Direct discovery | The platform discovery adapter and typed candidate subscription. Verify add, remove, cancellation, and scope in an isolated Bonjour fixture. | The client admits a discovered candidate through existing pinned Direct authentication. Windows DNS-SD and Avahi require their own runners. |

The repository actions, terminal input, picker, and LAN discovery used
independent fixtures. Their on-screen and platform-specific acceptance still
uses the appropriate native runners.

#### Previous independent assignments

| Assignment | First result | Ownership and dependencies |
| --- | --- | --- |
| iOS keep-awake | On a trusted Direct workspace, display the confirmed power status, set a timed request, cancel it, and discard a reply after its attachment retires. Verify the change through a second admitted client in the installed Simulator fixture. | Own `crates/cate-mobile/src/workspace_control/`, the workspace binding, and the Swift controller. Use the existing runtime power RPCs. Coordinate only the Direct fixture exporter. |
| OpenCode edit attribution | Drive the installed, pinned OpenCode CLI through a private PTY and loopback model. Verify one Review record containing the exact old and new text after a successful built-in edit. | Own the OpenCode fixture in `crates/cate-engine/tests/provider_contracts/installed_opencode.rs` and its helpers. Use the existing attribution contract. |
| Runtime launch failure | Start the production engine entry point with a private workspace. Verify that an exact retry returns the same typed rejection even after the missing executable becomes runnable. A new request starts a real PTY in the same runtime PID and epoch. | Own `crates/cate-engine/tests/local_boot.rs`. The legacy macOS adapter reported this as a child exit. Leave that scenario pending until the behavior difference is resolved in the inventory. |
| Desktop busy-runtime update | Connect the workspace UI to the existing update prompt. Verify withdrawal, decline, stale answers, and approval of the exact replacement with the private two-build fixture. | Own the native workspace update controls and their worker tests. The integration owner wires shared dispatch. Signed Accessibility acceptance uses the unlocked macOS console. |
| Desktop Continue in Shell | Add signed-app Accessibility coverage that starts a command, observes its exit, continues once, and checks the retained output and exact bytes received by the replacement PTY. | Own the terminal probe under `crates/cate-desktop/tests/e2e/native/`. Compile the probe locally. Its signed run uses the unlocked macOS console. The integration owner registers the probe. |
| Workspace file moves | Specify the same-workspace source and destination contract, then test confined cross-directory moves, collision preservation, and affected dirty buffers. | Start with the file service and its engine tests. Agree on the contract before wiring RPC or desktop actions. Cross-workspace copies and OS drops depend on the destination write contract. |
| iOS native acceptance | Exercise Direct reconnect and terminal input after a device network transition with isolated pairing state. | Own the Swift app and Direct fixtures. Simulator regression testing can run on the existing contract. Physical network transitions and shipping signing require a device and a signed candidate. |
| Platform release verification | Run the Windows owner-private pipe suite and Linux signed-archive lifecycle on separate native x86_64 runners. | The evidence verifiers run on macOS. Windows runtime wiring follows native pipe acceptance. Linux publication requires acceptance on the declared ABI baseline. |
| Browser renderer | Resolve the direct Servo license disposition under the workspace policy, qualify the full dependency graph, then capture a real offscreen frame. | Use an isolated builder. Browser Library controls and staged viewer assets can be tested independently. Native Browser, PDF, and diagram rendering depend on the frame. |

The inventory owner can reconcile source identities while these assignments
run and update scenario mappings as exact evidence arrives. On the shared
Mac, run lightweight checks in parallel and queue Cargo and Xcode builds
through one bounded build queue.
