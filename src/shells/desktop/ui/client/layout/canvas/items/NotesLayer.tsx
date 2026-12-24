// Canvas notes: short texts on the canvas, each an `ItemCard`. One grows with
// its text; its menu also sends it to an agent of its area.

import React, { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { clientUi } from '@kernel/interaction'
import { clientIdentity } from '@client/connections'
import { removeCanvasItem, updateNote } from '@client/host'
import { MAX_NOTE_TEXT, type CanvasNote } from '@workspace/document/contract'
import { useDocument } from '../../../document'
import { ItemCard, useItemContextMenu, type CanvasItemProps } from './CanvasItem'
import { editItem, endEditing, useItemGesture } from './gesture'
import { noteAgents, sendNote } from './itemActions'
import { continueList } from './noteText'

const NOTE_MIN = { width: 120, height: 60 }

export function NotesLayer({ workspaceId, canvasId }: CanvasItemProps): React.ReactElement | null {
  const notes = useDocument(workspaceId, (d) => d.canvases[canvasId]?.notes)
  const list = useMemo(() => Object.values(notes ?? {}), [notes])
  if (!list.length) return null
  return <>{list.map((note) => <Note key={note.id} workspaceId={workspaceId} canvasId={canvasId} note={note} />)}</>
}

function Note({ workspaceId, canvasId, note }: CanvasItemProps & { note: CanvasNote }): React.ReactElement {
  const item = { kind: 'note' as const, item: note }
  // Only someone else's note says who wrote it.
  const author = note.author === clientIdentity().device.name ? undefined : note.author
  /** The height its text needs while it is written, when more than it has. */
  const [grown, setGrown] = useState(0)

  const commitText = useCallback((text: string) => {
    // Too long to keep: stays in the field, so nothing written is lost.
    if (text.length > MAX_NOTE_TEXT && useItemGesture.getState().editing?.id === note.id) {
      clientUi().showError(`A note holds up to ${MAX_NOTE_TEXT.toLocaleString()} characters. Shorten it to save it`)
      return
    }
    if (!endEditing('note', note.id)) return
    const { origin, size } = note.rect
    const taller = grown > size.height
    if (text !== note.text || taller) updateNote(workspaceId, canvasId, note.id, { text, ...(taller ? { rect: { origin, size: { width: size.width, height: grown } } } : {}) })
  }, [workspaceId, canvasId, note.text, note.id, note.rect, grown])

  const menuRef = useItemContextMenu({
    workspaceId, canvasId, item, label: 'Note menu', removeLabel: 'Remove Note',
    rows: () => {
      const agents = noteAgents(workspaceId, canvasId, note.id)
      return [
        { id: 'edit', label: 'Edit' },
        {
          id: 'send',
          label: 'Send to Agent',
          enabled: agents.length > 0 && note.text.trim().length > 0,
          submenu: agents.map(({ id, label }) => ({ id: `send:${id}`, label })),
        },
      ]
    },
    onPick: (picked) => {
      if (picked === 'edit') editItem({ kind: 'note', id: note.id })
      else if (picked.startsWith('send:')) void sendNote(workspaceId, canvasId, note.id, picked.slice(5))
    },
    onRemove: () => removeCanvasItem(workspaceId, canvasId, { kind: 'note', id: note.id }),
  })

  return (
    <ItemCard workspaceId={workspaceId} canvasId={canvasId} item={item} menuRef={menuRef} minSize={NOTE_MIN} editingHeight={grown}
      portLabel="Drag to a terminal or an area to give it this note" className="flex flex-col" padding="11px 13px">
      {(editing) => (
        <>
          {editing ? (
            <NoteText text={note.text} onCommit={commitText} onHeight={setGrown} />
          ) : (
            <div className="flex-1 overflow-hidden whitespace-pre-wrap break-words">
              {note.text || <span className="text-muted">Empty note</span>}
            </div>
          )}
          {author && <div className="shrink-0 pt-1 text-[11px] text-muted truncate">{author}</div>}
        </>
      )}
    </ItemCard>
  )
}

/** The field a note is written in. Escape, Cmd+Enter and leaving it all save. */
function NoteText({ text, onCommit, onHeight }: {
  text: string
  onCommit: (text: string) => void
  /** The height the note needs to show all of its text. */
  onHeight: (height: number) => void
}): React.ReactElement {
  const ref = useRef<HTMLTextAreaElement>(null)
  const measure = useCallback(() => {
    const field = ref.current
    const card = field?.closest<HTMLElement>('[data-canvas-note-id]')
    if (!field || !card) return
    const around = card.offsetHeight - field.offsetHeight
    // Its own height is a floor of what it scrolls, so it is measured without.
    const { flex, height } = field.style
    Object.assign(field.style, { flex: 'none', height: '0' })
    const needed = field.scrollHeight
    Object.assign(field.style, { flex, height })
    onHeight(around + needed)
  }, [onHeight])
  useLayoutEffect(measure, [measure])
  // The camera brings it on screen; the browser must not scroll the canvas.
  useLayoutEffect(() => { ref.current?.focus({ preventScroll: true }) }, [])
  return (
    <textarea
      ref={ref}
      defaultValue={text}
      onInput={measure}
      onFocus={(e) => e.currentTarget.setSelectionRange(e.currentTarget.value.length, e.currentTarget.value.length)}
      onBlur={(e) => onCommit(e.currentTarget.value)}
      onKeyDown={(e) => {
        e.stopPropagation()
        const field = e.currentTarget
        if (e.key === 'Escape' || (e.key === 'Enter' && (e.metaKey || e.ctrlKey))) { field.blur(); return }
        if (e.key !== 'Enter' || e.shiftKey || e.nativeEvent.isComposing) return
        const next = continueList(field.value.slice(0, field.selectionStart))
        if (!next) return
        e.preventDefault()
        if ('end' in next) field.setSelectionRange(field.selectionStart - next.end, field.selectionEnd)
        // Through the browser, so Cmd+Z in the field takes it back.
        document.execCommand('insertText', false, 'end' in next ? '' : next.insert)
      }}
      placeholder="Write a note. Connect it to a terminal to give it to the agent."
      className="flex-1 resize-none overflow-hidden bg-transparent outline-none"
    />
  )
}
