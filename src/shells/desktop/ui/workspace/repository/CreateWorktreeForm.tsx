// The canvas worktree menu's "New worktree" form: three ways in, each named
// for what it does. "New branch" names a branch and picks what it starts from
// (the base, `origin/main`, by default); "Existing branch" checks out a
// branch as it is; "Pull request" checks out a PR. Branches and PRs that
// already have a worktree are listed but disabled, with where they are.
// Presentational: it reports the choice through onSubmit / onOpenBranch /
// onCheckoutPr; useParallelWork does the work.

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useRuntime } from '../../kernel/rpc'
import { errorMessage } from '@kernel/interaction'
import { MenuList, Spinner, Tooltip, type MenuEntry } from '../../kernel/interaction'
import { toBranchName, type JoinedWorktree, type PrSummary } from '@workspace/repository/contract'
import { GitBranch, GitPullRequest, RefreshCw, Search, X } from 'lucide-react'
import { ChevronDown as CaretDown } from 'lucide-react'

export type PrListItem = PrSummary

type Mode = 'new' | 'existing' | 'pr'
const MODES: ReadonlyArray<readonly [Mode, string]> = [['new', 'New branch'], ['existing', 'Existing'], ['pr', 'Pull request']]

interface Branch { name: string; isRemote: boolean }

/** `remotes/origin/x` → `origin/x`; local names unchanged. */
const shortName = (name: string) => name.replace(/^remotes\//, '')

export const CreateWorktreeForm: React.FC<{
  onSubmit: (name: string, baseRef?: string) => Promise<void>
  onOpenBranch: (branch: string) => Promise<void>
  onCheckoutPr: (pr: PrListItem) => Promise<void>
  onCancel: () => void
  /** What a new branch starts from unless another is picked. */
  defaultBaseBranch: string
  workspaceId: string
  /** The repository whose branches and pull requests the lists show. */
  rootPath: string
  /** The live checkouts, to mark branches and PRs that already have one. */
  worktrees: readonly JoinedWorktree[]
}> = ({ onSubmit, onOpenBranch, onCheckoutPr, onCancel, defaultBaseBranch, workspaceId, rootPath, worktrees }) => {
  const [mode, setMode] = useState<Mode>('new')
  const [name, setName] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [baseRef, setBaseRef] = useState('')
  const [branches, setBranches] = useState<Branch[]>([])
  const [prs, setPrs] = useState<PrListItem[]>([])
  const [pickerOpen, setPickerOpen] = useState(false)
  const [filter, setFilter] = useState('')
  const [refreshing, setRefreshing] = useState(false)
  const [optionsLoading, setOptionsLoading] = useState(true)
  const [optionsError, setOptionsError] = useState<string | null>(null)
  const busyRef = useRef(false)
  const inputRef = useRef<HTMLInputElement>(null)
  const filterRef = useRef<HTMLInputElement>(null)
  const runtime = useRuntime(workspaceId)

  useEffect(() => {
    if (mode === 'new') inputRef.current?.focus()
    else filterRef.current?.focus()
  }, [mode])

  const loadOptions = useCallback(async () => {
    if (!runtime) return
    setOptionsLoading(true)
    setOptionsError(null)
    try {
      const [list, result] = await Promise.all([
        runtime.vcs.prList({ cwd: rootPath }),
        runtime.vcs.branchList({ cwd: rootPath }),
      ])
      setPrs(list)
      setBranches(result.branches.filter((b) => !b.name.includes('/HEAD')).map((b) => ({ name: b.name, isRemote: b.isRemote })))
    } catch (err) {
      setOptionsError(errorMessage(err, 'Could not load branches and pull requests.'))
    } finally {
      setOptionsLoading(false)
    }
  }, [runtime, rootPath])

  useEffect(() => { void loadOptions().catch(() => {}) }, [loadOptions])

  const refreshOptions = useCallback(async () => {
    if (refreshing || !runtime) return
    setRefreshing(true)
    setError(null)
    try {
      await runtime.vcs.fetch({ cwd: rootPath })
      await loadOptions()
    } catch (err: unknown) {
      setError(errorMessage(err, 'Couldn’t refresh branches and pull requests.'))
    } finally {
      setRefreshing(false)
    }
  }, [loadOptions, refreshing, runtime, rootPath])

  const base = baseRef || defaultBaseBranch || 'HEAD'
  const branchName = toBranchName(name)

  // Where each branch is already checked out, by its local name.
  const checkedOut = useMemo(() => {
    const out = new Map<string, string>()
    for (const wt of worktrees) if (wt.branch) out.set(wt.branch, wt.isPrimary ? 'base checkout' : wt.label || wt.branch)
    return out
  }, [worktrees])

  const q = filter.toLowerCase()
  const matching = q ? branches.filter((b) => shortName(b.name).toLowerCase().includes(q)) : branches
  // A remote branch with a local one of the same name is the same branch.
  const localNames = new Set(branches.filter((b) => !b.isRemote).map((b) => b.name))
  const openable = matching.filter((b) => !b.isRemote || !localNames.has(shortName(b.name).replace(/^[^/]+\//, '')))

  const heading = (key: string, text: string): MenuEntry => ({ type: 'custom', key, node: <div className="px-2 pt-1.5 pb-0.5 text-[11px] text-muted select-none">{text}</div> })
  const loadingEntries = !runtime || optionsLoading || !!optionsError

  // "New branch": what it starts from.
  const baseEntries: MenuEntry[] = loadingEntries ? [] : [
    ...(matching.some((b) => b.isRemote) ? [heading('remote', 'Remote'), ...matching.filter((b) => b.isRemote).map((b): MenuEntry => ({ id: `base:${shortName(b.name)}`, label: shortName(b.name), checked: shortName(b.name) === base }))] : []),
    ...(matching.some((b) => !b.isRemote) ? [heading('local', 'Local'), ...matching.filter((b) => !b.isRemote).map((b): MenuEntry => ({ id: `base:${b.name}`, label: b.name, checked: b.name === base }))] : []),
  ]
  // "Existing": a branch itself.
  const branchEntries: MenuEntry[] = loadingEntries ? [] : openable.map((b): MenuEntry => {
    const local = b.isRemote ? shortName(b.name).replace(/^[^/]+\//, '') : b.name
    const where = checkedOut.get(local)
    const pr = prs.find((p) => !p.isFork && p.headRefName === local)
    return {
      id: `branch:${shortName(b.name)}`,
      label: shortName(b.name),
      enabled: !where,
      icon: <GitBranch size={11} className="flex-shrink-0 opacity-50" />,
      // The muted text at the row's end: where it is checked out, or its PR.
      accelerator: where ? `in ${where}` : pr ? `#${pr.number}` : undefined,
    }
  })
  // "Pull request".
  const prEntries: MenuEntry[] = loadingEntries ? [] : prs
    .filter((p) => !q || `#${p.number} ${p.title} ${p.headRefName} ${p.author}`.toLowerCase().includes(q))
    .map((p): MenuEntry => {
      const open = worktrees.find((wt) => wt.prNumber === p.number || (!p.isFork && wt.branch === p.headRefName))
      return {
        id: `pr:${p.number}`,
        label: `#${p.number} ${p.title}`,
        enabled: !open,
        icon: <GitPullRequest size={11} className="flex-shrink-0 opacity-50" />,
        accelerator: open ? `in ${open.isPrimary ? 'base checkout' : open.label || open.branch}` : p.isFork ? p.author : undefined,
      }
    })

  const run = useCallback(async (work: () => Promise<void>, failure: string) => {
    if (busyRef.current) return
    busyRef.current = true
    setBusy(true)
    setError(null)
    try {
      await work()
    } catch (err: unknown) {
      setError(errorMessage(err, failure))
    } finally {
      busyRef.current = false
      setBusy(false)
    }
  }, [])

  const create = () => {
    if (!branchName) return
    void run(() => onSubmit(name.trim(), baseRef || defaultBaseBranch || undefined), 'Couldn’t create that worktree.')
  }
  const pick = (id: string) => {
    if (id.startsWith('base:')) { setBaseRef(id.slice('base:'.length)); setPickerOpen(false); setFilter('') }
    else if (id.startsWith('branch:')) void run(() => onOpenBranch(id.slice('branch:'.length)), 'Couldn’t open that branch.')
    else if (id.startsWith('pr:')) {
      const pr = prs.find((p) => `pr:${p.number}` === id)
      if (pr) void run(() => onCheckoutPr(pr), 'Couldn’t check out that pull request.')
    }
  }

  const list = (entries: MenuEntry[], label: string, placeholder: string) => (
    <div className="flex flex-col border border-subtle rounded-md overflow-hidden" onKeyDown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); if (mode === 'new') setPickerOpen(false); else onCancel() } }}>
      <MenuList
        role="listbox"
        label={label}
        typeInto={filterRef}
        entries={entries}
        onPick={pick}
        rowsClassName="overflow-y-auto max-h-[220px] p-1"
        header={<div className="flex items-center gap-1.5 px-2 py-1 border-b border-subtle text-muted">
          <Search size={12} className="flex-shrink-0" />
          <input
            ref={filterRef}
            data-list-field=""
            aria-label={placeholder}
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder={placeholder}
            className="w-full text-[12px] bg-transparent outline-none text-primary placeholder:text-muted"
          />
          <Tooltip label="Fetch and refresh">
            <button
              onClick={() => void refreshOptions()}
              disabled={refreshing}
              className="flex-shrink-0 p-0.5 rounded-lg text-muted hover:text-primary hover:bg-hover disabled:opacity-40"
              aria-label="Fetch and refresh"
            >
              {refreshing ? <Spinner size={12} /> : <RefreshCw size={12} />}
            </button>
          </Tooltip>
        </div>}
        empty={!runtime || optionsLoading
          ? <div className="flex justify-center py-6"><Spinner size={16} label="Loading branches and pull requests" /></div>
          : optionsError
            ? <p role="alert" className="px-3 py-4 text-xs text-muted">{optionsError}</p>
            : <div className="px-2 py-2 text-[11px] text-muted text-center">No matches</div>}
      />
    </div>
  )

  return (
    <div className="px-1.5 flex flex-col gap-1.5">
      <div className="flex items-center gap-3 border-b border-subtle px-1">
        <nav aria-label="New worktree from" className="flex flex-1 min-w-0 gap-3">
          {MODES.map(([id, label]) => (
            <button
              key={id}
              aria-pressed={mode === id}
              onClick={() => { setMode(id); setFilter(''); setPickerOpen(false); setError(null) }}
              className={`-mb-px whitespace-nowrap border-b-2 py-1.5 text-[11px] transition-colors ${mode === id ? 'border-current text-primary' : 'border-transparent text-muted hover:text-primary'}`}
            >
              {label}
            </button>
          ))}
        </nav>
        <Tooltip label="Cancel">
          <button onClick={onCancel} aria-label="Cancel" className="w-5 h-5 flex items-center justify-center rounded-md text-muted hover:text-primary hover:bg-hover transition-colors">
            <X size={12} />
          </button>
        </Tooltip>
      </div>

      {mode === 'new' && (
        <>
          <div data-input-frame className="flex items-center gap-1 h-7 rounded-md px-1 border border-transparent text-secondary transition-colors bg-white/[0.05] focus-within:bg-white/[0.08]">
            <GitBranch size={12} className="flex-shrink-0 opacity-60 ml-1" />
            <input
              ref={inputRef}
              value={name}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') create()
                if (e.key === 'Escape') onCancel()
              }}
              placeholder="What are you working on?"
              aria-label="What are you working on?"
              disabled={busy}
              className="flex-1 min-w-0 text-[12px] bg-transparent outline-none text-primary placeholder:text-muted"
            />
          </div>
          <div className="flex flex-col gap-0.5 px-1 text-[11px] text-muted min-w-0">
            {branchName && <span className="truncate">Creates <span className="text-secondary">{branchName}</span></span>}
            <div className="flex items-center gap-1 min-w-0">
              <span className="flex-shrink-0">from</span>
              <button
                aria-expanded={pickerOpen}
                onClick={() => { setPickerOpen((v) => !v); setFilter('') }}
                className="flex items-center gap-0.5 min-w-0 text-secondary hover:text-primary transition-colors"
              >
                <span className="truncate">{base}</span>
                <CaretDown size={10} className="flex-shrink-0 opacity-60" />
              </button>
            </div>
          </div>
          {pickerOpen && list(baseEntries, 'Start from', 'Filter branches')}
          <button
            onClick={create}
            disabled={!branchName || busy}
            className="self-end h-6 px-2.5 flex items-center gap-1.5 rounded-md bg-surface-4 hover:bg-surface-5 text-[11px] text-primary disabled:opacity-40 transition-colors"
          >
            {busy && <Spinner size={11} />}Create worktree
          </button>
        </>
      )}
      {mode === 'existing' && list(branchEntries, 'Branch to open', 'Filter branches')}
      {mode === 'pr' && list(prEntries, 'Pull request to open', 'Filter pull requests')}
      {busy && mode !== 'new' && <div className="flex items-center gap-1.5 px-1 text-[11px] text-muted"><Spinner size={11} />Creating worktree…</div>}
      {error && <div role="alert" className="px-1 pb-1 text-[11px] text-danger">{error}</div>}
    </div>
  )
}
