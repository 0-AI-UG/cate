// Moving between workspaces: selecting one opens its connection (and asks for
// trust the first time), closing one leaves it (asking first when that stops
// running work) and drops it from the list. Revealing and closing
// panels are client/host's; this module plugs workspace selection and window
// raising into its reveal hooks.

import { closeWarning, openTrusted, reconcileWindow } from '@client/workspaces'
import { documentStoreFor } from '@client/document'
import { focusedPanelId, installRevealHooks, openLink, panelTypeOpening, closePanels as closeHostPanels, revealPanel as revealHostPanel } from '@client/host'
import { MAIN_WINDOW, renamePanelChange, type PanelId } from '@workspace/document/contract'
import { isLoopbackUrl } from '@runtime/tunnel/contract'
import { isPairingLink } from '@runtime/pairing/contract'
import { clientUi, errorMessage } from '@kernel/interaction'
import { openWindowAt } from '../client/layout/windows'
import { showMessage } from '../kernel/interaction'
import { clientApp, tryClientApp } from './app'
import { desktopPort } from './desktop'
import { useUIStore } from './state/uiStore'
import { openFile } from './workspace/fileActions'

/** Shows a workspace in this window at once (its opening surface while it
 *  opens, WorkspaceGate) and opens it when needed. */
export async function selectWorkspace(workspaceId: string): Promise<boolean> {
  const { workspaces } = clientApp()
  const entry = workspaces.get(workspaceId)
  if (!entry) return false
  // Before opening, in the same tick: the first frame that shows the
  // workspace already sees it opening.
  const opening = openTrusted({ workspaces, connections: clientApp().connections }, workspaceId)
  useUIStore.getState().setSelectedWorkspace(workspaceId)
  try {
    return await (await opening).trusted
  } catch (err) {
    clientUi().showError(errorMessage(err, `Could not open ${entry.name}`))
    return false
  }
}

/** Adds a folder on this device to the list and opens it. */
export async function openLocalFolder(root: string): Promise<boolean> {
  const entry = await clientApp().workspaces.addLocal(root)
  return selectWorkspace(entry.id)
}

/** Asks the shell for a folder and opens it. */
export async function pickAndOpenFolder(): Promise<boolean> {
  const root = await desktopPort()?.pickFolder()
  return root ? openLocalFolder(root) : false
}

/** Asks before leaving workspaces whose runtimes would stop while work runs
 *  there; true to go ahead. */
async function confirmStopping(workspaceIds: readonly string[]): Promise<boolean> {
  const { workspaces, connections } = clientApp()
  const warning = await closeWarning(workspaces, connections, workspaceIds)
  if (!warning) return true
  const { message, detail } = warning
  const response = await showMessage({ type: 'warning', message, detail, buttons: ['Stop and Close', 'Cancel'], defaultId: 1, cancelId: 1 })
  return response === 0
}

/** Closes workspaces: this device leaves them (each runtime then follows
 *  `keepRunningWhile`; by default it stops when nobody else uses it, after
 *  asking here when work would end) and removes them from the sidebar,
 *  retaining recents and paired access. When the shown one is closed, its
 *  nearest neighbour left in the list shows next. */
export async function closeWorkspaces(workspaceIds: readonly string[]): Promise<boolean> {
  const { workspaces } = clientApp()
  const closing = workspaceIds.map((id) => workspaces.get(id)).filter((e) => e !== undefined)
  if (closing.length === 0) return false
  if (!(await confirmStopping(closing.map((e) => e.id)))) return false
  const ids = new Set(closing.map((e) => e.id))
  const { entries } = workspaces.getSnapshot()
  const shown = useUIStore.getState().selectedWorkspaceId
  const index = entries.findIndex((e) => e.id === shown)
  const next = shown && ids.has(shown)
    ? entries.slice(index + 1).find((e) => !ids.has(e.id)) ?? entries.slice(0, index).reverse().find((e) => !ids.has(e.id))
    : undefined
  let ok = true
  for (const entry of closing) {
    try {
      await workspaces.close(entry.id)
    } catch (err) {
      clientUi().showError(errorMessage(err, `Could not close ${entry.name}`))
      ok = false
    }
  }
  if (next) void selectWorkspace(next.id)
  return ok
}

/** Closes one workspace (see `closeWorkspaces`). */
export function closeWorkspace(workspaceId: string): Promise<boolean> {
  return closeWorkspaces([workspaceId])
}

/** Reconnects open workspaces: their documents and sessions load again
 *  from the runtime. The shown one stays shown. */
export async function reconnectWorkspaces(ids: readonly string[]): Promise<void> {
  const { workspaces } = clientApp()
  const shown = useUIStore.getState().selectedWorkspaceId
  for (const id of ids) workspaces.disconnect(id)
  await Promise.all(ids.map((id) => (id === shown ? selectWorkspace(id) : workspaces.open(id).then(() => {}))))
}

/** The next or previous workspace in sidebar order (machine by machine),
 *  wrapping. */
export function cycleWorkspace(step: 1 | -1): void {
  const entries = clientApp().workspaces.getSnapshot().entries
  if (entries.length === 0) return
  const current = entries.findIndex((e) => e.id === useUIStore.getState().selectedWorkspaceId)
  const next = entries[(current + step + entries.length) % entries.length]
  if (next) void selectWorkspace(next.id)
}

/** Keeps the window's state to what `windowContent` can show, on every
 *  change of the list (`reconcileWindow`): the selection and the Share
 *  dialog only ever name listed workspaces, so everything that reads them
 *  (views, actions, the sidebar) agrees. */
function reconcileWithList(): () => void {
  const workspaces = tryClientApp()?.workspaces
  if (!workspaces) return () => {}
  const reconcile = () => {
    const ui = useUIStore.getState()
    const state = { selected: ui.selectedWorkspaceId, share: ui.shareWorkspaceId }
    const next = reconcileWindow(state, workspaces.getSnapshot())
    if (next === state) return
    if (next.selected !== state.selected) ui.setSelectedWorkspace(next.selected)
    if (next.share !== state.share) ui.openShare(next.share)
  }
  reconcile()
  return workspaces.subscribe(reconcile)
}

/** Plugs workspace selection and window raising into client/host's reveal,
 *  and keeps the shown workspace one of the list. */
export function installNavigationHooks(): () => void {
  const stopFollowing = reconcileWithList()
  const stopReveal = installRevealHooks({
    async selectWorkspace(workspaceId) {
      if (useUIStore.getState().selectedWorkspaceId !== workspaceId) await selectWorkspace(workspaceId)
    },
    showWindow(workspaceId, windowId) {
      if (windowId !== MAIN_WINDOW) desktopPort()?.focusWindow(workspaceId, windowId)
    },
  })
  return () => { stopFollowing(); stopReveal() }
}

export function revealPanel(workspaceId: string, panelId: PanelId): Promise<boolean> {
  return revealHostPanel(workspaceId, panelId, { retry: true })
}

/** Closes panels after their close guards. */
export function closePanels(workspaceId: string, panelIds: PanelId[]): Promise<boolean> {
  return closeHostPanels(workspaceId, panelIds)
}

export function renamePanel(workspaceId: string, panelId: PanelId, title: string): boolean {
  const store = documentStoreFor(workspaceId)
  if (!store) return false
  return store.propose(renamePanelChange(panelId, title)).ok
}

/** Moves a panel into a new detached window (a placement op every client
 *  sees; a client without `windows` shows it as a stack). Its position is
 *  this device's. */
export function detachPanel(workspaceId: string, panelId: PanelId): boolean {
  const store = documentStoreFor(workspaceId)
  if (!store) return false
  const id = () => globalThis.crypto.randomUUID()
  const windowId = id()
  openWindowAt(workspaceId, windowId, { origin: { x: 120, y: 120 }, size: { width: 900, height: 640 } })
  return store.propose({ kind: 'placePanel', id: panelId, at: { to: 'window', windowId, stackId: id() } }).ok
}

/** Files open where a panel type opens them; without one the palette lists
 *  no files. */
export function canOpenFiles(): boolean {
  return panelTypeOpening('file') !== null
}

/** Opens a workspace file in a panel (reusing one that shows it). */
export async function openWorkspaceFile(workspaceId: string, path: string): Promise<void> {
  openFile(workspaceId, path)
}

/** A URL opened with the app: a `cate://pair` link fills in "Join with a
 *  Code" (joining stays the person's click); a web URL opens in the shown
 *  workspace, placed from its focused panel, else outside the app. */
export function openUrl(url: string): void {
  if (isPairingLink(url)) {
    useUIStore.getState().openJoinInput({ code: url })
    return
  }
  const workspaceId = useUIStore.getState().selectedWorkspaceId
  if (/^https?:/i.test(url) && workspaceId) {
    void openLink(workspaceId, { kind: 'url', url }, { from: focusedPanelId(workspaceId) ?? undefined })
    return
  }
  // A loopback URL means a runtime's machine: without a workspace to open it
  // in, it goes nowhere rather than to this device's browser (D10).
  if (!isLoopbackUrl(url)) clientUi().openExternal(url)
}
