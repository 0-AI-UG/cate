// The dock's tab actions: split, maximize and the bulk closes, on the tab
// stack showing a panel (a panel menu's, else the focused one). A stack runs
// them only while it is on screen (its room to split and its window are
// measured there), so each mounted stack registers what it can do; the
// actions find the one that holds the panel. Declared once, they show in
// every panel menu, the Window menu, the palette and the stack's buttons, with
// their keys.

import { defineActions, storedShortcut } from '@kernel/interaction/contract'
import type { PanelId } from '@workspace/document/contract'
import { actionPanel, closePanels, registerActions, type ActionBinding, type ActionContext } from '@client/host'

const key = storedShortcut

export const DOCK_ACTIONS = defineActions({
  splitRight: { title: 'Split Right', key: key('\\', { command: true }), menu: { bar: 'window', group: 'tabs', order: 0 }, contextMenus: ['panel'] },
  toggleMaximizedStack: { title: 'Toggle Maximized Tabs', key: key('\r', { command: true, option: true }), menu: { bar: 'window', group: 'tabs', order: 1 }, contextMenus: ['panel'] },
  closeOtherTabs: { title: 'Close Other Tabs', key: key('t', { command: true, option: true }), menu: { bar: 'window', group: 'tabs', order: 2 }, contextMenus: ['panel'], keys: { noRepeat: true } },
  closeTabsToRight: { title: 'Close Tabs to the Right', menu: { bar: 'window', group: 'tabs', order: 3 }, contextMenus: ['panel'] },
  closeAllTabs: { title: 'Close All Tabs', menu: { bar: 'window', group: 'tabs', order: 4 }, contextMenus: ['panel'] },
})

/** What a mounted tab stack can do. */
export interface StackCommands {
  workspaceId: string
  panels(): readonly PanelId[]
  canSplit(): boolean
  split(): void
  /** Closing all its tabs at once applies (a window's stack, not a canvas
   *  node's, whose panels close with the node). */
  canCloseAll(): boolean
  /** Maximizing applies (a window stack among others, or the maximized one). */
  canToggleMaximized(): boolean
  toggleMaximized(): void
}

const stacks = new Set<StackCommands>()

/** Registers a mounted stack; returns the undo. */
export function registerStackCommands(commands: StackCommands): () => void {
  stacks.add(commands)
  return () => { stacks.delete(commands) }
}

function target(context: ActionContext): { stack: StackCommands; panelId: PanelId } | null {
  const panelId = actionPanel(context)
  if (!panelId || !context.workspaceId) return null
  for (const stack of stacks) {
    if (stack.workspaceId === context.workspaceId && stack.panels().includes(panelId)) return { stack, panelId }
  }
  return null
}

function onStack(
  run: (stack: StackCommands, panelId: PanelId, workspaceId: string) => void | Promise<unknown>,
  can: (stack: StackCommands, panelId: PanelId) => boolean,
): ActionBinding {
  return {
    async run(context) {
      const t = target(context)
      if (t && can(t.stack, t.panelId)) await run(t.stack, t.panelId, t.stack.workspaceId)
    },
    enabled(context) {
      const t = target(context)
      return !!t && can(t.stack, t.panelId)
    },
  }
}

const others = (stack: StackCommands, panelId: PanelId) => stack.panels().filter((id) => id !== panelId)
const toRight = (stack: StackCommands, panelId: PanelId) => {
  const panels = stack.panels()
  return panels.slice(panels.indexOf(panelId) + 1)
}

export function registerDockActions(): () => void {
  return registerActions(DOCK_ACTIONS, {
    splitRight: onStack((stack) => stack.split(), (stack) => stack.canSplit()),
    toggleMaximizedStack: onStack((stack) => stack.toggleMaximized(), (stack) => stack.canToggleMaximized()),
    closeOtherTabs: onStack((stack, panelId, ws) => closePanels(ws, others(stack, panelId)), (stack, panelId) => others(stack, panelId).length > 0),
    closeTabsToRight: onStack((stack, panelId, ws) => closePanels(ws, toRight(stack, panelId)), (stack, panelId) => toRight(stack, panelId).length > 0),
    closeAllTabs: onStack((stack, _panelId, ws) => closePanels(ws, [...stack.panels()]), (stack) => stack.canCloseAll() && stack.panels().length > 0),
  })
}
