// The skills menu's "Add skill": one field over the catalog, by repository.
// Picking a skill adds it to the workspace; dragging it onto the canvas adds it
// and puts it there. The field's filter button orders the catalog and narrows
// it. The catalog's repositories are managed here too: each has a menu that
// takes it out, and "Add repository" (AddRepository) puts one in. It looks and
// takes keys as the worktrees menu's "New worktree" does.

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { ArrowLeft, ListFilter, Plus, Search } from 'lucide-react'
import { clientUi, errorMessage } from '@kernel/interaction'
import { NO_SKILL_FILTER, RECENT_DAYS, skillCatalog, skillSearchTerms, skillsByRepo, skillSourceUrl, type SkillEntry, type SkillFilter, type SkillOrder, type SkillSources, type WorkspaceSkill } from '@workspace/skills/contract'
import { ensureSkill, pickedFromCatalog, type PickedSkill } from '@workspace/skills/client'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { useWorkspace } from '../../kernel/rpc'
import { AddRepository } from './AddRepository'
import { IconButton, MenuList, PaletteTextInput, Spinner, menuAnchorOf, showMenu, useEscapeLayer, useToggledGroups, type MenuEntry } from '../../kernel/interaction'

/** Rows drawn of a search in a catalog of a thousand; typing finds the others. */
const SHOWN = 50

const ORDERS: ReadonlyArray<{ order: SkillOrder; label: string }> = [
  { order: 'stars', label: 'Most Stars' },
  { order: 'updated', label: 'Recently Updated' },
  { order: 'name', label: 'Name' },
]

/** What a row of a skill the workspace has says of it. */
const ADDED: Record<WorkspaceSkill['state'], string> = { installed: 'Added', installing: 'Adding…', failed: 'Failed', missing: 'Not installed' }

/** The filter button's menu; resolves with the filter as picked. */
async function pickFilter(filter: SkillFilter, repos: readonly string[], button: Element): Promise<SkillFilter> {
  const choice = await showMenu([
    ...ORDERS.map(({ order, label }) => ({ id: `order:${order}`, label, checked: filter.order === order })),
    { type: 'separator' },
    { id: 'recent', label: `Updated in the Last ${RECENT_DAYS} Days`, checked: !!filter.recent },
    { id: 'hideAdded', label: 'Hide Added', checked: !!filter.hideAdded },
    { id: 'repos', label: 'Repository', submenu: [
      { id: 'repo:', label: 'All', checked: !filter.repo },
      ...repos.map((repo) => ({ id: `repo:${repo}`, label: repo, checked: filter.repo === repo })),
    ] },
  ], { label: 'Filter skills', anchor: menuAnchorOf(button), align: 'end' })
  if (choice === 'recent' || choice === 'hideAdded') return { ...filter, [choice]: !filter[choice] }
  if (choice?.startsWith('repo:')) return { ...filter, repo: choice.slice('repo:'.length) || undefined }
  const order = ORDERS.find((one) => choice === `order:${one.order}`)?.order
  return order ? { ...filter, order } : filter
}

export function AddSkillList({ workspaceId, skills, onDragSkill, onBack }: {
  workspaceId: string
  /** The workspace's skills; the list says which ones are added. */
  skills: readonly WorkspaceSkill[]
  /** Starts dragging a skill out of the list. */
  onDragSkill: (e: React.MouseEvent, skill: PickedSkill) => void
  onBack: () => void
}): JSX.Element {
  const runtime = useWorkspace(workspaceId)
  const [text, setText] = useState('')
  const [index, setIndex] = useState<SkillEntry[] | null>(null)
  const [{ sources, removed }, setSources] = useState<SkillSources>({ sources: [], removed: [] })
  const [addingRepo, setAddingRepo] = useState(false)
  const [filter, setFilter] = useState<SkillFilter>(NO_SKILL_FILTER)
  const toggled = useToggledGroups(false)
  // A search and a lone repository start open.
  const narrowed = useToggledGroups(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  // As tall as its longest list so far: the menu grows up from the toolbar, so
  // a list that shrank would move the field while typing in it.
  const boxRef = useRef<HTMLDivElement>(null)
  const [minHeight, setMinHeight] = useState(0)
  useLayoutEffect(() => { setMinHeight((h) => Math.max(h, boxRef.current?.offsetHeight ?? 0)) }) // eslint-disable-line react-hooks/exhaustive-deps

  useEscapeLayer(onBack)

  const load = async (refresh = false) => {
    if (!runtime) return
    setBusy(true)
    setError(null)
    try {
      setIndex(await runtime.skills.index(refresh ? { refresh } : {}))
      setSources(await runtime.skills.listSources())
    } catch (err: unknown) { setError(errorMessage(err, 'Couldn’t load the catalog.')) } finally { setBusy(false) }
  }
  useEffect(() => { void load() }, [runtime]) // eslint-disable-line react-hooks/exhaustive-deps

  const query = text.trim()
  const found = useMemo(() => skillCatalog(index ?? [], skillSearchTerms(query), filter, skills), [index, skills, query, filter])
  const repos = useMemo(() => [...new Set((index ?? []).map((entry) => entry.source.repo))].sort((a, b) => a.localeCompare(b)), [index])
  const filtered = !!(filter.repo || filter.recent || filter.hideAdded)
  const byId = new Map(skills.map((skill) => [skill.id, skill]))
  const note = (key: string, node: string): MenuEntry => ({ type: 'custom', key, node: <p className="px-2 py-1.5 text-[11px] text-muted">{node}</p> })

  const row = (entry: SkillEntry): MenuEntry => {
    const added = byId.get(entry.id)
    return {
      id: `skill:${entry.id}`,
      label: entry.name,
      ...(added ? { accelerator: ADDED[added.state] } : {}),
      onDrag: (e) => onDragSkill(e, pickedFromCatalog(entry)),
      onMenu: () => void showMenu([
        { id: 'add', label: 'Add to Workspace', enabled: !added },
        { id: 'github', label: 'Open on GitHub' },
      ], { label: `${entry.name} actions` }).then((choice) => {
        if (choice === 'add') add(entry)
        if (choice === 'github') clientUi().openExternal(skillSourceUrl(entry.source))
      }),
    }
  }
  const add = (entry: SkillEntry) => { ensureSkill(workspaceId, pickedFromCatalog(entry)) }

  const repoMenu = async (repo: string, failed: boolean, anchor?: MenuAnchor) => {
    const ui = clientUi()
    const choice = await showMenu([
      ...(failed ? [{ id: 'again', label: 'Try Again' }] : []),
      { id: 'github', label: 'Open on GitHub' },
      { id: 'remove', label: 'Remove…', danger: true },
    ], { label: `${repo} actions`, anchor })
    if (choice === 'again') void load(true)
    if (choice === 'github') ui.openExternal(`https://github.com/${repo}`)
    if (choice === 'remove' && await ui.confirm(`Remove ${repo} from the catalog? Skills installed from it stay.`)) {
      try {
        await runtime?.skills.removeSource({ repo })
        await load()
      } catch (err) { ui.showError(errorMessage(err, `Could not remove ${repo}.`)) }
    }
  }
  const repoRow = (repo: string, count: number, expanded: boolean, failure?: string): MenuEntry => ({
    id: `repo:${repo}`,
    label: repo,
    accelerator: failure ? 'Failed' : count.toLocaleString(),
    danger: !!failure,
    expanded,
    onMenu: (anchor) => void repoMenu(repo, !!failure, anchor),
  })
  // Added repositories with no skill in the catalog, on top: most could not be read.
  const emptyRows = (): MenuEntry[] => {
    if (!index || query || filtered) return []
    const listed = new Set(index.map((entry) => entry.source.repo.toLowerCase()))
    return sources.filter(({ repo }) => !listed.has(repo.toLowerCase())).flatMap(({ repo, error: failure }) => {
      const open = toggled.isOpen(repo)
      return [repoRow(repo, 0, open, failure), ...(open ? [note(`empty:${repo}`, failure ?? 'No skills here')] : [])]
    })
  }
  // The repositories, closed until one is opened; a search looks in all and
  // draws only its first rows.
  const groups = skillsByRepo(found)
  const catalogGroups = query || groups.length === 1 ? narrowed : toggled
  const catalogRows = (): MenuEntry[] => {
    let room = query ? SHOWN : Infinity
    let left = 0
    const rows = groups.flatMap(({ repo, skills: entries }): MenuEntry[] => {
      const open = catalogGroups.isOpen(repo)
      const drawn = open ? entries.slice(0, room) : []
      if (open) left += entries.length - drawn.length
      if (room <= 0) return []
      room -= drawn.length
      return [repoRow(repo, entries.length, open), ...drawn.map(row)]
    })
    return left > 0 ? [...rows, note('more', `${left.toLocaleString()} more, type to find one`)] : rows
  }

  const entries: MenuEntry[] = [
    ...emptyRows(),
    ...catalogRows(),
    ...(!index && busy ? [{ type: 'custom' as const, key: 'loading', node: <div className="flex justify-center py-6 text-muted"><Spinner size={16} label="Loading the catalog" /></div> }] : []),
    ...(!index && error ? [{ id: 'retry', label: 'Try again' }] : []),
    ...(index && !found.length ? [note('none', 'No skills found')] : []),
  ]

  const pick = (id: string) => {
    if (id === 'back') onBack()
    else if (id === 'add-repo') setAddingRepo(true)
    else if (id === 'retry') void load(true)
    else if (id.startsWith('repo:')) {
      const repo = id.slice('repo:'.length)
      const inCatalog = groups.some((group) => group.repo === repo)
      ;(inCatalog ? catalogGroups : toggled).toggle(repo)
    } else if (id.startsWith('skill:')) {
      const entry = found.find((e) => `skill:${e.id}` === id)
      if (entry) add(entry)
    }
  }

  if (addingRepo && runtime) {
    return (
      <AddRepository
        skills={runtime.skills}
        removed={removed.length}
        onDone={(repo) => {
          setAddingRepo(false)
          if (repo && !toggled.isOpen(repo)) toggled.toggle(repo)
          void load()
        }}
        onBack={() => setAddingRepo(false)}
      />
    )
  }

  return (
    <div ref={boxRef} style={{ minHeight }} className="flex flex-col">
      <MenuList
        role="listbox"
        label="Add skill"
        typeInto={inputRef}
        className="flex flex-1 flex-col px-1 pb-1"
        rowsClassName="no-scrollbar max-h-[220px] flex-1 overflow-y-auto overscroll-contain"
        entries={entries}
        tail={[
          { type: 'separator' },
          { id: 'add-repo', label: 'Add repository…', icon: <Plus size={14} className="shrink-0 text-muted" /> },
          { id: 'back', label: 'Back', icon: <ArrowLeft size={14} className="shrink-0 text-muted" />, accelerator: 'Esc' },
        ]}
        onPick={pick}
        header={(
          <div className="px-0.5 py-1.5">
            <PaletteTextInput
              ref={inputRef}
              data-list-field=""
              icon={busy && index ? <Spinner size={14} label="Working" /> : <Search size={14} />}
              value={text}
              spellCheck={false}
              onChange={(e) => setText(e.target.value)}
              trailing={(
                <IconButton
                  label="Filter and order"
                  size={20}
                  tooltipPlacement="top"
                  aria-haspopup="menu"
                  aria-pressed={filtered}
                  disabled={!index}
                  className={`-mr-1 ${filtered ? 'bg-hover-strong' : ''}`}
                  onClick={(e) => void pickFilter(filter, repos, e.currentTarget).then(setFilter)}
                >
                  <ListFilter size={13} />
                </IconButton>
              )}
              placeholder="Search skills"
              aria-label="Find a skill"
            />
            {error && <div role="alert" className="px-1 pt-1.5 text-[11px] text-danger">{error}</div>}
          </div>
        )}
      />
    </div>
  )
}
