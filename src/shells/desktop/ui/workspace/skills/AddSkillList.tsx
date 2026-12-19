// The skills menu's "Add skill": one field over the catalog, by repository.
// Picking a skill adds it to the workspace; dragging it onto the canvas adds it
// and puts it there. The field's filter button orders the catalog and narrows
// it. A repository typed as `owner/repo` can be added to the catalog;
// "Repositories" lists the added ones and removes them. It looks and takes keys
// as the worktrees menu's "New worktree" does.

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { ArrowLeft, Github as GithubLogo, ListFilter, Plus, Search } from 'lucide-react'
import { clientUi, errorMessage } from '@kernel/interaction'
import { NO_SKILL_FILTER, RECENT_DAYS, skillCatalog, skillSearchTerms, skillsByRepo, skillSourceUrl, type SkillEntry, type SkillFilter, type SkillOrder, type SkillSource, type WorkspaceSkill } from '@workspace/skills/contract'
import { ensureSkill, pickedFromCatalog, type PickedSkill } from '@workspace/skills/client'
import { useRuntime } from '../../kernel/rpc'
import { IconButton, MenuList, PaletteTextInput, Spinner, groupHeader, menuAnchorOf, showMenu, useEscapeLayer, useToggledGroups, type MenuEntry } from '../../kernel/interaction'

/** Rows drawn of a search in a catalog of a thousand; typing finds the others. */
const SHOWN = 50

/** `owner/repo`, also as a GitHub address; null for anything else. */
function repoIn(text: string): string | null {
  return /^(?:https?:\/\/)?(?:www\.)?(?:github\.com\/)?([\w.-]+\/[\w.-]+?)(?:\.git)?\/?$/.exec(text)?.[1] ?? null
}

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
  const runtime = useRuntime(workspaceId)
  const [text, setText] = useState('')
  const [index, setIndex] = useState<SkillEntry[] | null>(null)
  const [sources, setSources] = useState<SkillSource[]>([])
  const [showSources, setShowSources] = useState(false)
  const [filter, setFilter] = useState<SkillFilter>(NO_SKILL_FILTER)
  const toggled = useToggledGroups(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  // As tall as its longest list so far: the menu grows up from the toolbar, so
  // a list that shrank would move the field while typing in it.
  const boxRef = useRef<HTMLDivElement>(null)
  const [minHeight, setMinHeight] = useState(0)
  useLayoutEffect(() => { setMinHeight((h) => Math.max(h, boxRef.current?.offsetHeight ?? 0)) }) // eslint-disable-line react-hooks/exhaustive-deps

  const back = () => { if (showSources) setShowSources(false); else onBack() }
  useEscapeLayer(back)

  const run = async (work: () => Promise<void>, failure: string) => {
    setBusy(true)
    setError(null)
    try { await work() } catch (err: unknown) { setError(errorMessage(err, failure)) } finally { setBusy(false) }
  }
  const load = async (refresh = false) => {
    if (!runtime) return
    const [entries, list] = await Promise.all([runtime.skills.index(refresh ? { refresh } : {}), runtime.skills.listSources()])
    setIndex(entries)
    setSources(list)
  }
  useEffect(() => { void run(load, 'Couldn’t load the catalog.') }, [runtime]) // eslint-disable-line react-hooks/exhaustive-deps

  const query = text.trim()
  const repo = repoIn(query)
  const newRepo = repo && !sources.some((source) => source.repo.toLowerCase() === repo.toLowerCase()) ? repo : null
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
  // The repositories, closed until one is opened; a search looks in all and
  // draws only its first rows.
  const catalogRows = (): MenuEntry[] => {
    const groups = skillsByRepo(found)
    const searching = !!query
    let room = searching ? SHOWN : Infinity
    const rows = groups.flatMap(({ repo, skills: entries }): MenuEntry[] => {
      if (room <= 0) return []
      const open = searching || groups.length === 1 || toggled.isOpen(repo)
      const drawn = open ? entries.slice(0, room) : []
      room -= drawn.length
      return [groupHeader({ title: repo, count: entries.length, open, onToggle: () => toggled.toggle(repo) }), ...drawn.map(row)]
    })
    const left = searching ? found.length - SHOWN : 0
    return left > 0 ? [...rows, note('more', `${left.toLocaleString()} more, type to find one`)] : rows
  }

  const entries: MenuEntry[] = showSources
    ? sources.map((source) => ({
        id: `source:${source.id}`,
        label: source.path ? `${source.repo}/${source.path}` : source.repo,
        ariaLabel: `Remove ${source.repo}`,
        enabled: !busy,
        accelerator: 'Remove',
      }))
    : [
        ...(newRepo ? [{ id: 'repo', label: `Add repository ${newRepo}`, enabled: !busy, icon: <Plus size={14} className="shrink-0 text-muted" /> }] : []),
        ...catalogRows(),
        ...(!index && busy ? [{ type: 'custom' as const, key: 'loading', node: <div className="flex justify-center py-6 text-muted"><Spinner size={16} label="Loading the catalog" /></div> }] : []),
        ...(!index && error ? [{ id: 'retry', label: 'Try again' }] : []),
        ...(index && !found.length && !newRepo ? [note('none', 'No skills found')] : []),
      ]

  const pick = async (id: string) => {
    if (id === 'back') back()
    else if (id === 'sources') setShowSources(true)
    else if (id === 'retry') void run(() => load(true), 'Couldn’t load the catalog.')
    else if (id === 'repo' && newRepo) void run(async () => { await runtime?.skills.addSource({ repo: newRepo }); await load() }, 'Couldn’t add that repository.')
    else if (id.startsWith('skill:')) {
      const entry = found.find((e) => `skill:${e.id}` === id)
      if (entry) add(entry)
    } else if (id.startsWith('source:')) {
      const source = sources.find((s) => `source:${s.id}` === id)
      if (!source || !(await clientUi().confirm(`Remove ${source.repo} from the catalog? Skills installed from it stay.`))) return
      void run(async () => {
        await runtime?.skills.removeSource({ id: source.id })
        if (sources.length === 1) setShowSources(false)
        await load()
      }, 'Couldn’t remove that repository.')
    }
  }

  return (
    <div ref={boxRef} style={{ minHeight }} className="flex flex-col">
      <MenuList
        key={showSources ? 'sources' : 'catalog'}
        role="listbox"
        label={showSources ? 'Skill repositories' : 'Add skill'}
        typeInto={showSources ? undefined : inputRef}
        className="flex flex-1 flex-col px-1 pb-1"
        rowsClassName="no-scrollbar max-h-[220px] flex-1 overflow-y-auto overscroll-contain"
        entries={entries}
        tail={[
          { type: 'separator' },
          ...(!showSources && sources.length ? [{ id: 'sources', label: 'Repositories', icon: <GithubLogo size={14} className="shrink-0 text-muted" />, accelerator: String(sources.length) }] : []),
          { id: 'back', label: 'Back', icon: <ArrowLeft size={14} className="shrink-0 text-muted" />, accelerator: 'Esc' },
        ]}
        onPick={(id) => void pick(id)}
        header={(
          <div className="px-0.5 py-1.5">
            {!showSources && (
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
                placeholder="Search, or owner/repo"
                aria-label="Find a skill, or name a repository to add"
              />
            )}
            {error && <div role="alert" className="px-1 pt-1.5 text-[11px] text-danger">{error}</div>}
          </div>
        )}
      />
    </div>
  )
}
