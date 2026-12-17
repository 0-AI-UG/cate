// Areas and notes read from the document: which area a panel or note is in,
// and what an area holds. Membership comes from position (`workspace/canvas`
// areas), never from a stored list.

import { areaContents, areaOfRect, parentArea, type Rect } from '@workspace/canvas/contract'
import { dockPanels } from './dock'
import type { DocChange, PlaceTarget } from './ops'
import type { AreaId, CanvasArea, CanvasId, CanvasModel, CanvasNode, CanvasNote, NodeId, PanelId, WorkspaceDocument, WorktreeId } from './schema'

type Doc = WorkspaceDocument

/** The canvas node a panel is a tab of, or null for a panel not on a canvas. */
export function canvasNodeOf(doc: Doc, panelId: PanelId): { canvas: CanvasModel; node: CanvasNode } | null {
  for (const canvas of Object.values(doc.canvases)) {
    for (const node of Object.values(canvas.nodes)) {
      if (dockPanels(node.dock).includes(panelId)) return { canvas, node }
    }
  }
  return null
}

/** The area a panel sits in (its node's center), or null. */
export function areaOfPanel(doc: Doc, panelId: PanelId): { canvasId: CanvasId; area: CanvasArea } | null {
  const at = canvasNodeOf(doc, panelId)
  const area = at ? areaOfRect(Object.values(at.canvas.areas), at.node.rect) : null
  return at && area ? { canvasId: at.canvas.id, area } : null
}

/** An area by id, on whichever canvas holds it. */
export function findArea(doc: Doc, areaId: AreaId): { canvasId: CanvasId; area: CanvasArea } | null {
  for (const canvas of Object.values(doc.canvases)) {
    const area = canvas.areas[areaId]
    if (area) return { canvasId: canvas.id, area }
  }
  return null
}

/** The worktree an area is bound to, while that worktree exists. */
export function areaWorktree(doc: Doc, area: CanvasArea): WorktreeId | undefined {
  return area.worktreeId && doc.worktrees[area.worktreeId] ? area.worktreeId : undefined
}

/** The worktree of the bound area a new canvas node at `at` lands in. */
export function areaWorktreeAt(doc: Doc, at: PlaceTarget): WorktreeId | undefined {
  if (at.to !== 'canvas') return undefined
  const area = areaOfRect(Object.values(doc.canvases[at.canvasId]?.areas ?? {}), at.rect)
  return area ? areaWorktree(doc, area) : undefined
}

export interface AreaHoldings {
  nodes: NodeId[]
  panels: PanelId[]
  notes: CanvasNote[]
  /** Areas nested inside it. */
  areas: AreaId[]
}

/** What an area holds, nested areas included: the nodes, their panels, the
 *  notes and the nested areas. Empty for an unknown area. */
export function areaHoldings(doc: Doc, canvasId: CanvasId, areaId: AreaId): AreaHoldings {
  const canvas = doc.canvases[canvasId]
  if (!canvas?.areas[areaId]) return { nodes: [], panels: [], notes: [], areas: [] }
  const areas = Object.values(canvas.areas)
  const nodes = areaContents(areas, areaId, Object.values(canvas.nodes)).items
  const inside = areaContents(areas, areaId, Object.values(canvas.notes))
  return {
    nodes: nodes.map((node) => node.id),
    panels: nodes.flatMap((node) => dockPanels(node.dock)),
    notes: inside.items,
    areas: inside.areas.map((area) => area.id),
  }
}

/** The notes that are context for agents in this area: its own and those of
 *  the areas around it, outermost first, in creation order within an area. */
export function areaContextNotes(doc: Doc, canvasId: CanvasId, areaId: AreaId): { area: CanvasArea; notes: CanvasNote[] }[] {
  const canvas = doc.canvases[canvasId]
  if (!canvas?.areas[areaId]) return []
  const areas = Object.values(canvas.areas)
  const notes = Object.values(canvas.notes)
  const out: { area: CanvasArea; notes: CanvasNote[] }[] = []
  const seen = new Set<string>()
  for (let area: CanvasArea | null = canvas.areas[areaId]; area && !seen.has(area.id); area = parentArea(areas, area)) {
    seen.add(area.id)
    const own = notes.filter((note) => areaOfRect(areas, note.rect)?.id === area!.id && note.text.trim())
    if (own.length) out.unshift({ area, notes: own })
  }
  return out
}


const shifted = (r: Rect, dx: number, dy: number): Rect => ({ origin: { x: r.origin.x + dx, y: r.origin.y + dy }, size: r.size })

/** The changes that move an area by (dx, dy) with what it holds (nested
 *  areas, nodes, notes), as one batch. `canMoveNode` leaves pinned nodes
 *  where they are. Empty for an unknown area or no movement. */
export function moveAreaChanges(
  doc: Doc,
  canvasId: CanvasId,
  areaId: AreaId,
  delta: { x: number; y: number },
  canMoveNode: (nodeId: NodeId) => boolean = () => true,
): DocChange[] {
  const canvas = doc.canvases[canvasId]
  const area = canvas?.areas[areaId]
  if (!area || (delta.x === 0 && delta.y === 0)) return []
  const held = areaHoldings(doc, canvasId, areaId)
  const changes: DocChange[] = [{ kind: 'updateArea', canvasId, id: areaId, patch: { rect: shifted(area.rect, delta.x, delta.y) } }]
  for (const id of held.areas) {
    changes.push({ kind: 'updateArea', canvasId, id, patch: { rect: shifted(canvas.areas[id].rect, delta.x, delta.y) } })
  }
  const rects = held.nodes.filter(canMoveNode).map((nodeId) => ({ nodeId, rect: shifted(canvas.nodes[nodeId].rect, delta.x, delta.y) }))
  if (rects.length) changes.push({ kind: 'setNodeRects', canvasId, rects })
  for (const note of held.notes) {
    changes.push({ kind: 'updateNote', canvasId, id: note.id, patch: { rect: shifted(note.rect, delta.x, delta.y) } })
  }
  return changes
}
