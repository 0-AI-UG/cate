// Shape checks for values that cross the wire or come from disk. Each returns
// null when the value is well formed, or what is wrong with it.

import { isFiniteRect, type Point, type Rect } from '@workspace/canvas/contract'
import type { DockNode } from './dock'
import type { AreaPatch, DocChange, NotePatch, PanelPatch, PlaceTarget, RelationPatch, SkillPatch } from './ops'
import {
  AREA_PORTS,
  isPanelType,
  MAX_ITEM_NAME,
  MAX_NOTE_TEXT,
  RELATION_SIDES,
  WORKTREE_STATUSES,
  type CanvasItemKind,
  type Json,
  type RelationEnd,
} from './schema'

type Problem = string | null

export function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v)
}

/** A key of the document's records, so never a name every object inherits
 *  (`constructor`). */
export function isId(v: unknown): v is string {
  return typeof v === 'string' && v.length > 0 && !(v in Object.prototype)
}

export function isPoint(v: unknown): v is Point {
  return isObject(v) && Number.isFinite(v.x) && Number.isFinite(v.y)
}

/** A finite rect with a positive size. */
export function isRect(v: unknown): v is Rect {
  if (!isObject(v) || !isObject(v.origin) || !isObject(v.size)) return false
  const r = v as unknown as Rect
  return typeof r.origin.x === 'number' && typeof r.origin.y === 'number'
    && typeof r.size.width === 'number' && typeof r.size.height === 'number'
    && isFiniteRect(r)
}

export function isJson(v: unknown, depth = 0): v is Json {
  if (depth > 64) return false
  if (v === null || typeof v === 'boolean' || typeof v === 'string') return true
  if (typeof v === 'number') return Number.isFinite(v)
  if (Array.isArray(v)) return v.every((item) => isJson(item, depth + 1))
  if (isObject(v)) return Object.values(v).every((item) => isJson(item, depth + 1))
  return false
}

const optional = (v: unknown, check: (v: unknown) => boolean) => v === undefined || check(v)

export function checkRecord(v: unknown): Problem {
  if (!isObject(v)) return 'record is not an object'
  if (!isId(v.id)) return 'record id is missing'
  if (!isPanelType(v.type)) return `unknown panel type ${String(v.type)}`
  if (typeof v.title !== 'string') return 'record title is not a string'
  if (!optional(v.worktreeId, isId)) return 'record worktreeId is not an id'
  if (!isObject(v.fields) || !isJson(v.fields)) return 'record fields are not a JSON object'
  if (!optional(v.canvasId, isId)) return 'record canvasId is not an id'
  const known = ['id', 'type', 'title', 'worktreeId', 'canvasId', 'fields']
  if (Object.keys(v).some((key) => !known.includes(key))) return 'record has unknown keys'
  return null
}

const isSide = (v: unknown) => (RELATION_SIDES as readonly unknown[]).includes(v)

/** What an end of each kind must hold besides its kind and id. */
const END_FIELDS: Record<RelationEnd['kind'], Record<string, (v: unknown) => boolean>> = {
  panel: {},
  note: {},
  skill: {},
  area: { port: (v) => (AREA_PORTS as readonly unknown[]).includes(v) },
}

function isRelationEnd(v: unknown): boolean {
  if (!isObject(v) || !isId(v.id) || typeof v.kind !== 'string' || !Object.hasOwn(END_FIELDS, v.kind)) return false
  const fields = Object.entries(END_FIELDS[v.kind as RelationEnd['kind']])
  return Object.keys(v).length === 2 + fields.length && fields.every(([field, check]) => check(v[field]))
}

export function checkRelation(v: unknown): Problem {
  if (!isObject(v)) return 'relation is not an object'
  if (!isId(v.id)) return 'relation id is missing'
  if (!isRelationEnd(v.from) || !isRelationEnd(v.to)) return 'relation ends are malformed'
  if (!optional(v.fromSide, isSide) || !optional(v.toSide, isSide)) return 'unknown relation side'
  if (!optional(v.waypoint, isPoint)) return 'relation waypoint is not a point'
  const known = ['id', 'from', 'to', 'fromSide', 'toSide', 'waypoint']
  if (Object.keys(v).some((key) => !known.includes(key))) return 'relation has unknown keys'
  return null
}

export function checkWorktree(v: unknown): Problem {
  if (!isObject(v)) return 'worktree is not an object'
  if (!isId(v.id) || typeof v.path !== 'string' || !v.path) return 'worktree id or path is missing'
  if (typeof v.color !== 'string') return 'worktree color is not a string'
  if (!optional(v.label, (x) => typeof x === 'string')) return 'worktree label is not a string'
  if (!optional(v.prNumber, Number.isInteger)) return 'worktree prNumber is not an integer'
  if (!(WORKTREE_STATUSES as readonly unknown[]).includes(v.status)) return 'unknown worktree status'
  return null
}

const isText = (max: number) => (x: unknown) => typeof x === 'string' && x.length <= max
const isColor = (x: unknown) => typeof x === 'string' && x.length > 0 && x.length <= 64

function checkArea(v: unknown): Problem {
  if (!isObject(v)) return 'area is not an object'
  if (!isId(v.id)) return 'area id is missing'
  if (!isRect(v.rect)) return 'area rect is not a rect'
  if (!isText(MAX_ITEM_NAME)(v.title)) return 'area title is not a short string'
  if (!optional(v.color, isColor)) return 'area color is not a color'
  if (!optional(v.worktreeId, isId)) return 'area worktreeId is not an id'
  if (Object.keys(v).some((key) => !['id', 'rect', 'title', 'color', 'worktreeId'].includes(key))) return 'area has unknown keys'
  return null
}

function checkNote(v: unknown): Problem {
  if (!isObject(v)) return 'note is not an object'
  if (!isId(v.id)) return 'note id is missing'
  if (!isRect(v.rect)) return 'note rect is not a rect'
  if (!isText(MAX_NOTE_TEXT)(v.text)) return 'note text is not a string or too long'
  if (!optional(v.color, isColor)) return 'note color is not a color'
  if (!optional(v.author, isText(MAX_ITEM_NAME))) return 'note author is not a short string'
  if (Object.keys(v).some((key) => !['id', 'rect', 'text', 'color', 'author'].includes(key))) return 'note has unknown keys'
  return null
}

const isSkillNames = (v: unknown) =>
  Array.isArray(v) && v.length > 0 && new Set(v).size === v.length && v.every((name) => isId(name) && isText(MAX_ITEM_NAME)(name))

function checkSkill(v: unknown): Problem {
  if (!isObject(v)) return 'skill is not an object'
  if (!isId(v.id)) return 'skill id is missing'
  if (!isRect(v.rect)) return 'skill rect is not a rect'
  if (!isSkillNames(v.names)) return 'skill names are not distinct short strings'
  if (!optional(v.color, isColor)) return 'skill color is not a color'
  if (Object.keys(v).some((key) => !['id', 'rect', 'names', 'color'].includes(key))) return 'skill has unknown keys'
  return null
}

/** The shape of each kind of canvas item. */
export const ITEM_CHECKS: Record<CanvasItemKind, (v: unknown) => Problem> = { area: checkArea, note: checkNote, skill: checkSkill }

function checkAreaPatch(v: unknown): Problem {
  if (!isObject(v)) return 'patch is not an object'
  const p = v as AreaPatch
  if (Object.keys(p).some((key) => !['rect', 'title', 'color', 'worktreeId'].includes(key))) return 'area patch has unknown keys'
  if (!optional(p.rect, isRect)) return 'patch rect is not a rect'
  if (!optional(p.title, isText(MAX_ITEM_NAME))) return 'patch title is not a short string'
  if (!optional(p.color, (x) => x === null || isColor(x))) return 'patch color is not a color'
  if (!optional(p.worktreeId, (x) => x === null || isId(x))) return 'patch worktreeId is not an id'
  return null
}

function checkNotePatch(v: unknown): Problem {
  if (!isObject(v)) return 'patch is not an object'
  const p = v as NotePatch
  if (Object.keys(p).some((key) => !['rect', 'text', 'color'].includes(key))) return 'note patch has unknown keys'
  if (!optional(p.rect, isRect)) return 'patch rect is not a rect'
  if (!optional(p.text, isText(MAX_NOTE_TEXT))) return 'patch text is not a string or too long'
  if (!optional(p.color, (x) => x === null || isColor(x))) return 'patch color is not a color'
  return null
}

function checkSkillPatch(v: unknown): Problem {
  if (!isObject(v)) return 'patch is not an object'
  const p = v as SkillPatch
  if (Object.keys(p).some((key) => !['rect', 'names', 'color'].includes(key))) return 'skill patch has unknown keys'
  if (!optional(p.rect, isRect)) return 'patch rect is not a rect'
  if (!optional(p.names, isSkillNames)) return 'patch names are not distinct short strings'
  if (!optional(p.color, (x) => x === null || isColor(x))) return 'patch color is not a color'
  return null
}

/** A dock tree's own shape: stacks with tabs, splits with two or more
 *  children and positive ratios, never inside a split of the same direction.
 *  Ids across trees are checked by the caller. */
export function checkDock(v: unknown, depth = 0, parentDirection?: string): Problem {
  if (depth > 64) return 'dock tree is too deep'
  if (!isObject(v) || !isId(v.id)) return 'dock node has no id'
  const node = v as unknown as DockNode
  if (node.kind === 'stack') {
    if (!Array.isArray(node.panels) || node.panels.length === 0 || !node.panels.every(isId)) {
      return `stack ${node.id} has no tabs`
    }
    return null
  }
  if (node.kind === 'split') {
    if (node.direction !== 'horizontal' && node.direction !== 'vertical') return `split ${node.id} has no direction`
    if (node.direction === parentDirection) return `split ${node.id} runs in its parent's direction`
    if (!Array.isArray(node.children) || node.children.length < 2) return `split ${node.id} has fewer than two children`
    if (!Array.isArray(node.ratios) || node.ratios.length !== node.children.length
      || !node.ratios.every((r) => Number.isFinite(r) && r > 0)) return `split ${node.id} has bad ratios`
    for (const child of node.children) {
      const problem = checkDock(child, depth + 1, node.direction)
      if (problem) return problem
    }
    return null
  }
  return 'dock node is neither a stack nor a split'
}

function checkDockRef(v: unknown): Problem {
  if (!isObject(v)) return 'dock is not an object'
  return isId(v.canvasId) && isId(v.nodeId) ? null : 'dock names no node'
}

const SIDES = ['left', 'right', 'top', 'bottom']

export function checkTarget(v: unknown): Problem {
  if (!isObject(v)) return 'target is not an object'
  const t = v as unknown as PlaceTarget
  switch (t.to) {
    case 'stack':
      return checkDockRef(t.dock) ?? (isId(t.stackId) && (t.after === undefined || t.after === null || isId(t.after))
        ? null : 'bad stack target')
    case 'split':
      return checkDockRef(t.dock) ?? (isId(t.beside) && SIDES.includes(t.side) && isId(t.stackId) && isId(t.splitId)
        ? null : 'bad split target')
    case 'canvas':
      return isId(t.canvasId) && isId(t.nodeId) && isId(t.stackId) && isRect(t.rect) ? null : 'bad canvas target'
    case 'window':
      return isId(t.windowId) && (t.after === undefined || t.after === null || isId(t.after)) ? null : 'bad window target'
    default:
      return 'unknown target'
  }
}

function checkPanelPatch(v: unknown): Problem {
  if (!isObject(v)) return 'patch is not an object'
  const p = v as PanelPatch
  if (!optional(p.title, (x) => typeof x === 'string')) return 'patch title is not a string'
  if (!optional(p.worktreeId, (x) => x === null || isId(x))) return 'patch worktreeId is not an id'
  if (!optional(p.fields, (x) => isObject(x) && isJson(x))) return 'patch fields are not a JSON object'
  return null
}

function checkRelationPatch(v: unknown): Problem {
  if (!isObject(v)) return 'patch is not an object'
  const p = v as RelationPatch
  if (Object.keys(p).some((key) => !['fromSide', 'toSide', 'waypoint'].includes(key))) return 'relation patch has unknown keys'
  if (!optional(p.fromSide, (x) => x === null || isSide(x))) return 'unknown relation side'
  if (!optional(p.toSide, (x) => x === null || isSide(x))) return 'unknown relation side'
  if (!optional(p.waypoint, (x) => x === null || isPoint(x))) return 'patch waypoint is not a point'
  return null
}

/** The shape of one change, before any rule is checked against a document. */
export function checkChange(v: unknown): Problem {
  if (!isObject(v)) return 'change is not an object'
  const c = v as DocChange
  switch (c.kind) {
    case 'addPanel': return checkRecord(c.record) ?? checkTarget(c.at)
    case 'replacePanel':
      return checkRecord(c.record) ?? (c.discard === undefined || typeof c.discard === 'boolean' ? null : 'bad discard')
    case 'updatePanel': return isId(c.id) ? checkPanelPatch(c.patch) : 'no panel id'
    case 'removePanels':
      if (!Array.isArray(c.ids) || c.ids.length === 0 || !c.ids.every(isId)) return 'no panel ids'
      return c.discard === undefined || (Array.isArray(c.discard) && c.discard.every(isId)) ? null : 'bad discard ids'
    case 'placePanel': return isId(c.id) ? checkTarget(c.at) : 'no panel id'
    case 'setSplitRatio':
      return isId(c.splitId) && Array.isArray(c.ratios) && c.ratios.every((r) => Number.isFinite(r) && r > 0)
        ? null : 'bad split ratios'
    case 'setNodeRects':
      return isId(c.canvasId) && Array.isArray(c.rects)
        && c.rects.every((r) => isObject(r) && isId(r.nodeId) && isRect(r.rect)) ? null : 'bad node rects'
    case 'closeWindow':
      if (!isId(c.windowId)) return 'no window id'
      return c.discard === undefined || (Array.isArray(c.discard) && c.discard.every(isId)) ? null : 'bad discard ids'
    case 'addRelation': return checkRelation(c.relation)
    case 'updateRelation': return isId(c.id) ? checkRelationPatch(c.patch) : 'no relation id'
    case 'removeRelation': return isId(c.id) ? null : 'no relation id'
    case 'addArea': return isId(c.canvasId) ? checkArea(c.area) : 'no canvas id'
    case 'updateArea': return isId(c.canvasId) && isId(c.id) ? checkAreaPatch(c.patch) : 'no area id'
    case 'removeArea': return isId(c.canvasId) && isId(c.id) ? null : 'no area id'
    case 'addNote': return isId(c.canvasId) ? checkNote(c.note) : 'no canvas id'
    case 'updateNote': return isId(c.canvasId) && isId(c.id) ? checkNotePatch(c.patch) : 'no note id'
    case 'removeNote': return isId(c.canvasId) && isId(c.id) ? null : 'no note id'
    case 'addSkill': return isId(c.canvasId) ? checkSkill(c.skill) : 'no canvas id'
    case 'updateSkill': return isId(c.canvasId) && isId(c.id) ? checkSkillPatch(c.patch) : 'no skill id'
    case 'removeSkill': return isId(c.canvasId) && isId(c.id) ? null : 'no skill id'
    case 'setWorktree': return checkWorktree(c.worktree)
    case 'removeWorktree': return isId(c.id) ? null : 'no worktree id'
    default: {
      const unknown: never = c
      return `unknown change ${String((unknown as { kind?: unknown }).kind)}`
    }
  }
}
