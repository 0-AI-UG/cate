import { X } from 'lucide-react'
import { useRef, useState } from 'react'
import { Tooltip } from '../../kernel/interaction'
import type { Point } from '@workspace/canvas/contract'
import { moveRelation, removeRelation } from './actions'
import { useRelationCanvas } from './host'
import { useRelationUi } from './state'

export function PanelRelationSelector({ workspaceId, relationId, position }: {
  workspaceId: string
  relationId: string
  position: Point
}) {
  const [dragging, setDragging] = useState(false)
  const canvasStore = useRelationCanvas()
  const suppressClickRef = useRef(false)
  const beginDrag = (event: React.PointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) return
    event.stopPropagation()
    suppressClickRef.current = false
    const start = { x: event.clientX, y: event.clientY }
    const origin = position
    let moved = false
    let last: Point | null = null

    // The chip follows the pointer locally; the waypoint goes to the document
    // as one op when the drag ends.
    const move = (moveEvent: PointerEvent) => {
      const dx = moveEvent.clientX - start.x
      const dy = moveEvent.clientY - start.y
      if (!moved && Math.hypot(dx, dy) < 3) return
      if (!moved) {
        moved = true
        suppressClickRef.current = true
        setDragging(true)
      }
      const zoom = canvasStore?.getState().zoomLevel ?? 1
      last = { x: origin.x + dx / zoom, y: origin.y + dy / zoom }
      useRelationUi.getState().previewWaypoint(relationId, last)
    }
    const finish = () => {
      window.removeEventListener('pointermove', move)
      window.removeEventListener('pointerup', finish)
      window.removeEventListener('pointercancel', finish)
      if (last) moveRelation(workspaceId, relationId, last)
      useRelationUi.getState().previewWaypoint(relationId, null)
      setDragging(false)
    }
    window.addEventListener('pointermove', move)
    window.addEventListener('pointerup', finish)
    window.addEventListener('pointercancel', finish)
  }

  // The X shows only while the pointer is near it: a round zone around the
  // midpoint reveals it, and it stays while it is being dragged or focused.
  return (
    <div
      data-panel-relation-zone
      className="group pointer-events-auto absolute z-[500] grid size-12 place-items-center rounded-full"
      style={{ left: position.x, top: position.y, transform: 'translate(-50%, -50%)' }}
    >
      <Tooltip label="Click to remove, drag to bend" suppressed={dragging}>
      <button
        type="button"
        data-panel-relation-chip
        aria-label="Remove connection"
        className={`grid size-[18px] place-items-center rounded-md bg-surface-1/80 text-secondary ring-1 ring-white/[0.06] transition-opacity duration-150 hover:text-primary focus-visible:opacity-100 group-hover:opacity-100 ${dragging ? 'cursor-grabbing opacity-100' : 'cursor-grab opacity-0'}`}
        onMouseDown={(event) => event.stopPropagation()}
        onPointerDown={beginDrag}
        onClick={(event) => {
          event.stopPropagation()
          if (suppressClickRef.current) {
            suppressClickRef.current = false
            return
          }
          removeRelation(workspaceId, relationId)
        }}
      >
        <X size={12} />
      </button>
      </Tooltip>
    </div>
  )
}
