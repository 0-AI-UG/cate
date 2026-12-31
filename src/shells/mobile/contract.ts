// The mobile shell. The iOS app is native SwiftUI; the
// client core runs headless in a hidden web view as its core (connections,
// pairing, document mirror). Two directions cross between them:
//
// - The bridge: what the core asks the app for (native primitives only). The
//   core posts `{method, params}` to `window.webkit.messageHandlers.cate` and
//   gets a promise of the result (ios/Cate/Core/ShellBridge.swift).
// - The core API: what the app asks the core to do, through
//   `window.cateCore.call(method, paramsJson)`, answered with JSON text; and
//   the core's state, pushed to the app as one snapshot on every change.

import type { PowerState, KeepAwakeDuration } from '@runtime/power/contract'
import type { PushStatus } from '@runtime/push/contract'
import type { FolderListing } from '@runtime/workspaces/contract'
import type { AgentAnswer, AgentAsk, AgentFilePreview, AgentHooksIssue, AgentId, AgentPhase, AgentStatus, AgentStep, AgentSubagent, AgentTypeInfo, ChangedLines } from '@services/agents/contract'
import type { BrowserCredentialSuggestion, BrowserCredentialFill, BrowserCredentialSaveInput, BrowserCredentialSaveDisposition, BrowserCredentialSaveResult, LinkOpenTarget } from '@services/browser/contract'
import type { Point, RegionGrowth } from '@workspace/canvas/contract'
import type { PlacementSubject, RelationEnd } from '@workspace/document/contract'
import type { RelationContextMode } from '@workspace/relations/contract'
import type { TerminalHolder } from '@services/terminal/contract'

export interface MobileAppInfo {
  /** The device's name, sent in `hello` and shown in pairing lists. */
  device: string
  /** The client features this device has: `camera` when it can scan
   *  a pairing QR code. */
  features: string[]
}

export interface MobileBridgeMethods {
  'app.info': { params: Record<string, never>; result: MobileAppInfo }
  /** A native confirmation before a destructive action: `title` and
   *  `confirmLabel` default to a generic question and "Continue". */
  'app.confirm': { params: { message: string; title?: string; confirmLabel?: string }; result: boolean }
  /** A device document as JSON text, or null when it does not exist yet. */
  'device.get': { params: { name: string }; result: string | null }
  'device.set': { params: { name: string; json: string }; result: null }
  /** A secret in the Keychain (this device only), or null. */
  'keychain.get': { params: { name: string }; result: string | null }
  'keychain.set': { params: { name: string; value: string }; result: null }
  /** `host:port` addresses of the computer advertising `machineId` over mDNS
   *  (`_cate._tcp`); empty when none answers within `timeoutMs`. */
  'mdns.discover': { params: { machineId: string; timeoutMs: number }; result: string[] }
  /** The core started and `window.cateCore` answers. */
  'core.ready': { params: Record<string, never>; result: null }
  /** The core could not start. */
  'core.failed': { params: { message: string }; result: null }
  /** The core's state changed: the whole snapshot, as JSON text. */
  'core.state': { params: { json: string }; result: null }
  /** Output for a terminal the app opened (`terminal.open`). The core waits
   *  for the reply before taking more output, so a slow view slows the PTY. */
  'terminal.event': { params: MobileTerminalEvent; result: null }
  /** An event for a view the app opened (`panel.open`, `buffer.open`): a
   *  `MobileViewEvent` as JSON text. */
  'view.event': { params: { viewId: string; json: string }; result: null }
  /** Bytes or the end of a stream the app opened (`stream.open`). The core
   *  waits for the reply before sending more. */
  'stream.event': { params: MobileStreamEvent; result: null }
  /** Opens a URL outside the app (the system browser). */
  'app.openUrl': { params: { url: string }; result: null }
  /** A notification event from a connected workspace.
   *  The app decides how to show it; `id` is the one a push about the same
   *  subject carries (`pushCollapseId`), so one replaces the other. */
  'notification.show': { params: MobileNotification; result: null }
  /** The agent went back to work: what it asked for is answered. */
  'notification.withdraw': { params: { id: string }; result: null }
}

export interface MobileNotification {
  id: string
  workspaceId: string
  panelId: string | null
  /** The event's kind: `agent.needsInput`, `agent.needsPermission`,
   *  `agent.question`, `runtime.warning`, `message.sent` */
  kind: string
  title: string
  body: string
  /** On a question a typed reply answers: its id (`agents.answer`). */
  askId?: string
}

/** What a view the app opened is told, as JSON text (`view.event`). */
/** One step of a text change, in UTF-16 units, applied in order from the
 *  start: keep `retain` units, insert `insert`, or remove `delete` units. */
export type MobileTextDelta = { retain: number } | { insert: string } | { delete: number }

export type MobileViewEvent =
  /** `panel.open`: the panel's session snapshot, whole, on every change. */
  | { kind: 'snapshot'; snapshot: unknown }
  /** `browser.*`: load `url` in the tab's page: the session moved it
   *  elsewhere (another client, an agent, the address bar). */
  | { kind: 'load'; tabId: string; url: string }
  /** `buffer.open`: the buffer's whole text once synced, at `version` (one
   *  more for every change of the buffer, wherever it was made). */
  | { kind: 'text'; text: string; version: number }
  /** `buffer.open`: a change not made by this view, taking the buffer from
   *  version `from` to `to`. */
  | { kind: 'change'; from: number; to: number; delta: MobileTextDelta[] }
  /** `buffer.open`: the buffer could not be opened or its stream ended. */
  | { kind: 'error'; message: string }
  /** `agents.watch`: the chat (`MobileChat`) with its items from index
   *  `from` on, which replace the app's from there; the items before stay.
   *  Its items are the latest ones only; `earlier`: there are more before
   *  them (`agents.more`). */
  | ({ kind: 'chat'; from: number; earlier: boolean } & MobileChat)

/** A loopback stream (`stream.open`): bytes from the runtime's machine
 *  (base64), or its end. */
export type MobileStreamEvent =
  | { streamId: string; kind: 'data'; data: string }
  | { streamId: string; kind: 'end' }

/** What a terminal view is told: `size` is the PTY's grid, which the view
 *  draws (before the screen, and on every change); `reset` clears the screen; `output` is bytes (base64; UTF-8 may
 *  split between chunks); `state` is the panel's PTY state as the view shows
 *  it; `held` is the device whose size the PTY has while it is not this
 *  view's, or null; `settled` is whether the screen is laid out as it stays:
 *  before, the view shows nothing of it. */
export type MobileTerminalEvent =
  | { terminalId: string; kind: 'size'; cols: number; rows: number }
  | { terminalId: string; kind: 'held'; by: TerminalHolder | null }
  | { terminalId: string; kind: 'settled'; settled: boolean }
  | { terminalId: string; kind: 'reset' }
  | { terminalId: string; kind: 'output'; data: string }
  | { terminalId: string; kind: 'state'; status: 'starting' | 'running' | 'exited' | 'failed'; text: string | null }

export type MobileBridgeMethod = keyof MobileBridgeMethods

export type MobileBridge = <M extends MobileBridgeMethod>(
  method: M,
  params: MobileBridgeMethods[M]['params'],
) => Promise<MobileBridgeMethods[M]['result']>

/** What the app offers for a connection state: update the computer
 *  (`machines.update`), try again (`machines.retry`, `workspaces.retry`) or
 *  pair again (the connect sheet). */
export type MobileConnectionAction = 'updateRuntime' | 'retry' | 'pair'

/** How a computer or a workspace is, as the app shows it. A workspace shows
 *  its computer's state while that is not connected. */
export interface MobileConnection {
  kind: 'connecting' | 'connected' | 'offline' | 'incompatible' | 'stopped' | 'refused' | 'closed'
  /** A short heading; empty when connected. */
  title: string
  text: string
  /** Main action first. */
  actions: MobileConnectionAction[]
  /** Its computer is being updated to this app's version (installing, then
   *  restarting until it answers again). */
  updating: boolean
  /** Shared core availability: connected, with no required update or restart. */
  usable: boolean
}

export interface MobilePanel {
  id: string
  type: string
  /** The panel type's label: Terminal, Editor, ... */
  typeLabel: string
  /** The panel type's icon name (`IconName`). */
  icon: string
  title: string
  /** The canvas the panel sits on; null for a panel in a window dock. */
  onCanvas: string | null
  /** Canvas panels: the canvas they show. */
  canvas: MobileCanvas | null
  /** Whether it can take a connection on the map. */
  relatable: boolean
  /** It takes prompts (a terminal): what flows to it goes with them as
   *  context. */
  execution: boolean
  /** When its prompts take the context that flows to it. */
  contextMode: RelationContextMode
  /** `contextMode` as every client names it (`CONTEXT_MODE_LABELS`): Auto,
   *  Next, Always, Off. */
  contextModeLabel: string
  /** The panels, notes and skills whose context flows to it, through areas too, in
   *  walk order; empty when relations are off. The agent status line shows
   *  them and their count. */
  connected: MobileConnected[]
  /** What it shows, in a few words (its type's `describe`): a terminal's
   *  directory, an editor's file, a browser's URL; null when its type says
   *  nothing. */
  detail: string | null
  /** The checkout it belongs to (one of its workspace's `worktrees`); null
   *  when it is in none or the workspace has no parallel checkouts. */
  worktreeId: string | null
  /** It can be moved to another checkout (`panel.setWorktree`). */
  switchesWorktree: boolean
}

/** A checkout of the workspace's repository, as the app shows it. */
export interface MobileWorktree {
  id: string
  /** `worktreeLabel`: its label, else its folder's name. */
  label: string
  /** Its color in the active theme (`worktreeColor`), as `#rrggbbaa`: the
   *  outline of its panels' tiles. Null when its color names nothing in the theme. */
  color: string | null
  isPrimary: boolean
}

/** An agent a review can hand its work to. */
export interface MobileReviewAgent {
  agentId: AgentId
  name: string
  /** Its CLI is installed where the review runs. */
  ready: boolean
}

/** Something whose context flows to a panel. */
export interface MobileConnected {
  end: RelationEnd
  /** The panel's title, the note's first line, or the skill's name. */
  title: string
  /** It has a line of its own to the panel, which can disconnect it. */
  direct: boolean
  /** Its line brings a list's other skills too: disconnecting drops them all. */
  shared: boolean
}

/** A relation, as the app shows it. */
export interface MobileRelation {
  id: string
  /** How it is drawn on the canvas both its ends sit on; null when they
   *  are on none together, or share a node. */
  curve: MobileRelationCurve | null
}

/** A relation's curve (`relationCurve`, exactly as the desktop draws
 *  it), in canvas units: from `start` through cubic segments, its chip at
 *  `midpoint`, and `arrow` (tip, then the back corners) at its end, where
 *  its context goes. While an end is dragged the app bends the curve along
 *  with it until the document has its new place. */
export interface MobileRelationCurve {
  canvasId: string
  /** The node, note, skill or area it starts and ends at. */
  fromId: string
  toId: string
  start: Point
  segments: Array<{ c1: Point; c2: Point; end: Point }>
  midpoint: Point
  arrow: [Point, Point, Point]
}

export interface MobileCanvasNode {
  id: string
  rect: { x: number; y: number; width: number; height: number }
  /** The panels of the node's mini dock, in tree order. */
  panels: string[]
}

export interface MobileCanvas {
  id: string
  /** In creation order. */
  nodes: MobileCanvasNode[]
  /** Largest first, so a nested area draws over the one around it. */
  areas: MobileCanvasArea[]
  notes: MobileCanvasNote[]
  skills: MobileCanvasSkill[]
}

/** A canvas area: a titled region, drawn behind the tiles. */
export interface MobileCanvasArea {
  id: string
  title: string
  rect: MobileCanvasRect
  /** Its worktree's color in the active theme as `#rrggbbaa`; null while
   *  unbound: the plain outline color. */
  color: string | null
  /** The worktree it is bound to, while that worktree exists. */
  worktreeId: string | null
  /** The panels in it (ids of `panels`), what its header counts. */
  panels: string[]
  /** What moves with it (`areaHoldings`): node, note, skill and nested area ids. */
  holds: { nodes: string[]; notes: string[]; skills: string[]; areas: string[] }
}

/** A note on a canvas, drawn under the tiles. */
export interface MobileCanvasNote {
  id: string
  text: string
  rect: MobileCanvasRect
  author: string | null
  /** The panels it can be sent to (`notePanels`). */
  sendTo: string[]
}

/** A skill of the workspace on a canvas, or a list of them, drawn under the
 *  tiles. */
export interface MobileCanvasSkill {
  id: string
  names: string[]
  rect: MobileCanvasRect
}

/** The skills a workspace has, to pick from. */
export interface MobileSkills {
  /** Skills need a trusted workspace. */
  trusted: boolean
  skills: MobileSkill[]
}

export interface MobileSkill {
  /** What it is placed and given by. */
  name: string
  title: string
  description: string
  /** The asked for agent is given it. */
  given: boolean
}

/** An agent a panel hosts, as the agents home and the session show it. */
export interface MobileAgent {
  panelId: string
  title: string
  /** Null until the agent is known. */
  agentName: string | null
  /** The agent whose logo marks its panel, as on the desktop's tabs: a CLI
   *  standing in for its terminal while it runs; null shows the panel's
   *  own icon. */
  logo: AgentId | null
  /** What the agent means for the person (`agentPhase`); null while none
   *  was observed. */
  phase: AgentPhase | null
  present: boolean
  /** What the agent asked for while it waits on the person, else null. */
  attention: string | null
  /** When the phase last changed, epoch ms (as this device saw it). */
  since: number
  /** The checkout the agent works in; null for the workspace root. */
  checkout: string | null
  /** Lines the agent changed from this panel (the agent status line's
   *  +/-); null while there are none. */
  changedLines: ChangedLines | null
  /** Why its status does not reach Cate (`agentHooksIssue`), with the
   *  status line's short label (`Hooks off`, `Hooks need approval`) and what
   *  it means, in a sentence; null when its hooks work. */
  hooks: { issue: AgentHooksIssue; label: string; text: string } | null
}

/** A computer this phone is connected with, once however many of its
 *  workspaces are open. */
export interface MobileMachine {
  /** Its key on this phone (`MachineList`). */
  id: string
  name: string
  connection: MobileConnection
  /** Keep-awake there; null while not connected. */
  power: PowerState | null
  /** This phone's pushes from it; null while not connected or before the app
   *  gave the core a push token. */
  push: PushStatus | null
}

export interface MobileWorkspace {
  id: string
  /** The `id` of its computer (one of `machines`). */
  machine: string
  name: string
  /** Its folder there. */
  root: string
  /** Open on its computer, on this phone or anywhere; false while the
   *  computer is not connected. */
  open: boolean
  /** `closed` while it is not open on this phone. */
  connection: MobileConnection
  /** Null until the document arrives from the runtime. */
  panels: MobilePanel[] | null
  /** Its ready checkouts, the main one first; empty unless there are two or
   *  more (one checkout is no parallel branch). */
  worktrees: MobileWorktree[]
  /** Empty while not connected. */
  relations: MobileRelation[]
  /** Agent state for the workspace's panels. Empty while not connected. */
  agents: MobileAgent[]
  /** The other clients in the workspace (presence); empty while not connected. */
  others: MobileOtherClient[]
}

/** Another client in a workspace, as the app shows it. */
export interface MobileOtherClient {
  clientId: string
  /** Its device's name. */
  name: string
  /** It has its person's attention. */
  attentive: boolean
}

/** A thread: an agent that waits on the person, its turn
 *  over or asking something; built as every shell builds them
 *  (`workspaceThreads`). */
export interface MobileThread {
  /** Unique across workspaces, stable while the panel lives. */
  key: string
  workspaceId: string
  workspaceName: string
  /** Its computer's name. */
  machineName: string
  panelId: string
  panelType: string
  /** The panel's title, else its agent's session title. */
  title: string
  /** Null for a terminal whose command finished. */
  agentId: AgentId | null
  agentName: string | null
  /** The label of the checkout its panel is in (one of its workspace's
   *  `worktrees`); null for none. */
  worktree: string | null
  /** What the agent asked for while it waits on the person (`MobileAgent`). */
  attention: string | null
  /** When its agent's phase last changed, epoch ms; null for a command. */
  since: number | null
  changedLines: ChangedLines | null
}

/** Agents whose status does not reach Cate (hooks off or not approved),
 *  across connected workspaces: the home shows one warning for all. */
export interface MobileUnreportedAgents {
  count: number
  /** The first workspace with one: where to fix it. */
  workspaceId: string
}

/** The home's search (`search.set`), matched once in the core
 *  (`matchesSearch`): threads by title or workspace name; workspaces
 *  by name. */
export interface MobileSearch {
  /** The query, trimmed; empty matches everything. */
  query: string
  /** The ids of the workspaces whose names match. */
  workspaceIds: string[]
}

/** The active theme (this device's `activeThemeId`, default Graphite). Every
 *  color is `#rrggbbaa`. */
export interface MobileTheme {
  id: string
  name: string
  appearance: 'dark' | 'light'
  /** The app color tokens (`APP_COLOR_KEYS`, merged over the theme's base),
   *  by name: `surface-0` ... `surface-6`, `canvas-bg`, `grid-dot`,
   *  `border-subtle`, `border-strong`, `border-focus`, `text-primary`,
   *  `text-secondary`, `text-muted`, `focus-blue` (the accent), `git-added`,
   *  `git-deleted`, ... A token whose value is no plain color is left out. */
  colors: Record<string, string>
  /** The terminal palette's `background`, `foreground`, `cursor` and
   *  `selectionBackground`. */
  terminal: Record<string, string>
  /** The terminal's 16 ANSI colors in order (`TERMINAL_ANSI_KEYS`: `black`
   *  ... `brightWhite`); empty when one is no plain color. */
  ansi: string[]
}

export interface MobileCoreState {
  /** This client's id: browser sessions name it as the source of its own
   *  navigations and tab selections. */
  clientId: string
  machines: MobileMachine[]
  /** The workspaces of every computer, open or not; those of one that is not
   *  connected as it last named them. */
  workspaces: MobileWorkspace[]
  /** The threads of every connected workspace that match `search`, in
   *  workspace then panel order. */
  threads: MobileThread[]
  /** One warning for every agent that reports no status; null when none. */
  unreportedAgents: MobileUnreportedAgents | null
  search: MobileSearch
  /** A workspace that must be trusted before it runs anything; the app
   *  asks and answers `workspaces.answerTrust`. Null when nothing asks. */
  trustPrompt: { workspaceId: string; label: string } | null
  /** Where a tapped web link opens on this device (`linkOpenTarget`). */
  linkOpenTarget: LinkOpenTarget
  /** A tapped web link waiting for the person to say where it opens; the
   *  app asks and answers `links.answer`. Null when nothing asks. */
  linkPrompt: { url: string } | null
  /** A panel another one opens, waiting for the person to pick its spot; the
   *  app shows the canvas's map and answers `canvas.answerSpot`. Null when
   *  nothing asks. */
  spotRequest: MobileSpotRequest | null
  /** Live: follows the theme settings and the app's appearance
   *  (`app.setAppearance`). */
  theme: MobileTheme
  /** The context modes a panel can take, in menu order, as every client
   *  names them (`CONTEXT_MODE_LABELS`). */
  contextModes: MobileContextMode[]
}

/** A context mode and its name (`CONTEXT_MODE_LABELS`). */
export interface MobileContextMode {
  mode: RelationContextMode
  label: string
}

/** The answer to an agent or git action: ok, or what went wrong in words. */
export type MobileActionResult = { ok: true } | { ok: false; message: string }


/** A prompt on its way that the chat shows on its own (queued, failed),
 *  withdrawn by its id (`agents.withdraw`). `message`: why it failed. */
export interface MobileOutgoingPrompt {
  id: string
  text: string
  message?: string
  /** The agent is interrupted for it: it is about to go, not waiting. */
  now?: true
}

/** An agent chat as the app shows it (`chatTimeline.ts`). */
export interface MobileChat {
  /** A new generation replaces the conversation, including its row state. */
  generation: number
  /** The conversation was read: false while it is on its way. */
  loaded: boolean
  /** The agent's state; null while the panel hosts no agent. */
  status: AgentStatus | null
  canReceivePrompt: boolean
  /** Prompts the runtime sends in order once the agent can take one. */
  queued: MobileOutgoingPrompt[]
  /** Prompts typed that started no turn: they may still be in the
   *  terminal's input, and hold the queue until a turn starts or they are
   *  withdrawn. */
  failed: MobileOutgoingPrompt[]
  /** The turn in progress, from the prompt going out until the agent ended
   *  it; null between turns. `starting`: the agent is not up yet; `sending`:
   *  it has not taken the prompt yet; `working`: it is at it. */
  turn: { state: 'starting' | 'sending' | 'working' } | null
  /** What happens at this moment; null when nothing does and nothing is
   *  left to say: the agent waits for a prompt, or is gone. */
  now: MobileChatNow | null
  /** What it asks, to answer in the chat (`agents.answer`); null when it asks
   *  nothing, or something only its terminal can answer. */
  ask: AgentAsk | null
  items: MobileChatItem[]
}

/** What an agent chat's last line says, the same for every CLI. At work:
 *  `starting`, `sending` (the prompt was not taken yet), `thinking`, `tool`,
 *  `compacting`. Its turn is over but not all it started: `background`. It
 *  waits for the person: `asking`. How its turn ended when it did not just
 *  finish: `failed`, `interrupted`. */
export interface MobileChatNow {
  kind: 'starting' | 'sending' | 'thinking' | 'tool' | 'compacting' | 'background' | 'asking' | 'failed' | 'interrupted'
  text: string
  /** Since when a tool or the background work runs (ISO). */
  since?: string
}

/** A chat's item. Ids stay while the chat grows: a message's is its place,
 *  that of steps and subagents the message they show before, and which of
 *  several there (`s3`, `s3.1`). */
export type MobileChatItem =
  /** The person's prompt; `sent` false while it is on its way (the
   *  runtime is sending it) and the conversation does not show it yet. */
  | { kind: 'prompt'; id: string; text: string; sent: boolean; files?: string[] }
  | { kind: 'reply'; id: string; text: string; createdAt?: string; files?: string[] }
  /** Steps the agent took one after another; a ghost stands for steps from before the runtime
   *  kept them. */
  | { kind: 'steps'; id: string; steps: AgentStep[]; ghost: boolean }
  /** Agents the agent started; the chat of each is watched with its id. */
  | { kind: 'subagents'; id: string; subagents: AgentSubagent[] }

/** A file a search found (`search.files`). */
export interface MobileFileMatch {
  name: string
  /** Absolute, on the runtime's machine. */
  path: string
  /** Relative to the searched folder. */
  relativePath: string
  isDirectory: boolean
}

/** An agent CLI a new agent can run, as the composer offers it
 *  (`cate.agent.types`). */
export type MobileAgentChoice = AgentTypeInfo

/** Where a new panel goes: on the canvas a canvas panel shows, at the `spot`
 *  the person picked (`canvas.plan`), else centred near `point` (canvas
 *  coordinates) at its type's default size, else where there is room. A
 *  create without a placement goes to the dock. */
export interface MobilePlacement {
  canvasPanelId: string
  point?: { x: number; y: number }
  spot?: MobileSpot
  /** The person took the area suggested around the spot. */
  takeArea?: boolean
}

/** A new panel that asks for its spot (`spotRequest`). */
export interface MobileSpotRequest {
  id: string
  workspaceId: string
  canvasPanelId: string
  panelType: string
  label: string
  icon: string
  /** The panel opening it, which it goes beside. */
  sourcePanelId?: string
}

/** A spot something new can take, as the app draws it and hands it back. */
export interface MobileSpot {
  rect: MobileCanvasRect
  /** How full areas grow to hold it. */
  grows?: RegionGrowth
  /** The area suggested around it. */
  area?: MobileCanvasRect
}

/** How something new gets its spot (`planPlacement`): straight to `place`, or
 *  the person picks one of `pick`, best first. */
export type MobilePlacementPlan = { place: MobileSpot } | { pick: MobileSpot[] }

/** A rect in canvas coordinates: its top-left and size. */
export interface MobileCanvasRect {
  x: number
  y: number
  width: number
  height: number
}

/** What to ask before something that ends work or cannot be undone. */
export interface MobileWarning {
  message: string
  detail: string
}

/** `overlap`: it failed because the folder overlaps an open workspace. That
 *  one can be stopped, or opened instead when the folder lies `inside` it. */
export type MobileAddFolderResult =
  | { ok: true; workspaceId: string }
  | { ok: false; message: string; overlap?: { workspaceId: string; name: string; inside: boolean } & MobileWarning }

export interface MobileCoreMethods {
  /** The app came to the front or went away (its scene phase). */
  'app.setActive': { params: { active: boolean }; result: null }
  /** The app's appearance (its color scheme): the theme follows it while
   *  `activeThemeId` is `system`. Dark until told. */
  'app.setAppearance': { params: { dark: boolean }; result: null }
  /** The home's search: filters `threads` and picks `search.workspaceIds`. */
  'search.set': { params: { query: string }; result: null }
  /** Connects this phone to a computer and all its workspaces, from a
   *  pairing link or a typed code. */
  'machines.pair': { params: { input: string }; result: MobileActionResult }
  /** Removes the computer and all its workspaces from this phone, with its
   *  pinned key: connecting again takes a new code. Answers the ids those
   *  workspaces had here, so the app deletes their web data. */
  'machines.forget': { params: { machine: string }; result: { workspaceIds: string[] } }
  /** What to ask before forgetting it (`forgetWarning`). */
  'machines.forgetWarning': { params: { machine: string }; result: MobileWarning }
  'machines.retry': { params: { machine: string }; result: null }
  /** Tries every computer that is not connected again. */
  'machines.retryAll': { params: Record<string, never>; result: null }
  /** Updates an older computer to this app's version (`runtime.update`),
   *  which ends the terminals and running agents of all its workspaces;
   *  resolves once it answers again. */
  'machines.update': { params: { machine: string }; result: MobileActionResult }
  /** The folders in a folder of the computer; an empty `path` is the home
   *  folder. Rejects when it cannot be read. */
  'machines.folders': { params: { machine: string; path: string }; result: FolderListing }
  /** Makes a folder of the computer a workspace there. */
  'machines.addFolder': { params: { machine: string; root: string }; result: MobileAddFolderResult }
  /** Opens the workspace on this phone, and on its computer when it is not
   *  open there; an untrusted one asks (`trustPrompt`). */
  'workspaces.open': { params: { workspaceId: string }; result: null }
  /** The workspace a push names, by its computer's network id and its id
   *  there; null when this phone does not know it. */
  'workspaces.pushed': { params: { machineId: string; workspace: string }; result: string | null }
  /** The person's answer to `trustPrompt`. */
  'workspaces.answerTrust': { params: { trusted: boolean }; result: { ok: boolean; message?: string } }
  /** Closes the workspace on its computer for everyone, so a folder it
   *  overlaps can be added; `machines.addFolder` said what that ends. */
  'workspaces.stop': { params: { workspaceId: string }; result: MobileActionResult }
  /** Renames it for everyone. */
  'workspaces.rename': { params: { workspaceId: string; name: string }; result: MobileActionResult }
  /** What to ask before removing it (`removeWarning`). */
  'workspaces.removeWarning': { params: { workspaceId: string }; result: MobileWarning }
  /** Closes it and takes it off its computer's list, for everyone. */
  'workspaces.remove': { params: { workspaceId: string }; result: MobileActionResult }
  'workspaces.retry': { params: { workspaceId: string }; result: null }
  /** Shows a terminal panel in a view the app names `terminalId`: the PTY's
   *  grid, screen and live output, as `terminal.event`s, following the panel
   *  to each new PTY until `terminal.close`. */
  'terminal.open': { params: { terminalId: string; workspaceId: string; panelId: string }; result: null }
  /** Keystrokes, exactly as typed. */
  'terminal.input': { params: { terminalId: string; data: string }; result: null }
  /** The grid that fits the view: the PTY takes it while no other screen
   *  holds it. */
  'terminal.fit': { params: { terminalId: string; cols: number; rows: number }; result: null }
  /** Whether the person is looking at the view. One they are not holds no
   *  PTY's size. */
  'terminal.show': { params: { terminalId: string; shown: boolean }; result: null }
  /** The person uses the terminal here: the PTY takes the view's grid. */
  'terminal.take': { params: { terminalId: string }; result: null }
  'terminal.close': { params: { terminalId: string }; result: null }
  /** A link the person tapped in the terminal (an OSC 8 hyperlink's URI): a
   *  file opens in Cate, a web URL where `linkOpenTarget` says (asking with
   *  `linkPrompt`), a loopback one always in Cate, which only Cate reaches. */
  'terminal.openLink': { params: { terminalId: string; uri: string }; result: null }
  /** A link the person tapped in rendered markdown (a file's preview, an
   *  agent's reply), opened like a terminal's from `panelId` (a new panel is
   *  placed from it); a relative
   *  `href` names a file relative to the markdown file `filePath`. Answers
   *  with the panel it opened in; null when it opens in none (the system
   *  browser, an anchor, another scheme, a cancelled question). */
  'links.open': { params: { workspaceId: string; panelId?: string; href: string; filePath?: string }; result: string | null }
  /** The answer to `linkPrompt`: where the link opens, remembered as
   *  `linkOpenTarget`. */
  'links.answer': { params: { choice: 'cate' | 'external' | 'cancel' }; result: null }
  /** This device's `linkOpenTarget`. */
  'links.setTarget': { params: { target: LinkOpenTarget }; result: null }

  /** Follows a panel's session in a view the app names `viewId`: its
   *  snapshot as `snapshot` events until `panel.close`. */
  'panel.open': { params: { viewId: string; workspaceId: string; panelId: string }; result: null }
  /** Runs one op on the view's session (the panel type's op JSON). */
  'panel.op': { params: { viewId: string; op: unknown }; result: MobileOpResult }
  'panel.close': { params: { viewId: string }; result: null }
  /** Opens the sessions of panels the person is likely to open next (the
   *  first few of `panelIds`), so their views start with a snapshot; each
   *  stays open for a while (`SESSION_LINGER_MS`). */
  'panel.warm': { params: { workspaceId: string; panelIds: string[] }; result: null }
  /** The panel types people can create, in creation order. */
  'panel.creatable': { params: { workspaceId: string }; result: MobilePanelChoice[] }
  /** Creates a panel of `type` at `placement` (the dock without one);
   *  answers with its id, or null. */
  'panel.create': { params: { workspaceId: string; type: string; placement?: MobilePlacement }; result: string | null }
  /** Closes a panel (`closePanel`; a canvas takes the panels on it); true
   *  once the op went. */
  'panel.remove': { params: { workspaceId: string; panelId: string }; result: boolean }
  /** Moves a panel to the checkout `worktreeId` (a `switchesWorktree`
   *  panel); the core asks (`app.confirm`) when that would stop what runs
   *  in it. */
  'panel.setWorktree': { params: { workspaceId: string; panelId: string; worktreeId: string }; result: MobileActionResult }
  /** The panel types a surface can become where it sits. */
  'surface.choices': { params: { workspaceId: string; panelId: string }; result: MobilePanelChoice[] }
  /** Turns a surface into `type`, in place. */
  'surface.pick': { params: { workspaceId: string; panelId: string; type: string }; result: boolean }

  /** Shows a file's shared buffer in a view the app names `viewId`: its text
   *  as `text` events until `buffer.close`. */
  'buffer.open': { params: { viewId: string; workspaceId: string; path: string }; result: null }
  /** Replaces `length` UTF-16 units at `from` with `text`; answers with the
   *  buffer's version after the edit (one more than before unless changes
   *  made elsewhere came between). */
  'buffer.edit': { params: { viewId: string; from: number; length: number; text: string }; result: { version: number } }
  /** The buffer's whole text and its version. */
  'buffer.text': { params: { viewId: string }; result: { text: string; version: number } }
  'buffer.close': { params: { viewId: string }; result: null }
  /** Starts syncing a text file's buffer before its view opens it (an
   *  editor opening while its session's snapshot is on its way); held for a
   *  few seconds. Documents (images, PDFs) are skipped. */
  'buffer.warm': { params: { workspaceId: string; path: string }; result: null }
  /** A folder's entries on the runtime's machine, folders first. */
  'files.list': { params: { workspaceId: string; path: string }; result: MobileFileEntry[] }
  /** Files whose names match `query`, under `root` (the workspace root when
   *  omitted), best first. */
  'files.search': { params: { workspaceId: string; query: string; root?: string }; result: MobileFileMatch[] }
  /** A URL the workspace's web views load for a workspace file. */
  'files.url': { params: { workspaceId: string; path: string }; result: string }

  /** A browser panel's view: `panel.open`, and the view follows the session
   *  (`load` events) and reports what its pages do. */
  'browser.open': { params: { viewId: string; workspaceId: string; panelId: string }; result: null }
  'browser.navigated': { params: { viewId: string; tabId: string; url: string; title: string; inPage: boolean; canGoBack: boolean; canGoForward: boolean }; result: null }
  'browser.loading': { params: { viewId: string; tabId: string; loading: boolean; loadError: string | null }; result: null }
  'browser.title': { params: { viewId: string; tabId: string; title: string }; result: null }
  /** Native browser password UI; secrets travel only in explicit fill/save calls. */
  'browser.passwordSuggestions': { params: { viewId: string; tabId: string; url: string }; result: BrowserCredentialSuggestion[] }
  'browser.passwordForFill': { params: { viewId: string; tabId: string; url: string; id: string }; result: BrowserCredentialFill | null }
  'browser.passwordSaveDisposition': { params: { viewId: string; tabId: string; input: BrowserCredentialSaveInput }; result: BrowserCredentialSaveDisposition }
  'browser.savePassword': { params: { viewId: string; tabId: string; input: BrowserCredentialSaveInput }; result: BrowserCredentialSaveResult }


  /** Follows a panel's agent conversation as `chat` events for `viewId`
   *  until `agents.unwatch`; `pending` is a new agent's first prompt, on its
   *  way with the agent. */
  'agents.watch': { params: { viewId: string; workspaceId: string; panelId: string; subagentId?: string; pending?: string }; result: null }
  /** A file an item of a watched chat carries (`files`, a step's `file`), to
   *  preview; null when it cannot be shown. */
  'agents.preview': { params: { workspaceId: string; panelId: string; subagentId?: string; id: string; maxPixels?: number }; result: AgentFilePreview | null }
  /** Opens such a file where files open, reusing a panel showing it; answers
   *  with the panel, or null. */
  'agents.openFile': { params: { workspaceId: string; panelId: string; subagentId?: string; id: string }; result: string | null }
  'agents.unwatch': { params: { viewId: string }; result: null }
  /** Adds earlier items to the chat `viewId` shows: a `chat` event from 0. */
  'agents.more': { params: { viewId: string }; result: null }
  /** Sends a prompt to the agent (`cate agent send`): the runtime sends it
   *  once the agent can take one, whether or not the app is still there,
   *  and every chat of it shows where it is. `attachments`: paths
   *  `agents.attach` answered, which go with it (the prompt may then be
   *  empty). Fails only when no agent can take it. */
  'agents.send': { params: { workspaceId: string; panelId: string; prompt: string; attachments?: string[] }; result: MobileActionResult }
  /** Takes back a queued or failed prompt, for the composer; null when it
   *  is gone. */
  'agents.withdraw': { params: { workspaceId: string; panelId: string; promptId: string }; result: { prompt: string; attachments: string[] } | null }
  /** Uploads a photo or another file for a prompt's `attachments`, like a file
   *  dropped on the desktop: into the `.cate/tmp` of the checkout holding
   *  `near` (the workspace root's when omitted). `data` is base64. Answers
   *  with its path there. */
  'agents.attach': {
    params: { workspaceId: string; near?: string; name: string; data: string }
    result: { ok: true; path: string } | { ok: false; message: string }
  }
  /** Answers what the agent asks (`MobileChat.ask`, by its id); ok once the
   *  agent has the answer. */
  'agents.answer': { params: { workspaceId: string; panelId: string; askId: string; answer: AgentAnswer }; result: MobileActionResult }
  /** Stops the agent's turn (Esc, Ctrl-C); the agent stays. */
  'agents.interrupt': { params: { workspaceId: string; panelId: string }; result: MobileActionResult }
  /** The agent CLIs in registry order and whether the workspace root is a
   *  Git repository where the composer can offer a new worktree. */
  'agents.choices': { params: { workspaceId: string }; result: { choices: MobileAgentChoice[]; canCreateWorktree: boolean } }
  /** Starts agent CLI `agentId` on `prompt` in a new terminal; `worktree`
   *  runs it in a new worktree named after the prompt, `placement` puts its
   *  panel on a canvas. Answers with the panel that hosts it. */
  'agents.start': {
    params: { workspaceId: string; prompt: string; attachments?: string[]; agentId: AgentId; worktree: boolean; placement?: MobilePlacement }
    result: { ok: true; panelId: string } | { ok: false; message: string }
  }
  /** Shows the changes of the agent a panel hosts in a review panel filtered
   *  to it (reusing a review of its checkout); the review's id, or null. */
  'agents.review': { params: { workspaceId: string; panelId: string }; result: string | null }

  /** Connects two ends the way context flows between them; false when it
   *  cannot. */
  'relations.connect': { params: { workspaceId: string; a: RelationEnd; b: RelationEnd }; result: boolean }
  'relations.remove': { params: { workspaceId: string; relationId: string }; result: boolean }
  /** Removes the line from a direct end of `connected` to the panel (the
   *  status line's Disconnect). */
  'relations.disconnect': { params: { workspaceId: string; panelId: string; source: RelationEnd }; result: boolean }
  /** When the panel's prompts take the context that flows to it. */
  'relations.setContextMode': { params: { workspaceId: string; panelId: string; mode: RelationContextMode }; result: boolean }

  /** A review view's agents that can review or take its findings, by name
   *  (`reviewAgents`). */
  'review.agents': { params: { viewId: string }; result: MobileReviewAgent[] }
  /** Opens a changed file in the panel already showing it, else in a new
   *  one next to the review; its id, or null. */
  'review.openFile': { params: { viewId: string; path: string }; result: string | null }
  /** Moves a canvas node to `origin` (canvas coordinates), keeping its
   *  size; false when the op failed. */
  'canvas.moveNode': { params: { workspaceId: string; canvasId: string; nodeId: string; origin: { x: number; y: number } }; result: boolean }
  /** Where a new `subject` (a panel, a note, an area) goes on the canvas a
   *  canvas panel shows, planned as on every client for the part of it on
   *  screen (`visible`, empty when nothing is drawn), beside
   *  `sourcePanelId` when a panel opens it. Null without that canvas. */
  'canvas.plan': {
    params: { workspaceId: string; canvasPanelId: string; subject: PlacementSubject; visible: MobileCanvasRect; sourcePanelId?: string }
    result: MobilePlacementPlan | null
  }
  /** The spot at `point`, for placing anywhere instead. */
  'canvas.freeSpot': {
    params: { workspaceId: string; canvasPanelId: string; subject: PlacementSubject; point: Point; sourcePanelId?: string }
    result: MobileSpot | null
  }
  /** The answer to `spotRequest`; null opens nothing. */
  'canvas.answerSpot': { params: { id: string; spot: MobileSpot | null }; result: null }
  /** Adds a note at the picked `placement`, written by this device's person;
   *  its id, or null. */
  'canvas.addNote': { params: { workspaceId: string; placement: MobilePlacement; text: string }; result: string | null }
  /** Changes a note: its text, its color (null clears it) or, with
   *  `origin`, where it sits. False when the op failed. */
  'canvas.updateNote': { params: { workspaceId: string; canvasId: string; noteId: string; text?: string; origin?: Point }; result: boolean }
  'canvas.removeNote': { params: { workspaceId: string; canvasId: string; noteId: string }; result: boolean }
  /** Sends a note's text to an agent of `sendTo` as its prompt. */
  'canvas.sendNote': { params: { workspaceId: string; canvasId: string; noteId: string; panelId: string }; result: boolean }
  /** Changes a skill on a canvas: its color (null clears it) or, with
   *  `origin`, where it sits. False when the op failed. */
  'canvas.updateSkill': { params: { workspaceId: string; canvasId: string; skillId: string; origin?: Point }; result: boolean }
  /** Puts one of the workspace's skills on a canvas, centred on `center`. */
  'canvas.addSkill': { params: { workspaceId: string; canvasId: string; name: string; center: Point }; result: boolean }
  /** Takes a skill, or a list of them, off the canvas; they stay installed. */
  'canvas.removeSkill': { params: { workspaceId: string; canvasId: string; skillId: string }; result: boolean }
  /** Adds an area at the picked `placement`; its id, or null. */
  'canvas.addArea': { params: { workspaceId: string; placement: MobilePlacement }; result: string | null }
  /** Renames, resizes, recolors (null clears) or binds (null unbinds) an
   *  area. What it holds stays where it is. */
  'canvas.updateArea': { params: { workspaceId: string; canvasId: string; areaId: string; title?: string; worktreeId?: string | null; rect?: MobileCanvasRect }; result: boolean }
  /** Moves an area to `origin` with what it holds, as one undo step. */
  'canvas.moveArea': { params: { workspaceId: string; canvasId: string; areaId: string; origin: Point }; result: boolean }
  /** Removes an area, with `contents` what is in it too (`holds`): its panels
   *  close as `panel.remove` does, so the core may ask (`app.confirm`). False
   *  when a panel stays, and with it everything. */
  'canvas.removeArea': { params: { workspaceId: string; canvasId: string; areaId: string; contents: boolean }; result: boolean }
  /** The workspace's skills by name; with `panelId`, which of them that agent
   *  is given. Null when the computer does not answer. */
  'skills.list': { params: { workspaceId: string; panelId?: string }; result: MobileSkills | null }
  /** Gives an agent a skill, as a skill dropped on it on the desktop: beside
   *  it on its canvas, connected. True when it has it already; false when it
   *  could not, as for an agent on no canvas. */
  'agents.addSkill': { params: { workspaceId: string; panelId: string; name: string }; result: boolean }
  /** Opens the area's recorded edits in a new review (`openAreaChanges`);
   *  its panel id, or null. */
  'canvas.reviewArea': { params: { workspaceId: string; areaId: string }; result: string | null }

  /** Keeps the computer awake for a while (`power.set`). */
  'power.set': { params: { machine: string; duration: KeepAwakeDuration }; result: MobileActionResult }
  /** Where this device's pushes go and the key they are sealed with
   *  (`push.register`): the core registers them once with every computer it
   *  connects to. */
  'push.device': { params: { target: string; key: string }; result: null }
  /** Reads again whether alerts reach this phone (`MobileMachine.push`). */
  'push.refresh': { params: { machine: string }; result: null }
  /** Turns the computer's network access to Cate Connect, which pushes go
   *  through. */
  'push.useCateConnect': { params: { machine: string }; result: MobileActionResult }

  /** Loopback routing for the workspace's web views. WebKit never
   *  proxies loopback hosts, so the app listens on this phone's loopback at
   *  the runtime port a page needs and forwards each connection. The port to
   *  forward before loading `url`: null when its host is not loopback. */
  'loopback.port': { params: { url: string }; result: number | null }
  /** A byte stream to `port` on the runtime's machine, for one forwarded
   *  connection. */
  'stream.open': { params: { streamId: string; workspaceId: string; port: number }; result: null }
  'stream.write': { params: { streamId: string; data: string }; result: null }
  'stream.close': { params: { streamId: string }; result: null }
}

export type MobileOpResult = { ok: true; result: unknown } | { ok: false; message: string; code: string | null }

export interface MobilePanelChoice {
  type: string
  label: string
  icon: string
  /** It can be placed on a canvas. */
  canvas: boolean
}

export interface MobileFileEntry {
  name: string
  path: string
  isDirectory: boolean
}

export type MobileCoreMethod = keyof MobileCoreMethods
