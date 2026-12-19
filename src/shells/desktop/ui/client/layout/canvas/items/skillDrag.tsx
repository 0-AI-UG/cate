// Dragging a skill out of the skills menu: it lands where it is dropped, and one
// dropped on an agent's panel or an area's port lands beside it, connected to it.

import type React from 'react'
import { Puzzle } from 'lucide-react'
import { documentStoreFor } from '@client/document'
import { relationEndKey, SKILL_SIZE, type RelationEnd } from '@workspace/document/contract'
import type { PickedSkill } from '@workspace/skills/client'
import { relationRoleOf, relationsEnabled, relationTargetAt, useRelationUi } from '../../../../workspace/relations'
import { beginDrag, type NewThingDrop } from '../../drag'
import { canvasContainerFor } from '../parts/dom'
import { canvasViewFor } from '../registry'
import type { CanvasViewStore } from '../store'
import { addCanvasSkill } from './create'

const EMPHASIS = 'skill-drop'

export function beginSkillDrag(e: React.MouseEvent, workspaceId: string, canvasId: string, skill: PickedSkill): void {
  const receives = (end: RelationEnd): boolean => {
    if (end.kind !== 'panel') return end.kind === 'area'
    const type = documentStoreFor(workspaceId)?.getSnapshot().panels[end.id]?.type
    return !!type && !!relationRoleOf(type)?.execution
  }
  const targetAt = ({ canvasId, client }: NewThingDrop) => relationsEnabled(workspaceId)
    ? relationTargetAt(receives, client.x, client.y, canvasContainerFor(canvasId), canvasViewFor(workspaceId, canvasId)?.getState().zoomLevel ?? 1)
    : null
  /** The canvas whose node is outlined. */
  let outlined: CanvasViewStore | null = null
  beginDrag(e, {
    kind: 'new',
    workspaceId,
    canvasId,
    thing: {
      label: skill.name,
      icon: <Puzzle size="1.1em" className="shrink-0 text-muted" />,
      size: SKILL_SIZE,
      over(at) {
        const target = at && targetAt(at)
        outlined?.getState().setNodeEmphasis(EMPHASIS, 'dropTarget', [])
        outlined = at && target?.nodeId ? canvasViewFor(workspaceId, at.canvasId) : null
        if (target?.nodeId) outlined?.getState().setNodeEmphasis(EMPHASIS, 'dropTarget', [target.nodeId])
        useRelationUi.setState({ dropTarget: target && !target.nodeId ? relationEndKey(target.end) : null })
      },
      drop(at) {
        const target = targetAt(at)
        addCanvasSkill(workspaceId, at.canvasId, skill, target ? { to: target.end } : { point: at.origin })
      },
    },
  })
}
