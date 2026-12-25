// The workspace views the client registers into the slots other modules own:
// the application overlays (repository, usage), panel title
// decorations, the tab's worktree switch, the tab bar's relation grip, canvas
// toolbar items, new item views and spawn flyouts, the canvas and relation slots.

import { documentStoreFor } from '@client/document'
import { inheritedAt } from '@workspace/document/contract'
import { useMemo, useRef, useState } from 'react'
import { Puzzle } from 'lucide-react'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { clientUi, errorMessage } from '@kernel/interaction'
import { agentHostType, revealPanel } from '@client/host'
import type { AgentId } from '@services/agents/contract'
import { pasteIntoPanel, registerPanelDecorations } from '../../client/host'
import { registerTabAccessory } from '../../client/layout/dock'
import {
  beginNewPanelDrag,
  beginSkillDrag,
  CanvasToolbarButton,
  canvasViewFor,
  inheritedCheckout,
  openFileOnCanvas,
  placeOnCanvas,
  registerCanvasToolbarItem,
  registerNewItemView,
  registerSpawnFlyout,
  useCanvasToolbarAction,
  type CanvasToolbarAction,
  type CanvasToolbarItemProps,
  type NewItemViewProps,
  type SpawnFlyoutProps,
} from '../../client/layout/canvas'
import { AgentSpawnFlyout, UsageOverview, agentContextPreview, useAgentContextTransport, useAgentPanelDecorations } from '../../services/agents'
import { SkillsMenu } from '../../workspace/skills'
import { useWorkspaceList } from '../../client/workspaces'
import { clientApp } from '../app'
import {
  RepositoryOverview,
  GitComparisonView,
  WorktreeTabSwitch,
  WorktreeToolbarMenu,
  useRepositoryUi,
  type RepositoryTab,
} from '../../workspace/repository'
import { openPullRequest, pullRequestNotOpenMessage, type ReviewRequest } from '@workspace/repository/client'
import { installRelationUiPort } from '../../workspace/relations'
import type { PanelRecord } from '@workspace/document/contract'
import { OverlayHeader, OverlayModal } from '../chrome/chrome'
import { openTextPreview } from './textPreview'
import { registerOverlay, type OverlayViewProps } from '../overlays'
import { useUIStore } from '../state/uiStore'

// --- Overlays --------------------------------------------------------------------

function RepositoryOverlay({ workspaceId, section, onClose }: OverlayViewProps) {
  const [tab, setTab] = useState<RepositoryTab>('changes')
  const request = useMemo(() => {
    if (!section?.startsWith('{')) return null
    try { return JSON.parse(section) as ReviewRequest & { workspaceId: string } }
    catch { return null }
  }, [section])
  if (!workspaceId) return <OverlayModal onClose={onClose} label="Repository"><OverlayHeader title="Repository" /></OverlayModal>
  if (request?.workspaceId === workspaceId) return <OverlayModal onClose={onClose} label="Repository">
    <OverlayHeader title="Repository" />
    <div className="min-h-0 w-full flex-1 px-5 pb-4 pt-2">
      <GitComparisonView onOpenFile={onClose} key={section} workspaceId={workspaceId} request={request} onBack={() => useUIStore.getState().openOverlay({ view: 'pullRequests' })} />
    </div>
  </OverlayModal>
  return (
    <OverlayModal onClose={onClose} label="Repository">
      <RepositoryPane workspaceId={workspaceId} tab={tab} onTabChange={setTab} onClose={onClose} />
    </OverlayModal>
  )
}

function RepositoryPane({ workspaceId, tab, onTabChange, onClose }: { workspaceId: string; tab: RepositoryTab; onTabChange(tab: RepositoryTab): void; onClose(): void }) {
  const host = useRepositoryUi()
  return (
    <RepositoryOverview
      onOpenFile={onClose}
      tab={tab}
      onTabChange={onTabChange}
      header={(actions) => <OverlayHeader title="Repository">{actions}</OverlayHeader>}
      onOpenPullRequest={async (pr) => {
        const runtime = tryRuntimeFor(workspaceId)
        if (!runtime || !(await openPullRequest(pr, host, runtime))) clientUi().showError(pullRequestNotOpenMessage(pr))
      }}
    />
  )
}

function UsageOverlay({ workspaceId, onClose }: OverlayViewProps) {
  const { entries } = useWorkspaceList(clientApp().workspaces)
  const name = entries.find((e) => e.id === workspaceId)?.name
  const workspace = useMemo(() => workspaceId && name !== undefined ? { id: workspaceId, label: name } : null, [workspaceId, name])
  return (
    <OverlayModal onClose={onClose} label="Usage">
      <UsageOverview workspace={workspace} header={(toolbar, fade) => <OverlayHeader title="Usage" toolbar={toolbar} fade={fade} />} />
    </OverlayModal>
  )
}

// --- Panel chrome and canvas toolbar -------------------------------------------------

const WorktreeSwitch = ({ record, compact }: { workspaceId: string; record: PanelRecord; compact: boolean }) => <WorktreeTabSwitch panel={record} compact={compact} />

/** Opens a toolbar item's menu from its shortcut by clicking its trigger. */
function useShortcutTrigger(action: CanvasToolbarAction, canvasPanelId: string) {
  const box = useRef<HTMLSpanElement>(null)
  useCanvasToolbarAction(action, canvasPanelId, () => box.current?.querySelector('button')?.click())
  return box
}

function WorktreeToolbarItem({ workspaceId, canvasId, canvasPanelId, tooltipPlacement }: CanvasToolbarItemProps) {
  const box = useShortcutTrigger('openWorktreeMenu', canvasPanelId)
  return (
    <span ref={box} className="contents">
    <WorktreeToolbarMenu
      canvasPanelId={canvasPanelId}
      onDragPanel={(e, type, wt) => beginNewPanelDrag(e, workspaceId, canvasId, type, { cwd: wt.path, worktreeId: wt.id })}
      renderTrigger={({ onClick, active, icon }) => (
        <CanvasToolbarButton onClick={onClick} active={active} label="Worktrees" tooltipPlacement={tooltipPlacement}>
          {icon}
        </CanvasToolbarButton>
      )}
    />
    </span>
  )
}

const SkillsView = ({ workspaceId, canvasId, pin, onClose }: NewItemViewProps) => (
  <SkillsMenu
    workspaceId={workspaceId}
    onPin={pin}
    onOpenFile={(path) => { onClose(); openFileOnCanvas(workspaceId, canvasId, path) }}
    onDragSkill={(e, skill) => beginSkillDrag(e, workspaceId, canvasId, skill)}
  />
)

/** The agents over the button that creates the agent host type (a
 *  terminal): a pick takes its placement flow, then starts the agent there. */
function AgentTerminalFlyout({ workspaceId, canvasId, side, onClose, onShown }: SpawnFlyoutProps) {
  const pick = (agentId: AgentId) => {
    onClose()
    const type = agentHostType()
    if (!type) return
    const store = canvasViewFor(workspaceId, canvasId)
    const { worktreeId } = store ? inheritedCheckout(workspaceId, store) : {}
    placeOnCanvas(workspaceId, canvasId, type, (at) => {
      const runtime = tryRuntimeFor(workspaceId)
      if (!runtime) return false
      const doc = documentStoreFor(workspaceId)?.getSnapshot()
      if (!doc) return false
      runtime.agents.start({ agentId, at, ...inheritedAt(doc, at, worktreeId ? { worktreeId } : {}) }).then(
        ({ panelId }) => { void revealPanel(workspaceId, panelId) },
        (error) => clientUi().showError(errorMessage(error, 'Could not start the agent.')),
      )
      return true
    }, { focus: false })
  }
  return <AgentSpawnFlyout workspaceId={workspaceId} side={side} onPick={pick} onShown={onShown} />
}

// --- Registration -----------------------------------------------------------------

/** Registers the workspace views once per window; returns the undo. */
export function registerWorkspaceViews(): () => void {
  installRelationUiPort({
    showMenu: (items, options) => clientUi().showContextMenu(items, options),
    useContextTransport: useAgentContextTransport,
    previewContext: agentContextPreview,
    pasteReference: pasteIntoPanel,
    openTextPreview,
  })
  const agentHost = agentHostType()
  const stops = [
    registerOverlay('pullRequests', RepositoryOverlay),
    registerOverlay('usage', UsageOverlay),
    registerPanelDecorations(useAgentPanelDecorations),
    registerTabAccessory(WorktreeSwitch),
    registerCanvasToolbarItem({ id: 'worktrees', group: 'tools', order: 10, Component: WorktreeToolbarItem }),
    registerNewItemView({ id: 'skills', label: 'Skills', icon: <Puzzle size={14} className="shrink-0 text-muted" />, action: 'openSkillsMenu', Component: SkillsView }),
    ...(agentHost ? [registerSpawnFlyout({ panelType: agentHost, Component: AgentTerminalFlyout })] : []),
  ]
  return () => {
    for (const stop of stops.splice(0)) stop()
    installRelationUiPort(null)
  }
}
