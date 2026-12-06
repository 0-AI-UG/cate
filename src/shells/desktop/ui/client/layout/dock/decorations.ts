// Tab accessories and tab bar status items. Title presentation is shared by
// every panel label through client/host; a panel's menu items are
// client/host's (`registerPanelMenuItems`).

import type { ComponentType } from 'react'
import type { PanelRecord } from '@workspace/document/contract'

// --- Tab accessories ------------------------------------------------------------

/** Drawn inside a panel's tab, after its title (the worktree switch). Each
 *  decides for itself whether the panel gets it; every tab shows them, dimmed
 *  on inactive tabs. */
export type TabAccessory = ComponentType<{ workspaceId: string; record: PanelRecord; compact: boolean }>

const accessories: TabAccessory[] = []

export function registerTabAccessory(accessory: TabAccessory): () => void {
  accessories.push(accessory)
  return () => {
    const index = accessories.indexOf(accessory)
    if (index >= 0) accessories.splice(index, 1)
  }
}

export function tabAccessories(): readonly TabAccessory[] {
  return accessories
}

// --- Tab bar status -------------------------------------------------------------

/** Drawn at the trailing end of a stack's tab bar for its shown panel, before
 *  the window controls (the relation grip). Shared chrome: only what every
 *  panel of a declared kind gets, never what one panel type adds (that is
 *  drawn by the panel's own view). On an unfocused canvas node only buttons
 *  marked `data-tab-bar-state` (they report state, not just offer an action)
 *  show. */
export type TabBarStatus = ComponentType<{ workspaceId: string; record: PanelRecord; compact: boolean }>

const statuses: TabBarStatus[] = []

export function registerTabBarStatus(status: TabBarStatus): () => void {
  statuses.push(status)
  return () => {
    const index = statuses.indexOf(status)
    if (index >= 0) statuses.splice(index, 1)
  }
}

export function tabBarStatuses(): readonly TabBarStatus[] {
  return statuses
}
