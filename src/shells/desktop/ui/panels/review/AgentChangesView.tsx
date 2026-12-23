import { useMemo, useRef, useState } from 'react'
import { Crosshair, GitCompareArrows, Search, X } from 'lucide-react'
import { LoadingState, MenuButton, MoreIcon, Tooltip } from '../../kernel/interaction'
import { clientUi, errorMessage } from '@kernel/interaction'
import { useDocument } from '../../client/document'
import type { AgentId } from '@services/agents/contract'
import { findArea, type PanelRecord } from '@workspace/document/contract'
import type { ReviewSnapshot } from '@panels/review/contract'
import { agentHostType, hostsAgent, pickPanelPlace, revealPanel } from '@client/host'
import { PanelTitle, usePanelTitles } from '../../client/host'
import { pickReviewTerminal } from './parts/pickTerminal'
import { ReviewToolbar } from './ReviewToolbar'
import { ReviewAgentButton, ReviewSearch, ToolbarButton } from './ReviewControls'
import { ReviewTree } from './ReviewTree'
import { closedTerminalDecoration, sourcePanelId, terminalTitle, useAgentPicker, useReviewView, type ReviewSend, type ReviewTerminal } from './useReview'


const sameRecords = (a: PanelRecord[], b: PanelRecord[]) => a.length === b.length && a.every((item, index) => item === b[index])
const countLabel = (count: number, one: string, many: string) => `${count.toLocaleString()} ${count === 1 ? one : many}`
const scopeChipClass = 'flex h-[var(--ctl-h)] min-w-0 max-w-full items-center rounded-[var(--node-tab-radius,6px)] border border-subtle bg-surface-2 text-xs text-secondary'

function RecordedReviewButton({ workspaceId, panelId, send, disabled, busy }: {
  workspaceId: string
  panelId: string
  send: ReviewSend
  disabled: boolean
  busy: boolean
}) {
  const picker = useAgentPicker(workspaceId)
  const [starting, setStarting] = useState(false)
  const launch = async (agentId: AgentId) => {
    const place = await pickReviewTerminal(workspaceId, panelId)
    if (!place) return
    setStarting(true)
    try {
      if (!await send({ kind: 'reviewWithAgent', agentId, ...place })) return
      picker.close()
      if ('terminalPanelId' in place) void revealPanel(workspaceId, place.terminalPanelId)
    } catch (cause) { clientUi().showError(errorMessage(cause, 'Could not start review')) }
    finally { setStarting(false) }
  }
  return <ReviewAgentButton
    label="Review with…"
    disabled={disabled || busy || starting}
    busy={busy || starting}
    open={picker.open}
    choices={picker.choices}
    onOpenChange={(open) => (open ? picker.show() : picker.close())}
    onPick={(agentId) => void launch(agentId)}
  />
}

export default function AgentChangesView({ workspaceId, panelId, snapshot, send }: {
  workspaceId: string
  panelId: string
  snapshot: ReviewSnapshot
  send: ReviewSend
}) {
  const { review, recorded, loading: refreshing, agentBusy, error: sessionError } = snapshot
  const titles = usePanelTitles(workspaceId)
  const panels = useDocument(workspaceId, (doc) => Object.values(doc.panels), sameRecords)
  const scope = review.agentChanges ?? {}
  const [pending, setPending] = useState(false)
  const loading = recorded.loading || refreshing || pending
  const error = sessionError ?? recorded.error
  const root = useRef<HTMLDivElement>(null)
  const [searchOpen, setSearchOpen] = useState(false)
  const setPanelScope = async (panelId: string | null) => {
    setPending(true)
    try { await send({ kind: 'updateFilter', patch: { panelId, sessionId: null, turnId: null, areaId: null } }) }
    catch (cause) { clientUi().showError(errorMessage(cause, 'Could not update the review scope')) }
    finally { setPending(false) }
  }
  const selectPanel = async () => {
    const panelType = agentHostType()
    const place = panelType ? await pickPanelPlace({ workspaceId, panelType, availability: 'existing', sourcePanelId: panelId }) : null
    if (place?.kind === 'existing') await setPanelScope(place.panelId)
  }
  const view = useReviewView(workspaceId, panelId, snapshot)
  const { display, expanded, updateDisplay, fileFilter } = view
  const query = fileFilter.trim().toLowerCase()
  const terminals = useMemo(() => {
    const entries = new Map<string, ReviewTerminal>(recorded.panels.map(({ id, title }, index) => [id, { title, index }]))
    for (const panel of panels) if (hostsAgent(panel.type)) {
      entries.set(panel.id, { title: titles.label(panel), index: entries.get(panel.id)?.index ?? Infinity, panel })
    }
    return entries
  }, [recorded.panels, panels, titles])
  const files = useMemo(() => query ? recorded.files.filter((file) => file.path.toLowerCase().includes(query)
    || file.oldPath?.toLowerCase().includes(query)
    || terminalTitle(file, sourcePanelId(file, scope.panelId), terminals).toLowerCase().includes(query)) : recorded.files,
  [recorded.files, query, scope.panelId, terminals])
  const areaTitle = useDocument(workspaceId, (doc) => scope.areaId ? findArea(doc, scope.areaId)?.area.title ?? 'Removed area' : null)
  const scopeLabel = scope.turnId ? 'This turn' : scope.sessionId ? 'This conversation'
    : scope.panelId ? terminals.get(scope.panelId)?.title ?? 'This terminal' : areaTitle ? `Area: ${areaTitle}` : null
  const panelScope = !scope.sessionId && !scope.turnId ? scope.panelId : undefined
  const scopedPanel = scope.panelId ? terminals.get(scope.panelId)?.panel : undefined
  const scopedAgent = panelScope ? recorded.files.find((file) => file.panelIds.includes(panelScope))?.agentId : undefined
  const scopeTitle = panelScope && scopeLabel
    ? <PanelTitle {...(scopedPanel ? titles.props(scopedPanel) : { record: { type: agentHostType() ?? '', title: scopeLabel },
      decoration: scopedAgent ? closedTerminalDecoration(scopedAgent) : undefined })} iconSize={13} />
    : <span className="truncate">{scopeLabel}</span>
  const summary = useMemo(() => {
    const paths = new Set<string>()
    const sources = new Set<string>()
    for (const file of files) {
      paths.add(file.path)
      const id = sourcePanelId(file)
      if (id) sources.add(id)
    }
    return { paths: paths.size, sources: sources.size }
  }, [files])
  const searching = searchOpen || !!fileFilter
  const closeSearch = () => {
    view.setFileFilter('')
    setSearchOpen(false)
  }
  const pickOption = (choice: string) => {
    if (choice === 'collapse') view.collapseAll()
    else if (choice === 'split' || choice === 'wordDiff' || choice === 'wrap') updateDisplay({ [choice]: !display[choice] })
  }
  return <div className="flex w-full min-w-0 h-full min-h-0 flex-col overflow-hidden bg-surface-0 text-primary">
    <ReviewToolbar busy={loading}
      scope={scopeLabel ? <div className={`${scopeChipClass} pl-1.5 pr-0.5`}>
        {scopedPanel ? <Tooltip label={`Go to ${titles.label(scopedPanel)}`}>
          <button type="button" data-review-scope-label aria-label={`Go to ${titles.label(scopedPanel)}`}
            onClick={() => void revealPanel(workspaceId, scopedPanel.id)}
            className="flex h-5 min-w-0 items-center rounded px-0.5 text-left hover:text-primary">{scopeTitle}</button>
        </Tooltip> : <span data-review-scope-label title={scopeLabel} className="flex min-w-0 items-center px-0.5">{scopeTitle}</span>}
        <Tooltip label="Show all recorded edits">
          <button type="button" aria-label={`Clear review scope: ${scopeLabel}`} disabled={pending}
            onClick={() => void setPanelScope(null)}
            className="flex size-5 shrink-0 items-center justify-center rounded text-muted hover:bg-hover hover:text-primary disabled:opacity-40">
            <X size={12} aria-hidden="true" />
          </button>
        </Tooltip>
      </div> : <Tooltip label="Select source panel on canvas">
        <button type="button" aria-label="Select source panel on canvas" disabled={loading || !panels.some((panel) => hostsAgent(panel.type))}
          onClick={() => void selectPanel()}
          className={`${scopeChipClass} gap-1.5 px-2 hover:bg-hover hover:text-primary disabled:opacity-40 disabled:hover:bg-surface-2`}>
          <Crosshair size={13} aria-hidden="true" className="shrink-0 text-muted" />
          <span data-review-scope-label className="truncate">All terminals</span>
        </button>
      </Tooltip>}
      center={searching
        ? <ReviewSearch value={fileFilter} autoFocus={searchOpen} onChange={view.setFileFilter} onClose={closeSearch} />
        : null}
      actions={<>
        {!searching && !loading && <div className="flex min-w-0 items-center gap-2 truncate pr-1 text-xs tabular-nums text-muted" data-review-summary>
          {[
            !scope.panelId && { key: 'terminals', text: countLabel(summary.sources, 'terminal', 'terminals'), detail: true },
            { key: 'files', text: countLabel(summary.paths, 'file', 'files'), detail: false },
            { key: 'edits', text: countLabel(files.length, 'edit', 'edits'), detail: true },
          ].filter((part) => !!part).map((part, index) => <span key={part.key} className={part.detail ? 'review-summary-detail' : undefined}>
            {index ? ' ' : ''}{part.text}
          </span>)}
        </div>}
        {!searching && <ToolbarButton label="Search files and terminals" onClick={() => setSearchOpen(true)}><Search size={14} /></ToolbarButton>}
        <RecordedReviewButton workspaceId={workspaceId} panelId={panelId} send={send} busy={agentBusy} disabled={!recorded.files.length} />
        <MenuButton label="More review options" onPick={pickOption}
          className="w-[var(--ctl-h)] h-[var(--ctl-h)] shrink-0 rounded-[var(--node-tab-radius,6px)] flex items-center justify-center transition-colors text-muted hover:text-primary hover:bg-hover"
          openClassName="bg-hover-strong text-primary"
          entries={[
            { id: 'split', label: 'Side-by-side diff', checked: display.split },
            { id: 'wordDiff', label: 'Word differences', checked: display.wordDiff },
            { id: 'wrap', label: 'Wrap lines', checked: display.wrap },
            { type: 'separator' },
            { id: 'collapse', label: 'Collapse all files', enabled: expanded.size > 0 },
          ]}><MoreIcon size={16} /></MenuButton>
      </>}
    />
    {loading && files.length > 0 && <div role="status" className="flex shrink-0 items-center gap-2 px-2 py-1 text-xs text-muted">Loading agent changes</div>}
    {pending && !files.length && <LoadingState label="Loading agent changes" className="p-4 text-xs" />}
    {error && <p role="alert" className="px-3 py-2 text-xs text-danger">{error} <button type="button" disabled={loading} className="underline disabled:opacity-30" onClick={() => void send({ kind: 'refresh' })}>Retry</button></p>}
    <div ref={root} data-review-scroll className="relative min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto">
      {loading && !pending && !files.length && <LoadingState label="Loading recorded changes" className="h-full p-4 text-xs" />}
      {!loading && !error && !files.length && <div data-review-empty role="status" className="flex h-full w-full items-center justify-center px-6 py-8 text-center">
        <div data-review-empty-content className="max-w-sm">
          <GitCompareArrows size={28} className="mx-auto mb-3 text-muted" />
          <p className="text-sm font-medium text-secondary">{query || scopeLabel ? 'No matching changes' : 'No recorded changes yet'}</p>
          <p className="mt-2 text-xs leading-relaxed text-muted">{query ? 'Try another file path or terminal name.'
            : scopeLabel ? 'Clear the review scope to see all recorded edits.' : 'Recorded agent edits will appear here.'}</p>
        </div>
      </div>}

      {!pending && files.length > 0 && <ReviewTree key={review.repoPath} workspaceId={workspaceId} scrollRef={root}
        files={files} source={scope.panelId} terminals={terminals} titles={titles} view={view} send={send} />}
    </div>
  </div>
}
