// What every canvas item does, whatever its kind: a press selects it and drags
// it (with the rest of a selection it is part of), Shift+click adds it to the
// selection or takes it out, another click edits its text, its edges resize
// it, a right click opens its menu, and it draws in its color. Notes and
// skills are both an `ItemCard`; an area draws itself around `useCanvasItem`.

import React, { useCallback, useRef } from 'react'
import { updateCanvasItem } from '@client/host'
import type { Point, Rect, Size } from '@workspace/canvas/contract'
import { itemColorKey, itemColorOwner, itemKey, type CanvasItem, type CanvasItemKind, type CanvasItemRecord } from '@workspace/document/contract'
import type { MenuEntry } from '../../../../kernel/interaction'
import { useDocument } from '../../../document'
import { relationEndAttribute, RelationCanvasProvider, RelationPort } from '../../../../workspace/relations'
import { DEFAULT_COLOR, showColorMenu, useTheme, useWorktreeColor } from '../../../../workspace/repository'
import { useCanvasView, useCanvasViewStore } from '../context'
import { emphasisShadow, layeredEmphasisOf, strongestEmphasis, type Emphasis } from '../emphasis'
import { startMove } from '../move'
import { isGroupMember, isSelected } from '../selection'
import { NodeResizeOverlay } from '../NodeResizeOverlay'
import type { ResizeEdge } from '../parts/resizeEdge'
import { editItem, pressesItem, startItemResize, useItemEditing, useItemMenu, useLiveItemRect } from './gesture'

/** The color an item draws in; there always is one. */
export function useItemColor(workspaceId: string, item: CanvasItem): string {
  return useWorktreeColor(useDocument(workspaceId, (d) => itemColorKey(d, item))) ?? DEFAULT_COLOR
}

/** What a kind adds to a drag of its item alone. */
export interface ItemDrag {
  onMove?(by: Point, client: Point): void
  /** The whole move, or null when it is not kept. True when it was dealt with;
   *  else the item moves there. */
  onEnd(by: Point | null): boolean
}

export interface CanvasItemProps {
  workspaceId: string
  canvasId: string
}

/** The gestures of an item, and where and how it shows while they run. */
export function useCanvasItem({ workspaceId, canvasId, kind, item, drag }: CanvasItemProps & {
  kind: CanvasItemKind
  item: CanvasItemRecord
  drag?: () => ItemDrag
}): {
  rect: Rect
  emphasis: Emphasis | null
  editing: boolean
  /** For the part of it that is pressed and dragged. */
  handlers: { onMouseDown(e: React.MouseEvent): void; onDoubleClick(e: React.MouseEvent): void }
  startResize(e: React.MouseEvent, edge: ResizeEdge, minSize: Size): void
} {
  const store = useCanvasViewStore()
  const { id, rect: { origin } } = item
  const ref = { kind, id }
  const selected = useCanvasView((s) => isSelected(s, ref))
  const layered = useCanvasView((s) => layeredEmphasisOf(s.emphasis, itemKey(kind, id)))
  return {
    rect: useLiveItemRect(canvasId, kind, id, item.rect),
    emphasis: strongestEmphasis({ selected, ...(layered ? { [layered]: true } : {}) }),
    editing: useItemEditing(kind, id),
    handlers: {
      onMouseDown(e) {
        if (!pressesItem(e)) return
        const state = store.getState()
        const grouped = isGroupMember(state, ref)
        if (!grouped && !e.shiftKey) state.selectItem(ref)
        const things = grouped ? { nodes: state.selection, items: state.selectedItems } : { nodes: [], items: [ref] }
        startMove(e, store, things, origin, {
          ...(grouped ? {} : drag?.()),
          onClick() {
            if (e.shiftKey) store.getState().toggleItemSelection(ref)
            else if (grouped) store.getState().selectItem(ref)
            else if (selected) editItem(ref)
          },
        })
      },
      onDoubleClick(e) {
        if (!e.shiftKey && !(e.target as HTMLElement).closest('button')) editItem({ kind, id })
      },
    },
    startResize: (e, edge, minSize) => startItemResize(e, edge, store, { canvasId, kind, id, rect: item.rect }, minSize,
      (rect) => { updateCanvasItem(workspaceId, canvasId, { kind, id }, { rect }) }),
  }
}

/** The menu of an item on a right click: its own rows, its colors, and taking
 *  it away. Returns the ref of the element that has it. */
export function useItemContextMenu({ workspaceId, canvasId, item: { kind, item }, label, rows, recolors = true, removeLabel, onPick, onRemove }: CanvasItemProps & {
  item: CanvasItem
  label: string
  /** Read as the menu opens. */
  rows?: () => MenuEntry[]
  /** Off where the item's colors are in another menu. */
  recolors?: boolean
  removeLabel: string
  onPick?: (id: string) => void
  onRemove: () => void
}): React.RefObject<HTMLDivElement> {
  // A bound area draws in its worktree's color.
  const colored = useDocument(workspaceId, (d) => !itemColorOwner(d, { kind, item } as CanvasItem)) && recolors
  const show = async () => {
    const own = rows?.() ?? []
    const separator = { type: 'separator' as const }
    const picked = await showColorMenu((swatches) => [
      ...own, ...(own.length ? [separator] : []),
      ...(colored ? [swatches, separator] : []),
      { id: 'remove', label: removeLabel },
    ], { label, color: item.color, onColor: (color) => { updateCanvasItem(workspaceId, canvasId, { kind, id: item.id }, { color }) }, clearable: true })
    if (picked === 'remove') onRemove()
    else if (picked) onPick?.(picked)
  }
  const latest = useRef(show)
  latest.current = show
  return useItemMenu<HTMLDivElement>(useCallback(() => latest.current(), []))
}

const CARD_CORNER_RADIUS = 6
const CARD_SHADOW = '0 1px 2px rgba(0,0,0,0.18)'

/** An item drawn as a card of flat paper in its color, with the port that
 *  connects it to what reads it. */
export function ItemCard({ workspaceId, canvasId, item: canvasItem, menuRef, drag, minSize, editingHeight = 0, portLabel, className = '', padding, children }: CanvasItemProps & {
  item: Extract<CanvasItem, { kind: 'note' | 'skill' }>
  menuRef: React.RefObject<HTMLDivElement>
  drag?: () => ItemDrag
  /** Its edges resize it down to this; without one they do not. */
  minSize?: Size
  /** The least height it shows at while its text is edited. */
  editingHeight?: number
  portLabel: string
  className?: string
  padding?: string
  children: (editing: boolean) => React.ReactNode
}): React.ReactElement {
  const { kind, item } = canvasItem
  const store = useCanvasViewStore()
  const theme = useTheme()
  const { rect, emphasis, editing, handlers, startResize } = useCanvasItem({ workspaceId, canvasId, kind, item, drag })
  const color = useItemColor(workspaceId, canvasItem)
  const end = { kind, id: item.id }
  return (
    <div
      ref={menuRef}
      data-canvas-item={kind}
      data-emphasis={emphasis ?? undefined}
      {...{ [`data-canvas-${kind}-id`]: item.id }}
      {...relationEndAttribute(end)}
      {...handlers}
      className={`group/item text-[13px] leading-normal select-none ${className}`}
      style={{
        position: 'absolute',
        left: rect.origin.x,
        top: rect.origin.y,
        width: rect.size.width,
        height: editing ? Math.max(rect.size.height, editingHeight) : rect.size.height,
        zIndex: 900,
        padding,
        borderRadius: CARD_CORNER_RADIUS,
        background: `color-mix(in srgb, ${color} 22%, color-mix(in srgb, white ${theme.type === 'dark' ? 7 : 30}%, var(--canvas-bg)))`,
        boxShadow: emphasis ? `${CARD_SHADOW}, ${emphasisShadow(emphasis)}` : CARD_SHADOW,
        cursor: editing ? 'text' : 'grab',
        color: 'var(--text-primary)',
      }}
    >
      {children(editing)}
      {minSize && <NodeResizeOverlay onResizeStart={(e, edge) => startResize(e, edge, minSize)} />}
      <RelationCanvasProvider canvas={store}>
        <RelationPort workspaceId={workspaceId} end={end} label={portLabel} targeted={emphasis === 'dropTarget'}
          style={{ left: '100%', top: '50%', zIndex: 20 }} className="opacity-0 focus-visible:opacity-100 group-hover/item:opacity-100" />
      </RelationCanvasProvider>
    </div>
  )
}
