// How a canvas node is emphasised: one vocabulary, one priority, one look.
//
// The node's frame (CanvasNode via useCanvasNodeStyle) is the only thing that
// draws a panel's outline. Its own state gives `focused`, `selected`,
// `worktree` and `peek`; other layers mark nodes in the canvas view store with
// `setNodeEmphasis(source, kind, nodeIds)` instead of drawing their own box:
//   connected   the panels of a selected panel's relation graph, or the ends of
//               a hovered connection (PanelConnectionLayer)
//   dropTarget  the panel a dragged connection would end on (workspace/relations)
//   eligible    a panel a panel-target request offers (PanelTargetLayer)
// When several apply, the first in EMPHASIS_ORDER wins. Hover only lifts the
// frame's shadow (`frameShadow`); it is not an outline.

import type { NodeId } from '@workspace/document/contract'
import { accent } from '../../../kernel/interaction'

export type NodeEmphasis = 'dropTarget' | 'eligible' | 'worktree' | 'peek' | 'focused' | 'selected' | 'connected'

/** Strongest first: a gesture in progress beats lasting state. */
export const EMPHASIS_ORDER: readonly NodeEmphasis[] = ['dropTarget', 'eligible', 'worktree', 'peek', 'focused', 'selected', 'connected']

/** Nodes another layer marks, by the layer that marks them. */
export type LayeredEmphasis = Readonly<Record<string, { kind: NodeEmphasis; nodeIds: readonly NodeId[] }>>

/** The strongest kind the layers give `nodeId`, or null. */
export function layeredEmphasisOf(layers: LayeredEmphasis, nodeId: NodeId): NodeEmphasis | null {
  let best: NodeEmphasis | null = null
  for (const { kind, nodeIds } of Object.values(layers)) {
    if (nodeIds.includes(nodeId) && (best === null || EMPHASIS_ORDER.indexOf(kind) < EMPHASIS_ORDER.indexOf(best))) best = kind
  }
  return best
}

/** The one emphasis a node shows, given everything that applies to it. */
export function nodeEmphasis(applies: Partial<Record<NodeEmphasis, boolean>>): NodeEmphasis | null {
  return EMPHASIS_ORDER.find((kind) => applies[kind]) ?? null
}

const tint = (color: string, pct: number) => `color-mix(in srgb, ${color} ${pct}%, transparent)`

/** The outline each emphasis draws around the node, as a box-shadow. */
export function emphasisShadow(kind: NodeEmphasis, worktreeColor?: string | null): string {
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

const FRAME_SHADOW = '0 12px 36px -14px rgba(0,0,0,0.28), 0 4px 10px -5px rgba(0,0,0,0.16)'
const FRAME_SHADOW_HOVERED = `${FRAME_SHADOW}, 0 0 18px rgba(255,255,255,0.015)`

/** The node frame's own drop shadow; hover lifts it slightly. */
export const frameShadow = (hovered: boolean) => (hovered ? FRAME_SHADOW_HOVERED : FRAME_SHADOW)

/** Above any realistic node z band (1000 + zOrder), so an outline is never
 *  painted under an overlapping neighbour. Controls drawn over an emphasised
 *  node (a target's badges) stack above it. */
export const EMPHASIS_Z = 100000
