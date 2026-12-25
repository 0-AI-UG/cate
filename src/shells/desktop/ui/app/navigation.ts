// Moving between workspaces: selecting one opens its connection (and asks for
// trust the first time), hiding one leaves it (asking first when that stops
// running work), and stopping or removing one does it for every device. Revealing, renaming, moving and
// closing panels are client/host's; this module plugs workspace selection and window
// raising into its reveal hooks.

import {
  forgetWarning, groupByMachine, openTrusted, overlapOf, reconcileSelection, removeWarning, stoppingWarning, stoppingWorkspaces,
  stopWorkspace as stopOnMachine, THIS_MACHINE,
} from '@client/machines'
import { connectionStatus, type ConnectionState, type MachineConnection } from '@client/connections'
import { installRevealHooks, newPanelNear, openLink, panelTypeOpening, revealPanel as revealHostPanel } from '@client/host'
import { MAIN_WINDOW, type PanelId } from '@workspace/document/contract'
import { isLoopbackUrl } from '@runtime/tunnel/contract'
import { isPairingLink } from '@runtime/pairing/contract'
import { clientUi, errorMessage } from '@kernel/interaction'
import { showMessage } from '../kernel/interaction'
import { clientApp, tryClientApp } from './app'
import { desktopPort } from './desktop'
import { useUIStore } from './state/uiStore'
import { openFile } from './workspace/fileActions'
import { confirmStop } from './workspace/stopWorkspace'

/** Shows a workspace in this window at once (its opening surface while it
 *  opens, WorkspaceGate) and opens it when needed. */
export async function selectWorkspace(workspaceId: string): Promise<boolean> {
  const { machines, connections } = clientApp()
  const entry = machines.get(workspaceId)
  if (!entry) return false
  // Before opening, in the same tick: the first frame that shows the
  // workspace already sees it opening.
  const opening = openTrusted({ machines, connections }, workspaceId)
  useUIStore.getState().setSelectedWorkspace(workspaceId)
  try {
    return await (await opening).trusted
  } catch (err) {
    clientUi().showError(errorMessage(err, `Could not open ${entry.name}`))
    return false
  }
}

/** How dialing the machine went. */
function dialed(connection: MachineConnection): Promise<ConnectionState> {
  return new Promise((resolve) => {
    const check = () => {
      if (connection.state.kind === 'connecting') return
      off()
      resolve(connection.state)
    }
    const off = connection.subscribe(check)
    check()
  })
}

/** Makes a folder of a machine a workspace there. When it overlaps an open
 *  workspace the person may stop that one or open it instead. Returns the id
 *  of the workspace to open, null when they did neither. Fails, instead of
 *  waiting, while the machine does not answer. */
export async function addFolder(machine: string, root: string): Promise<string | null> {
  const { machines, version } = clientApp()
  const connection = machines.connect(machine)
  const state = await dialed(connection)
  const status = state.kind === 'connected' ? null : connectionStatus(state, { startsRuntime: connection.startsRuntime, version })
  if (status) throw new Error(`${status.title}. ${status.message}`)
  try {
    return await machines.addFolder(machine, root)
  } catch (err) {
    const overlap = overlapOf(err, machine)
    if (!overlap) throw err
    const { name, inside, title, message } = overlap
    const buttons = [`Stop ${name}`, ...(inside ? [`Open ${name}`] : []), 'Cancel']
    const cancelId = buttons.length - 1
    const response = await showMessage({ type: 'warning', message: title, detail: message, buttons, defaultId: cancelId, cancelId })
    if (response === cancelId) return null
    if (response === 1) return overlap.workspaceId
    return await stopOnMachine(machines, overlap.workspaceId, confirmStop(name)) ? addFolder(machine, root) : null
  }
}

/** Makes a folder of a machine a workspace there and opens it; says why when
 *  that fails. */
export async function openFolder(machine: string, root: string): Promise<boolean> {
  try {
    const id = await addFolder(machine, root)
    return id !== null && await selectWorkspace(id)
  } catch (err) {
    clientUi().showError(errorMessage(err, 'Could not open the folder.'))
    return false
  }
}

/** Asks the shell for a folder of this computer and opens it. */
export async function pickAndOpenFolder(): Promise<boolean> {
  const root = await desktopPort()?.pickFolder()
  return root ? openFolder(THIS_MACHINE, root) : false
}

/** Picks a folder of a machine to open: the shell's own dialog on this
 *  computer, the folder dialog on another one. */
export async function browseMachine(machine: string): Promise<void> {
  if (machine === THIS_MACHINE) await pickAndOpenFolder()
  else useUIStore.getState().openFolderDialog(machine)
}

/** Asks before leaving workspaces that would stop while work runs there; true
 *  to go ahead. */
async function confirmHiding(workspaceIds: readonly string[]): Promise<boolean> {
  const { machines, connections } = clientApp()
  const stopping = await stoppingWorkspaces(machines, connections, workspaceIds)
  if (stopping.length === 0) return true
  const response = await showMessage({ type: 'warning', ...stoppingWarning(stopping, 'hide'), buttons: ['Stop and Hide', 'Cancel'], defaultId: 1, cancelId: 1 })
  return response === 0
}

/** Hides workspaces on this device: it leaves them (each machine then follows
 *  `keepRunningWhile`; by default a workspace stops when nobody else uses it,
 *  after asking here when work would end) and takes them out of the sidebar.
 *  They stay on their machine and among the recent ones. When the shown one is
 *  hidden, its nearest neighbour in the list shows next. */
export async function hideWorkspaces(workspaceIds: readonly string[]): Promise<boolean> {
  const { machines } = clientApp()
  const hiding = workspaceIds.map((id) => machines.get(id)).filter((e) => e !== undefined)
  if (hiding.length === 0) return false
  if (!(await confirmHiding(hiding.map((e) => e.id)))) return false
  const ids = new Set(hiding.map((e) => e.id))
  const entries = groupByMachine(machines.getSnapshot()).flatMap((group) => group.entries)
  const shown = useUIStore.getState().selectedWorkspaceId
  const index = entries.findIndex((e) => e.id === shown)
  const next = shown && ids.has(shown)
    ? entries.slice(index + 1).find((e) => !ids.has(e.id)) ?? entries.slice(0, index).reverse().find((e) => !ids.has(e.id))
    : undefined
  let ok = true
  for (const entry of hiding) {
    try {
      await machines.hide(entry.id)
    } catch (err) {
      clientUi().showError(errorMessage(err, `Could not hide ${entry.name}`))
      ok = false
    }
  }
  if (next) void selectWorkspace(next.id)
  return ok
}

/** Stops a workspace for everyone, asking first when work would end. */
export async function stopWorkspace(workspaceId: string): Promise<void> {
  const { machines } = clientApp()
  const name = machines.get(workspaceId)?.name ?? workspaceId
  try {
    await stopOnMachine(machines, workspaceId, confirmStop(name))
  } catch (err) {
    clientUi().showError(errorMessage(err, `Could not stop ${name}`))
  }
}

/** Takes a workspace off its machine's list, for every device. Always asks:
 *  it also ends what runs there. */
export async function removeWorkspace(workspaceId: string): Promise<void> {
  const { machines } = clientApp()
  const entry = machines.get(workspaceId)
  if (!entry) return
  const response = await showMessage({
    type: 'warning',
    ...await removeWarning(machines, workspaceId),
    buttons: ['Remove', 'Cancel'],
    defaultId: 1,
    cancelId: 1,
  })
  if (response !== 0) return
  try {
    await machines.remove(workspaceId)
  } catch (err) {
    clientUi().showError(errorMessage(err, `Could not remove ${entry.name}`))
  }
}

/** Drops a machine from this device, asking first: leaving its workspaces may
 *  end what runs there. */
export async function forgetMachine(machine: string): Promise<void> {
  const { machines, connections } = clientApp()
  const name = machines.machine(machine)?.name ?? 'the computer'
  const warning = await forgetWarning(machines, connections, machine)
  if (await showMessage({ type: 'warning', ...warning, buttons: ['Forget', 'Cancel'], defaultId: 1, cancelId: 1 }) !== 0) return
  try {
    await machines.forgetMachine(machine)
  } catch (err) {
    clientUi().showError(errorMessage(err, `Could not forget ${name}`))
  }
}

/** Reconnects open workspaces: their documents and sessions load again
 *  from the runtime. The shown one stays shown. */
export async function reconnectWorkspaces(ids: readonly string[]): Promise<void> {
  const { machines, connections } = clientApp()
  const shown = useUIStore.getState().selectedWorkspaceId
  for (const id of ids) connections.close(id)
  await Promise.all(ids.map((id) => (id === shown ? selectWorkspace(id) : machines.open(id).then(() => {}))))
}

/** The next or previous workspace in sidebar order (machine by machine),
 *  wrapping. */
export function cycleWorkspace(step: 1 | -1): void {
  const entries = groupByMachine(clientApp().machines.getSnapshot()).flatMap((group) => group.entries)
  if (entries.length === 0) return
  const current = entries.findIndex((e) => e.id === useUIStore.getState().selectedWorkspaceId)
  const next = entries[(current + step + entries.length) % entries.length]
  if (next) void selectWorkspace(next.id)
}

/** Keeps the selection to a listed workspace (`reconcileSelection`), on every
 *  change of the list, so everything that reads it (views, actions, the
 *  sidebar) agrees. */
function reconcileWithList(): () => void {
  const machines = tryClientApp()?.machines
  if (!machines) return () => {}
  const reconcile = () => {
    const ui = useUIStore.getState()
    const next = reconcileSelection(ui.selectedWorkspaceId, machines.getSnapshot())
    if (next !== ui.selectedWorkspaceId) ui.setSelectedWorkspace(next)
  }
  reconcile()
  return machines.subscribe(reconcile)
}

/** Plugs workspace selection and window raising into client/host's reveal,
 *  and keeps the shown workspace one of the list. */
export function installNavigationHooks(): () => void {
  const stopFollowing = reconcileWithList()
  const stopReveal = installRevealHooks({
    shownWorkspace: () => useUIStore.getState().selectedWorkspaceId,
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

/** Files open where a panel type opens them; without one the palette lists
 *  no files. */
export function canOpenFiles(): boolean {
  return panelTypeOpening('file') !== null
}

/** Opens a workspace file in a panel (reusing one that shows it). */
export async function openWorkspaceFile(workspaceId: string, path: string): Promise<void> {
  await openFile(workspaceId, path)
}

/** A URL opened with the app: a pairing link fills in "Connect to a
 *  Computer" (connecting stays the person's click); a web URL opens in the shown
 *  workspace, placed from its focused panel, else outside the app. */
export function openUrl(url: string): void {
  if (isPairingLink(url)) {
    useUIStore.getState().openConnectComputer({ code: url })
    return
  }
  const workspaceId = useUIStore.getState().selectedWorkspaceId
  if (/^https?:/i.test(url) && workspaceId) {
    void openLink(workspaceId, { kind: 'url', url }, { from: newPanelNear(workspaceId) })
    return
  }
  // A loopback URL means a workspace's machine: without a workspace to open it
  // in, it goes nowhere rather than to this device's browser.
  if (!isLoopbackUrl(url)) clientUi().openExternal(url)
}
