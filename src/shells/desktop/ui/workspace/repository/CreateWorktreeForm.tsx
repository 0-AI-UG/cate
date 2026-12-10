// "What are you working on?" form for starting a new parallel branch, used by
// the canvas worktree menu. Presentational: it owns the name input and the
// base-branch / PR picker (a `MenuList` with a search field, so it has every
// list's keys, expanding inside the menu) and reports the choice through
// onSubmit / onCheckoutPr; useParallelWork does the work.

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useRuntime } from '../../kernel/rpc'
import { errorMessage } from '@kernel/interaction'
import { MenuList, Spinner, Tooltip, type MenuEntry } from '../../kernel/interaction'
import type { PrSummary } from '@workspace/repository/contract'
import { GitBranch, Check, X, GitPullRequest, RefreshCw, Search } from 'lucide-react'
import { ChevronDown as CaretDown } from 'lucide-react'

export type PrListItem = PrSummary

export const CreateWorktreeForm: React.FC<{
  onSubmit: (name: string, baseRef?: string) => Promise<void>
  onCheckoutPr: (pr: PrListItem) => Promise<void>
  onCancel: () => void
  defaultBaseBranch: string
  workspaceId: string
  /** The repository whose branches and pull requests the picker lists. */
  rootPath: string
}> = ({
  onSubmit,
  onCheckoutPr,
  onCancel,
  defaultBaseBranch,
  workspaceId,
  rootPath,
}) => {
  const [name, setName] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [baseRef, setBaseRef] = useState<string>('')
  const [branches, setBranches] = useState<Array<{ name: string; isRemote: boolean }>>([])
  const [prs, setPrs] = useState<PrListItem[]>([])
  const [selectedPr, setSelectedPr] = useState<PrListItem | null>(null)
  const [pickerOpen, setPickerOpen] = useState(false)
  const [remoteExpanded, setRemoteExpanded] = useState(false)
  const [filter, setFilter] = useState('')
  const [refreshing, setRefreshing] = useState(false)
  const [optionsLoading, setOptionsLoading] = useState(true)
  const [optionsError, setOptionsError] = useState<string | null>(null)
  const busyRef = useRef(false)
  const inputRef = useRef<HTMLInputElement>(null)
  const filterRef = useRef<HTMLInputElement>(null)
  const runtime = useRuntime(workspaceId)

  useEffect(() => { inputRef.current?.focus() }, [])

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
      setBranches(
        result.branches
          .filter((b) => !b.name.includes('/HEAD'))
          .map((b) => ({ name: b.name, isRemote: b.isRemote })),
      )
    } catch (err) {
      setOptionsError(errorMessage(err, 'Could not load branches and pull requests.'))
    } finally {
      setOptionsLoading(false)
    }
  }, [runtime, rootPath])

  useEffect(() => {
    void loadOptions().catch(() => {})
  }, [loadOptions])

  const refreshOptions = useCallback(async () => {
    if (refreshing) return
    setRefreshing(true)
    setError(null)
    try {
      if (!runtime) return
      await runtime.vcs.fetch({ cwd: rootPath })
      await loadOptions()
    } catch (err: unknown) {
      setError(errorMessage(err, 'Couldn’t refresh branches and pull requests.'))
    } finally {
      setRefreshing(false)
    }
  }, [loadOptions, refreshing, runtime, rootPath])

  const displayBase = baseRef || defaultBaseBranch || 'HEAD'

  const { localBranches, remoteBranches } = useMemo(() => {
    const q = filter.toLowerCase()
    const filtered = q ? branches.filter((b) => b.name.toLowerCase().includes(q)) : branches
    return {
      localBranches: filtered.filter((b) => !b.isRemote),
      remoteBranches: filtered.filter((b) => b.isRemote),
    }
  }, [branches, filter])

  const filteredPrs = useMemo(() => {
    const q = filter.toLowerCase()
    if (!q) return prs
    return prs.filter((p) =>
      `#${p.number} ${p.title} ${p.headRefName} ${p.author}`.toLowerCase().includes(q),
    )
  }, [prs, filter])

  const canSubmit = selectedPr ? true : !!name.trim()

  // The picker's rows: local branches, remote ones (behind a row until asked
  // for or searched), then pull requests. The current pick is checked.
  const currentBase = baseRef || defaultBaseBranch
  const heading = (key: string, text: string): MenuEntry => ({ type: 'custom', key, node: <div className="px-2 pt-1.5 pb-0.5 text-[11px] text-muted select-none">{text}</div> })
  const branchRow = (b: { name: string }): MenuEntry => ({ id: `branch:${b.name}`, label: b.name, checked: !selectedPr && b.name === currentBase })
  const showRemote = remoteExpanded || !!filter
  const pickerEntries: MenuEntry[] = !runtime || optionsLoading || optionsError ? [] : [
    ...(localBranches.length > 0 ? [heading('local', 'Local'), ...localBranches.map(branchRow)] : []),
    ...(remoteBranches.length > 0 ? [
      heading('remote', 'Remote'),
      ...(showRemote ? remoteBranches.map(branchRow) : [{ id: 'show-remote', label: `Show ${remoteBranches.length} remote branches` }]),
    ] : []),
    ...(filteredPrs.length > 0 ? [heading('prs', 'Pull requests'), ...filteredPrs.map((p): MenuEntry => ({
      id: `pr:${p.number}`,
      label: `#${p.number} ${p.title}${p.isFork ? ` · ${p.author}` : ''}`,
      icon: <GitPullRequest size={11} className="flex-shrink-0 opacity-50" />,
      checked: selectedPr?.number === p.number,
    }))] : []),
  ]
  const pickOption = (id: string) => {
    if (id === 'show-remote') { setRemoteExpanded(true); return }
    if (id.startsWith('branch:')) { setBaseRef(id.slice('branch:'.length)); setSelectedPr(null) }
    else if (id.startsWith('pr:')) setSelectedPr(prs.find((p) => `pr:${p.number}` === id) ?? null)
    setPickerOpen(false)
  }

  const submit = useCallback(async () => {
    if (busyRef.current || !canSubmit) return
    busyRef.current = true
    setBusy(true)
    setError(null)
    try {
      if (selectedPr) {
        await onCheckoutPr(selectedPr)
      } else {
        await onSubmit(name.trim(), baseRef || undefined)
      }
    } catch (err: unknown) {
      setError(errorMessage(err, selectedPr ? 'Couldn’t check out that pull request.' : 'Couldn’t create that worktree.'))
    } finally {
      busyRef.current = false
      setBusy(false)
    }
  }, [canSubmit, selectedPr, name, baseRef, onSubmit, onCheckoutPr])

  return (
    <div className="px-1.5">
      <div
        data-input-frame
        className="flex items-center gap-1 h-7 rounded-md px-1 border border-transparent text-secondary transition-colors bg-white/[0.05] focus-within:bg-white/[0.08]"
      >
        {selectedPr ? (
          <GitPullRequest size={12} className="flex-shrink-0 opacity-60 ml-1" />
        ) : (
          <GitBranch size={12} className="flex-shrink-0 opacity-60 ml-1" />
        )}
        {selectedPr ? (
          <div className="flex-1 min-w-0 flex items-center gap-1.5 text-[12px] text-primary">
            <span className="text-muted tabular-nums flex-shrink-0">#{selectedPr.number}</span>
            <span className="truncate">{selectedPr.title}</span>
          </div>
        ) : (
          <input
            ref={inputRef}
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') submit()
              if (e.key === 'Escape') onCancel()
            }}
            placeholder="What are you working on?"
            disabled={busy}
            className="flex-1 min-w-0 text-[12px] bg-transparent outline-none text-primary placeholder:text-muted"
          />
        )}
        <Tooltip label={selectedPr ? 'Check out pull request' : 'Start'}>
          <button
            onClick={submit}
            disabled={!canSubmit || busy}
            className="flex-shrink-0 w-5 h-5 flex items-center justify-center rounded-md text-muted hover:text-primary hover:bg-hover disabled:opacity-30 disabled:hover:bg-transparent transition-colors"
            aria-label={selectedPr ? 'Check out pull request' : 'Start'}
          >
            {busy ? <Spinner size={12} /> : <Check size={12} />}
          </button>
        </Tooltip>
        <Tooltip label="Cancel">
          <button
            onClick={onCancel}
            className="flex-shrink-0 w-5 h-5 flex items-center justify-center rounded-md text-muted hover:text-primary hover:bg-hover transition-colors"
            aria-label="Cancel"
          >
            <X size={12} />
          </button>
        </Tooltip>
      </div>
      <div className="px-2 pt-1.5 pb-1">
        <button
          aria-expanded={pickerOpen}
          onClick={() => { setPickerOpen((v) => !v); setFilter('') }}
          className="flex items-center gap-0.5 text-[11px] text-muted hover:text-secondary transition-colors"
        >
          {selectedPr ? 'reviewing' : 'based on'}
          <span className="text-secondary ml-0.5 truncate max-w-[160px] inline-block align-bottom">
            {selectedPr ? `#${selectedPr.number} ${selectedPr.headRefName}` : displayBase}
          </span>
          <CaretDown size={10} className="flex-shrink-0 opacity-60" />
        </button>
        {/* Expands inside the menu (a floating layer would spill out of it),
            growing its height with the grid 0fr→1fr transition. */}
        <div className="grid transition-[grid-template-rows] duration-200 ease-out" style={{ gridTemplateRows: pickerOpen ? '1fr' : '0fr' }}>
          <div className="min-h-0 overflow-hidden">
            {pickerOpen && (
              <div className="mt-1 flex flex-col border-t border-subtle" onKeyDown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); setPickerOpen(false) } }}>
                <MenuList
                  role="listbox"
                  label="Base branch or pull request"
                  typeInto={filterRef}
                  entries={pickerEntries}
                  onPick={pickOption}
                  rowsClassName="overflow-y-auto max-h-[220px] p-1"
                  header={<div className="flex items-center gap-1.5 px-2 py-1 border-b border-subtle text-muted">
                    <Search size={12} className="flex-shrink-0" />
                    <input
                      ref={filterRef}
                      data-list-field=""
                      aria-label="Filter branches and pull requests"
                      value={filter}
                      onChange={(e) => setFilter(e.target.value)}
                      placeholder="Filter branches & PRs…"
                      className="w-full text-[12px] bg-transparent outline-none text-primary placeholder:text-muted"
                    />
                    <Tooltip label="Refresh branches and pull requests">
                      <button
                        onClick={() => void refreshOptions()}
                        disabled={refreshing}
                        className="flex-shrink-0 p-0.5 rounded-lg text-muted hover:text-primary hover:bg-hover disabled:opacity-40"
                        aria-label="Refresh branches and pull requests"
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
            )}
          </div>
        </div>
      </div>
      {error && (
        <div className="px-2 pb-1 text-[11px] text-danger">{error}</div>
      )}
    </div>
  )
}
