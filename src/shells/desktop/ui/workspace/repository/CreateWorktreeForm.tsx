// The canvas worktree menu's "New worktree": one field over one list. The list
// has the pull requests, local and remote branches, in groups that collapse;
// picking one opens it as it is. What is typed narrows the list and names a
// new branch from the base (the first row, and Enter); a name that is already
// a branch offers that branch instead, and a branch or PR that has a worktree
// goes to it. The list has the focus, so its digits pick from the start and
// typing goes to the field. Started from a worktree's row (`from`), it only
// names a branch from that one.
// Presentational: it reports the choice through its callbacks;
// useParallelWork does the work.

import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { ArrowLeft, GitBranch, GitPullRequest, Plus } from 'lucide-react'
import { errorMessage } from '@kernel/interaction'
import { toBranchName, type JoinedWorktree, type PrSummary } from '@workspace/repository/contract'
import { useRuntime } from '../../kernel/rpc'
import { CollapsibleHeader, MENU_HEADING, MenuList, PaletteTextInput, Spinner, useEscapeLayer, type MenuEntry } from '../../kernel/interaction'

export type PrListItem = PrSummary

interface Branch { name: string; isRemote: boolean }

/** `remotes/origin/x` → `origin/x`; local names unchanged. */
const shortName = (name: string) => name.replace(/^remotes\//, '')
/** The local name of a branch: `remotes/origin/x` → `x`. */
const localName = (b: Branch) => b.isRemote ? shortName(b.name).replace(/^[^/]+\//, '') : b.name

/** An existing branch or PR the list offers. */
interface Existing {
  id: string
  kind: 'pr' | 'local' | 'remote'
  label: string
  /** Its local branch; null for a fork's PR. */
  branch: string | null
  search: string
  /** Muted text at the row's end (a branch's PR). */
  note?: string
  /** The worktree it is already open in. */
  worktree?: JoinedWorktree
  open: () => Promise<void>
}

export const CreateWorktreeForm: React.FC<{
  onSubmit: (name: string, baseRef?: string) => Promise<void>
  onOpenBranch: (branch: string) => Promise<void>
  onCheckoutPr: (pr: PrListItem) => Promise<void>
  /** Goes to the worktree a branch or PR is already open in. */
  onFocusWorktree: (wt: JoinedWorktree) => void
  onCancel: () => void
  /** What a new branch starts from (`origin/main`). */
  defaultBaseBranch: string
  /** Start from this branch instead, and offer only a new branch. */
  from?: string
  workspaceId: string
  /** The repository whose branches and pull requests the list shows. */
  rootPath: string
  /** The live checkouts, to find the branches and PRs that have one. */
  worktrees: readonly JoinedWorktree[]
}> = ({ onSubmit, onOpenBranch, onCheckoutPr, onFocusWorktree, onCancel, defaultBaseBranch, from, workspaceId, rootPath, worktrees }) => {
  const [text, setText] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [branches, setBranches] = useState<Branch[]>([])
  const [prs, setPrs] = useState<PrListItem[]>([])
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [collapsed, setCollapsed] = useState<ReadonlySet<Existing['kind']>>(new Set())
  const inputRef = useRef<HTMLInputElement>(null)
  const runtime = useRuntime(workspaceId)
  // As tall as its longest list so far: the menu grows up from the toolbar, so
  // a list that shrank would move the field while typing in it.
  const boxRef = useRef<HTMLDivElement>(null)
  const [minHeight, setMinHeight] = useState(0)
  useLayoutEffect(() => { setMinHeight((h) => Math.max(h, boxRef.current?.offsetHeight ?? 0)) }) // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => { if (from) inputRef.current?.focus() }, [from])
  // Escape goes back to the worktrees; the next one closes the menu.
  useEscapeLayer(onCancel)

  useEffect(() => {
    if (!runtime) return
    let current = true
    setLoading(true)
    setLoadError(null)
    Promise.all([runtime.vcs.prList({ cwd: rootPath }), runtime.vcs.branchList({ cwd: rootPath })]).then(
      ([list, result]) => {
        if (!current) return
        setPrs(list)
        setBranches(result.branches.filter((b) => !b.name.includes('/HEAD')).map((b) => ({ name: b.name, isRemote: b.isRemote })))
      },
      (err: unknown) => { if (current) setLoadError(errorMessage(err, 'Could not load branches and pull requests.')) },
    ).finally(() => { if (current) setLoading(false) })
    return () => { current = false }
  }, [runtime, rootPath])

  const existing = useMemo((): Existing[] => {
    const locals = new Set(branches.filter((b) => !b.isRemote).map((b) => b.name))
    return [
      // A remote branch with a local one of the same name is that branch.
      ...branches.filter((b) => !(b.isRemote && locals.has(localName(b)))).map((b): Existing => {
        const pr = prs.find((p) => !p.isFork && p.headRefName === localName(b))
        return {
          id: `branch:${shortName(b.name)}`,
          kind: b.isRemote ? 'remote' : 'local',
          label: shortName(b.name),
          branch: localName(b),
          search: shortName(b.name).toLowerCase(),
          note: pr && `#${pr.number}`,
          worktree: worktrees.find((wt) => wt.branch === localName(b)),
          open: () => onOpenBranch(shortName(b.name)),
        }
      }),
      ...prs.map((p): Existing => ({
        id: `pr:${p.number}`,
        kind: 'pr',
        label: `#${p.number} ${p.title}`,
        branch: p.isFork ? null : p.headRefName,
        search: `#${p.number} ${p.title} ${p.headRefName} ${p.author}`.toLowerCase(),
        worktree: worktrees.find((wt) => wt.prNumber === p.number || (!p.isFork && wt.branch === p.headRefName)),
        open: () => onCheckoutPr(p),
      })),
    ]
  }, [branches, prs, worktrees, onOpenBranch, onCheckoutPr])

  const query = text.trim().toLowerCase()
  const branchName = toBranchName(text)
  const base = from ?? (defaultBaseBranch || undefined)
  const exact = branchName ? existing.find((e) => e.branch === branchName) : undefined
  const matching = from ? [] : existing.filter((e) => e !== exact && (query
    ? e.search.includes(query) || (!!branchName && e.search.includes(branchName.toLowerCase()))
    : !e.worktree))

  const row = (e: Existing): MenuEntry => {
    const Glyph = e.kind === 'pr' ? GitPullRequest : GitBranch
    return {
      id: e.id,
      label: e.label,
      enabled: !busy,
      icon: <Glyph size={14} className="shrink-0 text-muted" />,
      accelerator: e.worktree ? 'open here' : e.note,
    }
  }
  const heading = (text: string): MenuEntry => ({ type: 'custom', key: text, node: <div className={MENU_HEADING}>{text}</div> })
  // A group's rows under a header that collapses them; a search looks in all.
  const group = (title: string, kind: Existing['kind']): MenuEntry[] => {
    const rows = matching.filter((e) => e.kind === kind)
    if (!rows.length) return []
    const open = !!query || !collapsed.has(kind)
    return [{
      type: 'custom',
      key: title,
      node: (
        <CollapsibleHeader
          open={open}
          onToggle={() => setCollapsed((current) => {
            const next = new Set(current)
            if (!next.delete(kind)) next.add(kind)
            return next
          })}
          className={MENU_HEADING}
        >
          <span className="flex-1">{title}</span>
          <span className="font-normal tabular-nums">{rows.length}</span>
        </CollapsibleHeader>
      ),
    }, ...(open ? rows.map(row) : [])]
  }
  const entries: MenuEntry[] = [
    ...(exact ? [heading('Existing branch'), row(exact)] : branchName ? [heading(base ? `New branch from ${base}` : 'New branch'), {
      id: 'create',
      label: branchName,
      ariaLabel: `Create ${branchName}`,
      enabled: !busy,
      icon: <Plus size={14} className="shrink-0 text-muted" />,
    }] : []),
    ...group('Pull requests', 'pr'),
    ...group('Local branches', 'local'),
    ...group('Remote branches', 'remote'),
    ...(!from && loading ? [{ type: 'custom' as const, key: 'loading', node: <div className="flex justify-center py-6 text-muted"><Spinner size={16} label="Loading branches and pull requests" /></div> }] : []),
    ...(!from && loadError ? [{ type: 'custom' as const, key: 'error', node: <p role="alert" className="px-2 py-3 text-[11px] text-muted">{loadError}</p> }] : []),
  ]

  const run = async (work: () => Promise<void>, failure: string) => {
    if (busy) return
    setBusy(true)
    setError(null)
    try {
      await work()
    } catch (err: unknown) {
      setError(errorMessage(err, failure))
    } finally {
      setBusy(false)
    }
  }
  const pick = (id: string) => {
    if (id === 'back') { onCancel(); return }
    if (id === 'create') { void run(() => onSubmit(text.trim(), base), 'Couldn’t create that worktree.'); return }
    const target = existing.find((e) => e.id === id)
    if (!target) return
    if (target.worktree) onFocusWorktree(target.worktree)
    else void run(target.open, target.kind === 'pr' ? 'Couldn’t check out that pull request.' : 'Couldn’t open that branch.')
  }

  return (
    <div ref={boxRef} style={{ minHeight }} className="flex flex-col">
    <MenuList
      role="listbox"
      label="New worktree"
      autoFocus={!from}
      typeInto={inputRef}
      className="flex flex-1 flex-col px-1 pb-1"
      entries={entries}
      tail={[
        { type: 'separator' },
        { id: 'back', label: 'Back', icon: <ArrowLeft size={14} className="shrink-0 text-muted" />, accelerator: 'Esc' },
      ]}
      onPick={pick}
      rowsClassName="no-scrollbar max-h-[220px] flex-1 overflow-y-auto overscroll-contain"
      header={(
        <div className="px-0.5 py-1.5">
          <PaletteTextInput
            ref={inputRef}
            data-list-field=""
            icon={busy ? <Spinner size={14} label="Creating worktree" /> : <GitBranch size={14} />}
            value={text}
            readOnly={busy}
            spellCheck={false}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              // Enter after a name is the first row, wherever the pointer rests.
              if (e.key !== 'Enter' || e.nativeEvent.isComposing || !branchName) return
              e.preventDefault()
              e.stopPropagation()
              pick(exact ? exact.id : 'create')
            }}
            placeholder={from ? `Name a branch from ${from}` : 'New branch, or search'}
            aria-label={from ? `Name a branch from ${from}` : 'Name a new branch, or find a branch or pull request'}
          />
          {error && <div role="alert" className="px-1 pt-1.5 text-[11px] text-danger">{error}</div>}
        </div>
      )}
      empty={<div className="px-2 py-1.5 text-[11px] text-muted">{from ? 'Type a name for the new branch' : 'No branches or pull requests without a worktree'}</div>}
    />
    </div>
  )
}
