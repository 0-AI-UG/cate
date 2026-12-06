// The actions ui/app owns: the palette, settings, the sidebar, overlays,
// workspace switching, undo, opening, joining and sharing workspaces, the tour, a panel's close,
// rename, move into the dock or a new window (the focused one, or the one a panel menu names) and
// claimed keys, and creating panels of every type (from the definitions, through client/host's panel
// actions).

import { defineActions, storedShortcut, type ActionId } from '@kernel/interaction/contract'
import { documentStoreFor } from '@client/document'
import {
  actionPanel,
  canMoveIntoDock,
  closePanel,
  createPanel,
  focusedLeafPanelId,
  newPanelNear,
  panelDefinition,
  registerActions,
  moveIntoDock,
  registerPanelActions,
  requestPanelRename,
  requestPanelShortcut,
  type ActionBinding,
  type ActionContext,
} from '@client/host'
import { isWorkspaceOpen, tryClientApp } from '../app'
import { desktopPort } from '../desktop'
import { hasOverlay } from '../overlays'
import { cycleWorkspace, pickAndOpenFolder, reconnectWorkspaces, selectWorkspace } from '../navigation'
import { setUiState } from '../../kernel/state'
import { canOpenWindow, moveIntoNewWindow } from '../../client/layout/windows'
import { useUIStore } from '../state/uiStore'

const key = storedShortcut

export const BUILTIN_ACTIONS = defineActions({
  commandPalette: {
    title: 'Command Palette',
    key: key('k', { command: true }),
    palette: false,
    menu: { bar: 'view', group: 'palette' },
    keys: { fromGuests: true },
  },
  openSettings: { title: 'Settings…', key: key(',', { command: true }), menu: { bar: 'app', group: 'settings' } },
  checkForUpdates: { title: 'Check for Updates…', menu: { bar: 'app', group: 'about' } },
  toggleSidebar: { title: 'Toggle Sidebar', key: key('b', { command: true }), menu: { bar: 'view', group: 'panes' } },
  nextWorkspace: { title: 'Next Workspace', key: key('→', { command: true, option: true }), menu: { bar: 'go', group: 'workspaces', order: 1 } },
  previousWorkspace: { title: 'Previous Workspace', key: key('←', { command: true, option: true }), menu: { bar: 'go', group: 'workspaces', order: 0 } },
  undo: { title: 'Undo', key: key('z', { command: true }), menu: { bar: 'edit', group: 'history' }, keys: { yieldToText: true } },
  redo: { title: 'Redo', key: key('z', { command: true, shift: true }), menu: { bar: 'edit', group: 'history' }, keys: { yieldToText: true } },
  openWorkspace: { title: 'Open Workspace…', key: key('o', { command: true }), menu: { bar: 'file', group: 'open', order: 0 } },
  openFolder: { title: 'Open Folder…', key: key('o', { command: true, shift: true }), menu: { bar: 'file', group: 'open', order: 1 }, keys: { yieldToText: true } },
  joinWorkspace: { title: 'Join Workspace…', menu: { bar: 'file', group: 'open', order: 2 } },
  shareWorkspace: { title: 'Share Workspace…', icon: 'user-plus', key: key('s', { command: true, shift: true }), menu: { bar: 'file', group: 'open', order: 3 }, contextMenus: ['workspace'] },
  showTutorial: { title: 'Show Tutorial', menu: { bar: 'help', group: 'learn' } },
  whatsNew: { title: "What's New", menu: { bar: 'help', group: 'learn' } },
  saveFile: { title: 'Save', key: key('s', { command: true }), menu: { bar: 'file', group: 'save' } },
  // A focused browser claims Cmd+R (reload).
  renamePanel: { title: 'Rename Panel', key: key('r', { command: true }), menu: { bar: 'file', group: 'close' }, contextMenus: ['panel'] },
  closePanel: { title: 'Close Panel', key: key('w', { command: true }), menu: { bar: 'file', group: 'close' }, contextMenus: ['panel'], keys: { noRepeat: true, fromGuests: true } },
  moveIntoDock: { title: 'Move Panel into Dock', menu: { bar: 'window', group: 'dock' }, contextMenus: ['panel'] },
  moveIntoNewWindow: { title: 'Move Panel into New Window', menu: { bar: 'window', group: 'dock' }, contextMenus: ['panel'] },
  toggleFileExplorer: { title: 'Toggle File Explorer', key: key('x', { command: true, shift: true }), menu: { bar: 'view', group: 'panes' } },
  toggleSearch: { title: 'Find in Files', key: key('f', { command: true, shift: true }), menu: { bar: 'edit', group: 'find' } },
  skills: { title: 'Skills…', icon: 'puzzle', key: key('s', { command: true, option: true }), contextMenus: ['workspace'] },
  openRepository: { title: 'Repository / Source Control Changes', key: key('g', { command: true, shift: true }), keys: { yieldToText: true } },
  openPullRequests: { title: 'Pull Requests', key: key('g', { command: true, option: true }) },
  openUsage: { title: 'Usage', key: key('u', { command: true, option: true }) },
  reconnectWorkspace: { title: 'Reconnect Workspace' },
})

const selectedDocument = () => {
  const id = useUIStore.getState().selectedWorkspaceId
  return id ? documentStoreFor(id) : null
}

/** The window's workspace; without one the person picks a folder first. */
async function ensureWorkspace(workspaceId: string | null): Promise<string | null> {
  if (workspaceId) return workspaceId
  if (!(await pickAndOpenFolder())) return null
  return useUIStore.getState().selectedWorkspaceId
}

/** A new panel of a type beside the focused one: on its canvas when it sits
 *  on one (or is one), else as a tab in its stack. */
async function newPanel(type: string, workspaceId: string | null): Promise<void> {
  const ws = await ensureWorkspace(workspaceId)
  if (!ws) return
  const near = newPanelNear(ws)
  createPanel(ws, type, near ? { near } : {})
}

/** The focused panel handles an action its definition claims. */
function focusedPanelClaim(action: ActionId): ActionBinding {
  const target = (workspaceId: string | null) => {
    const panelId = workspaceId ? focusedLeafPanelId(workspaceId) : null
    const record = workspaceId && panelId ? documentStoreFor(workspaceId)?.getSnapshot().panels[panelId] : undefined
    return workspaceId && record && panelDefinition(record.type)?.claimsShortcuts?.includes(action) ? { workspaceId, panelId: record.id } : null
  }
  return {
    run({ workspaceId }) {
      const t = target(workspaceId)
      if (t) requestPanelShortcut(t.workspaceId, t.panelId, action)
    },
    enabled: ({ workspaceId }) => !!target(workspaceId),
  }
}

/** An action on one panel (`actionPanel`: a panel menu's, else the focused
 *  leaf), enabled while there is one and `can` allows it. */
function onPanel(
  run: (workspaceId: string, panelId: string) => void | Promise<void>,
  can: (workspaceId: string, panelId: string) => boolean = () => true,
): ActionBinding {
  const target = (context: ActionContext) => {
    const panelId = actionPanel(context)
    return context.workspaceId && panelId ? { workspaceId: context.workspaceId, panelId } : null
  }
  return {
    async run(context) {
      const t = target(context)
      if (t) await run(t.workspaceId, t.panelId)
    },
    enabled(context) {
      const t = target(context)
      return !!t && can(t.workspaceId, t.panelId)
    },
  }
}

function overlay(view: string, section?: string): ActionBinding {
  return {
    run: () => useUIStore.getState().openOverlay({ view, ...(section ? { section } : {}) }),
    enabled: () => hasOverlay(view),
  }
}

export function registerBuiltinActions(): () => void {
  const stops = [
    registerActions(BUILTIN_ACTIONS, {
      commandPalette: { run: () => { const ui = useUIStore.getState(); ui.setCommandPaletteOpen(!ui.commandPaletteOpen) } },
      openSettings: { run: () => useUIStore.getState().toggleSettings() },
      checkForUpdates: {
        run: () => { void desktopPort()?.checkForUpdates() },
        enabled: () => !!desktopPort(),
      },
      toggleSidebar: { run: () => useUIStore.getState().toggleSidebar() },
      nextWorkspace: { run: () => cycleWorkspace(1) },
      previousWorkspace: { run: () => cycleWorkspace(-1) },
      undo: {
        run: () => { selectedDocument()?.undo() },
        enabled: () => selectedDocument()?.getUndoState().canUndo ?? false,
      },
      redo: {
        run: () => { selectedDocument()?.redo() },
        enabled: () => selectedDocument()?.getUndoState().canRedo ?? false,
      },
      openFolder: {
        run: () => { void pickAndOpenFolder() },
        enabled: () => !!desktopPort(),
      },
      openWorkspace: { run: () => useUIStore.getState().openWorkspacePicker() },
      joinWorkspace: {
        run: () => useUIStore.getState().openJoinInput(),
        enabled: () => !!tryClientApp()?.pair,
      },
      // Opens the workspace first when a sidebar row asked for a closed one.
      shareWorkspace: {
        async run({ workspaceId }) {
          if (workspaceId && await selectWorkspace(workspaceId)) useUIStore.getState().openShare(workspaceId)
        },
        enabled: ({ workspaceId }) => !!workspaceId,
      },
      showTutorial: { run: () => setUiState('onboardingCompleted', false) },
      whatsNew: overlay('whatsNew'),
      saveFile: focusedPanelClaim('saveFile'),
      renamePanel: onPanel((workspaceId, panelId) => requestPanelRename(workspaceId, panelId)),
      closePanel: onPanel(async (workspaceId, panelId) => { await closePanel(workspaceId, panelId) }),
      moveIntoDock: onPanel((workspaceId, panelId) => { moveIntoDock(workspaceId, panelId) }, canMoveIntoDock),
      moveIntoNewWindow: {
        ...onPanel((workspaceId, panelId) => { moveIntoNewWindow(workspaceId, panelId) }, () => canOpenWindow()),
        requires: ['windows'],
      },
      toggleFileExplorer: focusedPanelClaim('toggleFileExplorer'),
      toggleSearch: focusedPanelClaim('toggleSearch'),
      skills: {
        async run({ workspaceId }) {
          if (!workspaceId || await selectWorkspace(workspaceId)) useUIStore.getState().openOverlay({ view: 'skills' })
        },
        enabled: ({ workspaceId }) => hasOverlay('skills') && (!workspaceId || isWorkspaceOpen(workspaceId)),
      },
      openRepository: overlay('pullRequests'),
      openPullRequests: overlay('pullRequests', 'pullRequests'),
      openUsage: overlay('usage'),
      reconnectWorkspace: {
        // Reconnects: the document and sessions load again from the runtime.
        async run({ workspaceId }) {
          if (workspaceId) await reconnectWorkspaces([workspaceId])
        },
        enabled: ({ workspaceId }) => !!workspaceId,
      },
    }),
    registerPanelActions((type, { workspaceId }) => newPanel(type, workspaceId)),
  ]
  return () => { for (const stop of stops.splice(0)) stop() }
}
