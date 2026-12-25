// What the canvas needs to know of each kind of item; everything else treats
// them alike (`CanvasItem.tsx`).

import type { CanvasItemKind } from '@workspace/document/contract'

export interface ItemKind {
  /** It has text of its own to edit: a second click, a double click or Enter
   *  starts it. */
  hasText: boolean
}

export const ITEM_KINDS: Record<CanvasItemKind, ItemKind> = {
  area: { hasText: true },
  note: { hasText: true },
  skill: { hasText: false },
}
