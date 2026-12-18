// Canvas notes (architecture 9.3): short texts on the canvas, drawn under the
// nodes as cards like theirs. A double click edits one; dragging moves it; its
// edges resize it, and its port connects it to what reads it. Its menu sends
// it to an agent of its area, recolors or removes it.

import React, { useCallback, useMemo } from 'react'
import { clientUi } from '@kernel/interaction'
import { documentStoreFor } from '@client/document'
import { notePanels, removeNote, sendNoteToAgent, updateNote } from '@client/host'
import { agentPanelTitle, peekAgentPanels } from '@services/agents/client'
import type { Point } from '@workspace/canvas/contract'
import type { CanvasNote, NotePatch } from '@workspace/document/contract'
import { useDocument } from '../../../document'
import { RelationCanvasProvider, RelationPort, useRelationUi } from '../../../../workspace/relations'
import { useWorktreeColor } from '../../../../workspace/repository'
import { NodeResizeOverlay } from '../NodeResizeOverlay'
import { NODE_CORNER_RADIUS } from '../constants'
import { FRAME_SHADOW } from '../emphasis'
import { useCanvasViewStore } from '../context'
import { endEditing, moveDelta, pressesItem, startItemResize, trackMove, useItemEditing, useItemGesture, useItemMenu, useMoveOffset } from './gesture'
import { showItemMenu } from './itemMenu'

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
  const offset = useMoveOffset(canvasId, 'note', note.id)
  const resizing = useItemGesture((s) => s.resizing?.kind === 'note' && s.resizing.id === note.id ? s.resizing.rect : null)
  const editing = useItemEditing('note', note.id)
  const rect = resizing ?? note.rect
  const color = useWorktreeColor(note.color)
  const targeted = useRelationUi((s) => s.dropTarget === `note:${note.id}`)

  const patch = useCallback((next: NotePatch) => { updateNote(workspaceId, canvasId, note.id, next) }, [workspaceId, canvasId, note.id])

  const startMove = useCallback((e: React.MouseEvent) => {
    if (!pressesItem(e)) return
    let by: Point = { x: 0, y: 0 }
    trackMove(e, store.getState().zoomLevel, (delta, snap) => {
      by = moveDelta(note.rect.origin, delta, snap)
      useItemGesture.setState({ moving: { canvasId, areas: new Set(), notes: new Set([note.id]), dx: by.x, dy: by.y } })
    }, (keep) => {
      if (keep) patch({ rect: { origin: { x: note.rect.origin.x + by.x, y: note.rect.origin.y + by.y }, size: note.rect.size } })
      useItemGesture.setState({ moving: null })
    })
  }, [store, canvasId, note.id, note.rect, patch])

  const commitText = useCallback((text: string) => {
    if (endEditing('note', note.id) && text !== note.text) patch({ text })
  }, [note.text, note.id, patch])

  const showNoteMenu = useCallback(async () => {
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    const states = peekAgentPanels(workspaceId)
    const agents = notePanels(workspaceId, canvasId, note.id).filter((id) => states[id]?.present)
    const picked = await showItemMenu((swatches) => [
      { id: 'edit', label: 'Edit' },
      {
        id: 'send',
        label: 'Send to Agent',
        enabled: agents.length > 0 && note.text.trim().length > 0,
        submenu: agents.map((id) => ({ id: `send:${id}`, label: agentPanelTitle(doc?.panels[id]?.title ?? id, states[id]) })),
      },
      { type: 'separator' },
      swatches,
      { type: 'separator' },
      { id: 'remove', label: 'Remove Note' },
    ], { label: 'Note menu', color: note.color, onColor: (color) => patch({ color }) })
    if (!picked) return
    if (picked === 'edit') useItemGesture.getState().setEditing({ kind: 'note', id: note.id })
    else if (picked === 'remove') removeNote(workspaceId, canvasId, note.id)
    else if (picked.startsWith('send:') && !(await sendNoteToAgent(workspaceId, canvasId, note.id, picked.slice(5)))) {
      clientUi().showError('Could not send the note to the agent')
    }
  }, [workspaceId, canvasId, note.id, note.text, note.color, patch])

  const ref = useItemMenu<HTMLDivElement>(showNoteMenu)

  return (
    <div
      ref={ref}
      data-canvas-item="note"
      data-canvas-note-id={note.id}
      onMouseDown={startMove}
      onDoubleClick={() => useItemGesture.getState().setEditing({ kind: 'note', id: note.id })}
      className="group/note flex flex-col text-[13px] leading-normal select-none"
      style={{
        position: 'absolute',
        left: rect.origin.x + (offset?.dx ?? 0),
        top: rect.origin.y + (offset?.dy ?? 0),
        width: rect.size.width,
        height: rect.size.height,
        zIndex: 900,
        padding: '11px 13px',
        borderRadius: NODE_CORNER_RADIUS,
        border: 'var(--hairline) solid var(--border-subtle)',
        background: color ? `color-mix(in srgb, ${color} 9%, var(--surface-1))` : 'var(--surface-1)',
        boxShadow: targeted ? `${FRAME_SHADOW}, 0 0 0 2px var(--focus-blue)` : FRAME_SHADOW,
        cursor: editing ? 'text' : 'grab',
        color: 'var(--text-primary)',
      }}
    >
      {editing ? (
        <textarea
          autoFocus
          defaultValue={note.text}
          onBlur={(e) => commitText(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === 'Escape') endEditing('note', note.id)
            if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) e.currentTarget.blur()
            e.stopPropagation()
          }}
          placeholder="Write a note. Connect it to a terminal to give it to the agent."
          className="flex-1 resize-none bg-transparent outline-none"
        />
      ) : (
        <div className="flex-1 overflow-hidden whitespace-pre-wrap break-words">
          {note.text || <span className="text-muted">Empty note</span>}
        </div>
      )}
      {note.author && <div className="shrink-0 pt-1 text-[11px] text-muted truncate">{note.author}</div>}
      <NodeResizeOverlay
        onResizeStart={(e, edge) => startItemResize(e, edge, store, { canvasId, kind: 'note', id: note.id, rect: note.rect }, NOTE_MIN, (next) => patch({ rect: next }))}
      />
      <RelationCanvasProvider canvas={store}>
        <RelationPort workspaceId={workspaceId} end={{ kind: 'note', id: note.id }} label="Drag to a terminal or an area to give it this note"
          style={{ left: '100%', top: '50%', zIndex: 20 }} className="opacity-0 focus-visible:opacity-100 group-hover/note:opacity-100" />
      </RelationCanvasProvider>
    </div>
  )
}
