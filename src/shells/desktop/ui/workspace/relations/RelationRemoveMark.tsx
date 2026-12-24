// Pressing a relation's line: a click anywhere on it removes it, a drag bends
// it. The mark shows where on the line the click goes.

import { X } from 'lucide-react'
import type { Point } from '@workspace/canvas/contract'
import { moveRelation, removeRelation } from './actions'
import { useRelationUi } from './state'

/** Screen px the pointer moves before a press on the line bends it. */
const DRAG_THRESHOLD = 3

/** A press on a line: released in place it removes the relation, dragged it
 *  moves the line's middle (`midpoint`) along. */
export function pressRelation(event: React.PointerEvent, { workspaceId, relationId, midpoint, zoom }: {
  workspaceId: string
  relationId: string
  midpoint: Point
  zoom: number
}): void {
  if (event.button !== 0) return
  event.stopPropagation()
  const start = { x: event.clientX, y: event.clientY }
  let last: Point | null = null

  // The line follows the pointer locally; the waypoint goes to the document as
  // one op when the drag ends.
  const move = (moveEvent: PointerEvent) => {
    const dx = moveEvent.clientX - start.x
    const dy = moveEvent.clientY - start.y
    if (!last && Math.hypot(dx, dy) < DRAG_THRESHOLD) return
    last = { x: midpoint.x + dx / zoom, y: midpoint.y + dy / zoom }
    useRelationUi.getState().previewWaypoint(relationId, last)
  }
  const stop = () => {
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', release)
    window.removeEventListener('pointercancel', stop)
    useRelationUi.getState().previewWaypoint(relationId, null)
  }
  const release = () => {
    if (last) moveRelation(workspaceId, relationId, last)
    else removeRelation(workspaceId, relationId)
    stop()
  }
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', release)
  window.addEventListener('pointercancel', stop)
}

/** The X on a line, at `at` in canvas space, in the color of the line it is
 *  on (the one under the pointer). The line under it takes the
 *  pointer; the keyboard reaches the button itself. */
export function RelationRemoveMark({ workspaceId, relationId, at, shown, scale }: {
  workspaceId: string
  relationId: string
  at: Point
  shown: boolean
  scale: number
}) {
  return (
    <button
      type="button"
      data-panel-relation-mark={relationId}
      aria-label="Remove connection"
      className={`pointer-events-none absolute z-[500] grid size-4 place-items-center rounded-full bg-focus-blue text-inverse shadow-md focus-visible:opacity-100 ${shown ? 'opacity-100' : 'opacity-0'}`}
      style={{ left: at.x, top: at.y, transform: `translate(-50%, -50%) scale(${scale})` }}
      onClick={() => removeRelation(workspaceId, relationId)}
    >
      <X size={10} strokeWidth={2.5} />
    </button>
  )
}
