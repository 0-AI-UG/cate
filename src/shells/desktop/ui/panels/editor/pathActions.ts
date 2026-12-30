// "Copy Path" and "Copy Relative Path" of a file panel (the one a panel menu
// names, else the focused one), on clients that can write the clipboard.

import { tryWorkspaceFor } from '@kernel/rpc/client'
import { clientUi } from '@kernel/interaction'
import { defineActions, storedShortcut } from '@kernel/interaction/contract'
import { documentStoreFor } from '@client/document'
import { actionPanel, registerActions, type ActionBinding, type ActionContext } from '@client/host'
import { relativeDisplayPath } from '@workspace/files/contract'
import { worktreeForPath } from '@workspace/repository/contract'

export const EDITOR_PATH_ACTIONS = defineActions({
  copyFilePath: { title: 'Copy Path', key: storedShortcut('c', { command: true, option: true }), menu: { bar: 'edit', group: 'path', order: 0 }, contextMenus: ['panel'] },
  copyRelativeFilePath: { title: 'Copy Relative Path', key: storedShortcut('c', { command: true, option: true, shift: true }), menu: { bar: 'edit', group: 'path', order: 1 }, contextMenus: ['panel'] },
})

/** The file of the editor panel the action is about. */
function fileOf(context: ActionContext): { workspaceId: string; path: string } | null {
  const panelId = actionPanel(context)
  const record = context.workspaceId && panelId ? documentStoreFor(context.workspaceId)?.getSnapshot().panels[panelId] : undefined
  const path = record?.type === 'editor' ? record.fields.filePath : undefined
  return context.workspaceId && typeof path === 'string' && path ? { workspaceId: context.workspaceId, path } : null
}

/** The checkout the file is in: its worktree, else the workspace root. */
async function checkoutRoot(workspaceId: string, path: string): Promise<string | null> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const worktree = doc ? worktreeForPath(path, Object.values(doc.worktrees)) : undefined
  if (worktree) return worktree.path
  const info = await tryWorkspaceFor(workspaceId)?.workspace.info().catch(() => null)
  return info?.root ?? null
}

function copy(relative: boolean): ActionBinding {
  return {
    requires: ['clipboard'],
    enabled: (context) => !!fileOf(context),
    async run(context) {
      const file = fileOf(context)
      if (!file) return
      const root = relative ? await checkoutRoot(file.workspaceId, file.path) : null
      await clientUi().writeClipboard?.(root ? relativeDisplayPath(file.path, root) : file.path)
    },
  }
}

export function registerEditorPathActions(): () => void {
  return registerActions(EDITOR_PATH_ACTIONS, { copyFilePath: copy(false), copyRelativeFilePath: copy(true) })
}
