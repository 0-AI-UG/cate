import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode } from 'react'
import { AlertTriangle, X } from 'lucide-react'
import type { WorkspaceEntry } from '@client/machines'
import { matchesSearch, type ContextMenuItem } from '@kernel/interaction/contract'
import { agentPhase, type PanelAgentState } from '@services/agents/contract'
import { mergeThreads, threadKey, workspaceThreads, type Thread, type UnreportedAgents, type WorkspaceThreads as Reported } from '@services/agents/client'
import { useClientState, useDocument } from '../../client/document'
import { IconButton, showContextMenu, Tooltip } from '../../kernel/interaction'
import { useConnectionState } from '../../client/connections'
import { showAgentChanges, useAgentPanels } from '../../services/agents'
import { clientApp } from '../app'
import { revealPanel, selectWorkspace } from '../navigation'
import { endPeek, peekPanel, runPanelMenuItem } from '@client/host'
import { PanelTitle, usePanelTitles, type PanelTitleProps } from '../../client/host'
import { useUIStore } from '../state/uiStore'
import { PanelRenameInput } from './PanelRenameInput'
import { SidebarGroupHeader, useSectionCollapsed } from './SidebarGroupHeader'

/** How long a peek outlasts the pointer leaving a row, for it to reach the
 *  next one. */
const PEEK_LEAVE_MS = 150

/** A thread as the sidebar shows it: focused when its panel has focus, its
 *  title drawn like every other panel title (icon, tint). */
type SidebarThread = Thread & { agent: PanelAgentState; focused: boolean; titleProps: PanelTitleProps }

/** A question stays listed until it is answered. */
const canDismiss = (thread: SidebarThread): boolean => agentPhase(thread.agent) === 'attention'

/** A card's menu: what helps with an agent that waits. The panel's own menu
 *  (its tab, its sidebar row) has the layout and view items; Rename and Close
 *  are its actions. */
function threadMenuItems(thread: SidebarThread): ContextMenuItem[] {
  const lines = thread.agent.changedLines
  const items: ContextMenuItem[] = [
    ...(lines ? [{ id: 'review', label: `Review Changes (+${lines.additions} −${lines.deletions})` }] : []),
    ...(canDismiss(thread) ? [{ id: 'dismiss', label: 'Dismiss' }] : []),
  ]
  return [
    ...items,
    ...(items.length > 0 ? [{ type: 'separator' as const }] : []),
    { id: 'renamePanel', label: 'Rename…', action: 'renamePanel' },
    { id: 'closePanel', label: 'Close Agent', action: 'closePanel' },
  ]
}

/** One observer per connected workspace: reports its threads to the list, and
 *  which of its agents stopped waiting at their prompt (`onActive`). */
function WorkspaceThreads({ entry, report, onActive }: { entry: WorkspaceEntry; report: (read: Reported<SidebarThread>) => void; onActive: (keys: readonly string[]) => void }) {
  const panels = useDocument(entry.id, (doc) => doc.panels)
  const focusedId = useClientState(entry.id, (state) => state.focusedPanelId)
  const agents = useAgentPanels(entry.id, (states) => states)
  const connected = useConnectionState(clientApp().connections.get(entry.id)).kind === 'connected'
  const titles = usePanelTitles(entry.id)
  const machineName = clientApp().machines.machine(entry.machine)?.name ?? ''
  const read = useMemo((): Reported<SidebarThread> => {
    if (!connected) return { workspaceId: entry.id, threads: [], unreported: 0 }
    const { threads, unreported } = workspaceThreads({ workspaceId: entry.id, workspaceName: entry.name, machineName, panels, agents })
    return { workspaceId: entry.id, unreported, threads: threads.map((thread) => ({ ...thread, agent: agents[thread.panel.id], focused: focusedId === thread.panel.id, titleProps: titles.props(thread.panel) })) }
  }, [connected, panels, agents, entry, machineName, focusedId, titles])
  useEffect(() => { report(read) }, [read, report])
  useEffect(() => () => report({ workspaceId: entry.id, threads: [], unreported: 0 }), [entry.id, report])
  useEffect(() => {
    onActive(Object.entries(agents).filter(([, agent]) => agentPhase(agent) !== 'attention').map(([panelId]) => threadKey(entry.id, panelId)))
  }, [agents, entry.id, onActive])
  return null
}

/** The one warning for every agent whose status does not reach Cate: a
 *  quiet row that opens the agent settings. */
function UnreportedWarning({ unreported }: { unreported: UnreportedAgents }) {
  const agents = unreported.count === 1 ? '1 agent' : `${unreported.count} agents`
  return (
    <Tooltip placement="right" label="Open agent settings">
      <button type="button" data-unreported-agents
        className="mx-1.5 mt-3 flex h-7 w-[calc(100%-12px)] items-center gap-2 rounded-md px-2 text-left text-[13px] text-secondary hover:bg-hover hover:text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-strong"
        onClick={async () => { if (await selectWorkspace(unreported.workspaceId)) useUIStore.getState().openSettings('agents') }}>
        <AlertTriangle size={14} className="shrink-0 text-muted" />
        <span className="min-w-0 flex-1 truncate">{agents} without Cate integration</span>
      </button>
    </Tooltip>
  )
}

/** The threads that wait on the person on top, after the one warning for
 *  agents that report no status, then `children` (the workspace list), and
 *  `footer` always last. Working agents show in the tree, their titles
 *  shimmering. */
export function ThreadList({ entries, open, query = '', children, footer }: { entries: readonly WorkspaceEntry[]; open: readonly string[]; query?: string; children?: ReactNode; footer?: ReactNode }) {
  const selectedWorkspaceId = useUIStore((state) => state.selectedWorkspaceId)
  const [byWorkspace, setByWorkspace] = useState<Record<string, Reported<SidebarThread>>>({})
  const report = useCallback((read: Reported<SidebarThread>) => {
    setByWorkspace((prev) => ({ ...prev, [read.workspaceId]: read }))
  }, [])
  const { threads, unreported } = mergeThreads(entries.filter((e) => open.includes(e.id)).flatMap((e) => byWorkspace[e.id] ?? []))
  const latestThreads = useRef(threads)
  latestThreads.current = threads
  // Dismissed threads stay away until their agent works or asks something
  // again. Only this window knows them.
  const [dismissed, setDismissed] = useState<readonly string[]>([])
  const onActive = useCallback((keys: readonly string[]) => {
    setDismissed((prev) => (prev.some((key) => keys.includes(key)) ? prev.filter((key) => !keys.includes(key)) : prev))
  }, [])
  const [renamingKey, setRenamingKey] = useState<string | null>(null)
  const search = query.trim()
  const listed = threads.filter((thread) => !dismissed.includes(thread.key) && matchesSearch(search, thread.title, thread.workspaceName))
  const attentionCollapsed = useSectionCollapsed('attention')

  const activeMenu = useRef<{ source: HTMLDivElement; controller: AbortController } | null>(null)
  // The menu lives in the window host and would otherwise outlast its card.
  useLayoutEffect(() => {
    const menu = activeMenu.current
    if (menu && !menu.source.isConnected) menu.controller.abort()
  })
  useLayoutEffect(() => () => activeMenu.current?.controller.abort(), [])

  // Hovering a thread peeks its panel (client/host): its tabs, window and
  // workspace show and the canvas glides to it; leaving puts them back, a
  // click keeps them. Leaving waits a moment, so moving to the next row goes
  // straight there instead of starting back.
  const leaveTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const cancelLeave = () => { clearTimeout(leaveTimer.current); leaveTimer.current = undefined }
  const enter = (thread: SidebarThread) => { cancelLeave(); peekPanel(thread.workspaceId, thread.panel.id) }
  const leave = () => { cancelLeave(); leaveTimer.current = setTimeout(() => { leaveTimer.current = undefined; endPeek() }, PEEK_LEAVE_MS) }
  useEffect(() => () => { clearTimeout(leaveTimer.current); endPeek() }, [])
  const reveal = (thread: SidebarThread) => { cancelLeave(); useUIStore.getState().closeOverlay(); return revealPanel(thread.workspaceId, thread.panel.id) }
  const dismiss = (key: string) => {
    // Not one that went to work meanwhile: its next wait shows.
    const now = latestThreads.current.find((thread) => thread.key === key)
    if (now && canDismiss(now)) setDismissed((prev) => [...prev, key])
  }
  const openMenu = async (event: MouseEvent<HTMLDivElement>, thread: SidebarThread) => {
    event.preventDefault()
    event.stopPropagation()
    // The row may go away under the pointer, which then never leaves it.
    cancelLeave()
    endPeek()
    const menu = { source: event.currentTarget, controller: new AbortController() }
    activeMenu.current = menu
    const id = await showContextMenu(threadMenuItems(thread), { signal: menu.controller.signal })
    if (activeMenu.current !== menu) return
    activeMenu.current = null
    if (!menu.source.isConnected) return
    if (id === 'dismiss') {
      dismiss(thread.key)
    } else if (id === 'review') {
      // Where the review goes is picked around the agent's panel.
      if (await reveal(thread)) await showAgentChanges({ workspaceId: thread.workspaceId, panelId: thread.panel.id })
    } else if (id) await runPanelMenuItem(thread.workspaceId, thread.panel.id, id, {
      rename: () => { if (menu.source.isConnected) setRenamingKey(thread.key) },
    })
  }
  const row = (thread: SidebarThread) => (
    <div key={thread.key} onContextMenu={(event) => void openMenu(event, thread)} onMouseEnter={() => enter(thread)} onMouseLeave={leave} className={`group/thread relative mx-2 my-1.5 rounded-lg transition-colors motion-safe:animate-sidebar-view-in ${thread.focused && thread.workspaceId === selectedWorkspaceId ? 'bg-surface-3' : 'bg-surface-2 hover:bg-surface-3 focus-within:bg-surface-3'}`} data-thread={thread.key}>
      <button type="button" className={`block w-full min-w-0 rounded-md py-2.5 pl-2.5 text-left focus-visible:outline-offset-[-2px] ${canDismiss(thread) ? 'pr-8' : 'pr-2.5'}`}
        aria-label={`${thread.title}, ${thread.workspaceName}`}
        onClick={() => void reveal(thread)}>
        <span className="flex min-w-0 text-primary">
          <PanelTitle {...thread.titleProps} iconSize={14} className="gap-2" textClassName="text-[14px] font-medium leading-5">
            {renamingKey === thread.key
              ? <PanelRenameInput workspaceId={thread.workspaceId} record={thread.panel} className="text-[14px] font-medium leading-5" onDone={() => setRenamingKey(null)} />
              : undefined}
          </PanelTitle>
        </span>
        <span className="mt-1 block truncate text-[11px] text-muted">{thread.workspaceName}</span>
      </button>
      {canDismiss(thread) && (
        <IconButton
          label={`Dismiss ${thread.title}`}
          tooltip="Dismiss"
          size={20}
          // The row goes away under the pointer, which then never leaves it.
          onClick={() => { cancelLeave(); endPeek(); dismiss(thread.key) }}
          className="absolute right-1.5 top-2.5 opacity-0 transition-opacity hover:!opacity-100 focus-visible:opacity-100 group-hover/thread:opacity-80"
        >
          <X size={12} />
        </IconButton>
      )}
    </div>
  )
  return (
    <div className="flex flex-col flex-1 min-h-0" aria-label="Threads">
      {entries.filter((e) => open.includes(e.id)).map((entry) => <WorkspaceThreads key={entry.id} entry={entry} report={report} onActive={onActive} />)}
      <div className="flex-1 min-h-0 overflow-y-auto overflow-x-hidden pb-20">
        {/* Content scrolling up fades out under the search field. */}
        <div aria-hidden className="sticky top-0 z-10 -mb-3 h-3 pointer-events-none" style={{ background: 'linear-gradient(to bottom, var(--surface-1), transparent)' }} />
        <div>
        {unreported && <UnreportedWarning unreported={unreported} />}
        {listed.length > 0 && <section aria-label="Needs attention">
          <SidebarGroupHeader id="attention" collapsed={attentionCollapsed} className="px-3 pt-4 pb-1.5 text-xs text-secondary">
            <span className="flex-1">Needs attention</span><span>{listed.length}</span>
          </SidebarGroupHeader>
          {!attentionCollapsed && listed.map(row)}
        </section>}
        {search && listed.length === 0 && <p className="px-3 pt-4 text-xs text-secondary">No matching threads</p>}
        {children}
        {footer}
        </div>
      </div>
    </div>
  )
}
