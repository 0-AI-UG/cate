// New canvas items from the desktop canvas: areas and notes at the point its
// menu opened, else where the person places them, as a panel, straight into
// editing their text; skills where they are dropped.

import { createAreaAt, createNote, placeSkill } from '@client/host'
import { documentStoreFor } from '@client/document'
import { ensureSkill, type PickedSkill } from '@workspace/skills/client'
import { snapToGrid, type Point } from '@workspace/canvas/contract'
import { growthChanges, newAreaRect, SKILL_SIZE, spotFor, type CanvasItemKind, type CanvasSkillId, type RelationEnd } from '@workspace/document/contract'
import type { CanvasViewStore } from '../store'
import { canvasSetting } from '../settings'
import { selectionSize, type SelectionState } from '../selection'
import { editItem } from './gesture'

/** Screen space kept free on each side of a new item, for its bar above it,
 *  the tab bar and the canvas toolbar. */
const SHOW_MARGIN = 96

/** Centres the new, selected item, zooming out as far as it needs to be seen
 *  whole. Never zooms in. */
function showNewItem(store: CanvasViewStore): void {
  const { containerSize, cameraHeading, moveCamera, selectedRects } = store.getState()
  const [rect] = selectedRects()
  if (!rect) return
  const { origin, size } = rect
  const center = { x: origin.x + size.width / 2, y: origin.y + size.height / 2 }
  // A canvas not on screen has no size to fit into.
  if (containerSize.width <= 0 || containerSize.height <= 0) { moveCamera({ center }); return }
  const fit = Math.min((containerSize.width - 2 * SHOW_MARGIN) / size.width, (containerSize.height - 2 * SHOW_MARGIN) / size.height)
  moveCamera({ center, zoom: Math.min(cameraHeading().zoom, fit) })
}

/** Places an item through the canvas's placement (straight to its best spot
 *  with only one recommended), then selects it and edits its text. */
function placeItem(store: CanvasViewStore, kind: CanvasItemKind, create: (point: Point) => string | null, point?: Point): void {
  const place = (at: Point): string | null => {
    const id = create(at)
    if (id) {
      store.getState().selectItem({ kind, id })
      editItem({ kind, id })
    }
    return id
  }
  if (point) {
    // A note opens under the pointer; an area is larger than most views.
    if (place(snapToGrid(point)) && kind === 'area') showNewItem(store)
    return
  }
  store.getState().beginPlacement({
    subject: { kind },
    availability: 'new',
    existing: [],
    spots: canvasSetting('placementSpots'),
    place: (at) => {
      const id = place(at)
      if (id) showNewItem(store)
      return id
    },
    onCancelled: () => {},
  })
}

/** Adds a note at the point, else where the person places it. */
export function addCanvasNote(workspaceId: string, canvasId: string, store: CanvasViewStore, point?: Point): void {
  placeItem(store, 'note', (at) => createNote(workspaceId, canvasId, at), point)
}

/** Whether a new area goes around what is selected: panels, or several items.
 *  One item alone is what the area is placed beside. */
export const areaGoesAround = (s: Pick<SelectionState, 'selection' | 'selectedItems'>): boolean => s.selection.length > 0 || selectionSize(s) > 1

/** Adds an area around what is selected, else at the point, else where the
 *  person places it. */
export function addCanvasArea(workspaceId: string, canvasId: string, store: CanvasViewStore, point?: Point): void {
  const state = store.getState()
  const around = areaGoesAround(state) ? state.selectedRects() : []
  // Around things, the point says nothing.
  placeItem(store, 'area', (at) => createAreaAt(workspaceId, canvasId, newAreaRect(at, around)), around.length > 0 ? { x: 0, y: 0 } : point)
}

/** Puts a skill on the canvas where it was dropped, installing it first if
 *  needed. Dropped on an agent or a port (`end`) it goes beside that, connected
 *  to it and clear of what is there; on another skill, into its list. `from`
 *  is the list it was dragged out of. */
export function dropCanvasSkill(workspaceId: string, canvasId: string, skill: PickedSkill, at: { point: Point; end?: RelationEnd }, from?: CanvasSkillId): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const canvas = doc?.canvases[canvasId]
  if (!doc || !canvas || !ensureSkill(workspaceId, skill)) return false
  const to = at.end
  if (!to) return placeSkill(workspaceId, canvasId, skill.name, { point: at.point }, from)
  if (to.kind === 'skill') return placeSkill(workspaceId, canvasId, skill.name, { into: to.id }, from)
  const spot = spotFor(doc, canvas, { kind: 'skill' }, SKILL_SIZE, [to])
  return placeSkill(workspaceId, canvasId, skill.name, { point: spot.point, to, room: growthChanges(canvas, spot.grows) }, from)
}
