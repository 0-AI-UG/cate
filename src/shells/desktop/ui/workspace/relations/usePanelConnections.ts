// What an execution panel knows about its connected panels: who they are,
// when their context goes with a prompt, and whether the last prompt took it.
// Draws nothing: the panel's own view shows it (the terminal's agent overlay).

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { PanelRecord } from '@workspace/document/contract'
import { connectedPanelIds, panelReference, relationContextMode, type RelationContextMode } from '@workspace/relations/contract'
import { removeRelation, setRelationContextMode } from './actions'
import { relationRoleOf, useRelationMap, useRelationPanels, useRelationsEnabled } from './host'
import { relationUiPort, type RelationContextTransport } from './port'

export const CONTEXT_MODE_LABELS: Record<RelationContextMode, string> = {
  auto: 'Auto',
  once: 'Next',
  always: 'Always',
  off: 'Off',
}

export interface PanelConnectionsState {
  /** Connected panels, in relation order; empty when relations are off or
   *  the panel cannot take a prompt. */
  connected: PanelRecord[]
  mode: RelationContextMode
  /** How the panel's agent takes context; null when no agent runs. */
  transport: RelationContextTransport | null
  /** Context goes with the next prompt. */
  armed: boolean
  /** Context went with a prompt a moment ago. */
  justSent: boolean
  /** Pastes a connected panel's reference into the panel. */
  insert(target: PanelRecord): void
  /** Removes every relation between the panel and a connected one. */
  disconnect(target: PanelRecord): void
  setMode(mode: RelationContextMode): void
  /** Opens what the runtime would send, as an unsaved text panel. */
  preview(): Promise<void>
}

export function usePanelConnections(workspaceId: string, panel: PanelRecord): PanelConnectionsState {
  const records = useRelationPanels(workspaceId)
  const relationMap = useRelationMap(workspaceId)
  const enabled = useRelationsEnabled(workspaceId)
  // A host may keep a stale record prop while the panel stays mounted.
  const current = records[panel.id] ?? panel
  const transport = relationUiPort().useContextTransport(workspaceId, current)
  const execution = !!relationRoleOf(current.type)?.execution
  const connected = useMemo(() => (enabled && execution
    ? connectedPanelIds(panel.id, Object.values(relationMap)).flatMap((id) => records[id] ? [records[id]] : [])
    : []), [enabled, execution, panel.id, records, relationMap])
  const mode = relationContextMode(current.fields)
  const justSent = useJustSent(transport?.sentAt)
  const insert = useCallback((target: PanelRecord) => {
    relationUiPort().pasteReference(workspaceId, panel.id, `${panelReference(target, relationRoleOf)} `)
  }, [workspaceId, panel.id])
  const disconnect = useCallback((target: PanelRecord) => {
    for (const relation of Object.values(relationMap)) {
      const between = (relation.fromPanelId === panel.id && relation.toPanelId === target.id) || (relation.toPanelId === panel.id && relation.fromPanelId === target.id)
      if (between) removeRelation(workspaceId, relation.id)
    }
  }, [workspaceId, panel.id, relationMap])
  const setMode = useCallback((next: RelationContextMode) => setRelationContextMode(workspaceId, panel.id, next), [workspaceId, panel.id])
  const preview = useCallback(async () => {
    // What the runtime would send, guidance included.
    const content = await relationUiPort().previewContext(workspaceId, panel.id)
    if (content !== null) await relationUiPort().openTextPreview({ workspaceId, sourcePanelId: panel.id, title: 'Connected panel context.md', content })
  }, [workspaceId, panel.id])
  return {
    connected,
    mode,
    transport,
    armed: mode !== 'off' && transport?.pending === true && !transport.blocked,
    justSent,
    insert,
    disconnect,
    setMode,
    preview,
  }
}

const SENT_NOTE_MS = 4000

/** True for a few seconds after `sentAt` changes while mounted. It is the
 *  runtime's clock, so it is only compared with itself. */
function useJustSent(sentAt: number | undefined): boolean {
  const [shown, setShown] = useState(false)
  const first = useRef(sentAt)
  useEffect(() => {
    if (sentAt === undefined || sentAt === first.current) return
    first.current = undefined
    setShown(true)
    const timer = setTimeout(() => setShown(false), SENT_NOTE_MS)
    return () => clearTimeout(timer)
  }, [sentAt])
  return shown
}
