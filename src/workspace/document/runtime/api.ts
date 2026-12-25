// `cate.panel.*` and `cate.canvas.*`: panels as document
// records. Creating a panel and asking sessions before a close belong to the
// panel framework, a higher layer, so the composition root passes them in.

import { areaOfRect, type Point } from '@workspace/canvas/contract'
import { randomUUID } from 'node:crypto'
import type { CateServiceHandlers } from '@kernel/api/contract'
import type { ApiRouter } from '@kernel/api/runtime'
import { RpcError } from '@kernel/rpc/contract'
import {
  areaOfPanel,
  areaCheckout,
  NOTE_SIZE,
  SKILL_SIZE,
  canvasNodeOf,
  growthChanges,
  ITEM_SIZE,
  removalSet,
  renamePanelChange,
  spotFor,
  type CanvasModel,
  type DocChange,
  type PanelId,
  type PanelRecord,
  type WorkspaceDocument,
} from '../contract'
import { canvasApi, panelApi } from '../contract/api'
import type { DocumentService } from './documentService'
import type { PresenceService } from './presence'

/** A `cate.canvas.createPanel` call as the panel framework receives it. */
export type CreatePanelRequest = {
  /** The calling panel: the new one is placed next to it. */
  near?: PanelId
  position?: Point
  url?: string
  filePath?: string
  placementGroupId?: string
}

export interface DocumentApiDeps {
  document: DocumentService
  presence: Pick<PresenceService, 'activePanelId'>
  /** Throws `RpcError('dirty')` when removing `removing` loses work outside
   *  `discard` (the sessions' close blockers). */
  checkRemoval(removing: ReadonlySet<PanelId>, discard: ReadonlySet<PanelId>): void | Promise<void>
  /** Returns the new panel's id, or null when it could not be created. */
  createPanel(type: string, request: CreatePanelRequest): PanelId | null | Promise<PanelId | null>
  /** The skills of the workspace, which a canvas item can name. */
  skillNames(): string[]
  /** Extra columns of `cate panel list` for one record. */
  listInfo?(record: PanelRecord): { filePath?: string; url?: string } | undefined
}

export interface NoteListRow {
  noteId: string
  text: string
  author?: string
  area?: string
}

export interface AreaListRow {
  areaId: string
  title: string
  worktreeId?: string
  /** The calling panel is in it. */
  here: boolean
}

/** The canvas a caller works on: its panel's, else the only one. */
function callerCanvas(doc: WorkspaceDocument, panelId: PanelId | undefined): CanvasModel {
  const at = panelId ? canvasNodeOf(doc, panelId) : null
  if (at) return at.canvas
  const canvases = Object.values(doc.canvases)
  if (canvases.length === 1) return canvases[0]
  throw new RpcError('rejected', canvases.length ? 'the calling panel is not on a canvas' : 'the workspace has no canvas')
}

/** Adds an item for the calling panel, where one it belongs to goes. */
function addForCaller(document: DocumentApiDeps['document'], canvas: CanvasModel, panelId: PanelId | undefined, kind: 'note' | 'skill', add: (origin: Point) => DocChange): void {
  const spot = spotFor(document.get(), canvas, { kind }, ITEM_SIZE[kind], panelId ? [{ kind: 'panel', id: panelId }] : [])
  document.apply({ kind: 'batch', changes: [...growthChanges(canvas, spot.grows), add(spot.point)] })
}

/** A note or a skill on the canvas by id or unique id prefix. */
function itemNamed<T extends { id: string }>(items: Record<string, T>, what: string, id: string): T {
  const exact = items[id]
  if (exact) return exact
  const matches = Object.values(items).filter((item) => item.id.startsWith(id))
  if (matches.length === 1) return matches[0]
  throw new RpcError(matches.length ? 'rejected' : 'gone', matches.length ? `${what} id ${id} is ambiguous` : `${what} ${id} is gone`)
}

export interface CanvasSkillListRow {
  skillId: string
  names: string[]
  /** The title of the area it is in. */
  area?: string
}

export interface PanelListRow {
  panelId: PanelId
  type: string
  title: string
  focused: boolean
  /** The worktree the panel works in (`cate agent start --worktree`). */
  worktreeId?: string
  filePath?: string
  url?: string
}

/** Default list columns: the record's own `filePath` and `url` fields. */
function fieldInfo(record: PanelRecord): { filePath?: string; url?: string } {
  const { filePath, url } = record.fields
  return {
    ...(typeof filePath === 'string' ? { filePath } : {}),
    ...(typeof url === 'string' ? { url } : {}),
  }
}

export function createDocumentApiHandlers(deps: DocumentApiDeps): {
  panel: CateServiceHandlers<typeof panelApi>
  canvas: CateServiceHandlers<typeof canvasApi>
} {
  const { document } = deps
  const info = deps.listInfo ?? fieldInfo

  return {
    panel: {
      list: (): PanelListRow[] => {
        const active = deps.presence.activePanelId()
        return Object.values(document.get().panels).map((record) => ({
          panelId: record.id,
          type: record.type,
          title: record.title,
          focused: record.id === active,
          ...(record.worktreeId ? { worktreeId: record.worktreeId } : {}),
          ...info(record),
        }))
      },
      close: async ({ panelId, discard }) => {
        if (!document.get().panels[panelId]) throw new RpcError('gone', `panel ${panelId} is gone`)
        const removing = removalSet(document.get(), [panelId])
        const ids = [...removing]
        try {
          await deps.checkRemoval(removing, new Set(discard === true ? ids : []))
        } catch (err) {
          if (err instanceof RpcError && err.code === 'dirty') {
            throw new RpcError('dirty', `${err.message}; pass --discard to close it anyway`, err.data)
          }
          throw err
        }
        document.apply({ kind: 'removePanels', ids: [panelId], ...(discard === true ? { discard: ids } : {}) })
        return { panelIds: ids }
      },
      setTitle: ({ title, panelId }, ctx) => {
        const target = panelId ?? ctx.caller.panelId
        if (!target) throw new RpcError('rejected', 'no panel: pass --panel <id>')
        document.apply(renamePanelChange(target, title))
        return { panelId: target, title }
      },
      'target.set': ({ panelId }, ctx) => {
        ctx.sticky.set(panelId)
        return { panelId }
      },
      'target.current': (_args, ctx) => {
        const panelId = ctx.sticky.get()
        if (panelId && !document.get().panels[panelId]) {
          ctx.sticky.clear()
          return { panelId: null }
        }
        return { panelId: panelId ?? null }
      },
      'target.clear': (_args, ctx) => {
        ctx.sticky.clear()
        return null
      },
    },
    canvas: {
      createPanel: async ({ type, url, filePath, position }, ctx) => {
        const panelId = await deps.createPanel(type, {
          ...(ctx.caller.panelId ? { near: ctx.caller.panelId } : {}),
          ...(ctx.caller.placementGroupId ? { placementGroupId: ctx.caller.placementGroupId } : {}),
          ...(position ? { position } : {}),
          ...(url !== undefined ? { url } : {}),
          ...(filePath !== undefined ? { filePath } : {}),
        })
        if (!panelId) throw new RpcError('rejected', `could not create a ${type} panel`)
        return { panelId }
      },
      'note.add': ({ text }, ctx) => {
        const doc = document.get()
        const canvas = callerCanvas(doc, ctx.caller.panelId)
        const author = ctx.caller.panelId ? doc.panels[ctx.caller.panelId]?.title : undefined
        const id = randomUUID()
        addForCaller(document, canvas, ctx.caller.panelId, 'note', (origin) => ({
          kind: 'addNote', canvasId: canvas.id, note: { id, rect: { origin, size: NOTE_SIZE }, text, ...(author ? { author } : {}) },
        }))
        return { noteId: id }
      },
      'note.list': (_args, ctx): NoteListRow[] => {
        const doc = document.get()
        const canvas = callerCanvas(doc, ctx.caller.panelId)
        const areas = Object.values(canvas.areas)
        return Object.values(canvas.notes).map((note) => {
          const area = areaOfRect(areas, note.rect)
          return { noteId: note.id, text: note.text, ...(note.author ? { author: note.author } : {}), ...(area ? { area: area.title } : {}) }
        })
      },
      'note.edit': ({ noteId, text }, ctx) => {
        const canvas = callerCanvas(document.get(), ctx.caller.panelId)
        const note = itemNamed(canvas.notes, 'note', noteId)
        document.apply({ kind: 'updateNote', canvasId: canvas.id, id: note.id, patch: { text } })
        return { noteId: note.id }
      },
      'note.remove': ({ noteId }, ctx) => {
        const canvas = callerCanvas(document.get(), ctx.caller.panelId)
        const note = itemNamed(canvas.notes, 'note', noteId)
        document.apply({ kind: 'removeNote', canvasId: canvas.id, id: note.id })
        return { noteId: note.id }
      },
      'skill.add': ({ name }, ctx) => {
        const doc = document.get()
        const canvas = callerCanvas(doc, ctx.caller.panelId)
        const names = deps.skillNames()
        if (!names.includes(name)) throw new RpcError('rejected', `no skill named ${name} in this workspace${names.length ? `; it has ${names.join(', ')}` : ''}`)
        const id = randomUUID()
        addForCaller(document, canvas, ctx.caller.panelId, 'skill', (origin) => ({ kind: 'addSkill', canvasId: canvas.id, skill: { id, names: [name], rect: { origin, size: SKILL_SIZE } } }))
        return { skillId: id }
      },
      'skill.list': (_args, ctx): CanvasSkillListRow[] => {
        const canvas = callerCanvas(document.get(), ctx.caller.panelId)
        const areas = Object.values(canvas.areas)
        return Object.values(canvas.skills).map(({ id, names, rect }) => {
          const area = areaOfRect(areas, rect)
          return { skillId: id, names, ...(area ? { area: area.title } : {}) }
        })
      },
      'skill.remove': ({ skillId }, ctx) => {
        const canvas = callerCanvas(document.get(), ctx.caller.panelId)
        const { id } = itemNamed(canvas.skills, 'skill', skillId)
        document.apply({ kind: 'removeSkill', canvasId: canvas.id, id })
        return { skillId: id }
      },
      'area.list': (_args, ctx): AreaListRow[] => {
        const doc = document.get()
        const canvas = callerCanvas(doc, ctx.caller.panelId)
        const here = ctx.caller.panelId ? areaOfPanel(doc, ctx.caller.panelId)?.area.id : undefined
        return Object.values(canvas.areas).map((area) => {
          const worktreeId = areaCheckout(doc, canvas.id, area)
          return { areaId: area.id, title: area.title, ...(worktreeId ? { worktreeId } : {}), here: area.id === here }
        })
      },
    },
  }
}

export function registerDocumentApi(router: Pick<ApiRouter, 'registerService'>, deps: DocumentApiDeps): () => void {
  const handlers = createDocumentApiHandlers(deps)
  const offPanel = router.registerService(panelApi, handlers.panel)
  const offCanvas = router.registerService(canvasApi, handlers.canvas)
  return () => { offPanel(); offCanvas() }
}
