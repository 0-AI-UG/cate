// Remembered views belong to this device, never to the workspace runtime:
// canvas cameras (`workspace-views`) and window layouts (`window-layouts`).
// The file layer debounces disk writes; send changes immediately so closing a
// workspace or reloading a renderer cannot strand a pending viewport timer.
import type { DeviceStore } from '@kernel/state/contract'
import { checkDock, dockPanels, sameDockTree, visitDock, type DockNode } from '@workspace/document/contract'
import type { ClientState, ClientStateStore, Viewport } from './clientState'
import type { DocumentStore } from './store'
import type { WindowLayouts, WindowLayoutStore } from './windowLayout'

export const WORKSPACE_VIEWS_DOCUMENT = 'workspace-views'
export const WINDOW_LAYOUTS_DOCUMENT = 'window-layouts'
type WorkspaceViews = Record<string, Record<string, Viewport>>
type SavedLayouts = Record<string, Record<string, DockNode>>

const isRecord = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v)

function normalize(raw: unknown): WorkspaceViews {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {}
  return Object.fromEntries(Object.entries(raw).map(([workspaceId, canvases]) => [
    workspaceId,
    Object.fromEntries(Object.entries(canvases && typeof canvases === 'object' && !Array.isArray(canvases) ? canvases : {}).flatMap(([id, value]) => {
      if (!value || typeof value !== 'object') return []
      const v = value as Viewport
      return Number.isFinite(v.x) && Number.isFinite(v.y) && Number.isFinite(v.zoom) && v.zoom > 0
        ? [[id, { x: v.x, y: v.y, zoom: v.zoom }]]
        : []
    })),
  ]))
}

/** A well-formed dock tree whose node ids and panels each appear once. */
function isLayout(value: unknown): value is DockNode {
  if (checkDock(value) !== null) return false
  const ids: string[] = []
  visitDock(value as DockNode, (node) => { ids.push(node.id) })
  const panels = dockPanels(value as DockNode)
  return new Set(ids).size === ids.length && new Set(panels).size === panels.length
}

function normalizeLayouts(raw: unknown): SavedLayouts {
  if (!isRecord(raw)) return {}
  return Object.fromEntries(Object.entries(raw).filter(([, windows]) => isRecord(windows)).map(([workspaceId, windows]) => [
    workspaceId,
    Object.fromEntries(Object.entries(windows as Record<string, unknown>).filter(([, layout]) => isLayout(layout))) as Record<string, DockNode>,
  ]))
}

/** One device document of entries by workspace and id. Other windows and hand
 *  edits update what is held here, without touching what a client shows. */
async function loadSaved<T>(device: DeviceStore, name: string, parse: (raw: unknown) => Record<string, Record<string, T>>) {
  let all = parse(await device.get(name).catch(() => undefined))
  const outside = new Set<() => void>()
  const stop = device.subscribe(name, (raw) => {
    all = parse(raw)
    for (const listener of [...outside]) listener()
  })
  const of = (workspaceId: string): Record<string, T> => all[workspaceId] ?? {}
  /** Writes these entries over what is saved; null removes one. */
  const save = (workspaceId: string, entries: Record<string, T | null>): void => {
    const own = { ...of(workspaceId) }
    for (const [id, value] of Object.entries(entries)) {
      if (value === null) delete own[id]
      else own[id] = value
    }
    all = { ...all, [workspaceId]: own }
    void device.set(name, all).catch(() => {})
  }
  return {
    of,
    save,
    /** Saves the entries `read` returns as they change. */
    follow(workspaceId: string, source: { subscribe(listener: () => void): () => void }, read: () => Readonly<Record<string, T | null>>): () => void {
      let previous = read()
      return source.subscribe(() => {
        const next = read()
        if (next === previous) return
        const changed = Object.entries(next).filter(([id, value]) => value !== previous[id])
        previous = next
        if (changed.length > 0) save(workspaceId, Object.fromEntries(changed))
      })
    },
    onOutside(listener: () => void): () => void {
      outside.add(listener)
      return () => { outside.delete(listener) }
    },
    stop,
  }
}

export interface WorkspaceViewsStore {
  viewports(workspaceId: string): ClientState['viewports']
  remember(workspaceId: string, state: ClientStateStore): () => void
  /** The window layouts this device remembered for the workspace. */
  layouts(workspaceId: string): WindowLayouts
  /** Saves the layouts of the windows this client arranges, and once the
   *  document is there drops those of windows it no longer has. */
  rememberLayouts(workspaceId: string, layouts: WindowLayoutStore, document: Pick<DocumentStore, 'ready' | 'getSnapshot'>): () => void
  dispose(): void
}

export async function loadWorkspaceViews(device: DeviceStore): Promise<WorkspaceViewsStore> {
  const views = await loadSaved(device, WORKSPACE_VIEWS_DOCUMENT, normalize)
  const layouts = await loadSaved(device, WINDOW_LAYOUTS_DOCUMENT, normalizeLayouts)
  return {
    viewports: views.of,
    remember: (workspaceId, state) => views.follow(workspaceId, state, () => state.getSnapshot().viewports),
    layouts: layouts.of,
    rememberLayouts(workspaceId, store, document) {
      const stopFollowing = layouts.follow(workspaceId, store, store.getSnapshot)
      // Every write carries the whole document, so another desktop window that
      // saved at the same moment may have put back an older layout of a window
      // arranged here. It is written again once per change made here: two app
      // windows on the same workspace arrange the same window, each its own
      // way, and would otherwise answer each other forever.
      let changedHere = false
      const stopChanges = store.subscribe(() => { changedHere = true })
      const stopOutside = layouts.onOutside(() => {
        if (!changedHere) return
        const saved = layouts.of(workspaceId)
        const stale = Object.entries(store.getSnapshot()).filter(([id, layout]) => !sameDockTree(layout, saved[id] ?? null))
        if (stale.length === 0) return
        changedHere = false
        layouts.save(workspaceId, Object.fromEntries(stale))
      })
      let stopped = false
      void document.ready.then(() => {
        if (stopped) return
        const { windows } = document.getSnapshot()
        const removed = Object.keys(layouts.of(workspaceId)).filter((id) => !windows[id])
        if (removed.length > 0) layouts.save(workspaceId, Object.fromEntries(removed.map((id) => [id, null])))
      })
      return () => {
        stopped = true
        stopFollowing()
        stopChanges()
        stopOutside()
      }
    },
    dispose() {
      views.stop()
      layouts.stop()
    },
  }
}
