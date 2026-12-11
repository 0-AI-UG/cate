// The terminal's agent status line, drawn by the terminal view under its
// output while the panel's agent has something to show (the panel's title
// already names the agent). Everything is on the line itself, each piece its
// own control: how connected context goes (a click previews it, a right
// click opens the modes), or without an agent a preview button;
// each
// connected panel (a click pastes its reference, the menu reveals or
// disconnects it); a hooks warning (opens the agent settings); and the lines
// the agent changed (opens the agent changes). It sits in the view's layout,
// never over the output.

import { useState } from 'react'
import { AlertTriangle, FileText, GitCompareArrows, Waypoints } from 'lucide-react'
import { clientUi, errorMessage } from '@kernel/interaction'
import { revealPanel } from '@client/host'
import type { PanelRecord } from '@workspace/document/contract'
import { CONTEXT_MODE_LABELS, type RelationContextMode } from '@workspace/relations/contract'
import { AGENT_HOOKS_LABELS, agentHooksIssue, agentHooksIssueText } from '@services/agents/contract'
import { MenuButton, Spinner, Tooltip } from '../../kernel/interaction'
import { usePanelConnections, type PanelConnectionsState } from '../../workspace/relations'
import { agentChangesOpener, useAgentPanelState } from '../../services/agents'
import { PanelTitle, usePanelTitles } from '../../client/host'

const MODES: readonly RelationContextMode[] = ['auto', 'once', 'always', 'off']
const CHANGES_FAILED = 'Could not open agent changes'
const WARNING_TEXT = 'color-mix(in srgb, var(--activity-orange) 70%, var(--text-primary))'
const CONTROL = 'flex h-[var(--ctl-h)] min-w-0 shrink-0 items-center gap-1.5 rounded-[var(--node-tab-radius,6px)] px-2 transition-colors hover:bg-hover disabled:opacity-60'

export function AgentStatusLine({ workspaceId, panel }: { workspaceId: string; panel: PanelRecord }) {
  const agent = useAgentPanelState(workspaceId, panel.id)
  const connections = usePanelConnections(workspaceId, panel)

  const name = agent?.agentName ?? 'This agent'
  const issue = agentHooksIssue(agent)
  const hooks = issue && {
    label: AGENT_HOOKS_LABELS[issue],
    title: `${agentHooksIssueText(issue, name)} ${issue === 'off' ? 'Click to fix.' : 'Approve them in the agent, or click for settings.'}`,
  }
  const count = connections.connected.length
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
        <ConnectedPanels workspaceId={workspaceId} connections={connections} />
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
  const blocked = connections.transport?.blocked
  const state = blocked ? { text: 'Not sent', className: '' }
    : connections.justSent ? { text: 'Sent', className: 'text-[var(--git-added)]' }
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
      tooltip={blocked ? `Not sent: ${blocked.reason}. Click to preview` : 'Preview context. Right-click for modes'}
      entries={entries} onPick={pick} onClick={preview} align="start"
      className={`${CONTROL} ${state.className || 'hover:text-primary'}`} openClassName="bg-hover">
      <span data-relation-context-label className="flex min-w-0 items-center gap-1.5" style={blocked ? { color: WARNING_TEXT } : undefined}>
        {blocked ? <AlertTriangle size={12} className="shrink-0" /> : <Waypoints size={12} className={`shrink-0 ${connections.justSent ? '' : 'text-focus-blue'}`} />}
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

/** Each panel of the relation graph as every panel label renders it: a click
 *  pastes its reference at the prompt, the menu (right click) reveals it or,
 *  for a panel this one connects to, disconnects it. */
function ConnectedPanels({ workspaceId, connections }: { workspaceId: string; connections: PanelConnectionsState }) {
  const titles = usePanelTitles(workspaceId)
  const menu = async (target: PanelRecord) => {
    const choice = await clientUi().showContextMenu([
      { id: 'insert', label: 'Insert reference' },
      { id: 'reveal', label: 'Reveal panel' },
      // A panel reached through another is disconnected there.
      ...(connections.direct.has(target.id) ? [{ type: 'separator' as const }, { id: 'disconnect', label: 'Disconnect' }] : []),
    ])
    if (choice === 'insert') connections.insert(target)
    else if (choice === 'reveal') void revealPanel(workspaceId, target.id)
    else if (choice === 'disconnect') connections.disconnect(target)
  }
  return (
    <div data-panel-references className="flex min-w-0 shrink items-center gap-0.5 overflow-hidden">
      {connections.connected.map((target) => (
        <Tooltip key={target.id} label={`Insert a reference to ${target.title} at the prompt. Right-click for more.`}>
        <button type="button" aria-label={`Insert reference to ${target.title}`}
          className={`${CONTROL} max-w-[160px] shrink text-secondary hover:text-primary`}
          onClick={() => connections.insert(target)}
          onContextMenu={(event) => { event.preventDefault(); event.stopPropagation(); void menu(target) }}>
          <PanelTitle {...titles.props(target)} iconSize={12} className="min-w-0" iconClassName="text-muted" />
        </button>
        </Tooltip>
      ))}
    </div>
  )
}

/** The lines the agent changed from this panel; a click opens the agent
 *  changes review scoped to it. */
function ChangesButton({ workspaceId, panelId, additions, deletions }: { workspaceId: string; panelId: string; additions: number; deletions: number }) {
  const [busy, setBusy] = useState(false)
  const openChanges = async () => {
    const opener = agentChangesOpener()
    if (busy || !opener) return
    setBusy(true)
    try {
      if (!(await opener({ workspaceId, panelId }))) clientUi().showError(CHANGES_FAILED)
    } catch (cause) { clientUi().showError(errorMessage(cause, CHANGES_FAILED)) }
    finally { setBusy(false) }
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
