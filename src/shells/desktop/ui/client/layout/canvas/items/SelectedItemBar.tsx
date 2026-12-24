// The bar of an item selected alone: its colors and Delete. It is above the
// item and scales with the canvas, as everything on it.

import React from 'react'
import { createPortal } from 'react-dom'
import { Trash2 } from 'lucide-react'
import { removeCanvasItem, updateCanvasItem } from '@client/host'
import { itemColorOwner, itemsOf, type CanvasItem } from '@workspace/document/contract'
import { IconButton, POPOVER_SURFACE } from '../../../../kernel/interaction'
import { ColorSwatches } from '../../../../workspace/repository'
import { useDocument } from '../../../document'
import { useCanvasTopOverlayTarget, useCanvasView } from '../context'
import { soleSelectedItem } from '../selection'
import { useItemGesture } from './gesture'
import { ITEM_KINDS } from './itemKinds'

const BAR_HEIGHT = 36
const GAP = 8

export function SelectedItemBar({ workspaceId, canvasId }: { workspaceId: string; canvasId: string }): React.ReactElement | null {
  const target = useCanvasTopOverlayTarget()
  const selected = useCanvasView(soleSelectedItem)
  const placing = useCanvasView((s) => !!s.pendingPlacement)
  const busy = useItemGesture((s) => !!s.moving || !!s.resizing) || placing
  const item = useDocument(workspaceId, (d) => {
    const canvas = d.canvases[canvasId]
    return selected && canvas ? itemsOf(canvas, selected.kind)[selected.id] : undefined
  })
  // A bound area draws in its worktree's color.
  const recolors = useDocument(workspaceId, (d) => !!selected && !!item && !itemColorOwner(d, { kind: selected.kind, item } as CanvasItem))

  if (!selected || !item || busy) return null
  const { origin } = item.rect
  const top = origin.y - BAR_HEIGHT - GAP

  /** Saves text being written before acting on the item. */
  const finishEditing = () => { if (useItemGesture.getState().editing) (document.activeElement as HTMLElement | null)?.blur() }

  const bar = (
    <div
      role="toolbar"
      aria-label={ITEM_KINDS[selected.kind].label}
      data-canvas-item-bar={selected.kind}
      // Its presses are not the canvas's, and leave the text being written focused.
      onMouseDown={(e) => { e.stopPropagation(); e.preventDefault() }}
      onClick={(e) => e.stopPropagation()}
      className={`pointer-events-auto absolute flex items-center gap-0.5 whitespace-nowrap px-1 ${POPOVER_SURFACE}`}
      style={{ left: origin.x, top, height: BAR_HEIGHT, zIndex: 1 }}
    >
      {recolors && (
        <>
          <ColorSwatches value={item.color} clearable onPick={(color) => { updateCanvasItem(workspaceId, canvasId, selected, { color }) }} />
          <div className="mx-0.5 h-3 w-px shrink-0 bg-surface-5" />
        </>
      )}
      <IconButton label={ITEM_KINDS[selected.kind].removeLabel} tone="danger" tooltipPlacement="top" onClick={() => { finishEditing(); removeCanvasItem(workspaceId, canvasId, selected) }}><Trash2 size={14} /></IconButton>
    </div>
  )
  return target ? createPortal(bar, target) : bar
}
