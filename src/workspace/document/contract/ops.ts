// Document ops. Every op names what it changes by id, never by position. A
// change is one edit; an op is a change (or an atomic batch of changes) with
// the opId the runtime dedupes on.

import type { Point, Rect } from '@workspace/canvas/contract'
import type { DockNodeId, SplitSide } from './dock'
import type {
  AreaId,
  CanvasArea,
  CanvasId,
  CanvasNote,
  CanvasSkill,
  CanvasSkillId,
  ClientId,
  Json,
  NodeId,
  NoteId,
  PanelId,
  PanelRecord,
  Relation,
  RelationId,
  RelationSide,
  SplitId,
  StackId,
  WindowId,
  WorktreeId,
  WorktreeMeta,
} from './schema'

/** A client numbers its ops 1, 2, 3, ... The runtime applies each
 *  `(clientId, counter)` at most once. */
export interface OpId {
  clientId: ClientId
  counter: number
}

/** A canvas node's mini dock, the one kind of dock tree the document holds. */
export interface CanvasDockRef {
  canvasId: CanvasId
  nodeId: NodeId
}

/** A dock a client draws: a window's (its window layout, client state) or a
 *  canvas node's mini dock (in the document). */
export type DockRef = { windowId: WindowId } | CanvasDockRef

/** Where a panel goes. New ids (`stackId` and `splitId` of a split, the
 *  node of a canvas target, the window of a window target) are the sender's. */
export type PlaceTarget =
  /** A tab in an existing stack of a canvas node: after `after`, first when
   *  null, last when absent or when `after` is not in the stack. */
  | { to: 'stack'; dock: CanvasDockRef; stackId: StackId; after?: PanelId | null }
  /** A new stack `stackId` beside the stack or split `beside` of a canvas
   *  node. `splitId` is used only when a new split node is needed. */
  | { to: 'split'; dock: CanvasDockRef; beside: DockNodeId; side: SplitSide; stackId: StackId; splitId: SplitId }
  /** A new canvas node. */
  | { to: 'canvas'; canvasId: CanvasId; nodeId: NodeId; stackId: StackId; rect: Rect }
  /** Into a window's panel list: after `after`, first when null, last when
   *  absent or when `after` is not in the list. A new id makes a new
   *  detached window. Where the panel shows in the window is each client's
   *  window layout. */
  | { to: 'window'; windowId: WindowId; after?: PanelId | null }

export interface PanelPatch {
  title?: string
  /** null unbinds. */
  worktreeId?: WorktreeId | null
  /** Merged key by key; null removes the key. */
  fields?: { [key: string]: Json }
}

/** A panel record field: a person chose the title (a rename, or a title given
 *  when the panel was made), so an agent's session title never replaces it. */
export const PANEL_TITLE_CHOSEN_FIELD = 'titleUserOverridden'

/** A person renaming a panel. */
export function renamePanelChange(id: PanelId, title: string): DocChange {
  return { kind: 'updatePanel', id, patch: { title, fields: { [PANEL_TITLE_CHOSEN_FIELD]: true } } }
}

export interface RelationPatch {
  fromSide?: RelationSide | null
  toSide?: RelationSide | null
  waypoint?: Point | null
}

/** null clears an optional field. */
export interface AreaPatch {
  rect?: Rect
  title?: string
  color?: string | null
  worktreeId?: WorktreeId | null
}

/** null clears an optional field. */
export interface NotePatch {
  rect?: Rect
  text?: string
  color?: string | null
}

/** null clears an optional field. */
export interface SkillPatch {
  rect?: Rect
  names?: string[]
  color?: string | null
}

export type DocChange =
  | { kind: 'addPanel'; record: PanelRecord; at: PlaceTarget }
  /** Same id and placement, new type and fields (a surface becoming the
   *  picked type). The old session is dropped, so like a removal it is
   *  refused `dirty` when that would lose work, unless `discard` is set. */
  | { kind: 'replacePanel'; record: PanelRecord; discard?: boolean }
  | { kind: 'updatePanel'; id: PanelId; patch: PanelPatch }
  /** `discard`: panels whose unsaved work the user chose to drop.
   *  Without it, a removal that would lose work is refused `dirty`. */
  | { kind: 'removePanels'; ids: PanelId[]; discard?: PanelId[] }
  | { kind: 'placePanel'; id: PanelId; at: PlaceTarget }
  /** A split of a canvas node's mini dock. */
  | { kind: 'setSplitRatio'; splitId: SplitId; ratios: number[] }
  | { kind: 'setNodeRects'; canvasId: CanvasId; rects: { nodeId: NodeId; rect: Rect }[] }
  /** Removes the window's panels; `discard` as for `removePanels`. */
  | { kind: 'closeWindow'; windowId: WindowId; discard?: PanelId[] }
  | { kind: 'addRelation'; relation: Relation }
  | { kind: 'updateRelation'; id: RelationId; patch: RelationPatch }
  | { kind: 'removeRelation'; id: RelationId }
  | { kind: 'addArea'; canvasId: CanvasId; area: CanvasArea }
  | { kind: 'updateArea'; canvasId: CanvasId; id: AreaId; patch: AreaPatch }
  | { kind: 'removeArea'; canvasId: CanvasId; id: AreaId }
  | { kind: 'addNote'; canvasId: CanvasId; note: CanvasNote }
  | { kind: 'updateNote'; canvasId: CanvasId; id: NoteId; patch: NotePatch }
  | { kind: 'removeNote'; canvasId: CanvasId; id: NoteId }
  | { kind: 'addSkill'; canvasId: CanvasId; skill: CanvasSkill }
  | { kind: 'updateSkill'; canvasId: CanvasId; id: CanvasSkillId; patch: SkillPatch }
  | { kind: 'removeSkill'; canvasId: CanvasId; id: CanvasSkillId }
  | { kind: 'setWorktree'; worktree: WorktreeMeta }
  | { kind: 'removeWorktree'; id: WorktreeId }

export interface DocBatch {
  kind: 'batch'
  changes: DocChange[]
}

export type DocOp = (DocChange | DocBatch) & { opId: OpId }

/** `gone`: the op names an id that does not exist. `rejected`: the op is
 *  malformed or breaks a rule (unknown panel type, a canvas on a canvas, an
 *  id already in use, ...). */
/** `dirty`: a removal that would lose work without the user's choice. */
export type OpErrorCode = 'gone' | 'rejected' | 'dirty'

export interface OpError {
  code: OpErrorCode
  message: string
}

export interface OpResult<D> {
  doc: D
  error?: OpError
}

export function sameOpId(a: OpId, b: OpId): boolean {
  return a.clientId === b.clientId && a.counter === b.counter
}

/** The changes an op makes, in order. */
export function opChanges(op: DocChange | DocBatch): DocChange[] {
  return op.kind === 'batch' ? op.changes : [op]
}
