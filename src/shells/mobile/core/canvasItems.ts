// Canvas areas and notes for the app (architecture 9.3): each canvas's areas
// and notes as the app draws them, and the core API that edits them with the
// shared edits of `client/host` on the document mirror.

import { createArea, createNote, moveArea, removeArea, removeNote, sendNoteToAgent, updateArea, updateNote } from '@client/host'
import { openAreaChanges } from '@panels/review/client'
import { documentStoreFor } from '@client/document'
import { largestFirst, originCentredOn } from '@workspace/canvas/contract'
import { AREA_SIZE, NOTE_SIZE, areaColorKey, areaHoldings, areaWorktree, notePanels, type CanvasItemKind, type CanvasModel, type WorkspaceDocument } from '@workspace/document/contract'
import type { Theme } from '@kernel/interaction/contract'
import { worktreeColor } from '@workspace/repository/contract'
import type { MobileCanvasArea, MobileCanvasNote, MobileCoreMethods } from '../contract'
import { colorHex } from './theme'

type Handlers<M extends keyof MobileCoreMethods> = {
  [K in M]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

type CanvasItemMethod =
  | 'canvas.addNote' | 'canvas.updateNote' | 'canvas.removeNote' | 'canvas.sendNote'
  | 'canvas.addArea' | 'canvas.updateArea' | 'canvas.moveArea' | 'canvas.removeArea' | 'canvas.reviewArea'

const box = ({ origin, size }: { origin: { x: number; y: number }; size: { width: number; height: number } }) =>
  ({ x: origin.x, y: origin.y, width: size.width, height: size.height })

const hex = (key: string | undefined, theme: Theme): string | null => {
  const color = worktreeColor(key, theme)
  return color ? colorHex(color) : null
}

/** A canvas's areas (largest first) and notes, as the app draws them. */
export function canvasItemsOf(doc: WorkspaceDocument, canvas: CanvasModel, theme: Theme): { areas: MobileCanvasArea[]; notes: MobileCanvasNote[] } {
  return {
    areas: largestFirst(Object.values(canvas.areas)).map((area) => {
      const held = areaHoldings(doc, canvas.id, area.id)
      const heldIds = (kind: CanvasItemKind) => held.items.flatMap((held) => held.kind === kind ? [held.item.id] : [])
      return {
        id: area.id,
        title: area.title,
        rect: box(area.rect),
        color: hex(areaColorKey(doc, area), theme),
        colorKey: area.color ?? null,
        worktreeId: areaWorktree(doc, area) ?? null,
        panels: held.panels,
        holds: { nodes: held.nodes, notes: heldIds('note'), areas: heldIds('area') },
      }
    }),
    notes: Object.values(canvas.notes).map((note) => ({
      id: note.id,
      text: note.text,
      rect: box(note.rect),
      color: hex(note.color, theme),
      colorKey: note.color ?? null,
      author: note.author ?? null,
      sendTo: notePanels(doc, canvas.id, note.id),
    })),
  }
}

export function createCanvasItemHandlers(): Handlers<CanvasItemMethod> {
  return {
    async 'canvas.addNote'({ workspaceId, canvasId, center, text }) {
      return createNote(workspaceId, canvasId, originCentredOn(center, NOTE_SIZE), text)
    },
    async 'canvas.updateNote'({ workspaceId, canvasId, noteId, text, color, origin }) {
      const note = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]?.notes[noteId]
      if (!note) return false
      return updateNote(workspaceId, canvasId, noteId, {
        ...(text !== undefined ? { text } : {}),
        ...(color !== undefined ? { color } : {}),
        ...(origin ? { rect: { origin, size: note.rect.size } } : {}),
      })
    },
    async 'canvas.removeNote'({ workspaceId, canvasId, noteId }) {
      return removeNote(workspaceId, canvasId, noteId)
    },
    'canvas.sendNote': ({ workspaceId, canvasId, noteId, panelId }) => sendNoteToAgent(workspaceId, canvasId, noteId, panelId),
    async 'canvas.addArea'({ workspaceId, canvasId, center, around }) {
      return createArea(workspaceId, canvasId, originCentredOn(center, AREA_SIZE), around)
    },
    async 'canvas.updateArea'({ workspaceId, canvasId, areaId, title, color, worktreeId }) {
      return updateArea(workspaceId, canvasId, areaId, {
        ...(title !== undefined ? { title } : {}),
        ...(color !== undefined ? { color } : {}),
        ...(worktreeId !== undefined ? { worktreeId } : {}),
      })
    },
    async 'canvas.moveArea'({ workspaceId, canvasId, areaId, origin }) {
      const area = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]?.areas[areaId]
      if (!area) return false
      return moveArea(workspaceId, canvasId, areaId, { x: origin.x - area.rect.origin.x, y: origin.y - area.rect.origin.y })
    },
    async 'canvas.removeArea'({ workspaceId, canvasId, areaId }) {
      return removeArea(workspaceId, canvasId, areaId)
    },
    async 'canvas.reviewArea'({ workspaceId, areaId }) {
      return openAreaChanges(workspaceId, areaId)
    },
  }
}
