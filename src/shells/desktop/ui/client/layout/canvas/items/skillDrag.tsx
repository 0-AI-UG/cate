// Dragging a skill, out of the skills menu or a list on the canvas: it lands
// where it is dropped, one dropped on an agent's panel or an area's port beside
// it, connected to it, and one dropped on another skill in its list.

import type React from 'react'
import { Puzzle } from 'lucide-react'
import { documentStoreFor } from '@client/document'
import type { Point } from '@workspace/canvas/contract'
import { relationEndKey, SKILL_SIZE, type CanvasSkillId, type RelationEnd } from '@workspace/document/contract'
import type { PickedSkill } from '@workspace/skills/client'
import { relationRoleOf, relationsEnabled, relationTargetAt, useRelationUi } from '../../../../workspace/relations'
import { beginDrag, type NewThingDrop } from '../../drag'
import { canvasContainerFor } from '../parts/dom'
import { canvasViewFor } from '../registry'
import type { CanvasViewStore } from '../store'
import { dropCanvasSkill } from './create'

const EMPHASIS = 'skill-drop'

/** The skill item under the pointer that one dragged there joins; not `self`. */
export function skillUnder(workspaceId: string, canvasId: string, client: Point, self: CanvasSkillId): CanvasSkillId | null {
  const target = relationTargetAt((end) => end.kind === 'skill' && end.id !== self, client.x, client.y, canvasContainerFor(canvasId), zoomOf(workspaceId, canvasId))
  return target?.end.id ?? null
}

const zoomOf = (workspaceId: string, canvasId: string) => canvasViewFor(workspaceId, canvasId)?.getState().zoomLevel ?? 1

/** `from`: the list on the canvas the skill is taken out of. */
export function beginSkillDrag(e: React.MouseEvent, workspaceId: string, canvasId: string, skill: PickedSkill, from?: CanvasSkillId): void {
  const receives = (end: RelationEnd): boolean => {
    if (end.kind === 'skill') return true
    if (!relationsEnabled(workspaceId)) return false
    if (end.kind !== 'panel') return end.kind === 'area'
    const type = documentStoreFor(workspaceId)?.getSnapshot().panels[end.id]?.type
    return !!type && !!relationRoleOf(type)?.execution
  }
  const targetAt = ({ canvasId, client }: NewThingDrop) =>
    relationTargetAt(receives, client.x, client.y, canvasContainerFor(canvasId), zoomOf(workspaceId, canvasId))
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
        dropCanvasSkill(workspaceId, at.canvasId, skill, { point: at.origin, end: targetAt(at)?.end }, from)
      },
    },
  })
}
