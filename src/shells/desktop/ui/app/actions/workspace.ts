// The actions on one workspace: its sidebar menu and actions list offer them
// (context menu `workspace`, the context naming the row's workspace), the
// palette runs them on the window's. Sharing and skills are builtin actions
// the same menus offer.

import { clientUi } from '@kernel/interaction'
import { defineActions } from '@kernel/interaction/contract'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { cachedWorkspaceRoot } from '@client/connections'
import { documentStoreFor } from '@client/document'
import { focusedLeafPanelId, registerActions } from '@client/host'
import { terminalCwd, terminalStatuses } from '@services/terminal/client'
import { tryClientApp } from '../app'
import { closePanels, closeWorkspace, selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'

export const WORKSPACE_ACTIONS = defineActions({
  renameWorkspace: { title: 'Rename Workspace', icon: 'pencil', contextMenus: ['workspace'] },
  workspaceSettings: { title: 'Workspace Settings…', icon: 'settings', contextMenus: ['workspace'] },
  copyWorkingDirectory: { title: 'Copy Working Directory', icon: 'copy', contextMenus: ['workspace'] },
  closeAllPanels: { title: 'Close All Panels', icon: 'panels', contextMenus: ['workspace'] },
  closeWorkspace: { title: 'Close Workspace', icon: 'log-out', contextMenus: ['workspace'], danger: true },
})

const isOpen = (workspaceId: string): boolean => !!tryClientApp()?.workspaces.getSnapshot().open.includes(workspaceId)

/** The focused terminal's directory, else the workspace root. */
function workingDirectory(workspaceId: string): string | undefined {
  if (!isOpen(workspaceId)) return undefined
  return terminalCwd(terminalStatuses(workspaceId), focusedLeafPanelId(workspaceId))
    ?? (cachedWorkspaceRoot(tryRuntimeFor(workspaceId)) || undefined)
}

const panelIds = (workspaceId: string): string[] => Object.keys(documentStoreFor(workspaceId)?.getSnapshot().panels ?? {})

export function registerWorkspaceActions(): () => void {
  return registerActions(WORKSPACE_ACTIONS, {
    renameWorkspace: {
      run({ workspaceId: id }) {
        if (!id) return
        useUIStore.getState().setSidebarHidden(false)
        useUIStore.getState().renameWorkspace(id)
      },
      enabled: ({ workspaceId: id }) => !!id,
    },
    workspaceSettings: {
      async run({ workspaceId: id }) {
        if (id && await selectWorkspace(id)) useUIStore.getState().openSettings('runtime')
      },
      enabled: ({ workspaceId: id }) => !!id && isOpen(id),
    },
    copyWorkingDirectory: {
      run({ workspaceId: id }) {
        const cwd = id ? workingDirectory(id) : undefined
        if (cwd) void clientUi().writeClipboard?.(cwd)
      },
      enabled: ({ workspaceId: id }) => !!id && !!workingDirectory(id),
      detail: ({ workspaceId: id }) => (id ? workingDirectory(id) : undefined),
    },
    closeAllPanels: {
      async run({ workspaceId: id }) {
        if (id) await closePanels(id, panelIds(id))
      },
      enabled: ({ workspaceId: id }) => !!id && isOpen(id) && panelIds(id).length > 0,
    },
    closeWorkspace: {
      async run({ workspaceId: id }) {
        if (id) await closeWorkspace(id)
      },
      enabled: ({ workspaceId: id }) => !!id,
    },
  })
}
