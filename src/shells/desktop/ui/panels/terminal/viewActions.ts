// "Fit Terminal to Panel" and "Reset Terminal Rendering": actions on a
// terminal this client shows (the one a panel menu names, else the focused
// one), run by its mounted view.

import { defineActions } from '@kernel/interaction/contract'
import { actionPanel, registerActions, type ActionBinding, type ActionContext } from '@client/host'

export interface MountedTerminal {
  fit(): void
  resetRendering(): void
}

const mounted = new Map<string, MountedTerminal>()
const keyOf = (workspaceId: string, panelId: string) => `${workspaceId}:${panelId}`

export function registerTerminalView(workspaceId: string, panelId: string, view: MountedTerminal): () => void {
  const key = keyOf(workspaceId, panelId)
  mounted.set(key, view)
  return () => { if (mounted.get(key) === view) mounted.delete(key) }
}

export const TERMINAL_VIEW_ACTIONS = defineActions({
  fitTerminal: { title: 'Fit Terminal to Panel', contextMenus: ['panel'] },
  resetTerminalRendering: { title: 'Reset Terminal Rendering', contextMenus: ['panel'] },
})

function viewOf(context: ActionContext): MountedTerminal | undefined {
  const panelId = actionPanel(context)
  return context.workspaceId && panelId ? mounted.get(keyOf(context.workspaceId, panelId)) : undefined
}

function onView(run: (view: MountedTerminal) => void): ActionBinding {
  return {
    enabled: (context) => !!viewOf(context),
    run(context) {
      const view = viewOf(context)
      if (view) run(view)
    },
  }
}

export function registerTerminalViewActions(): () => void {
  return registerActions(TERMINAL_VIEW_ACTIONS, {
    fitTerminal: onView((view) => view.fit()),
    resetTerminalRendering: onView((view) => view.resetRendering()),
  })
}
