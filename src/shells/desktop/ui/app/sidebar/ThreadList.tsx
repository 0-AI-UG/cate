import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { CircleHelp, Laptop, Terminal } from 'lucide-react'
import { machineOf, type WorkspaceEntry } from '@client/workspaces'
import { ThreadWatch, agentPanelTitle, groupThreads, threadActivityText, watchAgentChat } from '@services/agents/client'
import { useClientState, useDocument } from '../../client/document'
import { Spinner, Tooltip } from '../../kernel/interaction'
import { useConnectionState } from '../../client/connections'
import { AgentMark, useAgentPanels } from '../../services/agents'
import { useCanvasUi } from '../../client/layout/canvas'
import { clientApp } from '../app'
import { revealPanel, selectWorkspace } from '../navigation'
import { peekPanel } from '@client/host'
import { useTerminalStatuses } from '../state/statusStore'
import { useUIStore } from '../state/uiStore'
import { threadKey, type SidebarThread } from './threadActivity'
import { ProjectBadge } from './ProjectBadge'
import { matchesSearch } from './search'

function ThreadDetails({ thread }: { thread: SidebarThread }) {
  return (
    <div className="min-w-[180px] max-w-[260px] space-y-2 px-1.5 py-2 text-xs">
      <p className="font-medium leading-5 text-primary">{thread.title}</p>
      <div className="flex items-center gap-2 text-secondary"><ProjectBadge name={thread.workspaceName} /><span className="truncate">{thread.workspaceName}</span></div>
      <div className="flex items-center gap-2 text-secondary"><Laptop size={16} /><span>{thread.machineName}</span></div>
      <div className="flex items-center gap-2 text-secondary">{thread.agentId ? <AgentMark agent={thread.agentId} size={16} /> : <Terminal size={16} />}<span>{thread.agentName || 'Terminal'}</span></div>
    </div>
  )
}

/** Observe only visible running cards, and release the conversation as soon
 *  as the turn ends. The title stays the CLI's saved session title. */
function ThreadActivity({ thread, visible }: { thread: SidebarThread; visible: boolean }) {
  const [activity, setActivity] = useState<string | null>(null)
  useEffect(() => {
    setActivity(null)
    if (!visible || !thread.agentId || thread.phase !== 'running') return
    const chat = watchAgentChat(thread.workspaceId, thread.panel.id)
    const update = () => setActivity(threadActivityText(chat.get()))
    const off = chat.subscribe(update)
    update()
    return () => { off(); chat.release() }
  }, [visible, thread.workspaceId, thread.panel.id, thread.agentId, thread.phase])
  if (thread.phase !== 'running' || !activity) return <span className="sr-only">{thread.label}</span>
  return <span className="mt-0.5 block truncate text-[11px] text-secondary" title={activity}>{activity}</span>
}

/** One observer per connected workspace. It stays mounted in Projects view,
 *  so command completions are seen while the thread list is hidden. */
function WorkspaceThreads({ entry, report }: { entry: WorkspaceEntry; report: (id: string, threads: SidebarThread[]) => void }) {
  const panels = useDocument(entry.id, (doc) => doc.panels)
  const focusedId = useClientState(entry.id, (state) => state.focusedPanelId)
  const agents = useAgentPanels(entry.id, (states) => states)
  const terminals = useTerminalStatuses(entry.id)
  const connected = useConnectionState(clientApp().connections.get(entry.id)).kind === 'connected'
  const watched = useRef(new ThreadWatch())
  const threads = useMemo(() => {
    if (!connected) { watched.current.reset(); return [] }
    const byPanel = new Map(Object.values(terminals).map((t) => [t.panelId, t]))
    const machine = machineOf(entry)
    const machineName = machine.kind === 'this' ? 'This device' : machine.label ?? 'Remote device'
    return Object.values(panels).flatMap((panel): SidebarThread[] => {
      const terminal = byPanel.get(panel.id)
      const agent = agents[panel.id]
      const activity = watched.current.activity(panel.id, agent, terminal)
      if (!activity) return []
      return [{ ...activity, key: threadKey(entry.id, panel.id), workspaceId: entry.id, workspaceName: entry.name,
        panel, focused: focusedId === panel.id, title: agentPanelTitle(panel.title, agent), agentId: agent?.agentId ?? null,
        agentName: agent?.agentName, machineName }]
    })
  }, [connected, panels, agents, terminals, entry.id, entry.name, focusedId])
  useEffect(() => { report(entry.id, threads) }, [entry.id, threads, report])
  useEffect(() => () => report(entry.id, []), [entry.id, report])
  return null
}

/** The attention-ordered threads on top, then `children` (the project tree),
 *  the working threads, and `footer` always last. */
export function ThreadList({ entries, open, query = '', children, footer }: { entries: readonly WorkspaceEntry[]; open: readonly string[]; query?: string; children?: ReactNode; footer?: ReactNode }) {
  const selectedWorkspaceId = useUIStore((state) => state.selectedWorkspaceId)
  const [byWorkspace, setByWorkspace] = useState<Record<string, SidebarThread[]>>({})
  const report = useCallback((id: string, threads: SidebarThread[]) => {
    setByWorkspace((prev) => ({ ...prev, [id]: threads }))
  }, [])
  const threads = entries.filter((e) => open.includes(e.id)).flatMap((e) => byWorkspace[e.id] ?? [])
  const search = query.trim()
  const filtered = threads.filter((thread) => matchesSearch(search, thread.title, thread.workspaceName, thread.label))
  const { blocked, attention: ready, working, unknown } = groupThreads(filtered)

  // Hovering a thread lights its panel up on the canvas. A thread of another
  // workspace shows that workspace meanwhile. A hidden tab is switched to and a
  // separate window raised; the tabs, the view and the workspace all go back on
  // leave (a click commits instead).
  const undoPeek = useRef<(() => void) | null>(null)
  const peekToken = useRef(0)
  const peek = (thread: SidebarThread | null) => {
    const token = ++peekToken.current
    undoPeek.current?.()
    undoPeek.current = null
    useCanvasUi.getState().setPeekedPanel(null)
    if (!thread) return
    const show = (): (() => void) | null => {
      useCanvasUi.getState().setPeekedPanel(thread.panel.id)
      return peekPanel(thread.workspaceId, thread.panel.id)
    }
    const shown = useUIStore.getState().selectedWorkspaceId
    if (thread.workspaceId === shown) {
      const undoTabs = show()
      undoPeek.current = () => { undoTabs?.() }
      return
    }
    let undoTabs: (() => void) | null = null
    undoPeek.current = () => {
      undoTabs?.()
      if (shown) void selectWorkspace(shown)
    }
    void selectWorkspace(thread.workspaceId).then((ok) => {
      if (ok && peekToken.current === token) undoTabs = show()
    })
  }
  useEffect(() => () => { undoPeek.current?.(); useCanvasUi.getState().setPeekedPanel(null) }, [])
  const row = (thread: SidebarThread) => (
    <Tooltip key={thread.key} placement="right" label={`${thread.title}, ${thread.workspaceName}, ${thread.label}`} content={
      <ThreadDetails thread={thread} />
    }>
      <div onMouseEnter={() => peek(thread)} onMouseLeave={() => peek(null)} className={`mx-2 my-1.5 rounded-lg transition-colors ${thread.focused && thread.workspaceId === selectedWorkspaceId ? 'bg-surface-3' : 'bg-surface-2 hover:bg-surface-3 focus-within:bg-surface-3'}`} data-thread-phase={thread.phase}>
        <button type="button" className="block w-full min-w-0 rounded-md px-2.5 py-2.5 text-left focus-visible:outline-offset-[-2px]"
          aria-label={`${thread.title}, ${thread.workspaceName}: ${thread.label}`}
          onClick={() => { peekToken.current++; undoPeek.current = null; useCanvasUi.getState().setPeekedPanel(null, true); useUIStore.getState().closeOverlay(); void revealPanel(thread.workspaceId, thread.panel.id) }}>
          <span className="flex items-center gap-2">
            <span className="min-w-0 flex-1 truncate text-[14px] font-medium leading-5 text-primary">{thread.title}</span>
            <span className="shrink-0 text-secondary opacity-70">{thread.agentId ? <AgentMark agent={thread.agentId} size={14} /> : <Terminal size={14} />}</span>
          </span>
          <span className="mt-1 flex min-w-0 items-center gap-1.5">
            <span className="min-w-0 flex-1 truncate text-[11px] text-muted">{thread.workspaceName}</span>
            <span className={`flex shrink-0 items-center gap-1 text-[11px] ${thread.phase === 'running' ? 'text-blue-400' : thread.phase === 'blocked' ? 'text-amber-400' : 'text-secondary'}`}>
              {thread.phase === 'running' && <><Spinner size={11} /><span>Working</span></>}
              {thread.phase === 'blocked' && <><CircleHelp size={12} /><span>Needs you</span></>}
              {thread.phase === 'unknown' && <span>{thread.label}</span>}
            </span>
          </span>
          <ThreadActivity thread={thread} visible />
        </button>
        {thread.hooks === 'off' && (
          <Tooltip label="Enable agent hooks in workspace settings; relaunch the agent to apply">
            <button type="button" aria-label={`Enable status for ${thread.title}`}
              className="block px-2.5 pb-2 text-[11px] text-secondary hover:text-primary underline underline-offset-2"
              onClick={async () => { if (await selectWorkspace(thread.workspaceId)) useUIStore.getState().openSettings('agents') }}>
              Enable status tracking
            </button>
          </Tooltip>
        )}
        {thread.hooks === 'needsApproval' && (
          <p className="px-2.5 pb-2 text-[11px] text-secondary">Open /hooks in Codex to review and trust Cate’s hooks.</p>
        )}
      </div>
    </Tooltip>
  )
  return (
    <div className="flex flex-col flex-1 min-h-0" aria-label="Threads">
      {entries.filter((e) => open.includes(e.id)).map((entry) => <WorkspaceThreads key={entry.id} entry={entry} report={report} />)}
      <div className="flex-1 min-h-0 overflow-y-auto overflow-x-hidden pb-20">
        {/* Content scrolling up fades out under the search field. */}
        <div aria-hidden className="sticky top-0 z-10 -mb-3 h-3 pointer-events-none" style={{ background: 'linear-gradient(to bottom, var(--surface-1), transparent)' }} />
        <div>
        {blocked.length > 0 && <section aria-label="Needs your response">
          <div className="px-3 pt-4 pb-1.5 flex justify-between text-xs text-amber-400"><span>Needs your response</span><span>{blocked.length}</span></div>
          {blocked.map(row)}
        </section>}
        {ready.length > 0 && <section aria-label="Needs attention">
          <div className="px-3 pt-4 pb-1.5 flex justify-between text-xs text-secondary"><span>Needs attention</span><span>{ready.length}</span></div>
          {ready.map(row)}
        </section>}
        {unknown.length > 0 && <section aria-label="Check status">
          <div className="px-3 pt-4 pb-1.5 flex justify-between text-xs text-secondary"><span>Check status</span><span>{unknown.length}</span></div>
          {unknown.map(row)}
        </section>}
        {search && filtered.length === 0 && <p className="px-3 pt-4 text-xs text-secondary">No matching threads</p>}
        {children}
        {working.length > 0 && <section aria-label="In progress">
          <div className="px-3 pt-4 pb-1.5 flex justify-between text-xs text-muted"><span>Working</span><span>{working.length}</span></div>
          {working.map(row)}
        </section>}
        {footer}
        </div>
      </div>
    </div>
  )
}
