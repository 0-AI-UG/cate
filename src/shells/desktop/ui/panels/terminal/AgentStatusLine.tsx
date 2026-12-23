// The terminal's agent status line, drawn by the terminal view under its
// output while the panel's agent has something to show (the panel's title
// already names the agent). Everything is on the line itself, each piece its
// own control: how the context that flows here goes (a click previews it, a
// right click opens the modes), or without an agent a preview button; each
// panel, note and skill it comes from, through areas too, and after an arrow each
// terminal the panel's own context flows to (a click pastes its reference,
// the menu reveals or disconnects it); a hooks warning (opens the agent settings); and the lines
// the agent changed (opens the agent changes). It sits in the view's layout,
// never over the output.

import { useState } from 'react'
import { AlertTriangle, ArrowRight, FileText, GitCompareArrows, Puzzle, StickyNote, Waypoints } from 'lucide-react'
import { clientUi, errorMessage } from '@kernel/interaction'
import { revealPanel } from '@client/host'
import { sameRelationEnd, type PanelRecord } from '@workspace/document/contract'
import { CONTEXT_MODE_LABELS, type RelationContextMode } from '@workspace/relations/contract'
import { AGENT_HOOKS_LABELS, agentHooksIssue, agentHooksIssueText, type AgentHooksIssue } from '@services/agents/contract'
import { MenuButton, Spinner, Tooltip } from '../../kernel/interaction'
import { usePanelConnections, type ConnectedEnd, type PanelConnectionsState } from '../../workspace/relations'
import { showAgentChanges, useAgentPanelState } from '../../services/agents'
import { PanelTitle, usePanelTitles } from '../../client/host'

const MODES: readonly RelationContextMode[] = ['auto', 'once', 'always', 'off']
const WARNING_TEXT = 'color-mix(in srgb, var(--activity-orange) 70%, var(--text-primary))'
const CONTROL = 'flex h-[var(--ctl-h)] min-w-0 shrink-0 items-center gap-1.5 rounded-[var(--node-tab-radius,6px)] px-2 transition-colors hover:bg-hover disabled:opacity-60'

const HOOKS_FIX: Record<AgentHooksIssue, string> = {
  off: 'Click to fix.',
  outside: 'Start it inside the workspace.',
  needsApproval: 'Approve them in the agent, or click for settings.',
  unconfirmed: 'Approve them in the agent, or click for settings.',
}

export function AgentStatusLine({ workspaceId, panel }: { workspaceId: string; panel: PanelRecord }) {
  const agent = useAgentPanelState(workspaceId, panel.id)
  const connections = usePanelConnections(workspaceId, panel)

  const name = agent?.agentName ?? 'This agent'
  const issue = agentHooksIssue(agent)
  const hooks = issue && {
    label: AGENT_HOOKS_LABELS[issue],
    title: `${agentHooksIssueText(issue, name)} ${HOOKS_FIX[issue]}`,
  }
  const count = connections.connected.length + connections.receivers.length
  const lines = agent?.changedLines
  if (!hooks && !lines && count === 0) return null

  return (
    <div
      data-agent-status-line={panel.id}
      className="flex h-[var(--bar-h)] shrink-0 select-none items-center gap-0.5 overflow-hidden border-t border-subtle px-[var(--bar-pad)] text-xs text-secondary"
      style={{ backgroundColor: 'var(--node-chrome-bg, var(--surface-1))' }}
      onMouseDown={(event) => event.stopPropagation()}
    >
      {count > 0 && <>
        {connections.transport ? <ContextControl connections={connections} /> : <PreviewButton connections={connections} />}
        <Connections workspaceId={workspaceId} connections={connections} />
      </>}
      <span className="flex-1" />
      {hooks && (
        <Tooltip label={hooks.title}>
          <button type="button" className={`${CONTROL} hover:text-primary`} style={{ color: WARNING_TEXT }}
            onClick={() => clientUi().openSettings('agents')}>
            <AlertTriangle size={12} className="shrink-0" />
            <span className="truncate">{hooks.label}</span>
          </button>
        </Tooltip>
      )}
      {lines && <ChangesButton workspaceId={workspaceId} panelId={panel.id} additions={lines.additions} deletions={lines.deletions} />}
    </div>
  )
}

/** How connected context goes with the next prompt. A click previews it; a
 *  right click opens the modes (the menu of this button, `MenuButton`), the
 *  current one checked. */
function ContextControl({ connections }: { connections: PanelConnectionsState }) {
  const state = connections.justSent ? { text: 'Sent', className: 'text-[var(--git-added)]' }
    : connections.armed ? { text: 'Next message', className: 'text-focus-blue' }
      : connections.mode === 'off' ? { text: 'Off', className: 'text-muted' }
        : { text: CONTEXT_MODE_LABELS[connections.mode], className: 'text-muted' }
  const entries = MODES.map((mode) => ({ id: mode, label: CONTEXT_MODE_LABELS[mode], checked: connections.mode === mode }))
  const pick = (id: string) => {
    const mode = MODES.find((candidate) => candidate === id)
    if (mode) connections.setMode(mode)
  }
  const preview = () => {
    connections.preview().catch((error) => clientUi().showError(errorMessage(error, 'Could not preview the context')))
  }

  return (
    <MenuButton label="Send connected context" buttonLabel={`Connected context: ${state.text}`}
      tooltip="Preview context. Right-click for modes"
      entries={entries} onPick={pick} onClick={preview} align="start"
      className={`${CONTROL} ${state.className || 'hover:text-primary'}`} openClassName="bg-hover">
      <span data-relation-context-label className="flex min-w-0 items-center gap-1.5">
        <Waypoints size={12} className={`shrink-0 ${connections.justSent ? '' : 'text-focus-blue'}`} />
        <span className="truncate">{state.text}</span>
      </span>
    </MenuButton>
  )
}

/** Opens what the runtime would send as context, as an unsaved text panel
 *  (without an agent, where no context control does it). */
function PreviewButton({ connections }: { connections: PanelConnectionsState }) {
  const preview = () => {
    connections.preview().catch((error) => clientUi().showError(errorMessage(error, 'Could not preview the context')))
  }
  return (
    <Tooltip label="Preview context">
      <button type="button" aria-label="Preview context" className={`${CONTROL} text-muted hover:text-primary`} onClick={preview}>
        <FileText size={12} className="shrink-0" />
      </button>
    </Tooltip>
  )
}

/** What flows to the panel, then where its own context goes. A panel reads as
 *  every panel label does, a note by its first line, a skill by its name. More than fit scroll
 *  sideways, the faded edge showing where there are more. */
function Connections({ workspaceId, connections }: { workspaceId: string; connections: PanelConnectionsState }) {
  const { connected, receivers } = connections
  return (
    <div data-panel-references className="no-scrollbar scroll-fade-x flex min-w-0 shrink items-center gap-0.5 overflow-x-auto"
      onWheel={(event) => { if (event.deltaX === 0 && event.deltaY !== 0) event.currentTarget.scrollLeft += event.deltaY }}>
      {connected.map((source) => (
        <ConnectedChip key={source.key} workspaceId={workspaceId} name={source.name} content={source.content} connections={connections}
          shared={connected.some((other) => other !== source && sameRelationEnd(other.end, source.end))}
          onDisconnect={source.direct ? () => connections.disconnect(source) : undefined} />
      ))}
      {receivers.length > 0 && (
        <Tooltip label="The context of this panel flows to">
          <span role="img" aria-label="Flows to" className="flex shrink-0 px-1 text-muted"><ArrowRight size={12} /></span>
        </Tooltip>
      )}
      {receivers.map((panel) => (
        <ConnectedChip key={`to:${panel.id}`} workspaceId={workspaceId} name={panel.title} content={{ panel }} connections={connections} />
      ))}
    </div>
  )
}

function ConnectedChip({ workspaceId, name, content, connections, shared = false, onDisconnect }: {
  workspaceId: string
  name: string
  content: ConnectedEnd['content']
  connections: PanelConnectionsState
  /** Its line brings other skills of the same list too. */
  shared?: boolean
  /** Set for an end with a line of its own; one that comes through an area is
   *  disconnected there. */
  onDisconnect?: () => void
}) {
  const titles = usePanelTitles(workspaceId)
  const panel = 'panel' in content ? content.panel : null
  const isNote = 'note' in content
  const ItemIcon = isNote ? StickyNote : Puzzle
  const menu = async () => {
    const choice = await clientUi().showContextMenu([
      { id: 'insert', label: isNote ? 'Insert text' : 'Insert reference' },
      ...(panel ? [{ id: 'reveal', label: 'Reveal panel' }] : []),
      ...(onDisconnect ? [{ type: 'separator' as const }, { id: 'disconnect', label: shared ? 'Disconnect the Whole List' : 'Disconnect' }] : []),
    ])
    if (choice === 'insert') connections.insert(content)
    else if (choice === 'reveal' && panel) void revealPanel(workspaceId, panel.id)
    else if (choice === 'disconnect') onDisconnect?.()
  }
  return (
    <Tooltip label={`Insert ${isNote ? 'the text of this note' : `a reference to ${panel ? name : `the skill ${name}`}`} at the prompt. Right-click for more.`}>
      <button type="button" aria-label={isNote ? `Insert note ${name}` : `Insert reference to ${panel ? name : `skill ${name}`}`}
        className={`${CONTROL} max-w-[160px] text-secondary hover:text-primary`}
        onClick={() => connections.insert(content)}
        onContextMenu={(event) => { event.preventDefault(); event.stopPropagation(); void menu() }}>
        {panel
          ? <PanelTitle {...titles.props(panel)} iconSize={12} className="min-w-0" iconClassName="text-muted" />
          : <><ItemIcon size={12} className="shrink-0 text-muted" /><span className="truncate">{name}</span></>}
      </button>
    </Tooltip>
  )
}

/** The lines the agent changed from this panel; a click opens the agent
 *  changes review scoped to it. */
function ChangesButton({ workspaceId, panelId, additions, deletions }: { workspaceId: string; panelId: string; additions: number; deletions: number }) {
  const [busy, setBusy] = useState(false)
  const openChanges = async () => {
    if (busy) return
    setBusy(true)
    await showAgentChanges({ workspaceId, panelId })
    setBusy(false)
  }
  return (
    <Tooltip label={`${additions} added, ${deletions} removed. Review changes from this panel`}>
    <button type="button" aria-label="Open agent changes" disabled={busy}
      className={`${CONTROL} hover:text-primary`}
      onClick={() => { void openChanges() }}>
      {busy ? <Spinner size={12} label="Opening agent changes" /> : <GitCompareArrows size={12} className="shrink-0 text-muted" />}
      <span data-changed-lines className="font-mono text-[11px] tabular-nums">
        <span className="text-[var(--git-added)]">+{additions}</span>{' '}
        <span className="text-[var(--git-deleted)]">−{deletions}</span>
      </span>
    </button>
    </Tooltip>
  )
}
