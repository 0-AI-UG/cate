// The actions on one workspace: its sidebar menu and actions list offer them
// (context menu `workspace`, the context naming the row's workspace), the
// palette runs them on the window's.

import { clientUi } from '@kernel/interaction'
import { defineActions } from '@kernel/interaction/contract'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { readWorkspaceRoot } from '@client/connections'
import { documentStoreFor } from '@client/document'
import { machineOf } from '@client/machines'
import { closePanels, focusedLeafPanelId, registerActions } from '@client/host'
import { isWorkspaceOpen, tryClientApp } from '../app'
import { hideWorkspaces, removeWorkspace, stopWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'

export const WORKSPACE_ACTIONS = defineActions({
  renameWorkspace: { title: 'Rename Workspace', icon: 'pencil', contextMenus: ['workspace'] },
  copyWorkingDirectory: { title: 'Copy Working Directory', icon: 'copy', contextMenus: ['workspace'] },
  closeAllPanels: { title: 'Close All Panels', icon: 'panels', contextMenus: ['workspace'] },
  hideWorkspace: { title: 'Hide on This Device', icon: 'log-out', contextMenus: ['workspace'], danger: true },
  stopWorkspace: { title: 'Stop Workspace', contextMenus: ['workspace'], danger: true },
  removeWorkspace: { title: 'Remove Workspace…', contextMenus: ['workspace'], danger: true },
})

/** Its computer is connected: a rename or removal happens there, now. */
const isLive = (workspaceId: string): boolean => !!tryClientApp()?.machines.machine(machineOf(workspaceId))?.live

const panelIds = (workspaceId: string): string[] => Object.keys(documentStoreFor(workspaceId)?.getSnapshot().panels ?? {})

export function registerWorkspaceActions(): () => void {
  return registerActions(WORKSPACE_ACTIONS, {
    renameWorkspace: {
      run({ workspaceId: id }) {
        if (!id) return
        useUIStore.getState().setSidebarHidden(false)
        useUIStore.getState().renameWorkspace(id)
      },
      enabled: ({ workspaceId: id }) => !!id && isLive(id),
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
    hideWorkspace: {
      async run({ workspaceId: id }) {
        if (id) await hideWorkspaces([id])
      },
      enabled: ({ workspaceId: id }) => !!id,
    },
    stopWorkspace: {
      async run({ workspaceId: id }) {
        if (id) await stopWorkspace(id)
      },
      enabled: ({ workspaceId: id }) => !!id && !!tryClientApp()?.machines.get(id)?.open,
    },
    removeWorkspace: {
      async run({ workspaceId: id }) {
        if (id) await removeWorkspace(id)
      },
      enabled: ({ workspaceId: id }) => !!id && isLive(id),
    },
  })
}
