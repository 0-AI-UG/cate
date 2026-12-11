// The actions on one workspace: its sidebar menu and actions list offer them
// (context menu `workspace`, the context naming the row's workspace), the
// palette runs them on the window's. Sharing and skills are builtin actions
// the same menus offer.

import { clientUi } from '@kernel/interaction'
import { defineActions } from '@kernel/interaction/contract'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { readWorkspaceRoot } from '@client/connections'
import { documentStoreFor } from '@client/document'
import { closePanels, focusedLeafPanelId, registerActions } from '@client/host'
import { isWorkspaceOpen } from '../app'
import { closeWorkspace, selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'

export const WORKSPACE_ACTIONS = defineActions({
  renameWorkspace: { title: 'Rename Workspace', icon: 'pencil', contextMenus: ['workspace'] },
  workspaceSettings: { title: 'Workspace Settings…', icon: 'settings', contextMenus: ['workspace'] },
  copyWorkingDirectory: { title: 'Copy Working Directory', icon: 'copy', contextMenus: ['workspace'] },
  closeAllPanels: { title: 'Close All Panels', icon: 'panels', contextMenus: ['workspace'] },
  closeWorkspace: { title: 'Close Workspace', icon: 'log-out', contextMenus: ['workspace'], danger: true },
})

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
      enabled: ({ workspaceId: id }) => !!id && isWorkspaceOpen(id),
    },
    copyWorkingDirectory: {
      async run({ workspaceId: id }) {
        if (!id) return
        const runtime = tryRuntimeFor(id)
        if (!runtime) return
        const focusedPanelId = focusedLeafPanelId(id)
        const terminals = await runtime.process.list()
        const cwd = terminals.find((terminal) => focusedPanelId && terminal.panelId === focusedPanelId && terminal.cwd)?.cwd
          ?? terminals.find((terminal) => terminal.cwd)?.cwd
          ?? await readWorkspaceRoot(runtime)
        if (cwd) await clientUi().writeClipboard?.(cwd)
      },
      requires: ['clipboard'],
      enabled: ({ workspaceId: id }) => !!id && isWorkspaceOpen(id) && !!tryRuntimeFor(id),
    },
    closeAllPanels: {
      async run({ workspaceId: id }) {
        if (id) await closePanels(id, panelIds(id))
      },
      enabled: ({ workspaceId: id }) => !!id && isWorkspaceOpen(id) && panelIds(id).length > 0,
    },
    closeWorkspace: {
      async run({ workspaceId: id }) {
        if (id) await closeWorkspace(id)
      },
      enabled: ({ workspaceId: id }) => !!id,
    },
  })
}
