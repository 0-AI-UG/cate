import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { AlertTriangle } from 'lucide-react'
import { machineName, machineOf, type WorkspaceEntry } from '@client/workspaces'
import { matchesSearch } from '@kernel/interaction/contract'
import { ThreadWatch, mergeThreads, type Thread, type UnreportedAgents, type WorkspaceThreads as Reported } from '@services/agents/client'
import { useClientState, useDocument } from '../../client/document'
import { Tooltip } from '../../kernel/interaction'
import { useConnectionState } from '../../client/connections'
import { useAgentPanels } from '../../services/agents'
import { useCanvasUi } from '../../client/layout/canvas'
import { clientApp } from '../app'
import { revealPanel, selectWorkspace } from '../navigation'
import { peekPanel } from '@client/host'
import { PanelTitle, usePanelTitles, type PanelTitleProps } from '../../client/host'
import { useTerminalStatuses } from '../state/statusStore'
import { useUIStore } from '../state/uiStore'
import { SidebarGroupHeader, useSectionCollapsed } from './SidebarGroupHeader'

/** A thread as the sidebar shows it: focused when its panel has focus, its
 *  title drawn like every other panel title (icon, tint). */
type SidebarThread = Thread & { focused: boolean; titleProps: PanelTitleProps }

/** One observer per connected workspace. It stays mounted in the workspace list,
 *  so command completions are seen while the thread list is hidden. */
function WorkspaceThreads({ entry, report }: { entry: WorkspaceEntry; report: (read: Reported<SidebarThread>) => void }) {
  const panels = useDocument(entry.id, (doc) => doc.panels)
  const focusedId = useClientState(entry.id, (state) => state.focusedPanelId)
  const agents = useAgentPanels(entry.id, (states) => states)
  const terminals = useTerminalStatuses(entry.id)
  const connected = useConnectionState(clientApp().connections.get(entry.id)).kind === 'connected'
  const titles = usePanelTitles(entry.id)
  const watched = useRef(new ThreadWatch())
  const read = useMemo((): Reported<SidebarThread> => {
    if (!connected) { watched.current.reset(); return { workspaceId: entry.id, threads: [], unreported: 0 } }
    const { threads, unreported } = watched.current.read({ workspaceId: entry.id, workspaceName: entry.name, machineName: machineName(machineOf(entry)), panels, agents, terminals })
    return { workspaceId: entry.id, unreported, threads: threads.map((thread) => ({ ...thread, focused: focusedId === thread.panel.id, titleProps: titles.props(thread.panel) })) }
  }, [connected, panels, agents, terminals, entry, focusedId, titles])
  useEffect(() => { report(read) }, [read, report])
  useEffect(() => () => report({ workspaceId: entry.id, threads: [], unreported: 0 }), [entry.id, report])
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
  const search = query.trim()
  const listed = threads.filter((thread) => matchesSearch(search, thread.title, thread.workspaceName))
  const attentionCollapsed = useSectionCollapsed('attention')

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
    <div key={thread.key} onMouseEnter={() => peek(thread)} onMouseLeave={() => peek(null)} className={`mx-2 my-1.5 rounded-lg transition-colors motion-safe:animate-sidebar-view-in ${thread.focused && thread.workspaceId === selectedWorkspaceId ? 'bg-surface-3' : 'bg-surface-2 hover:bg-surface-3 focus-within:bg-surface-3'}`} data-thread={thread.key}>
      <button type="button" className="block w-full min-w-0 rounded-md px-2.5 py-2.5 text-left focus-visible:outline-offset-[-2px]"
        aria-label={`${thread.title}, ${thread.workspaceName}`}
        onClick={() => { peekToken.current++; undoPeek.current = null; useCanvasUi.getState().setPeekedPanel(null, true); useUIStore.getState().closeOverlay(); void revealPanel(thread.workspaceId, thread.panel.id) }}>
        <span className="flex min-w-0 text-primary">
          <PanelTitle {...thread.titleProps} iconSize={14} className="gap-2" textClassName="text-[14px] font-medium leading-5" />
        </span>
        <span className="mt-1 block truncate text-[11px] text-muted">{thread.workspaceName}</span>
      </button>
    </div>
  )
  return (
    <div className="flex flex-col flex-1 min-h-0" aria-label="Threads">
      {entries.filter((e) => open.includes(e.id)).map((entry) => <WorkspaceThreads key={entry.id} entry={entry} report={report} />)}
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
