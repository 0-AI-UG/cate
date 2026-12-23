// Canvas areas, notes and skills from a client: the edits every
// shell makes to them, and sending a note to an agent. Views only draw and
// ask these.

import type { Point, Rect } from '@workspace/canvas/contract'
import {
  areaHoldings,
  findItem,
  moveAreaChanges,
  notePanels as panelsOfNote,
  newAreaRect,
  newNoteRect,
  addSkillNames,
  mergeSkills as mergeSkillsChanges,
  newSkillRect,
  removeItemChange,
  takeSkillOut,
  type AreaId,
  type AreaPatch,
  type CanvasId,
  type CanvasSkillId,
  type DocBatch,
  type DocChange,
  type NodeId,
  type NotePatch,
  type NoteId,
  type PanelId,
  type RelationEnd,
  type SkillPatch,
} from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { clientIdentity } from '@client/connections'
import { clientUi } from '@kernel/interaction'
import { runtimeFor } from '@kernel/rpc/client'
import { closeAsked } from './close'
import { newId } from './createPanel'

declare module '@kernel/interaction/contract' {
  interface ClientUi {
    /** An area that holds something is to go: alone, or with the `panels` and
     *  canvas `items` in it? A shell whose own menu offers both installs none. */
    confirmRemoveArea?(request: { title: string; panels: number; items: number }): Promise<'area' | 'contents' | 'cancel'>
  }
}

const propose = (workspaceId: string, change: DocChange | DocBatch): boolean =>
  documentStoreFor(workspaceId)?.propose(change).ok ?? false

/** Adds an area with its top-left at `point`, or around the nodes `around`
 *  when given. Returns its id, or null when it was refused. */
export function createArea(workspaceId: string, canvasId: CanvasId, point: Point, around: readonly NodeId[] = []): AreaId | null {
  const id = newId()
  const rect = newAreaRect(point, nodeRects(workspaceId, canvasId, around))
  return propose(workspaceId, { kind: 'addArea', canvasId, area: { id, rect, title: 'New area' } }) ? id : null
}

/** Adds a note at `point`, written by this device's person. */
export function createNote(workspaceId: string, canvasId: CanvasId, point: Point, text = ''): NoteId | null {
  const id = newId()
  const author = clientIdentity().device.name
  const note = { id, rect: newNoteRect(point), text, ...(author ? { author } : {}) }
  return propose(workspaceId, { kind: 'addNote', canvasId, note }) ? id : null
}

/** Puts a skill on a canvas: at `point`, connected to `to` when given, or in
 *  the list of the item `into`. `from` is the item it is taken out of. One
 *  undo step. */
export function placeSkill(
  workspaceId: string,
  canvasId: CanvasId,
  name: string,
  at: { point: Point; to?: RelationEnd } | { into: CanvasSkillId },
  from?: CanvasSkillId,
): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  if (!doc) return false
  const changes = from ? takeSkillOut(doc, from, name) : []
  if ('into' in at) {
    // Back where it came from.
    if (at.into === from) return true
    changes.push(...addSkillNames(doc, at.into, [name]))
  } else {
    const id = newId()
    changes.push({ kind: 'addSkill', canvasId, skill: { id, rect: newSkillRect(at.point), names: [name] } })
    if (at.to) changes.push({ kind: 'addRelation', relation: { id: newId(), from: { kind: 'skill', id }, to: at.to } })
  }
  return changes.length === 0 || propose(workspaceId, { kind: 'batch', changes })
}

/** Joins a skill item into another: one list, one undo step. */
export function mergeSkills(workspaceId: string, id: CanvasSkillId, into: CanvasSkillId): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const changes = doc ? mergeSkillsChanges(doc, id, into) : []
  return changes.length > 0 && propose(workspaceId, { kind: 'batch', changes })
}

export function updateSkill(workspaceId: string, canvasId: CanvasId, id: CanvasSkillId, patch: SkillPatch): boolean {
  return propose(workspaceId, { kind: 'updateSkill', canvasId, id, patch })
}

/** Takes a skill item off a canvas, or only the skill `name` of its list; it
 *  stays installed. */
export function removeSkill(workspaceId: string, canvasId: CanvasId, id: CanvasSkillId, name?: string): boolean {
  if (name === undefined) return propose(workspaceId, removeItemChange(canvasId, 'skill', id))
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const [change] = doc ? takeSkillOut(doc, id, name) : []
  return !!change && propose(workspaceId, change)
}

export function updateArea(workspaceId: string, canvasId: CanvasId, id: AreaId, patch: AreaPatch): boolean {
  return propose(workspaceId, { kind: 'updateArea', canvasId, id, patch })
}

export function updateNote(workspaceId: string, canvasId: CanvasId, id: NoteId, patch: NotePatch): boolean {
  return propose(workspaceId, { kind: 'updateNote', canvasId, id, patch })
}

/** Removes an area: alone, or with every panel and item in it, as one undo
 *  step. The panels go through the one close flow, so each that would lose
 *  work (a running agent, unsaved text) asks first; a no keeps everything. */
export async function removeArea(workspaceId: string, canvasId: CanvasId, id: AreaId, { contents }: { contents: boolean }): Promise<boolean> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  if (!doc?.canvases[canvasId]?.areas[id]) return false
  if (!contents) return propose(workspaceId, removeItemChange(canvasId, 'area', id))
  const { panels, items } = areaHoldings(doc, canvasId, id)
  const going = [...items.map(({ kind, item }) => ({ kind, id: item.id })), { kind: 'area' as const, id }]
  return closeAsked(workspaceId, panels, (now) => going
    .filter((item) => findItem(now, item.kind, item.id)?.canvasId === canvasId)
    .map((item) => removeItemChange(canvasId, item.kind, item.id)))
}

/** Asks what goes with an area, then removes it. An empty one goes at once. */
export async function askRemoveArea(workspaceId: string, canvasId: CanvasId, id: AreaId): Promise<boolean> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const area = doc?.canvases[canvasId]?.areas[id]
  if (!doc || !area) return false
  const { panels, items } = areaHoldings(doc, canvasId, id)
  const choice = panels.length + items.length === 0
    ? 'area'
    : await clientUi().confirmRemoveArea?.({ title: area.title, panels: panels.length, items: items.length }) ?? 'cancel'
  return choice !== 'cancel' && removeArea(workspaceId, canvasId, id, { contents: choice === 'contents' })
}

export function removeNote(workspaceId: string, canvasId: CanvasId, id: NoteId): boolean {
  return propose(workspaceId, { kind: 'removeNote', canvasId, id })
}

/** Moves an area by `delta` with what it holds, as one undo step. Nodes
 *  `canMoveNode` refuses (locked) stay. */
export function moveArea(
  workspaceId: string,
  canvasId: CanvasId,
  id: AreaId,
  delta: Point,
  canMoveNode: (nodeId: NodeId) => boolean = () => true,
): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const changes = doc ? moveAreaChanges(doc, canvasId, id, delta, canMoveNode) : []
  return changes.length > 0 && propose(workspaceId, { kind: 'batch', changes })
}

/** Whom a note can be sent to (`notePanels` of the document). */
export function notePanels(workspaceId: string, canvasId: CanvasId, noteId: NoteId): PanelId[] {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  return doc ? panelsOfNote(doc, canvasId, noteId) : []
}

/** Sends a note's text to an agent as its prompt, through the runtime's one
 *  prompt path (queued while the agent is busy). */
export async function sendNoteToAgent(workspaceId: string, canvasId: CanvasId, noteId: NoteId, panelId: PanelId): Promise<boolean> {
  const text = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]?.notes[noteId]?.text.trim()
  if (!text) return false
  try {
    await runtimeFor(workspaceId).agents.send({ panelId, prompt: text })
    return true
  } catch {
    return false
  }
}

/** The canvas rects of nodes. */
function nodeRects(workspaceId: string, canvasId: CanvasId, nodeIds: readonly NodeId[]): Rect[] {
  const nodes = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]?.nodes ?? {}
  return nodeIds.flatMap((id) => nodes[id] ? [nodes[id].rect] : [])
}
