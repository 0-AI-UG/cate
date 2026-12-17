// Areas and notes read from the document: which area a panel or note is in,
// and what an area holds. Membership comes from position (`workspace/canvas`
// areas), never from a stored list.

import { areaContents, areaOfRect, parentArea } from '@workspace/canvas/contract'
import { dockPanels } from './dock'
import type { PlaceTarget } from './ops'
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

