// A relation port with its own place: the two of an area, always shown, and a
// note's or a skill's, shown while the pointer is on it (`className`).

import { useRef } from 'react'
import { relationEndKey, type RelationEnd } from '@workspace/document/contract'
import { Tooltip } from '../../kernel/interaction'
import { useRelationsEnabled } from './host'
import { useRelationUi } from './state'
import { relationEndAttribute, useConnectionDrag } from './useConnectionDrag'

export function RelationPort({ workspaceId, end, label, style, className = '' }: {
  workspaceId: string
  end: RelationEnd
  label: string
  /** Where its centre sits, and its stacking. */
  style: React.CSSProperties
  className?: string
}) {
  const button = useRef<HTMLButtonElement>(null)
  const { begin, dragging, overlay } = useConnectionDrag(workspaceId, end, button)
  const targeted = useRelationUi((s) => s.dropTarget === relationEndKey(end))
  if (!useRelationsEnabled(workspaceId)) return null
  return (
    <>
      <Tooltip label={label} suppressed={dragging}>
        <button
          ref={button}
          type="button"
          aria-label={label}
          // An area has no frame to drop on, only its ports.
          {...(end.kind === 'area' ? relationEndAttribute(end) : {})}
          onPointerDown={begin}
          onMouseDown={(event) => event.stopPropagation()}
          onClick={(event) => { event.preventDefault(); event.stopPropagation() }}
          className={`group/port pointer-events-auto absolute grid h-5 w-5 -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full border-0 bg-transparent p-0 outline-none ${className}`}
          style={{ cursor: 'crosshair', ...style }}
        >
          <span className={`h-2 w-2 rounded-full border transition-[transform,background-color,border-color] duration-150 ease-out group-hover/port:scale-125 group-hover/port:border-focus group-hover/port:bg-focus-blue group-focus-visible/port:scale-125 group-focus-visible/port:border-focus group-focus-visible/port:bg-focus-blue motion-reduce:transition-none ${targeted || dragging ? 'scale-125 border-focus bg-focus-blue' : 'border-[var(--text-muted)] bg-[var(--surface-1)]'}`} />
        </button>
      </Tooltip>
      {overlay}
    </>
  )
}
