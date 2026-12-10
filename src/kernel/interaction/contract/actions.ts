// Actions: what a module can do on a person's request (a key, a menu item, a
// palette entry, a toolbar button). Each module declares its actions once
// with `defineActions` next to the code that runs them; panel types get
// theirs from their definitions. Menus, the palette, the shortcuts settings
// and tooltips are generated from the declarations. Pure.

import type { IconName } from './icons'
import type { StoredShortcut } from './shortcuts'

/** An action's id: `zoomIn`, `panel.new.terminal`. Stored as the key of a
 *  custom shortcut. */
export type ActionId = string

/** When a matched key yields to what has focus instead of running. An
 *  action with any policy, or one a panel type `claimsShortcuts`, gets no
 *  native menu accelerator (the menu still shows its key): only the window's
 *  keyboard runs its key, so the policy and claims always apply. A web page
 *  keeps such a key unless the action runs `fromGuests`. */
export interface ActionKeyPolicy {
  /** A held chord does not repeat it. */
  noRepeat?: boolean
  /** A focused text field keeps the key (native undo, word motion). */
  yieldToText?: boolean
  /** A panel that owns the keyboard (a shell) keeps the key. */
  yieldToKeyboardOwner?: boolean
  /** An open palette or overlay keeps the key (arrows). */
  yieldToOverlay?: boolean
  /** A focused list that handles its own keys (the sidebar) keeps the key. */
  yieldToList?: boolean
  /** The key also runs while a web page has focus: the page never gets it,
   *  the window runs it through the same policy and claims. */
  fromGuests?: boolean
}

/** The action has a key policy: the window's keyboard alone runs its key. */
export function hasKeyPolicy(spec: ActionSpec): boolean {
  return !!spec.keys && Object.values(spec.keys).some(Boolean)
}

/** The native menu bar's menus, in bar order. */
export const MENU_BAR = ['app', 'file', 'edit', 'view', 'go', 'panel', 'window', 'help'] as const
export type MenuBarId = (typeof MENU_BAR)[number]

/** Where an action sits in the native menu bar: a menu, a group inside it
 *  (groups are separated) and its order in the group. */
export interface ActionMenuPlacement {
  bar: MenuBarId
  group: string
  order?: number
  /** A submenu of `bar` the item goes into (a panel type's commands). */
  submenu?: string
}

/** Context menus an action is offered in: the canvas's empty-space menu, a
 *  workspace's menu and actions list (the context names that workspace), a
 *  panel's menu (its tab, its sidebar row; the context names that panel). */
export type ActionContextMenu = 'canvas' | 'workspace' | 'panel'

export interface ActionSpec {
  title: string
  /** Default binding; none when omitted. */
  key?: StoredShortcut
  /** Further fixed keys that also run it while it is bound (Cmd+Plus for
   *  zoom). */
  aliasKeys?: readonly StoredShortcut[]
  /** A key the focused panel handles itself, shown next to the title. Not a
   *  binding: it cannot be changed and never runs the action. */
  keyHint?: StoredShortcut
  icon?: IconName
  /** Listed in the command palette (default true). */
  palette?: boolean
  menu?: ActionMenuPlacement
  contextMenus?: readonly ActionContextMenu[]
  /** Destructive: context menus set it apart, in the danger colour. */
  danger?: boolean
  keys?: ActionKeyPolicy
}

export type ActionSpecs = Record<ActionId, ActionSpec>

export function defineActions<T extends ActionSpecs>(specs: T): T {
  return specs
}
