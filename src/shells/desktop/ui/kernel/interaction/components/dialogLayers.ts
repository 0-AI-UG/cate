import { useLayoutEffect, useMemo, useRef } from 'react'
import { shortcutRecording } from '../shortcuts/recording'

// Every open dialog, menu and popover is a layer. The topmost one gets
// Escape; while any is open the window's raw keys stand down (`layerOpen`),
// and while a modal one is open an action's key only presses that dialog's
// own control for the action (`pressDialogAction`).
const layers: Array<{ order: number; modal: boolean; key(event: KeyboardEvent): void }> = []
let nextOrder = 100002
function dispatch(event: KeyboardEvent): void {
  // A shortcut recorder's Escape cancels the recording, not the layer.
  if (event.key !== 'Escape' || shortcutRecording()) return
  layers.at(-1)?.key(event)
}

export function isTopDialogLayer(order: number): boolean {
  return layers.at(-1)?.order === order
}

/** A dialog, menu or popover is open. */
export function layerOpen(): boolean {
  return layers.length > 0
}

/** Whether a panel's view may take DOM focus on its own (its panel was just
 *  focused, or re-focused). Not while a dialog, menu or popover is open: the
 *  press that focused the panel may have opened it, and the layer keeps
 *  focus, as it keeps the keys. Every view that takes focus for its panel
 *  asks this first; a focus the person asked for (a click, a command) does
 *  not. */
export function panelMayTakeFocus(): boolean {
  return !layerOpen()
}

/** A modal dialog is open: the app behind it takes no keys. */
export function modalLayerOpen(): boolean {
  return layers.some((layer) => layer.modal)
}

/** The action a control runs, on the control (set by `Tooltip action`) or on
 *  the key caps of the row it is in (`ActionKeys`, a menu row's key). */
export const ACTION_ATTRIBUTE = 'data-action'
export const ACTION_KEYS_ATTRIBUTE = 'data-action-keys'

/** While a modal dialog is open its keys are its own: an action's key
 *  presses the control in the topmost dialog that shows that action (a row
 *  with its key caps, a button whose tooltip names it), so every key a dialog
 *  shows works there. True when one was pressed; false when the dialog shows
 *  no such control (nothing behind the dialog runs); null when no modal
 *  dialog is open. */
export function pressDialogAction(action: string): boolean | null {
  if (!modalLayerOpen()) return null
  const dialogs = document.querySelectorAll<HTMLElement>('[role="dialog"][aria-modal="true"]')
  const top = dialogs[dialogs.length - 1]
  if (!top) return false
  const marked = (attribute: string) => [...top.querySelectorAll<HTMLElement>(`[${attribute}]`)].find((element) => element.getAttribute(attribute) === action)
  const control = marked(ACTION_ATTRIBUTE)
    ?? marked(ACTION_KEYS_ATTRIBUTE)?.closest<HTMLElement>('button, [role="option"], [role="menuitem"], [data-list-row]')
  if (!control || control.matches(':disabled, [aria-disabled="true"]')) return false
  control.click()
  return true
}

/** The order of the last layer opened so far: a layer opened after this
 *  call has a higher order. */
export function lastLayerOrder(): number {
  return nextOrder - 1
}

/** A modal dialog opened after the layer of `order` is open and covers it.
 *  The dialog takes the pointer and the keys, so a covered layer does not
 *  dismiss itself: moving into the dialog is not leaving it, and pressing in
 *  the dialog is not pressing outside it. A menu's confirm keeps the menu. */
export function coveredByModal(order: number): boolean {
  return layers.some((layer) => layer.modal && layer.order > order)
}

/** Popovers must clear both full-page content overlays and their owning dialog. */
export function popoverLayer(): number {
  return Math.max(100001, layers.at(-1)?.order ?? 0) + 1
}

/** Registers a layer while `enabled`; returns its stacking order. A layer
 *  opened later sits above the ones already open (its order is taken when
 *  it opens), so the last thing opened gets Escape first. */
export function useDialogLayer(onEscape?: (event: KeyboardEvent) => void, enabled = true, { modal = false }: { modal?: boolean } = {}): number {
  const callback = useRef(onEscape)
  callback.current = onEscape
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const order = useMemo(() => nextOrder++, [enabled])
  useLayoutEffect(() => {
    if (!enabled) return
    const layer = { order, modal, key: (event: KeyboardEvent) => callback.current?.(event) }
    if (!layers.length) document.addEventListener('keydown', dispatch, { capture: true })
    layers.push(layer)
    layers.sort((a, b) => a.order - b.order)
    return () => {
      layers.splice(layers.indexOf(layer), 1)
      if (!layers.length) document.removeEventListener('keydown', dispatch, { capture: true })
    }
  }, [order, enabled, modal])
  return order
}

/** Escape closes the topmost layer and goes no further. */
export function useEscapeLayer(onEscape: () => void, enabled = true, options?: { modal?: boolean }): number {
  return useDialogLayer((event) => {
    event.preventDefault()
    event.stopImmediatePropagation()
    onEscape()
  }, enabled, options)
}
