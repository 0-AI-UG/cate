// Canvas areas, notes and skills from a client: the edits every
// shell makes to them, and sending a note to an agent. Views only draw and
// ask these.

import type { Point, Rect } from '@workspace/canvas/contract'
import {
  areaHoldings,
  findItem,
  itemPatchChange,
  moveChanges,
  notePanels as panelsOfNote,
  newAreaRect,
  newNoteRect,
  addSkillNames,
  growthChanges,
  mergeSkills as mergeSkillsChanges,
  newSkillRect,
  removeItemChange,
  dockPanels,
  SKILL_SIZE,
  spotFor,
  takeSkillOut,
  type AreaId,
  type AreaPatch,
  type CanvasId,
  type CanvasItemPatch,
  type CanvasItemRef,
  type CanvasSkillId,
  type CanvasThings,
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
import { clientUi, errorMessage } from '@kernel/interaction'
import { workspaceFor } from '@kernel/rpc/client'
import { closeWith } from './close'
import { newId } from './createPanel'
import { moveAreaPanels } from './worktree'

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
  return createAreaAt(workspaceId, canvasId, newAreaRect(point, nodeRects(workspaceId, canvasId, around)))
}

/** Adds an area at `rect`. */
export function createAreaAt(workspaceId: string, canvasId: CanvasId, rect: Rect): AreaId | null {
  const id = newId()
  return propose(workspaceId, { kind: 'addArea', canvasId, area: { id, rect, title: 'New area' } }) ? id : null
}

/** Adds a note at `point`, written by this device's person. */
export function createNote(workspaceId: string, canvasId: CanvasId, point: Point, text = ''): NoteId | null {
  const id = newId()
  const author = clientIdentity().device.name
  const note = { id, rect: newNoteRect(point), text, ...(author ? { author } : {}) }
  return propose(workspaceId, { kind: 'addNote', canvasId, note }) ? id : null
}

/** Puts a skill on a canvas: at `point`, connected to `to` when given (`room`
 *  makes an area large enough for it), or in the list of the item `into`. `from` is the item it is taken out of. One
 *  undo step. */
export function placeSkill(
  workspaceId: string,
  canvasId: CanvasId,
  name: string,
  at: { point: Point; to?: RelationEnd; room?: DocChange[] } | { into: CanvasSkillId },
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
    changes.push(...at.room ?? [], { kind: 'addSkill', canvasId, skill: { id, rect: newSkillRect(at.point), names: [name] } })
    if (at.to) changes.push({ kind: 'addRelation', relation: { id: newId(), from: { kind: 'skill', id }, to: at.to } })
  }
  return changes.length === 0 || propose(workspaceId, { kind: 'batch', changes })
}

/** Gives a skill to an agent or a port: beside it on the canvas, clear of
 *  what is there, and connected to it. `from` is the item it is taken out of. */
export function giveSkill(workspaceId: string, canvasId: CanvasId, name: string, to: RelationEnd, from?: CanvasSkillId): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const canvas = doc?.canvases[canvasId]
  if (!doc || !canvas) return false
  const spot = spotFor(doc, canvas, { kind: 'skill' }, SKILL_SIZE, [to])
  return placeSkill(workspaceId, canvasId, name, { point: spot.point, to, room: growthChanges(canvas, spot.grows) }, from)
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

/** Moves or resizes an item of any kind. */
export function updateCanvasItem(workspaceId: string, canvasId: CanvasId, { kind, id }: CanvasItemRef, patch: CanvasItemPatch): boolean {
  return propose(workspaceId, itemPatchChange(canvasId, kind, id, patch))
}

/** Takes an item of any kind off a canvas. An area that holds something asks
 *  what goes with it. */
export function removeCanvasItem(workspaceId: string, canvasId: CanvasId, { kind, id }: CanvasItemRef): void {
  if (kind === 'area') void askRemoveArea(workspaceId, canvasId, id)
  else propose(workspaceId, removeItemChange(canvasId, kind, id))
}

/** Edits an area. Binding it to a worktree also moves its panels there, asking
 *  once about those that would lose work; unbinding leaves them where they are.
 *  False when the edit was refused. */
export async function updateArea(workspaceId: string, canvasId: CanvasId, id: AreaId, patch: AreaPatch): Promise<boolean> {
  if (!propose(workspaceId, { kind: 'updateArea', canvasId, id, patch })) return false
  if (patch.worktreeId) {
    try {
      await moveAreaPanels(workspaceId, canvasId, id)
    } catch (err) {
      clientUi().showError(errorMessage(err))
    }
  }
  return true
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
  return closeWithItems(workspaceId, canvasId, panels, [...items.map(({ kind, item }) => ({ kind, id: item.id })), { kind: 'area', id }], true)
}

/** Closes panels and takes items off their canvas, as one undo step. `agreed`:
 *  the person already chose to close them all. */
function closeWithItems(workspaceId: string, canvasId: CanvasId, panels: readonly PanelId[], items: readonly CanvasItemRef[], agreed = false): Promise<boolean> {
  return closeWith(workspaceId, { ids: panels, agreed: agreed || panels.length === 0 }, (now) => items
    .filter((item) => findItem(now, item.kind, item.id)?.canvasId === canvasId)
    .map((item) => removeItemChange(canvasId, item.kind, item.id)))
}

/** Takes what is selected off a canvas: the panels of its nodes through the
 *  one close flow, and its items with them. Of several things an area goes
 *  alone, since what it holds is selected or meant to stay; a single one asks. */
export async function removeFromCanvas(workspaceId: string, canvasId: CanvasId, { nodes, items }: CanvasThings): Promise<boolean> {
  const canvas = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]
  if (!canvas) return false
  if (nodes.length === 0 && items.length === 1 && items[0].kind === 'area') return askRemoveArea(workspaceId, canvasId, items[0].id)
  const panels = nodes.flatMap((id) => dockPanels(canvas.nodes[id]?.dock))
  return closeWithItems(workspaceId, canvasId, panels, items)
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
  return moveOnCanvas(workspaceId, canvasId, [{ things: { nodes: [], items: [{ kind: 'area', id }] }, by: delta }], canMoveNode)
}

/** Moves nodes and items of any kind, areas with what they hold, as one undo
 *  step. Nodes `canMoveNode` refuses (locked) stay. */
export function moveOnCanvas(
  workspaceId: string,
  canvasId: CanvasId,
  moves: readonly { things: CanvasThings; by: Point }[],
  canMoveNode: (nodeId: NodeId) => boolean = () => true,
): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const changes = doc ? moveChanges(doc, canvasId, moves, canMoveNode) : []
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
    await workspaceFor(workspaceId).agents.send({ panelId, prompt: text })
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
