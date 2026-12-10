// What may happen to a canvas node. Every move (a drag, alone or as part of
// a group, a resize, a neighbour pushed by a shared-border resize, and the
// arrangement commands) asks here; nothing else reads the lock.

import type { ViewNode } from './store'

/** A locked node stays exactly where and how big it is. */
export function canMoveNode(node: Pick<ViewNode, 'isLocked'> | undefined): boolean {
  return !!node && !node.isLocked
}
