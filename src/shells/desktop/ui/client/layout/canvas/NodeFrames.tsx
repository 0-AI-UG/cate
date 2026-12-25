// Stands in for each node whose panels are not mounted (visibleNodes.ts): its
// frame and title, so a glide passes panels and not empty canvas.

import React from 'react'
import type { NodeId } from '@workspace/document/contract'
import { useClientState, useDocument } from '../../document'
import { panelTitleLabel } from '../../host/PanelTitle'
import { NODE_CORNER_RADIUS } from './constants'
import { shallowArrayEqual, useCanvasView } from './context'
import { FRAME_SHADOW } from './emphasis'
import { visiblePanelIds } from './PanelConnectionLayer'
import { animationStyle, NODE_TRANSITION, useEnterAnimation } from './useEnterAnimation'

const NodeFrame = React.memo(function NodeFrame({ workspaceId, nodeId }: { workspaceId: string; nodeId: NodeId }) {
  const node = useCanvasView((s) => s.nodes[nodeId])
  const activeTabs = useClientState(workspaceId, (s) => s.activeTabs)
  const record = useDocument(workspaceId, (doc) => (node ? doc.panels[visiblePanelIds(node.dock, activeTabs)[0]] : undefined))
  useEnterAnimation(nodeId, node?.animationState)
  if (!node || node.animationState === 'exiting') return null
  return (
    <div
      aria-hidden
      data-node-frame={nodeId}
      style={{
        position: 'absolute',
        left: node.origin.x,
        top: node.origin.y,
        width: node.size.width,
        height: node.size.height,
        zIndex: 1000 + node.zOrder,
        boxSizing: 'border-box',
        overflow: 'hidden',
        borderRadius: NODE_CORNER_RADIUS,
        border: 'var(--hairline) solid var(--border-subtle)',
        boxShadow: FRAME_SHADOW,
        backgroundColor: 'var(--node-bg-active)',
        pointerEvents: 'none',
        transition: NODE_TRANSITION,
        ...animationStyle(node.animationState),
      }}
    >
      <div className="truncate text-xs text-secondary" style={{ height: 28, lineHeight: '28px', padding: '0 12px', backgroundColor: 'var(--surface-1)' }}>
        {record && panelTitleLabel(record)}
      </div>
    </div>
  )
})

export function NodeFrames({ workspaceId, mounted }: { workspaceId: string; mounted: readonly NodeId[] }): React.ReactElement {
  const ids = useCanvasView((s) => Object.keys(s.nodes), shallowArrayEqual)
  const shown = new Set(mounted)
  return <>{ids.filter((id) => !shown.has(id)).map((id) => <NodeFrame key={id} workspaceId={workspaceId} nodeId={id} />)}</>
}
