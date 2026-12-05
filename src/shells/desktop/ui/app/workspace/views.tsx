// The workspace views the client registers into the slots other modules own:
// the application overlays (skills, repository, usage), panel title
// decorations, the tab's worktree switch, the tab bar's relation grip, canvas
// toolbar items and spawn flyouts, the canvas and relation slots.

import { useMemo, useRef, useState } from 'react'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { clientUi, errorMessage } from '@kernel/interaction'
import { revealPanel } from '@client/host'
import type { AgentId } from '@services/agents/contract'
import { registerPanelDecorations } from '../../client/host'
import { registerTabAccessory, registerTabBarStatus } from '../../client/layout/dock'
import {
  CanvasToolbarButton,
  canvasViewFor,
  inheritedCheckout,
  placeOnCanvas,
  registerCanvasToolbarItem,
  registerSpawnFlyout,
  useCanvasToolbarAction,
  type CanvasToolbarAction,
  type CanvasToolbarItemProps,
  type SpawnFlyoutProps,
} from '../../client/layout/canvas'
import { AgentSpawnFlyout, UsageOverview, agentContextPreview, useAgentContextTransport, useAgentPanelDecorations } from '../../services/agents'
import { SkillsDialog } from '../../workspace/skills'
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
import { PanelRelationHandle, installRelationUiPort } from '../../workspace/relations'
import { pasteIntoTerminal } from '../../panels/terminal'
import type { PanelRecord } from '@workspace/document/contract'
import { OverlayHeader, OverlayModal } from '../chrome/chrome'
import { registerOverlay, type OverlayViewProps } from '../overlays'
import { useUIStore } from '../state/uiStore'

// --- Overlays --------------------------------------------------------------------

function SkillsOverlay({ workspaceId, onClose }: OverlayViewProps) {
  return <SkillsDialog workspaceId={workspaceId} onClose={onClose} />
}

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
const RelationGrip = ({ workspaceId, record, compact }: { workspaceId: string; record: PanelRecord; compact: boolean }) => (
  <PanelRelationHandle workspaceId={workspaceId} sourcePanelId={record.id} compact={compact} />
)

/** Opens a toolbar item's menu from its shortcut by clicking its trigger. */
function useShortcutTrigger(action: CanvasToolbarAction, canvasPanelId: string) {
  const box = useRef<HTMLSpanElement>(null)
  useCanvasToolbarAction(action, canvasPanelId, () => box.current?.querySelector('button')?.click())
  return box
}

function WorktreeToolbarItem({ canvasPanelId, menuSide, tooltipPlacement, onOpenChange }: CanvasToolbarItemProps) {
  const box = useShortcutTrigger('openWorktreeMenu', canvasPanelId)
  return (
    <span ref={box} className="contents">
    <WorktreeToolbarMenu
      canvasPanelId={canvasPanelId}
      menuSide={menuSide}
      onOpenChange={onOpenChange}
      renderTrigger={({ ref, onClick, active, icon }) => (
        <CanvasToolbarButton ref={ref} onClick={onClick} active={active} label="Worktrees" tooltipPlacement={tooltipPlacement}>
          {icon}
        </CanvasToolbarButton>
      )}
    />
    </span>
  )
}

/** The agents over the new-terminal button: a pick takes the new terminal's
 *  placement flow, then starts the agent in a terminal at the picked spot. */
function AgentTerminalFlyout({ workspaceId, canvasId, side, onClose, onShown }: SpawnFlyoutProps) {
  const pick = (agentId: AgentId) => {
    onClose()
    const store = canvasViewFor(workspaceId, canvasId)
    const { worktreeId } = store ? inheritedCheckout(workspaceId, store) : {}
    placeOnCanvas(workspaceId, canvasId, 'terminal', (at) => {
      const runtime = tryRuntimeFor(workspaceId)
      if (!runtime) return false
      runtime.agents.start({ agentId, at, ...(worktreeId ? { worktreeId } : {}) }).then(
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
    showMenu: async (items) => (await clientUi().showContextMenu?.(items.map((item) => (item.type === 'separator' ? { type: 'separator' } : { id: item.id, label: item.label, enabled: item.enabled })))) ?? null,
    useContextTransport: useAgentContextTransport,
    previewContext: agentContextPreview,
    pasteReference: pasteIntoTerminal,
    // Lazy: the preview writes a Yjs buffer, and yjs stays out of the startup bundle.
    openTextPreview: async (request) => (await import('./textPreview')).openTextPreview(request),
  })
  const stops = [
    registerOverlay('skills', SkillsOverlay),
    registerOverlay('pullRequests', RepositoryOverlay),
    registerOverlay('usage', UsageOverlay),
    registerPanelDecorations(useAgentPanelDecorations),
    registerTabAccessory(WorktreeSwitch),
    registerTabBarStatus(RelationGrip),
    registerCanvasToolbarItem({ id: 'worktrees', group: 'tools', order: 10, Component: WorktreeToolbarItem }),
    registerSpawnFlyout({ panelType: 'terminal', Component: AgentTerminalFlyout }),
  ]
  return () => {
    for (const stop of stops.splice(0)) stop()
    installRelationUiPort(null)
  }
}
