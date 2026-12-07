// kernel/interaction contract: theme schema and data, key bindings, action specs, icon names and
// the ClientUi port type. Pure; the settings slice and the desktop shell's
// theme boot cache import it.

export * from './contract/theme'
export * from './contract/themes'
export * from './contract/themeResolution'
export * from './contract/uiScale'
export * from './contract/colors'
export * from './contract/search'
export * from './contract/shortcuts'
export * from './contract/actions'
export * from './contract/icons'

import type { ActionId } from './contract/actions'

export type NotificationAction =
  | { type: 'focusTerminal'; workspaceId: string; terminalId: string }
  | { type: 'focusPanel'; workspaceId: string; panelId: string }

export interface ClientNotification {
  title: string
  body: string
  action?: NotificationAction
}

/** One entry of a context menu; a separator has only `type`. */
export interface ContextMenuItem {
  id?: string
  label?: string
  /** A fixed key shown beside the label (an Electron accelerator). */
  accelerator?: string
  /** The action the item runs: the menu shows that action's current key. */
  action?: ActionId
  enabled?: boolean
  type?: 'normal' | 'separator' | 'checkbox'
  checked?: boolean
  submenu?: ContextMenuItem[]
}

/** The on-screen box of the control a menu belongs to (a "⋯" button), in
 *  window coordinates. */
export interface MenuAnchor {
  left: number
  top: number
  right: number
  bottom: number
}

export interface ContextMenuOptions {
  /** Under this control (above when it does not fit) instead of at the
   *  pointer. A button that opens a menu passes its own box. Opening a menu
   *  at the anchor of the open one closes it, so the button toggles. */
  anchor?: MenuAnchor
  /** The row under the keyboard or pointer, as it moves (a live preview). */
  onHighlight?(id: string | null): void
}

/** Installed by a shell that declares `clipboard`. */
export interface ClientUiClipboard {
  writeClipboard(text: string): Promise<void>
  readClipboard(): Promise<string>
}

/** Installed by a shell that declares `osNotifications`. Settings- and
 *  focus-gated by the client. */
export interface ClientUiOsNotifications {
  notify(notification: ClientNotification): void
}

/**
 * Everything a view may ask of the person using this client. Each shell
 * installs its own implementation (`installClientUi`); sessions and runtime
 * code never call it. Methods tied to a client feature are optional: a shell
 * installs only what it declares, and callers handle their absence.
 *
 * Feature modules add their own dialogs by augmenting this interface:
 *
 *   declare module '@kernel/interaction/contract' {
 *     interface ClientUi {
 *       confirmCloseTerminal(request: {...}): Promise<'close' | 'cancel'>
 *     }
 *   }
 */
export interface ClientUi extends Partial<ClientUiClipboard>, Partial<ClientUiOsNotifications> {
  openExternal(url: string): void
  openSettings(section: string): void
  /** A yes/no question before a destructive action. */
  confirm(message: string): Promise<boolean>
  /** A failed user action the person should see. */
  showError(message: string): void
  /** A menu, drawn by the shell's own UI: at the pointer (a right click), or
   *  under `options.anchor` (a button). Resolves with the picked id, or null
   *  when dismissed (a shell that draws no menus always resolves null). */
  showContextMenu(items: ContextMenuItem[], options?: ContextMenuOptions): Promise<string | null>
  confirmUnsavedChanges(request: { fileName?: string; multiple?: boolean; filePath?: string }): Promise<'save' | 'discard' | 'cancel'>
}
