// Remembered views belong to this device, never to the workspace runtime:
// canvas cameras (`workspace-views`) and window layouts (`window-layouts`).
// The file layer debounces disk writes; send changes immediately so closing a
// workspace or reloading a renderer cannot strand a pending viewport timer.
import type { DeviceStore } from '@kernel/state/contract'
import { checkDock, dockPanels, visitDock, type DockNode } from '@workspace/document/contract'
import type { ClientState, ClientStateStore, Viewport } from './clientState'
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

export interface WorkspaceViewsStore {
  viewports(workspaceId: string): ClientState['viewports']
  remember(workspaceId: string, state: ClientStateStore): () => void
  /** The window layouts this device remembered for the workspace. */
  layouts(workspaceId: string): WindowLayouts
  rememberLayouts(workspaceId: string, layouts: WindowLayoutStore): () => void
  dispose(): void
}

export async function loadWorkspaceViews(device: DeviceStore): Promise<WorkspaceViewsStore> {
  let views = normalize(await device.get(WORKSPACE_VIEWS_DOCUMENT).catch(() => undefined))
  let layouts = normalizeLayouts(await device.get(WINDOW_LAYOUTS_DOCUMENT).catch(() => undefined))
  // Other windows and hand edits update the persistence cache, without moving
  // a camera the person is currently using.
  const stopViews = device.subscribe(WORKSPACE_VIEWS_DOCUMENT, (raw) => { views = normalize(raw) })
  const stopLayouts = device.subscribe(WINDOW_LAYOUTS_DOCUMENT, (raw) => { layouts = normalizeLayouts(raw) })
  return {
    viewports: (workspaceId) => views[workspaceId] ?? {},
    remember(workspaceId, state) {
      let previous = state.getSnapshot().viewports
      return state.subscribe(() => {
        const next = state.getSnapshot().viewports
        if (next === previous) return
        // Only overlay cameras changed here; another window may have saved
        // other canvases since this client opened the workspace.
        const changed = Object.fromEntries(Object.entries(next).filter(([id, viewport]) => viewport !== previous[id]))
        previous = next
        views = { ...views, [workspaceId]: { ...views[workspaceId], ...changed } }
        void device.set(WORKSPACE_VIEWS_DOCUMENT, views).catch(() => {})
      })
    },
    layouts: (workspaceId) => layouts[workspaceId] ?? {},
    rememberLayouts(workspaceId, store) {
      let previous = store.getSnapshot()
      return store.subscribe(() => {
        const next = store.getSnapshot()
        if (next === previous) return
        // Only the windows this client arranges change here; each desktop
        // window arranges its own, so their layouts never overwrite another's.
        const own = { ...layouts[workspaceId] }
        for (const [windowId, layout] of Object.entries(next)) {
          if (layout === previous[windowId]) continue
          if (layout) own[windowId] = layout
          else delete own[windowId]
        }
        previous = next
        layouts = { ...layouts, [workspaceId]: own }
        void device.set(WINDOW_LAYOUTS_DOCUMENT, layouts).catch(() => {})
      })
    },
    dispose() {
      stopViews()
      stopLayouts()
    },
  }
}
