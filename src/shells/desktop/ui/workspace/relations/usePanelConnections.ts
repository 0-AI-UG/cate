// What an execution panel knows about its connections: what flows to it and
// where its own context goes, when that goes with a prompt, and whether the
// last prompt took it.
// Draws nothing: the panel's own view shows it (the terminal's agent overlay).

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { findNote, findSkill, panelEnd, relationEndKey, type PanelRecord } from '@workspace/document/contract'
import { contextFlow, flowPanels, panelReference, relationContextMode, type FlowEnd, type RelationContextMode } from '@workspace/relations/contract'
import { disconnectSource, setRelationContextMode } from './actions'
import { relationRoleOf, useRelationCanvases, useRelationMap, useRelationPanels, useRelationsEnabled } from './host'
import { relationUiPort, type RelationContextTransport } from './port'

/** A panel, note or skill whose context flows to the panel; `direct`: by a line of
 *  its own, which can be removed here, not through an area. */
export interface ConnectedEnd extends FlowEnd {
  key: string
  content: { panel: PanelRecord } | { note: string } | { skill: string }
}

export interface PanelConnectionsState {
  /** What flows to the panel (what its context holds), in walk order; empty
   *  when relations are off. */
  connected: ConnectedEnd[]
  /** The panels the panel's own context flows to. */
  receivers: PanelRecord[]
  mode: RelationContextMode
  /** How the panel's agent takes context; null when no agent runs. */
  transport: RelationContextTransport | null
  /** Context goes with the next prompt. */
  armed: boolean
  /** Context went with a prompt a moment ago. */
  justSent: boolean
  /** Pastes a reference to a panel or skill, or a note's text, into the
   *  panel. */
  insert(content: ConnectedEnd['content']): void
  /** Removes the line a direct end flows to the panel by. */
  disconnect(source: ConnectedEnd): void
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
  const canvases = useRelationCanvases(workspaceId)
  const connected = useMemo(() => {
    if (!enabled) return []
    /** Null for a panel that is gone and for an empty note. */
    const contentOf = (end: FlowEnd['end']): ConnectedEnd['content'] | null => {
      switch (end.kind) {
        case 'panel': return records[end.id] ? { panel: records[end.id] } : null
        case 'note': {
          const text = findNote({ canvases }, end.id)?.text.trim()
          return text ? { note: text } : null
        }
        case 'skill': {
          const skill = findSkill({ canvases }, end.id)
          return skill && { skill: skill.name }
        }
      }
    }
    const ends = contextFlow(panelEnd(panel.id), Object.values(relationMap), 'in').ends.flatMap((source): ConnectedEnd[] => {
      const content = contentOf(source.end)
      return content ? [{ ...source, key: relationEndKey(source.end), content }] : []
    })
    // The same skill placed twice reaches the agent once: one chip, with a
    // line of its own before one through an area.
    const skillOf = ({ content }: ConnectedEnd) => ('skill' in content ? content.skill : null)
    return ends.filter((end, i) => {
      const name = skillOf(end)
      return name === null || end === (ends.find((other) => other.direct && skillOf(other) === name) ?? ends.slice(0, i + 1).find((other) => skillOf(other) === name))
    })
  }, [canvases, enabled, panel.id, records, relationMap])
  const receivers = useMemo(() => (enabled
    ? flowPanels(contextFlow(panelEnd(panel.id), Object.values(relationMap), 'out'), records)
    : []), [enabled, panel.id, records, relationMap])
  const mode = relationContextMode(current.fields)
  const justSent = useJustSent(transport?.sentAt)
  const insert = useCallback((content: ConnectedEnd['content']) => {
    const text = 'panel' in content ? panelReference(content.panel, relationRoleOf)
      : 'skill' in content ? `the skill ${JSON.stringify(content.skill)} (.cate/skills/${content.skill}/SKILL.md)`
        : content.note.replace(/\s+/g, ' ')
    relationUiPort().pasteReference(workspaceId, panel.id, `${text} `)
  }, [workspaceId, panel.id])
  const disconnect = useCallback((source: ConnectedEnd) => disconnectSource(workspaceId, panel.id, source.end), [workspaceId, panel.id])
  const setMode = useCallback((next: RelationContextMode) => setRelationContextMode(workspaceId, panel.id, next), [workspaceId, panel.id])
  const preview = useCallback(async () => {
    // What the runtime would send, guidance included.
    const content = await relationUiPort().previewContext(workspaceId, panel.id)
    if (content !== null) await relationUiPort().openTextPreview({ workspaceId, sourcePanelId: panel.id, title: 'Context.md', content })
  }, [workspaceId, panel.id])
  return {
    connected,
    receivers,
    mode,
    transport,
    armed: mode !== 'off' && transport?.pending === true,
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
