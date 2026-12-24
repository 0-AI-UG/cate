// Canvas items for the app: each canvas's areas, notes
// and skills as the app draws them, and the core API that edits them with the
// shared edits of `client/host` on the document mirror.

import { createArea, createNote, moveArea, removeArea, removeNote, removeSkill, sendNoteToAgent, updateArea, updateNote, updateSkill } from '@client/host'
import { openAreaChanges } from '@panels/review/client'
import { documentStoreFor } from '@client/document'
import { largestFirst, originCentredOn, snapToGrid } from '@workspace/canvas/contract'
import { AREA_SIZE, NOTE_SIZE, itemColorKey, areaHoldings, areaWorktree, notePanels, type CanvasItemKind, type CanvasModel, type WorkspaceDocument } from '@workspace/document/contract'
import type { Theme } from '@kernel/interaction/contract'
import { worktreeColor } from '@workspace/repository/contract'
import type { MobileCanvasArea, MobileCanvasNote, MobileCanvasSkill, MobileCoreMethods } from '../contract'
import { colorHex } from './theme'

type Handlers<M extends keyof MobileCoreMethods> = {
  [K in M]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

type CanvasItemMethod =
  | 'canvas.addNote' | 'canvas.updateNote' | 'canvas.removeNote' | 'canvas.sendNote'
  | 'canvas.updateSkill' | 'canvas.removeSkill'
  | 'canvas.addArea' | 'canvas.updateArea' | 'canvas.moveArea' | 'canvas.removeArea' | 'canvas.reviewArea'

const box = ({ origin, size }: { origin: { x: number; y: number }; size: { width: number; height: number } }) =>
  ({ x: origin.x, y: origin.y, width: size.width, height: size.height })

const hex = (key: string | undefined, theme: Theme): string | null => {
  const color = worktreeColor(key, theme)
  return color ? colorHex(color) : null
}

/** A canvas's areas (largest first), notes and skills, as the app draws them. */
export function canvasItemsOf(doc: WorkspaceDocument, canvas: CanvasModel, theme: Theme): { areas: MobileCanvasArea[]; notes: MobileCanvasNote[]; skills: MobileCanvasSkill[] } {
  return {
    areas: largestFirst(Object.values(canvas.areas)).map((area) => {
      const held = areaHoldings(doc, canvas.id, area.id)
      const heldIds = (kind: CanvasItemKind) => held.items.flatMap((held) => held.kind === kind ? [held.item.id] : [])
      return {
        id: area.id,
        title: area.title,
        rect: box(area.rect),
        color: hex(itemColorKey(doc, { kind: 'area', item: area }), theme),
        colorKey: area.color ?? null,
        worktreeId: areaWorktree(doc, area) ?? null,
        panels: held.panels,
        holds: { nodes: held.nodes, notes: heldIds('note'), skills: heldIds('skill'), areas: heldIds('area') },
      }
    }),
    notes: Object.values(canvas.notes).map((note) => ({
      id: note.id,
      text: note.text,
      rect: box(note.rect),
      color: hex(itemColorKey(doc, { kind: 'note', item: note }), theme),
      colorKey: note.color ?? null,
      author: note.author ?? null,
      sendTo: notePanels(doc, canvas.id, note.id),
    })),
    skills: Object.values(canvas.skills).map((skill) => ({
      id: skill.id,
      names: skill.names,
      rect: box(skill.rect),
      color: hex(itemColorKey(doc, { kind: 'skill', item: skill }), theme),
      colorKey: skill.color ?? null,
    })),
  }
}

export function createCanvasItemHandlers(): Handlers<CanvasItemMethod> {
  return {
    async 'canvas.addNote'({ workspaceId, canvasId, center, text }) {
      return createNote(workspaceId, canvasId, snapToGrid(originCentredOn(center, NOTE_SIZE)), text)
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
    async 'canvas.updateSkill'({ workspaceId, canvasId, skillId, color, origin }) {
      const skill = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]?.skills[skillId]
      if (!skill) return false
      return updateSkill(workspaceId, canvasId, skillId, {
        ...(color !== undefined ? { color } : {}),
        ...(origin ? { rect: { origin, size: skill.rect.size } } : {}),
      })
    },
    async 'canvas.removeSkill'({ workspaceId, canvasId, skillId }) {
      return removeSkill(workspaceId, canvasId, skillId)
    },
    async 'canvas.addArea'({ workspaceId, canvasId, center, around }) {
      return createArea(workspaceId, canvasId, snapToGrid(originCentredOn(center, AREA_SIZE)), around)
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
    async 'canvas.removeArea'({ workspaceId, canvasId, areaId, contents }) {
      return removeArea(workspaceId, canvasId, areaId, { contents })
    },
    async 'canvas.reviewArea'({ workspaceId, areaId }) {
      return openAreaChanges(workspaceId, areaId)
    },
  }
}
