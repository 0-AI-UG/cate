// Canvas areas and notes from a client (architecture 9.3): making them, and
// sending a note to an agent. Every shell uses these; views only draw.

import { areaOfRect, boundingRect, inflateRect, snapToGrid, type Point, type Rect } from '@workspace/canvas/contract'
import { areaHoldings, dockPanels, type AreaId, type CanvasId, type NodeId, type NoteId, type PanelId } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { clientIdentity } from '@client/connections'
import { runtimeFor } from '@kernel/rpc/client'
import { newId } from './createPanel'

export const AREA_DEFAULT_SIZE = { width: 1200, height: 800 }
export const NOTE_DEFAULT_SIZE = { width: 240, height: 160 }
/** Room an area made around a selection leaves on each side, and above for
 *  its header. */
const AREA_PADDING = 40

/** Adds an area with its top-left at `point`, or around `around` (canvas
 *  rects) when given. Returns its id, or null when the op was refused. */
export function createArea(workspaceId: string, canvasId: CanvasId, point: Point, around: readonly Rect[] = []): AreaId | null {
  const store = documentStoreFor(workspaceId)
  if (!store) return null
  const box = boundingRect(around)
  const rect: Rect = box ? inflateRect(box, AREA_PADDING) : { origin: snapToGrid(point), size: AREA_DEFAULT_SIZE }
  const id = newId()
  return store.propose({ kind: 'addArea', canvasId, area: { id, rect, title: 'New area' } }).ok ? id : null
}

/** Adds an empty note at `point`, written by this device's person. */
export function createNote(workspaceId: string, canvasId: CanvasId, point: Point, text = ''): NoteId | null {
  const store = documentStoreFor(workspaceId)
  if (!store) return null
  const id = newId()
  const author = clientIdentity().device.name
  const note = { id, rect: { origin: snapToGrid(point), size: NOTE_DEFAULT_SIZE }, text, ...(author ? { author } : {}) }
  return store.propose({ kind: 'addNote', canvasId, note }).ok ? id : null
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

/** The canvas rects of nodes, for `createArea` around a selection. */
export function nodeRects(workspaceId: string, canvasId: CanvasId, nodeIds: readonly NodeId[]): Rect[] {
  const nodes = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]?.nodes ?? {}
  return nodeIds.flatMap((id) => nodes[id] ? [nodes[id].rect] : [])
}
