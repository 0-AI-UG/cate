// Inline styles of a node's frame and its emphasis layer (the one outline a
// node shows, emphasis.ts), memoised so their identities stay stable.

import type React from 'react'
import { useMemo } from 'react'
import { NODE_CORNER_RADIUS } from './constants'
import { EMPHASIS_Z, emphasisShadow, frameShadow, type NodeEmphasis } from './emphasis'
import type { ViewNode } from './store'

interface StyleArgs {
  node: ViewNode | undefined
  /** The one outline the node shows (emphasis.ts), or none. */
  emphasis: NodeEmphasis | null
  isHovered: boolean
  isWholeNodeDragSource: boolean
  /** The active tab's worktree colour; null when untagged or with one worktree. */
  worktreeColor?: string | null
  /** The lens is on another worktree: this node recedes. */
  worktreeDim?: boolean
}

export function useCanvasNodeStyle(args: StyleArgs) {
  const { node, emphasis, isHovered, isWholeNodeDragSource, worktreeColor, worktreeDim } = args

  const containerStyle = useMemo<React.CSSProperties>(() => {
    if (!node) return { display: 'none' }
    const entering = node.animationState === 'entering'
    const exiting = node.animationState === 'exiting'
    const baseOpacity = entering || exiting ? 0 : 1
    return {
      position: 'absolute',
      left: node.origin.x,
      top: node.origin.y,
      width: node.size.width,
      height: node.size.height,
      zIndex: 1000 + node.zOrder,
      borderRadius: NODE_CORNER_RADIUS,
      ['--node-inner-radius' as string]: `calc(${NODE_CORNER_RADIUS}px - var(--hairline))`,
      ['--node-tab-radius' as string]: `calc(${NODE_CORNER_RADIUS}px - var(--hairline) - 2px)`,
      overflow: 'hidden',
      border: 'var(--hairline) solid var(--border-subtle)',
      boxShadow: frameShadow(isHovered),
      backgroundColor: 'var(--node-bg-active)',
      ['--node-chrome-bg' as string]: 'var(--surface-1)',
      ['--node-chrome-active-bg' as string]: 'var(--surface-3)',
      ['--node-chrome-accent' as string]: 'var(--focus-blue)',
      transition: 'border-color 150ms ease, box-shadow 200ms ease, transform 200ms cubic-bezier(0.34, 1.56, 0.64, 1), opacity 150ms ease-out, filter 200ms ease',
      filter: worktreeDim ? 'saturate(0.4)' : undefined,
      transform: entering ? 'scale(0.85)' : exiting ? 'scale(0.9)' : 'scale(1)',
      opacity: worktreeDim ? baseOpacity * 0.5 : baseOpacity,
      // A webview guest can stay painted through an opacity:0 ancestor;
      // visibility reliably hides it while the drag ghost stands in.
      visibility: isWholeNodeDragSource ? 'hidden' : undefined,
      pointerEvents: exiting || isWholeNodeDragSource ? 'none' : undefined,
      userSelect: 'none',
    }
  }, [node, isHovered, isWholeNodeDragSource, worktreeDim])

  const emphasisStyle = useMemo<React.CSSProperties | null>(() => {
    if (!node) return null
    if (!emphasis || isWholeNodeDragSource) return null
    const entering = node.animationState === 'entering'
    const exiting = node.animationState === 'exiting'
    return {
      position: 'absolute',
      left: node.origin.x,
      top: node.origin.y,
      width: node.size.width,
      height: node.size.height,
      // Paints only an outset shadow with pointer-events off, so drawing it
      // above other nodes never blocks or hides them.
      zIndex: EMPHASIS_Z,
      borderRadius: NODE_CORNER_RADIUS,
      boxShadow: emphasisShadow(emphasis, worktreeColor),
      pointerEvents: 'none',
      transform: entering ? 'scale(0.85)' : exiting ? 'scale(0.9)' : 'scale(1)',
      opacity: entering || exiting ? 0 : 1,
      transition: 'transform 200ms cubic-bezier(0.34, 1.56, 0.64, 1), opacity 150ms ease-out, box-shadow 200ms ease',
    }
  }, [node, emphasis, isWholeNodeDragSource, worktreeColor])

  return { containerStyle, emphasisStyle }
}
