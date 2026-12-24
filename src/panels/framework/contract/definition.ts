// What a panel type is: `panels/<type>/definition.ts`
// declares it once with `definePanel`. Pure: the daemon imports definitions,
// so they hold no components and no function that touches a session.

import type { CateApiNamespace } from '@kernel/api/contract'
import type { StoredShortcut } from '@kernel/interaction/contract'
import { isClientFeature, type ChannelSchema, type ClientFeature } from '@kernel/rpc/contract'
import type { Point, Size } from '@workspace/canvas/contract'
import { pathKey } from '@workspace/files/contract'
import type { RelationRole } from '@workspace/relations/contract'
import type {
  DocChange,
  JsonObject,
  PanelId,
  PanelRecord,
  PanelType,
  PlaceTarget,
  WorkspaceDocument,
} from '@workspace/document/contract'

/** Where a new panel goes. `at` wins; otherwise next to `near` (on its canvas
 *  or after it in its stack), otherwise the main window. */
export interface PanelPlacementOptions {
  at?: PlaceTarget
  /** What makes room for it at `at` (an area that grows), in the same op. */
  room?: DocChange[]
  near?: PanelId
  /** Canvas point to place near, when the panel lands on a canvas. */
  position?: Point
  /** `position` is a planned spot (`planPlacement`): taken as is. */
  exact?: boolean
  /** Its size when it lands on a canvas, in place of the type's default. */
  size?: Size
}

/** What every create accepts; a type's own options extend it. */
export interface PanelCreateOptions extends PanelPlacementOptions {
  title?: string
  worktreeId?: string
  /** Grouping for panels a `cate` caller creates (kernel/api targeting). */
  placementGroupId?: string
}

export interface PanelRecordInit {
  id: PanelId
  title?: string
  worktreeId?: string
  /** Canvas panels only: the canvas the new panel shows. */
  canvasId?: string
  fields?: JsonObject
}

/** Document access handed to `create`, so definitions stay pure. */
export interface PanelKit {
  newId(): PanelId
  /** A fresh record of `type`: its default title and the init's fields. */
  record(type: PanelType, init: PanelRecordInit): PanelRecord
  /** Adds and places the record; null when the placement failed. */
  add(record: PanelRecord, placement?: PanelPlacementOptions): PanelId | null
  document(): WorkspaceDocument
  /** "<base> N", unique among the document's panels of `type`. */
  numberedTitle(type: PanelType, base: string): string
  /** A chosen title made unique among the other panels. */
  uniqueTitle(title: string, panelId: PanelId): string
  worktreeIdForPath(path: string | undefined): string | undefined
}

/** An action of the focused panel (`panel.<type>.<id>`): a session op to
 *  send to it. Listed in the palette while a panel of the type is focused. */
export interface PanelCommand<Op = unknown> {
  id: string
  title: string
  /** Default key of the command's action (rebindable in Settings). */
  key?: StoredShortcut
  /** A key the view handles itself, shown next to the title. */
  keyHint?: StoredShortcut
  /** The session op it sends; without one the focused view of the type runs
   *  it (`onPanelShortcut` with the command's action id). */
  op?: Op
  /** Also listed in the menu bar's Panel menu, under the type's label. */
  menu?: boolean
  /** Hidden on clients without these features. */
  requires?: readonly ClientFeature[]
}

/** How people create a panel of the type: one `panel.new.<type>` action
 *  ("New <label>") and an entry in every creation menu (the canvas menu, the
 *  dock's new-tab menu, the empty dock, a surface's picker, the relation
 *  handle, the palette, File > New). */
export interface PanelCreation {
  /** Position in every creation menu. */
  order: number
  /** The action's and menus' title; defaults to "New <label>". */
  title?: string
  /** Default key of the `panel.new.<type>` action. */
  key?: StoredShortcut
  /** A new-panel button on the canvas toolbar. */
  toolbar?: boolean
  /** Created in a checkout: menus offer each ready worktree. */
  inWorktree?: boolean
  /** Opening a pull request in its checkout opens one of these. */
  onPullRequest?: boolean
}

/** A generic "open" action a panel type serves (`opens`). */
export type PanelOpenKind = 'file' | 'directory' | 'url' | 'text'

export interface PanelDefinition<
  Type extends PanelType = PanelType,
  Snapshot = unknown,
  Op = unknown,
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  Options extends PanelCreateOptions = any,
> {
  type: Type
  // --- Presentation ----------------------------------------------------------
  label: string
  /** An icon name the client's icon set resolves. */
  icon: string
  /** Style class of the icon on an active tab (a text color). */
  tint?: string
  defaultSize: Size
  minimumSize: Size
  /** Compact size for a drop onto a canvas from a dock; defaults to `defaultSize`. */
  dropSize?: Size
  // --- Flags -----------------------------------------------------------------
  /** False for containers that only live in docks (a canvas). */
  canLiveOnCanvas: boolean
  /** The panel moves between checkouts through its session (`switchWorktree`
   *  op, which may refuse with `dirty`); clients offer the switch (the
   *  desktop on its tab). Other types stay in the checkout they started in.
   *  With `placeholder`, the only types whose records keep a `worktreeId`
   *  (`holdsWorktree`). */
  switchesWorktree?: boolean
  /** Coding agents run in it: agent changes, titles and line totals are kept
   *  per panel of the type, and review agents start in one. At most one type
   *  sets it. (Taking relation context with a prompt is `relation.execution`.) */
  hostsAgent?: boolean
  /** Offered as a destination in the command palette. */
  navigable?: boolean
  /** People create it from menus; omitted for types only code creates. */
  creation?: PanelCreation
  /** What generic "open" actions create this type for, with the create
   *  option each passes: `file` (`filePath`; the session takes
   *  `openFile {path, line?, column?}`), `directory` (`cwd`), `url` (`url`;
   *  the session takes `newTab {url}`), `text` (an untitled panel; the
   *  session takes `setText {text}`). The first registered type wins. */
  opens?: readonly PanelOpenKind[]
  /** A picker that becomes the type the user chooses (`replacePanel`): what
   *  "Split Right" creates. At most one type sets it. It keeps the worktree it
   *  was opened in and hands it to the chosen type (`holdsWorktree`). */
  placeholder?: boolean
  /** The view hosts a native surface the client keeps mounted, and the page
   *  operations it runs there, each with the client feature it needs (the
   *  runtime sends an op only to a client that has it). */
  surface?: { ops: Readonly<Record<string, ClientFeature>> }
  // --- Record, schemas, API --------------------------------------------------
  /** Title of a fresh record when the creator gives none. */
  defaultTitle: string
  /** The type's fields on a fresh record. */
  fields?: (options: Options) => JsonObject
  /** The session channel: snapshot, change and op types, and the kind of
   *  byte stream it carries. */
  channel: ChannelSchema<Snapshot, Partial<Snapshot>, Op>
  /** The `cate.<type>.*` spec the session's `handleApi` serves. */
  api?: CateApiNamespace<any>
  /** Creates a panel through `kit`; defaults to one record with `fields`
   *  placed per the options. Returns the id, or null. */
  create?: (options: Options, kit: PanelKit) => PanelId | null
  // --- Hooks generic code asks instead of branching on the type -------------
  /** The checkout this panel works in (a terminal's cwd, an editor's file). */
  checkoutPath?: (record: PanelRecord) => string | undefined
  /** Raw keystrokes belong to the focused panel; app shortcuts yield. */
  ownsKeyboard?: boolean
  /** App shortcut actions the panel handles itself while focused. */
  claimsShortcuts?: readonly string[]
  commands?: readonly PanelCommand<Op>[]
  /** Secondary line in the palette's panel list (default: the label). */
  describe?: (record: PanelRecord) => string | undefined
  /** Dock chrome: `flushTabBar` drops the tab bar divider; `floatingTabBar` floats the tab bar over the
   *  view (a canvas, whose grid shows behind it; its tab also springs open
   *  sooner during a drag, since it is a drop surface). */
  chrome?: { flushTabBar?: boolean; floatingTabBar?: boolean }
  /** Enables connections and supplies this panel type’s context and file-sharing capabilities. */
  relation?: RelationRole
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type AnyPanelDefinition = PanelDefinition<PanelType, any, any, any>

/** Declares a panel type. `const` keeps literal flags visible to derived types. */
export const definePanel = <const Definition extends AnyPanelDefinition>(definition: Definition): Definition => definition

/** What is wrong with a definition; empty when nothing. The contract test
 *  runs it over every definition. */
/** Whether records of the type keep a `worktreeId`: types that run in a
 *  checkout, and the placeholder. The panel kit drops it on every other type. */
export function holdsWorktree(definition: AnyPanelDefinition): boolean {
  return !!(definition.switchesWorktree || definition.placeholder)
}

interface WorkingPanel {
  id: PanelId
  /** The path it works on (its `checkoutPath`). */
  path: string
}

function workingPanels(doc: WorkspaceDocument, definition: AnyPanelDefinition): WorkingPanel[] {
  return Object.values(doc.panels).flatMap((panel) => {
    const path = panel.type === definition.type ? definition.checkoutPath?.(panel) : undefined
    return path === undefined ? [] : [{ id: panel.id, path }]
  })
}

/** The panel of the type already working on `path`, compared as paths
 *  (`pathKey`), else as files: `realPaths` resolves links, so a file opened
 *  under another name is found too. Client and runtime reuse a panel for a
 *  file by this one rule. `then` creates one when there is none, in the same
 *  step as the last look, so a file asked for twice at once opens once. */
export async function withPanelWorkingOn<T>(
  doc: () => WorkspaceDocument,
  definition: AnyPanelDefinition,
  path: string,
  realPaths: (paths: string[]) => Promise<string[]>,
  then: (panel: WorkingPanel | undefined) => T | Promise<T>,
): Promise<T> {
  const named = () => workingPanels(doc(), definition).find((panel) => pathKey(panel.path) === pathKey(path))
  const others = workingPanels(doc(), definition)
  if (!others.length || named()) return then(named())
  const [target, ...real] = await realPaths([path, ...others.map((panel) => panel.path)])
  const linked = others.find((_, index) => pathKey(real[index]) === pathKey(target))
  return then(named() ?? (linked && doc().panels[linked.id] ? linked : undefined))
}

export function definitionProblems(definition: AnyPanelDefinition): string[] {
  const problems: string[] = []
  const unknownFeatures = (list: readonly unknown[] | undefined, where: string) => {
    for (const feature of list ?? []) if (!isClientFeature(feature)) problems.push(`${where} requires unknown feature "${String(feature)}"`)
  }
  for (const command of definition.commands ?? []) unknownFeatures(command.requires, `command ${command.id}`)
  if (typeof definition.icon !== 'string' || !definition.icon) problems.push('icon must be a name')
  if (definition.creation && !Number.isFinite(definition.creation.order)) problems.push('creation order must be a number')
  if (definition.channel?.kind !== 'channel') problems.push('channel schema is missing')
  return problems
}
