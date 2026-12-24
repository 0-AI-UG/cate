// What the canvas needs to know of each kind of item; everything else treats
// them alike (`CanvasItem.tsx`).

import type { CanvasItemKind } from '@workspace/document/contract'

export interface ItemKind {
  label: string
  /** The bar's button that takes it off the canvas. */
  removeLabel: string
  /** It has text of its own to edit: a second click, a double click or Enter
   *  starts it. */
  hasText: boolean
}

export const ITEM_KINDS: Record<CanvasItemKind, ItemKind> = {
  area: { label: 'Area', removeLabel: 'Delete area', hasText: true },
  note: { label: 'Note', removeLabel: 'Delete note', hasText: true },
  skill: { label: 'Skill', removeLabel: 'Remove from canvas', hasText: false },
}
