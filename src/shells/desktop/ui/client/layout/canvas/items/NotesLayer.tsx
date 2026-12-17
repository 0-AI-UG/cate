// Canvas notes (architecture 9.3): short texts on the canvas, drawn under the
// nodes. A double click edits one; dragging moves it; the corner resizes it.
// Its menu sends it to an agent of its area, recolors or removes it.

import React, { useCallback, useEffect, useMemo, useRef } from 'react'
import { clientUi } from '@kernel/interaction'
import type { ContextMenuItem } from '@kernel/interaction/contract'
import { documentStoreFor } from '@client/document'
import { notePanels, sendNoteToAgent } from '@client/host'
import { agentPanelTitle, peekAgentPanels } from '@services/agents/client'
import type { CanvasNote } from '@workspace/document/contract'
import { worktreeColor, worktreePalette } from '@workspace/repository/contract'
import { useDocument } from '../../../document'
import { useTheme } from '../../../../workspace/repository/colors'
import { useCanvasViewStore } from '../context'
import { CANVAS_ITEM_MENU } from '../useCanvasInteraction'
import { resizedRect, trackDrag, useItemGesture, useMoveOffset } from './gesture'

const NOTE_MIN = { width: 120, height: 60 }

interface LayerProps {
  workspaceId: string
  canvasId: string
}

export function NotesLayer({ workspaceId, canvasId }: LayerProps): React.ReactElement | null {
  const notes = useDocument(workspaceId, (d) => d.canvases[canvasId]?.notes)
  const list = useMemo(() => Object.values(notes ?? {}), [notes])
  if (!list.length) return null
  return <>{list.map((note) => <Note key={note.id} workspaceId={workspaceId} canvasId={canvasId} note={note} />)}</>
}

function Note({ workspaceId, canvasId, note }: LayerProps & { note: CanvasNote }): React.ReactElement {
  const store = useCanvasViewStore()
  const theme = useTheme()
  const offset = useMoveOffset(canvasId, 'note', note.id)
  const resizing = useItemGesture((s) => s.resizing?.kind === 'note' && s.resizing.id === note.id ? s.resizing.rect : null)
  const editing = useItemGesture((s) => s.editing?.kind === 'note' && s.editing.id === note.id)
  const rect = resizing ?? note.rect
  const color = worktreeColor(note.color, theme) ?? 'var(--activity-orange)'

  const propose = useCallback((change: Parameters<NonNullable<ReturnType<typeof documentStoreFor>>['propose']>[0]) => {
    documentStoreFor(workspaceId)?.propose(change)
  }, [workspaceId])

  const startMove = useCallback((e: React.PointerEvent) => {
    if (e.button !== 0 || editing) return
    e.stopPropagation()
    trackDrag(e, store.getState().zoomLevel, 'grabbing', (dx, dy) => {
      useItemGesture.setState({ moving: { canvasId, areas: new Set(), notes: new Set([note.id]), dx, dy } })
    }, (dx, dy, moved) => {
      if (moved) {
        const origin = { x: note.rect.origin.x + dx, y: note.rect.origin.y + dy }
        propose({ kind: 'updateNote', canvasId, id: note.id, patch: { rect: { origin, size: note.rect.size } } })
      }
      useItemGesture.setState({ moving: null })
    })
  }, [editing, store, canvasId, note.id, note.rect, propose])

  const startResize = useCallback((e: React.PointerEvent) => {
    if (e.button !== 0) return
    e.stopPropagation()
    trackDrag(e, store.getState().zoomLevel, 'nwse-resize', (dx, dy) => {
      useItemGesture.setState({ resizing: { canvasId, kind: 'note', id: note.id, rect: resizedRect(note.rect, dx, dy, NOTE_MIN) } })
    }, (dx, dy, moved) => {
      if (moved) propose({ kind: 'updateNote', canvasId, id: note.id, patch: { rect: resizedRect(note.rect, dx, dy, NOTE_MIN) } })
      useItemGesture.setState({ resizing: null })
    })
  }, [store, canvasId, note.id, note.rect, propose])

  const commitText = useCallback((text: string) => {
    useItemGesture.getState().setEditing(null)
    if (text !== note.text) propose({ kind: 'updateNote', canvasId, id: note.id, patch: { text } })
  }, [note.text, note.id, canvasId, propose])

  const showMenu = useCallback(async () => {
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    const states = peekAgentPanels(workspaceId)
    const agents = notePanels(workspaceId, canvasId, note.id).filter((id) => states[id]?.present)
    const items: ContextMenuItem[] = [
      { id: 'edit', label: 'Edit' },
      {
        label: 'Send to Agent',
        enabled: agents.length > 0 && note.text.trim().length > 0,
        submenu: agents.map((id) => ({ id: `send:${id}`, label: agentPanelTitle(doc?.panels[id]?.title ?? id, states[id]) })),
      },
      {
        label: 'Color',
        submenu: [
          { id: 'color:', label: 'Default', type: 'checkbox', checked: !note.color },
          ...worktreePalette(theme).map(({ key }) => ({ id: `color:${key}`, label: key, type: 'checkbox' as const, checked: key === note.color })),
        ],
      },
      { type: 'separator' },
      { id: 'remove', label: 'Remove Note' },
    ]
    const picked = await clientUi().showContextMenu(items)
    if (!picked) return
    if (picked === 'edit') useItemGesture.getState().setEditing({ kind: 'note', id: note.id })
    else if (picked === 'remove') propose({ kind: 'removeNote', canvasId, id: note.id })
    else if (picked.startsWith('send:')) void sendNoteToAgent(workspaceId, canvasId, note.id, picked.slice(5))
    else if (picked.startsWith('color:')) propose({ kind: 'updateNote', canvasId, id: note.id, patch: { color: picked.slice(6) || null } })
  }, [workspaceId, canvasId, note.id, note.text, note.color, theme, propose])

  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const el = ref.current
    if (!el) return
    const onMenu = () => { void showMenu() }
    el.addEventListener(CANVAS_ITEM_MENU, onMenu)
    return () => el.removeEventListener(CANVAS_ITEM_MENU, onMenu)
  }, [showMenu])

  return (
    <div
      ref={ref}
      data-canvas-item="note"
      data-canvas-note-id={note.id}
      onPointerDown={startMove}
      onDoubleClick={() => useItemGesture.getState().setEditing({ kind: 'note', id: note.id })}
      className="flex flex-col text-[13px] leading-snug select-none"
      style={{
        position: 'absolute',
        left: rect.origin.x + (offset?.dx ?? 0),
        top: rect.origin.y + (offset?.dy ?? 0),
        width: rect.size.width,
        height: rect.size.height,
        zIndex: 900,
        padding: '10px 12px',
        borderRadius: 8,
        border: `1px solid color-mix(in srgb, ${color} 45%, transparent)`,
        background: `color-mix(in srgb, ${color} 16%, var(--surface-1))`,
        boxShadow: '0 1px 3px rgb(0 0 0 / 0.15)',
        cursor: editing ? 'text' : 'grab',
        color: 'var(--text-primary)',
      }}
    >
      {editing ? (
        <textarea
          autoFocus
          defaultValue={note.text}
          onPointerDown={(e) => e.stopPropagation()}
          onBlur={(e) => commitText(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === 'Escape') useItemGesture.getState().setEditing(null)
            if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) e.currentTarget.blur()
            e.stopPropagation()
          }}
          placeholder="Write a note. Agents in this area read it."
          className="flex-1 resize-none bg-transparent outline-none"
        />
      ) : (
        <div className="flex-1 overflow-hidden whitespace-pre-wrap break-words">
          {note.text || <span className="text-muted">Empty note</span>}
        </div>
      )}
      {note.author && <div className="shrink-0 pt-1 text-[11px] text-muted truncate">{note.author}</div>}
      <div
        onPointerDown={startResize}
        style={{ position: 'absolute', right: -4, bottom: -4, width: 14, height: 14, cursor: 'nwse-resize' }}
      />
    </div>
  )
}
