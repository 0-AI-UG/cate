// Toolbar entries other modules add to every canvas toolbar (the worktree
// menu, the skills in the new-item popup), so the canvas never imports them. The toolbar is an
// `ActionBar`: an entry's menu is one of its popups (`useActionBarFlyout`).

import type React from 'react'
import type { ActionBarView } from '../../../kernel/interaction'
import type { CanvasToolbarAction } from './toolbarAction'

export interface CanvasToolbarItemProps {
  workspaceId: string
  canvasId: string
  canvasPanelId: string
  tooltipPlacement: 'top' | 'right'
}

export interface CanvasToolbarItem {
  id: string
  /** 'tools' sits after the select / hand toggle; 'create' after the new
   *  panel buttons. */
  group: 'tools' | 'create'
  order: number
  Component: React.ComponentType<CanvasToolbarItemProps>
}

const items = new Map<string, CanvasToolbarItem>()
const listeners = new Set<() => void>()
let snapshot: CanvasToolbarItem[] = []

export function registerCanvasToolbarItem(item: CanvasToolbarItem): () => void {
  items.set(item.id, item)
  snapshot = [...items.values()].sort((a, b) => a.order - b.order)
  for (const listener of [...listeners]) listener()
  return () => {
    if (items.get(item.id) !== item) return
    items.delete(item.id)
    snapshot = [...items.values()].sort((a, b) => a.order - b.order)
    for (const listener of [...listeners]) listener()
  }
}

export function canvasToolbarItems(): CanvasToolbarItem[] {
  return snapshot
}

export function subscribeCanvasToolbarItems(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

// --- New item views -----------------------------------------------------------
// What the new-item popup offers besides a note and an area: a row that turns
// into a view of its own (the skills).

export interface NewItemViewProps {
  workspaceId: string
  canvasId: string
  /** Keeps the view open, alone in the popup, until it is let go. */
  pin(on: boolean): void
  /** Closes the popup. */
  onClose(): void
}

export interface NewItemView extends Omit<ActionBarView, 'render' | 'action'> {
  /** Opens the popup at the view. */
  action: CanvasToolbarAction
  Component: React.ComponentType<NewItemViewProps>
}

let newItemViews: readonly NewItemView[] = []
const newItemListeners = new Set<() => void>()

export function registerNewItemView(view: NewItemView): () => void {
  const set = (next: readonly NewItemView[]) => {
    newItemViews = next
    for (const listener of [...newItemListeners]) listener()
  }
  set([...newItemViews.filter(({ id }) => id !== view.id), view])
  return () => set(newItemViews.filter((one) => one !== view))
}

export function canvasNewItemViews(): readonly NewItemView[] {
  return newItemViews
}

export function subscribeNewItemViews(listener: () => void): () => void {
  newItemListeners.add(listener)
  return () => { newItemListeners.delete(listener) }
}

// --- Spawn flyouts ------------------------------------------------------------
// A pop-over a module shows while the pointer rests on a panel type's
// new-panel button (the agents over the terminal button).

export interface SpawnFlyoutProps {
  workspaceId: string
  canvasId: string
  /** The side of the button the flyout opens on; 'right' is an inline row
   *  that expands inside the toolbar. */
  side: 'up' | 'left' | 'right'
  /** Closes the flyout (after a pick). */
  onClose(): void
  /** Whether it shows anything; the button's tooltip steps aside while it does. */
  onShown(shown: boolean): void
}

export interface SpawnFlyout {
  panelType: string
  Component: React.ComponentType<SpawnFlyoutProps>
}

const flyouts = new Map<string, SpawnFlyout>()
const flyoutListeners = new Set<() => void>()

export function registerSpawnFlyout(flyout: SpawnFlyout): () => void {
  flyouts.set(flyout.panelType, flyout)
  for (const listener of [...flyoutListeners]) listener()
  return () => {
    if (flyouts.get(flyout.panelType) !== flyout) return
    flyouts.delete(flyout.panelType)
    for (const listener of [...flyoutListeners]) listener()
  }
}

export function spawnFlyoutFor(panelType: string): SpawnFlyout | undefined {
  return flyouts.get(panelType)
}

export function subscribeSpawnFlyouts(listener: () => void): () => void {
  flyoutListeners.add(listener)
  return () => { flyoutListeners.delete(listener) }
}
