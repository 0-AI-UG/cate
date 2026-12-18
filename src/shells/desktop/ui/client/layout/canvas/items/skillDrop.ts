// Dropping a skill from the skills menu on a canvas: it lands where it is
// dropped, and one dropped on an agent's panel or an area's port lands beside
// it, connected to it.

import { useEffect, useMemo, type DragEvent, type RefObject } from 'react'
import type { Point } from '@workspace/canvas/contract'
import { documentStoreFor } from '@client/document'
import { relationEndKey, type RelationEnd } from '@workspace/document/contract'
import { droppedSkill, SKILL_DRAG_TYPE } from '@workspace/skills/client'
import { relationRoleOf, relationTargetAt, useRelationUi, useRelationsEnabled } from '../../../../workspace/relations'
import type { CanvasViewStore } from '../store'
import { addCanvasSkill } from './create'

const EMPHASIS = 'skill-drop'

/** The canvas's drag handlers for a skill; each says whether it took the event. */
export function useSkillDrop(workspaceId: string, canvasId: string, store: CanvasViewStore, canvasRef: RefObject<HTMLElement | null>) {
  const connects = useRelationsEnabled(workspaceId)
  const drop = useMemo(() => {
    const receives = (end: RelationEnd): boolean => {
      if (end.kind !== 'panel') return end.kind === 'area'
      const type = documentStoreFor(workspaceId)?.getSnapshot().panels[end.id]?.type
      return !!type && !!relationRoleOf(type)?.execution
    }
    const targetAt = (e: DragEvent) => connects ? relationTargetAt(receives, e.clientX, e.clientY, canvasRef.current, store.getState().zoomLevel) : null
    let shown = false
    const show = (target: ReturnType<typeof targetAt>) => {
      if (!target && !shown) return
      shown = !!target
      store.getState().setNodeEmphasis(EMPHASIS, 'dropTarget', target?.nodeId ? [target.nodeId] : [])
      useRelationUi.setState({ dropTarget: target && !target.nodeId ? relationEndKey(target.end) : null })
    }
    return {
      clear: () => show(null),
      onDragOver(e: DragEvent): boolean {
        if (!e.dataTransfer.types.includes(SKILL_DRAG_TYPE)) return false
        e.preventDefault()
        e.dataTransfer.dropEffect = 'copy'
        show(targetAt(e))
        return true
      },
      onDrop(e: DragEvent, point: Point): boolean {
        const data = e.dataTransfer.getData(SKILL_DRAG_TYPE)
        if (!data) return false
        const skill = droppedSkill(workspaceId, data)
        if (!skill) return true
        e.preventDefault()
        e.stopPropagation()
        const target = targetAt(e)
        addCanvasSkill(workspaceId, canvasId, store, skill, target ? { to: target.end } : { point })
        return true
      },
    }
  }, [workspaceId, canvasId, store, canvasRef, connects])

  useEffect(() => {
    const { clear } = drop
    const leave = (e: globalThis.DragEvent) => { if (!(e.relatedTarget instanceof Node && canvasRef.current?.contains(e.relatedTarget))) clear() }
    const canvas = canvasRef.current
    window.addEventListener('drop', clear, true)
    window.addEventListener('dragend', clear, true)
    canvas?.addEventListener('dragleave', leave)
    return () => {
      clear()
      window.removeEventListener('drop', clear, true)
      window.removeEventListener('dragend', clear, true)
      canvas?.removeEventListener('dragleave', leave)
    }
  }, [drop, canvasRef])
  return drop
}
