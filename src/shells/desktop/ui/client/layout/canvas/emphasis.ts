// How a canvas node or item is emphasised: one vocabulary, one priority, one look.
//
// The node's frame (CanvasNode via useCanvasNodeStyle) is the only thing that
// draws a panel's outline, and the item itself (useCanvasItem) an item's. Its
// own state gives `selected`, and a panel's also `focused` and `worktree`,
// which items never are; other layers mark both in the canvas view store with
// `setEmphasis(source, kind, ids)` instead of drawing their own box:
//   peek        the node of a peeked panel (the store's `peek`)
//   connected   the far ends of the selection's context flow, or the ends of
//               a hovered connection (PanelConnectionLayer)
//   dropTarget  what a dragged connection or skill would end on: a panel, an
//               item or an area's port (workspace/relations, skillDrag)
//   eligible    a panel a placement offers (PlacementLayer)
// When several apply, the first in EMPHASIS_ORDER wins. Hover draws nothing.

import { accent } from '../../../kernel/interaction'

export type Emphasis = 'dropTarget' | 'eligible' | 'worktree' | 'peek' | 'focused' | 'selected' | 'connected'

/** Strongest first: a gesture in progress beats lasting state. */
export const EMPHASIS_ORDER: readonly Emphasis[] = ['dropTarget', 'eligible', 'worktree', 'peek', 'focused', 'selected', 'connected']

/** What another layer marks (a node's id, an item's `itemKey`, the
 *  `relationEndKey` of an area's port), by the layer that marks it. */
export type LayeredEmphasis = Readonly<Record<string, { kind: Emphasis; ids: readonly string[] }>>

/** The strongest kind the layers give `id`, or null. */
export function layeredEmphasisOf(layers: LayeredEmphasis, id: string): Emphasis | null {
  let best: Emphasis | null = null
  for (const { kind, ids } of Object.values(layers)) {
    if (ids.includes(id) && (best === null || EMPHASIS_ORDER.indexOf(kind) < EMPHASIS_ORDER.indexOf(best))) best = kind
  }
  return best
}

/** The one emphasis a node or item shows, given everything that applies to it. */
export function strongestEmphasis(applies: Partial<Record<Emphasis, boolean>>): Emphasis | null {
  return EMPHASIS_ORDER.find((kind) => applies[kind]) ?? null
}

const tint = (color: string, pct: number) => `color-mix(in srgb, ${color} ${pct}%, transparent)`

/** The outline each emphasis draws around it, as a box-shadow. */
export function emphasisShadow(kind: Emphasis, worktreeColor?: string | null): string {
  switch (kind) {
    case 'dropTarget': return `0 0 0 2px ${accent(80)}, 0 0 18px -2px ${accent(45)}`
    case 'eligible': return `0 0 0 3px ${accent(100)}, 0 0 0 8px ${accent(20)}, inset 0 0 0 100vmax ${accent(10)}`
    case 'worktree': {
      const color = worktreeColor ?? 'var(--focus-blue)'
      return `0 0 0 1.5px ${tint(color, 28)}, 0 0 18px -4px ${tint(color, 20)}`
    }
    case 'peek': return '0 0 0 1px rgba(255, 255, 255, 0.4), 0 0 26px -2px rgba(255, 255, 255, 0.22)'
    case 'focused': return '0 0 20px 1px rgba(255,255,255,0.025), 0 0 8px rgba(255,255,255,0.02)'
    case 'selected': return `0 0 0 2px var(--focus-blue), 0 0 14px -2px var(--focus-blue)`
    case 'connected': return `0 0 0 1px ${accent(40)}`
  }
}

/** The node frame's own drop shadow. */
export const FRAME_SHADOW = '0 12px 36px -14px rgba(0,0,0,0.28), 0 4px 10px -5px rgba(0,0,0,0.16)'

/** Above any realistic node z band (1000 + zOrder), so an outline is never
 *  painted under an overlapping neighbour. Controls drawn over an emphasised
 *  node (a target's badges) stack above it. */
export const EMPHASIS_Z = 100000
