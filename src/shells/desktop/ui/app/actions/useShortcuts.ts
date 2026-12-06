// The window's keyboard: matches key presses against the resolved bindings
// (kernel/interaction) on this keyboard (`isMacKeyboard`) and runs the bound
// action. Raw keys that are not actions (Space for the hand tool, Escape)
// belong to the module that owns them, which registers a key handler.
//
// One rule for every matched key, whether pressed in the window, forwarded
// from a web page or picked in the native menu (`dispatchAction`): the
// action's key policy may yield it to what has focus (a key only: a menu
// pick has no focus to yield to); while a modal dialog is open the key
// presses the dialog's control that shows the action, if any, and nothing
// else runs; a focused panel that `claimsShortcuts` the
// action gets it first (its view's `onPanelShortcut`); else it runs. Actions
// with a policy or a claim have no native accelerator (menuModel), so their
// keys reach this listener.

import { useEffect } from 'react'
import type { ActionId } from '@kernel/interaction/contract'
import { actionSpec, shortcutRegistry } from '@kernel/interaction'
import { documentStoreFor } from '@client/document'
import { focusedLeafPanelId, panelDefinition, requestPanelShortcut } from '@client/host'
import type { PanelRecord } from '@workspace/document/contract'
import { isMacKeyboard, isTextEntryFocused, layerOpen, pressDialogAction, shortcutRecording } from '../../kernel/interaction'
import { desktopPort } from '../desktop'
import { useUIStore } from '../state/uiStore'
import { runWindowAction } from './run'

export interface KeyContext {
  /** The focused panel of the window's workspace, if any. */
  focusedPanel: PanelRecord | null
  /** The focused panel takes raw keystrokes (its definition `ownsKeyboard`). */
  keyboardOwned: boolean
  /** Focus takes typed keys as text (`isTextEntry`). */
  textSurface: boolean
  /** A palette, overlay, dialog, menu or popover owns the keys. */
  overlayOpen: boolean
}

/** Returns true when it handled the key (the event then stops). */
export type KeyHandler = (event: KeyboardEvent, ctx: KeyContext) => boolean

const keyHandlers = new Set<KeyHandler>()

export function registerKeyHandler(handler: KeyHandler): () => void {
  keyHandlers.add(handler)
  return () => { keyHandlers.delete(handler) }
}

/** Focus is inside a list that handles its own Delete and arrows. */
function isListKeyNavFocused(): boolean {
  return !!(document.activeElement as HTMLElement | null)?.closest('[data-keynav], [data-sidebar-keynav]')
}

export function keyContext(): KeyContext {
  const ui = useUIStore.getState()
  const workspaceId = ui.selectedWorkspaceId
  const focusedId = workspaceId ? focusedLeafPanelId(workspaceId) : null
  const focusedPanel = workspaceId && focusedId ? documentStoreFor(workspaceId)?.getSnapshot().panels[focusedId] ?? null : null
  return {
    focusedPanel,
    keyboardOwned: !!(focusedPanel && panelDefinition(focusedPanel.type)?.ownsKeyboard),
    textSurface: isTextEntryFocused(),
    overlayOpen: ui.commandPaletteOpen || ui.overlay !== null || layerOpen(),
  }
}

/** Whether a matched key should run its action here, or yield to what has
 *  focus (the action's key policy). */
export function shouldRunShortcut(action: ActionId, event: Pick<KeyboardEvent, 'repeat'>, ctx: KeyContext): boolean {
  const policy = actionSpec(action)?.keys ?? {}
  if (event.repeat && policy.noRepeat) return false
  if (ctx.overlayOpen && policy.yieldToOverlay) return false
  if (ctx.textSurface && !ctx.keyboardOwned && policy.yieldToText) return false
  if (ctx.keyboardOwned && policy.yieldToKeyboardOwner) return false
  if (policy.yieldToList && isListKeyNavFocused()) return false
  return true
}

/** How a matched action arrived: a key in this window, a key forwarded from
 *  a web page, or a native menu pick. */
export type ActionSource = { kind: 'key'; repeat: boolean } | { kind: 'guestKey'; repeat: boolean } | { kind: 'menu' }

/** Focus inside a web page: the window cannot see which element has it, so
 *  it counts as typing (a `yieldToText` key stays out of pages). */
function guestContext(ctx: KeyContext): KeyContext {
  return { ...ctx, textSurface: true, keyboardOwned: false }
}

/** The one rule for a matched action. True when it ran (or the focused
 *  panel's view took it); false when it yielded or cannot run. */
export function dispatchAction(action: ActionId, source: ActionSource, ctx: KeyContext = keyContext()): boolean {
  // A modal dialog owns the keyboard: an action's key presses the dialog's
  // own control for it (a row showing its key), and nothing runs behind it.
  const pressed = pressDialogAction(action)
  if (pressed !== null) return pressed
  if (source.kind !== 'menu' && !shouldRunShortcut(action, source, source.kind === 'guestKey' ? guestContext(ctx) : ctx)) return false
  const panel = ctx.focusedPanel
  const workspaceId = useUIStore.getState().selectedWorkspaceId
  if (panel && workspaceId && panelDefinition(panel.type)?.claimsShortcuts?.includes(action)) {
    if (requestPanelShortcut(workspaceId, panel.id, action)) return true
    // A claimed key the view handles in its own key handler (Cmd+R in a
    // browser's chrome) goes on to it; a menu pick runs the action.
    if (source.kind === 'key') return false
  }
  return runWindowAction(action)
}

export function handleShortcutKey(event: KeyboardEvent): void {
  // A shortcut recorder takes the chord.
  if (shortcutRecording()) return
  const ctx = keyContext()
  for (const handler of [...keyHandlers]) {
    if (handler(event, ctx)) {
      event.preventDefault()
      event.stopPropagation()
      return
    }
  }
  const action = shortcutRegistry().match(event, isMacKeyboard())
  if (!action) return
  if (!dispatchAction(action, { kind: 'key', repeat: event.repeat }, ctx)) return
  event.preventDefault()
  event.stopPropagation()
}

/** Installs the window's shortcut listener and runs native menu picks and
 *  keys forwarded from web pages. Mounted once per window by the shell. */
export function useShortcuts(): void {
  useEffect(() => {
    document.addEventListener('keydown', handleShortcutKey, { capture: true })
    const offMenu = desktopPort()?.onMenuAction((action, guestKey) => {
      if (shortcutRecording()) return
      dispatchAction(action, guestKey ? { kind: 'guestKey', repeat: guestKey.repeat } : { kind: 'menu' })
    }) ?? (() => {})
    return () => {
      document.removeEventListener('keydown', handleShortcutKey, { capture: true })
      offMenu()
    }
  }, [])
}
