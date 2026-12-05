// The signed-in GitHub account's open pull requests (authored and review
// requested), with search, filters and "Open in Cate".

import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { ArrowDownUp, ListFilter, CheckCircle2, CircleX, GitPullRequest, Github, Settings2, ExternalLink, RefreshCw, Search } from 'lucide-react'
import { useRuntime } from '../../kernel/rpc'
import { Button, DropdownSelect, IconButton, LoadingState, Spinner, PaletteTextInput, PopoverSurface, useNodePopover } from '../../kernel/interaction'
import { clientUi, errorMessage } from '@kernel/interaction'
import type { PullRequestItem, GitHubLoginState, PullRequestsResult } from '@workspace/repository/contract'

export interface PullRequestsOverviewProps {
  /** The workspace whose runtime's `gh` account lists the pull requests. */
  workspaceId: string
  initialRepository?: string
  /** "Open in Cate": rejects with a message to show. */
  onOpenPullRequest: (pr: PullRequestItem) => Promise<void>
}

const SORT_OPTIONS = [
  { value: 'updated', label: 'Recently updated' },
  { value: 'oldest', label: 'Oldest updated' },
  { value: 'changes', label: 'Most changes' },
]
const FILTER_OPTIONS = [
  { value: 'all', label: 'All open' },
  { value: 'authored', label: 'Authored' },
  { value: 'review', label: 'Review requested' },
  { value: 'draft', label: 'Drafts' },
]
const FIELD_SELECT = 'inline-flex h-8 w-full min-w-0 items-center gap-2 rounded-md border border-subtle bg-surface-2 px-2 text-left text-xs text-primary'

export function PullRequestsOverview({ workspaceId, initialRepository = '', onOpenPullRequest }: PullRequestsOverviewProps) {
  const runtime = useRuntime(workspaceId)
  const [result, setResult] = useState<PullRequestsResult | null>(null)
  const [loading, setLoading] = useState(false)
  const [opening, setOpening] = useState<string | null>(null)
  const openingRef = useRef(false)
  const [openError, setOpenError] = useState<string | null>(null)
  async function openInCate(pr: PullRequestItem) {
    if (openingRef.current) return
    openingRef.current = true
    setOpening(pr.id)
    setOpenError(null)
    try { await onOpenPullRequest(pr) }
    catch (error) { setOpenError(errorMessage(error, 'Could not open pull request.')) }
    finally { openingRef.current = false; setOpening(null) }
  }
  const [query, setQuery] = useState('')
  const [repository, setRepository] = useState(initialRepository)
  useEffect(() => setRepository(initialRepository), [initialRepository])
  const [filter, setFilter] = useState('all')
  const [sort, setSort] = useState('updated')
  const [login, setLogin] = useState<GitHubLoginState>({ status: 'idle' })
  const load = async (refresh = false) => {
    if (!runtime) return
    setLoading(true)
    try { setResult(await runtime.vcs.pullRequests({ refresh })) }
    catch { setResult({ status: 'error', message: 'Could not load pull requests. Restart Cate if it was just updated, then try again.' }) }
    finally { setLoading(false) }
  }
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => { void load() }, [runtime])
  useEffect(() => {
    if (login.status !== 'pending' || !runtime) return
    const timer = setInterval(() => {
      void runtime.vcs.githubLogin({ operation: 'state' }).then((next) => {
        setLogin(next)
        if (next.status === 'complete') void load(true)
      }).catch(() => setLogin({ status: 'error', message: 'Could not check GitHub sign-in. Try again.' }))
    }, 1000)
    return () => clearInterval(timer)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [login.status, runtime])
  const signIn = async () => {
    if (!runtime) return
    setLogin({ status: 'pending' })
    try { setLogin(await runtime.vcs.githubLogin({ operation: 'start' })) }
    catch { setLogin({ status: 'error', message: 'Could not start GitHub sign-in. Try again.' }) }
  }
  const items = result?.status === 'ready' ? result.items : []
  const repositories = [...new Set([...items.map((pr) => pr.repository), ...(initialRepository ? [initialRepository] : [])])].sort()
  const filtered = useMemo(() => items.filter((pr) => {
    const text = `${pr.title} ${pr.repository} ${pr.author} #${pr.number}`.toLowerCase()
    return query.toLowerCase().trim().split(/\s+/).every((term) => text.includes(term)) &&
      (!repository || pr.repository === repository) &&
      (filter === 'all' || filter === pr.involvement || (filter === 'draft' && pr.draft))
  }).sort((a, b) => sort === 'oldest' ? a.updatedAt.localeCompare(b.updatedAt) : sort === 'changes' ?
    b.additions + b.deletions - a.additions - a.deletions : b.updatedAt.localeCompare(a.updatedAt)), [items, query, repository, filter, sort])
  return (
    <section aria-label="Pull requests" className="flex h-full min-h-0 flex-col text-primary">
      <div className="flex min-h-0 flex-1 flex-col">
        <div className="flex flex-wrap items-center gap-2 pb-4">
          <PaletteTextInput icon={<Search size={14} />} aria-label="Search pull requests" placeholder="Search pull requests, repository, or author" value={query} onChange={(e) => setQuery(e.target.value)} containerClassName="min-w-[180px] flex-1" />
          <ToolbarPopover label="Sort" icon={<ArrowDownUp size={14} />}>
            <div className="flex flex-col gap-2 text-xs text-secondary">Sort pull requests
              <DropdownSelect label="Sort pull requests" value={sort} onChange={setSort} options={SORT_OPTIONS} matchTriggerWidth className={FIELD_SELECT} />
            </div>
          </ToolbarPopover>
          <ToolbarPopover label="Filters" icon={<ListFilter size={14} />} active={filter !== 'all' || !!repository}>
            <div className="flex flex-col gap-2 text-xs text-secondary">Show
              <DropdownSelect label="Filter pull requests" value={filter} onChange={setFilter} options={FILTER_OPTIONS} matchTriggerWidth className={FIELD_SELECT} />
            </div>
            <div className="mt-4 flex flex-col gap-2 text-xs text-secondary">Repository
              <DropdownSelect label="Repository" value={repository} onChange={setRepository} searchable={repositories.length > 8} matchTriggerWidth className={FIELD_SELECT}
                options={[{ value: '', label: 'All repositories' }, ...repositories.map((repo) => ({ value: repo, label: repo }))]} />
            </div>
            {(filter !== 'all' || repository) && <Button variant="ghost" size="sm" className="mt-3" onClick={() => { setFilter('all'); setRepository('') }}>Reset filters</Button>}
          </ToolbarPopover>
          <IconButton label="GitHub settings" size={32} onClick={() => clientUi().openSettings('github')}><Settings2 size={14} /></IconButton>
          <IconButton label="Refresh pull requests" size={32} loading={loading} onClick={() => void load(true)} className="border border-subtle"><RefreshCw size={14} /></IconButton>
        </div>
        {openError && <p role="alert" className="mb-3 text-sm text-danger">{openError}</p>}
        {login.status === 'pending' && <div role="status" className="mb-4 rounded-lg border border-subtle p-4 text-sm">
          <Spinner size={14} className="mr-2 align-middle" />{login.code ? <>Enter <strong className="select-all font-mono">{login.code}</strong> on GitHub to finish signing in.</> : 'Starting GitHub sign-in'}
          <div className="mt-3 flex gap-4">
            <button onClick={() => clientUi().openExternal('https://github.com/login/device')} className="text-accent">Open GitHub</button>
            <button onClick={() => void runtime?.vcs.githubLogin({ operation: 'cancel' }).then(setLogin)} className="text-muted">Cancel</button>
          </div>
        </div>}
        {login.status === 'error' && <p role="alert" className="mb-3 text-sm text-muted">{login.message}</p>}
        {!result ? <LoadingState label="Loading pull requests" className="py-12 text-sm" /> : result && result.status !== 'ready' ? (
          <div className="flex flex-1 flex-col items-center justify-center gap-4 text-center">
            <Github size={28} className="text-muted" /><p className="max-w-md text-sm text-muted">{result.message}</p>
            {result.status === 'missing-cli' ? <button onClick={() => clientUi().openExternal('https://cli.github.com/')} className="rounded-lg bg-surface-2 px-4 py-2 text-sm">Get GitHub CLI</button> :
              result.status === 'signed-out' ? <button disabled={login.status === 'pending'} onClick={() => void signIn()} className="rounded-lg bg-surface-2 px-4 py-2 text-sm disabled:opacity-50">Sign in to GitHub</button> : <button onClick={() => void load(true)} className="text-sm text-accent">Retry</button>}
            <p className="max-w-md text-xs text-muted">Cate uses your GitHub CLI account. Signing in also makes that account available to gh in your terminals.</p>
          </div>
        ) : <div className="min-h-0 flex-1 overflow-y-auto">
          {(['authored', 'review'] as const).map((group) => {
            const rows = filtered.filter((pr) => pr.involvement === group)
            if (!rows.length) return null
            return <section key={group} className="mb-5"><h2 className="mb-1 px-3 text-xs font-medium text-muted">{group === 'authored' ? 'Authored' : 'Review requested'}</h2>
              {rows.map((pr) => <div key={pr.id} className="flex w-full items-center gap-3 rounded-md px-2 py-2 text-left hover:bg-hover">
                <GitPullRequest size={16} className="shrink-0 text-muted" />
                <span className="min-w-0 flex-1"><span className="block truncate text-[13px] text-primary">{pr.title}</span><span className="mt-1 block truncate text-[11px] text-muted">#{pr.number} · {pr.repository} · {pr.author}{pr.draft ? ' · Draft' : ''}</span></span>
                <span className="flex shrink-0 items-center gap-2 text-[11px] tabular-nums">
                  {pr.checks === 'SUCCESS' ? <CheckCircle2 size={15} className="text-diff-add" aria-label="Checks passed" /> : pr.checks === 'FAILURE' || pr.checks === 'ERROR' ? <CircleX size={15} className="text-danger" aria-label="Checks failed" /> : null}
                  <span className="text-diff-add">+{pr.additions.toLocaleString()}</span><span className="text-danger">−{pr.deletions.toLocaleString()}</span>
                  <time dateTime={pr.updatedAt} title={new Date(pr.updatedAt).toLocaleString()} className="ml-1 min-w-[54px] text-right text-muted">{relativeDate(pr.updatedAt)}</time>
                </span>
                  <Button size="sm" loading={opening === pr.id} disabled={opening !== null} onClick={() => void openInCate(pr)}>{opening === pr.id ? 'Opening' : 'Open in Cate'}</Button>
                  <IconButton label={`Open pull request #${pr.number} on GitHub`} title="Open pull request on GitHub" onClick={() => clientUi().openExternal(pr.url)}><ExternalLink size={14} /></IconButton>
              </div>)}
            </section>
          })}
          {result?.status === 'ready' && !filtered.length && <p className="py-12 text-center text-sm text-muted">{items.length ? 'No pull requests match your filters.' : 'No open pull requests authored by you or awaiting your review.'}</p>}
          {result?.status === 'ready' && result.truncated && <p className="py-3 text-xs text-muted">Showing up to 100 recently updated pull requests per group. Open GitHub for the full list.</p>}
        </div>}
      </div>
    </section>
  )
}

function relativeDate(value: string): string {
  const days = Math.max(0, Math.floor((Date.now() - new Date(value).getTime()) / 86_400_000))
  return days === 0 ? 'Today' : `${days}d ago`
}

function ToolbarPopover({ label, icon, active, children }: { label: string; icon: ReactNode; active?: boolean; children: ReactNode }) {
  const trigger = useRef<HTMLButtonElement>(null)
  const popover = useNodePopover(trigger, (rect, scale) => ({ left: Math.max(8, Math.min(rect.right - 240 * scale, window.innerWidth - 248 * scale)), gap: 6 }))
  return <>
    <Button ref={trigger} aria-expanded={popover.open} aria-haspopup="dialog" onClick={() => popover.setOpen(!popover.open)} className={active ? 'bg-hover' : ''}>
      {icon}{label}{active && <span aria-label="Filters active" className="h-1.5 w-1.5 rounded-full bg-focus-blue" />}
    </Button>
    {popover.open && <PopoverSurface popoverRef={popover.popoverRef} pos={popover.pos} portalTarget={popover.portalTarget} width={240} className="p-3">
      <div role="dialog" aria-label={label}>{children}</div>
    </PopoverSurface>}
  </>
}
