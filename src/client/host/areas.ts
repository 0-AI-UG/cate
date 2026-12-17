// Canvas areas and notes from a client (architecture 9.3): the edits every
// shell makes to them, and sending a note to an agent. Views only draw and
// ask these.

import { areaOfRect, type Point, type Rect } from '@workspace/canvas/contract'
import {
  areaHoldings,
  dockPanels,
  moveAreaChanges,
  newAreaRect,
  newNoteRect,
  type AreaId,
  type AreaPatch,
  type CanvasId,
  type DocBatch,
  type DocChange,
  type NodeId,
  type NotePatch,
  type NoteId,
  type PanelId,
} from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { clientIdentity } from '@client/connections'
import { runtimeFor } from '@kernel/rpc/client'
import { newId } from './createPanel'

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

export function updateArea(workspaceId: string, canvasId: CanvasId, id: AreaId, patch: AreaPatch): boolean {
  return propose(workspaceId, { kind: 'updateArea', canvasId, id, patch })
}

export function updateNote(workspaceId: string, canvasId: CanvasId, id: NoteId, patch: NotePatch): boolean {
  return propose(workspaceId, { kind: 'updateNote', canvasId, id, patch })
}

export function removeArea(workspaceId: string, canvasId: CanvasId, id: AreaId): boolean {
  return propose(workspaceId, { kind: 'removeArea', canvasId, id })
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

/** The panels of the area a note is in, else of the whole canvas: whom a
 *  note can be sent to. */
export function notePanels(workspaceId: string, canvasId: CanvasId, noteId: NoteId): PanelId[] {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const canvas = doc?.canvases[canvasId]
  const note = canvas?.notes[noteId]
  if (!doc || !canvas || !note) return []
  const area = areaOfRect(Object.values(canvas.areas), note.rect)
  if (area) return areaHoldings(doc, canvasId, area.id).panels
  return Object.values(canvas.nodes).flatMap((node) => dockPanels(node.dock))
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
