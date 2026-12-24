// The workspace document: panel records, windows and the panels in them,
// canvases, relations and worktree metadata. The runtime holds it; every
// client mirrors it. All ids are created by the sender of the op that
// introduces them (crypto.randomUUID() on clients).

import type { Point, Rect } from '@workspace/canvas/contract'
import type { DockNode } from './dock'

export type PanelId = string
export type WindowId = string
export type CanvasId = string
export type NodeId = string
export type StackId = string
export type SplitId = string
export type RelationId = string
export type WorktreeId = string
export type ClientId = string
export type AreaId = string
export type NoteId = string
export type CanvasSkillId = string

/** The id of the one main window every document has. */
export const MAIN_WINDOW: WindowId = 'main'

/** Every panel type's name. The panel index holds one definition per name. */
export const PANEL_TYPES = ['terminal', 'editor', 'browser', 'review', 'canvas', 'surface'] as const
export type PanelType = (typeof PANEL_TYPES)[number]

export function isPanelType(value: unknown): value is PanelType {
  return typeof value === 'string' && (PANEL_TYPES as readonly string[]).includes(value)
}

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json }
export type JsonObject = { [key: string]: Json }

export interface PanelRecord {
  id: PanelId
  type: PanelType
  title: string
  worktreeId?: WorktreeId
  /** Canvas panels only, and required there: the canvas the panel shows. */
  canvasId?: CanvasId
  /** The type's own record fields, declared by its panel definition. */
  fields: JsonObject
}

/** A window holds a list of panels; how they are arranged (stacks, splits,
 *  tab order) is each client's own window layout (`client/document`). */
export interface DocWindow {
  id: WindowId
  kind: 'main' | 'detached'
  /** Empty only for the main window; a detached window is removed when its
   *  last panel leaves. */
  panels: PanelId[]
}

/** One node on a canvas: a mini dock at a rect. */
export interface CanvasNode {
  id: NodeId
  rect: Rect
  /** The node's mini dock; never empty (an emptied node is removed). */
  dock: DockNode
}

/** Longest name (an area's title, a note's author, a skill) and note text a
 *  document keeps. */
export const MAX_ITEM_NAME = 200
export const MAX_NOTE_TEXT = 20_000

/** What every canvas item is, whatever its kind: something at a place, with a
 *  color. */
export interface CanvasItemRecord {
  id: string
  rect: Rect
  /** The worktree palette color a person picked; absent is the default color.
   *  What it draws in is `itemColorKey`. */
  color?: string
}

/** A titled region of a canvas. What is in it is derived from position
 *  (`areaAt`, `workspace/canvas`), never stored. */
export interface CanvasArea extends CanvasItemRecord {
  id: AreaId
  title: string
  /** New panels created inside start in this worktree. */
  worktreeId?: WorktreeId
}

/** A short text on a canvas. */
export interface CanvasNote extends CanvasItemRecord {
  id: NoteId
  text: string
  /** Who wrote it: a person's device name or an agent's panel title. */
  author?: string
}

/** A skill on a canvas, or a list of them, for the agents it is connected to.
 *  Only names are kept; the files are the workspace's (`workspace/skills`). */
export interface CanvasSkill extends CanvasItemRecord {
  id: CanvasSkillId
  /** Each skill's folder in `.cate/skills/`, in the order shown: one or more,
   *  none twice. The size of `rect` follows how many (`skillSize`). */
  names: string[]
}

/** The kinds of canvas item and each one's record: what a canvas holds besides
 *  its nodes (`items.ts` handles them alike). */
export interface CanvasItems {
  area: CanvasArea
  note: CanvasNote
  skill: CanvasSkill
}
export type CanvasItemKind = keyof CanvasItems
/** One item, named. */
export interface CanvasItemRef { kind: CanvasItemKind; id: string }
export type CanvasItem = { [K in CanvasItemKind]: { kind: K; item: CanvasItems[K] } }[CanvasItemKind]

/** A canvas: its nodes, placed with `workspace/canvas` geometry, its areas,
 *  its notes and its skills. */
export interface CanvasModel {
  id: CanvasId
  /** In creation order: the last node is the newest. Stacking order is
   *  client state. */
  nodes: Record<NodeId, CanvasNode>
  areas: Record<AreaId, CanvasArea>
  notes: Record<NoteId, CanvasNote>
  skills: Record<CanvasSkillId, CanvasSkill>
}

export type RelationSide = 'top' | 'right' | 'bottom' | 'left'
export const RELATION_SIDES: readonly RelationSide[] = ['top', 'right', 'bottom', 'left']

/** An area's junctions: what flows into the area, and what flows out. */
export type AreaPort = 'in' | 'out'
export const AREA_PORTS: readonly AreaPort[] = ['in', 'out']

/** What a relation can start or end at. */
export type RelationEnd =
  | { kind: 'panel'; id: PanelId }
  | { kind: 'note'; id: NoteId }
  | { kind: 'skill'; id: CanvasSkillId }
  | { kind: 'area'; id: AreaId; port: AreaPort }

/** Context flows from `from` to `to`. */
export interface Relation {
  id: RelationId
  from: RelationEnd
  to: RelationEnd
  /** Sides of a panel, note or skill the curve leaves and enters by; a port has its
   *  own. */
  fromSide?: RelationSide
  toSide?: RelationSide
  /** Canvas-space point the drawn curve passes through at its midpoint. */
  waypoint?: Point
}

export type WorktreeStatus = 'creating' | 'ready' | 'removing'
export const WORKTREE_STATUSES: readonly WorktreeStatus[] = ['creating', 'ready', 'removing']

/** Cate's facts about one worktree. Live git facts (branch, primary) come
 *  from the repository service and are never stored here. */
export interface WorktreeMeta {
  id: WorktreeId
  /** Absolute path of the checkout. */
  path: string
  color: string
  label?: string
  prNumber?: number
  status: WorktreeStatus
}

export interface WorkspaceDocument {
  panels: Record<PanelId, PanelRecord>
  /** `MAIN_WINDOW` always exists. */
  windows: Record<WindowId, DocWindow>
  canvases: Record<CanvasId, CanvasModel>
  relations: Record<RelationId, Relation>
  worktrees: Record<WorktreeId, WorktreeMeta>
}

/** A new workspace: an empty main window and nothing else. */
export function createDocument(): WorkspaceDocument {
  return {
    panels: {},
    windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', panels: [] } },
    canvases: {},
    relations: {},
    worktrees: {},
  }
}
