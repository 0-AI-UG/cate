// The menu of an area or a note: the window's menu (`showMenu`) with the
// swatches that recolor the item as one of its entries.

import type { MenuAnchor } from '@kernel/interaction/contract'
import { showMenu, type MenuEntry } from '../../../../kernel/interaction'
import { ColorSwatches } from '../../../../workspace/repository'

export interface ItemMenuOptions {
  label: string
  /** The "⋯" it opens under; at the pointer without one. */
  anchor?: MenuAnchor
  color: string | undefined
  onColor: (key: string | null) => void
}

/** Shows the rows `entries` builds around the swatches. Resolves with the
 *  picked row's id; picking a color closes the menu and resolves null. */
export function showItemMenu(entries: (swatches: MenuEntry) => MenuEntry[], { label, anchor, color, onColor }: ItemMenuOptions): Promise<string | null> {
  const menu = new AbortController()
  const pick = (key: string | null) => { menu.abort(); onColor(key) }
  return showMenu(entries({
    type: 'custom',
    key: 'color',
    node: <div className="px-2 py-1.5"><ColorSwatches value={color} onPick={pick} onClear={() => pick(null)} /></div>,
  }), { label, anchor, signal: menu.signal })
}
