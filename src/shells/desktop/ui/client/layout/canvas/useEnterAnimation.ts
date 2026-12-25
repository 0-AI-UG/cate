// A new node's enter animation: drawn once as it enters, then idle, so the
// transition below runs. The node plays it, or its frame while it is not
// mounted (NodeFrames).

import { useEffect } from 'react'
import type { NodeId } from '@workspace/document/contract'
import { useCanvasViewStore } from './context'
import type { NodeAnimation } from './store'

export const NODE_TRANSITION = 'transform 200ms cubic-bezier(0.34, 1.56, 0.64, 1), opacity 150ms ease-out'

/** How a node looks at `state` of its enter and exit animation. */
export function animationStyle(state: NodeAnimation): { transform: string; opacity: number } {
  return {
    transform: state === 'entering' ? 'scale(0.85)' : state === 'exiting' ? 'scale(0.9)' : 'scale(1)',
    opacity: state === 'idle' ? 1 : 0,
  }
}

export function useEnterAnimation(nodeId: NodeId, state: NodeAnimation | undefined): void {
  const store = useCanvasViewStore()
  useEffect(() => {
    if (state !== 'entering') return
    let inner = 0
    const outer = requestAnimationFrame(() => {
      inner = requestAnimationFrame(() => store.getState().setNodeAnimationState(nodeId, 'idle'))
    })
    return () => {
      cancelAnimationFrame(outer)
      cancelAnimationFrame(inner)
    }
  }, [state, nodeId, store])
}
