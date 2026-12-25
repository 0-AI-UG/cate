// The settings window: a nav (search, pages, scroll-spy) beside a
// scrollable column of pages. One list holds two sections, named by what they
// change and not by where they are saved, since both are often on the same
// computer: Workspaces (how agents, terminals and sharing work on a computer,
// for everyone using it), then Personal (how Cate looks and responds to this
// person, wherever they work). With several computers known, the Workspaces
// heading picks which one; it starts with the shown workspace's.
//
// The search box filters rows across every page (SettingsSearchContext from
// kernel/interaction); empty pages collapse and the nav lists only pages with matches.
// It is a modal over the workspace: the nav on the left of the card, the
// pages beside it.

import { DropdownSelect, SearchField, Tooltip } from '../../kernel/interaction'
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import {
  Braces as BracketsCurly,
  FolderOpen,
  RotateCcw,
  User,
  type LucideIcon,
} from 'lucide-react'
import { machineOf, THIS_MACHINE } from '@client/machines'
import { SettingsSearchContext } from '../../kernel/interaction'
import { clientSettingsTable } from '../../../settings'
import { clientSettings } from '../../kernel/settings'
import { createLogger } from '@kernel/log/contract'
import { OverlayHeader, OverlayModal } from '../chrome/chrome'
import { useDesktopPort } from '../desktop'
import { clientApp } from '../app'
import { useMachineList } from '../../client/machines'
import { SETTINGS_SCOPES, resolveSectionId, useSettingsPages, type SettingsPage, type SettingsScope } from './registry'
import { useMachineAnswers, WhileConnected } from './WhileConnected'

const log = createLogger('settings')

const SCOPE_ICONS: Record<SettingsScope, LucideIcon> = {
  machine: FolderOpen,
  client: User,
}

const sectionDomId = (id: string): string => `settings-section-${id.replace(/[^a-z0-9-]+/gi, '-')}`

export interface SettingsWindowProps {
  /** The active workspace, or null on the welcome screen. */
  workspaceId: string | null
  /** A page id (or title) to scroll to on open. */
  section?: string
  /** The machine to show the settings of, instead of the active workspace's. */
  machine?: string
  onClose: () => void
}

export function SettingsWindow({ workspaceId: selectedId, section, machine: asked, onClose }: SettingsWindowProps): JSX.Element {
  const { machines, open } = useMachineList(clientApp().machines)
  const [picked, setPicked] = useState(asked)
  useEffect(() => setPicked(asked), [asked, selectedId])
  const machine = picked && machines.some((known) => known.key === picked) ? picked : selectedId ? machineOf(selectedId) : THIS_MACHINE
  const workspaceId = selectedId && machineOf(selectedId) === machine ? selectedId : open.find((id) => machineOf(id) === machine) ?? null
  const allPages = useSettingsPages()
  const { connected, known } = useMachineAnswers(machine)
  // A computer's pages show once it answered; its section says why not.
  const answers = connected && known
  const pages = useMemo(() => allPages.filter((page) => answers || page.scope === 'client'), [allPages, answers])
  const desktop = useDesktopPort()
  const placeOf = (key: string): string => key === THIS_MACHINE ? 'this computer' : machines.find((known) => known.key === key)?.name ?? 'the computer'
  const several = machines.length > 1
  const machineTitle = (key: string): string => several ? `Workspaces on ${placeOf(key)}` : 'Workspaces'
  const scopeTitle = (scope: SettingsScope): string => scope === 'client' ? 'Personal' : machineTitle(machine)
  const scopeDescription = (scope: SettingsScope): string => scope === 'client'
    ? 'How Cate looks and responds to you.'
    : `How agents, tools and sharing work in every workspace on ${placeOf(machine)}.`
  const scrollRef = useRef<HTMLDivElement>(null)
  const [rawQuery, setRawQuery] = useState('')
  const [confirmingReset, setConfirmingReset] = useState(false)
  const [activeId, setActiveId] = useState<string>()
  /** The page asked for last: it stays the active one until the person scrolls,
   *  since a page near the end cannot reach the top. */
  const requested = useRef<string | null>(null)
  const [visible, setVisible] = useState<Set<string>>(() => new Set(pages.map((p) => p.id)))
  const query = rawQuery.trim().toLowerCase()
  const searching = query !== ''

  /** A section's first page shows under the section's heading, and so does any
   *  page of a computer that has not answered. */
  const scrollToPage = (id: string): void => {
    const root = scrollRef.current
    const scope = allPages.find((page) => page.id === id)?.scope
    const first = allPages.find((page) => page.scope === scope)?.id === id
    const page = first ? null : root?.querySelector(`#${sectionDomId(id)}`)
    ;(page ?? root?.querySelector(`[data-scope="${scope}"]`))?.scrollIntoView?.({ block: 'start', behavior: 'auto' })
  }

  // Scroll to the requested page on open.
  useEffect(() => {
    setRawQuery('')
    setConfirmingReset(false)
    const target = resolveSectionId(section, allPages)
    if (!target) return
    requested.current = target
    setActiveId(target)
    const root = scrollRef.current
    const show = () => scrollToPage(target)
    const frame = requestAnimationFrame(show)
    // The pages above it grow as they load: it stays in place until the person
    // does something here.
    const grown = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(show)
    if (section && root?.firstElementChild) grown?.observe(root.firstElementChild)
    const settle = () => grown?.disconnect()
    const acts = ['wheel', 'pointerdown', 'keydown'] as const
    for (const act of acts) window.addEventListener(act, settle, true)
    return () => {
      cancelAnimationFrame(frame)
      settle()
      for (const act of acts) window.removeEventListener(act, settle, true)
    }
    // Only when the request changes, not on every page registration.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [section])

  // Which pages still have visible rows for the query.
  useLayoutEffect(() => {
    const root = scrollRef.current
    if (!root) return
    const next = new Set<string>()
    for (const page of pages) {
      if (query === '' || page.title.toLowerCase().includes(query)) next.add(page.id)
      else if (root.querySelector(`#${sectionDomId(page.id)} [data-srow]`)) next.add(page.id)
    }
    setVisible(next)
  }, [query, pages])

  // Scroll-spy: the page that reached the upper third is the active one.
  useEffect(() => {
    const root = scrollRef.current
    if (!root) return
    const onScroll = () => {
      const shown = Array.from(root.querySelectorAll<HTMLElement>('[data-section-id]')).filter((section) => !section.hidden)
      if (requested.current && shown.some((section) => section.dataset.sectionId === requested.current)) {
        setActiveId(requested.current)
        return
      }
      const { top, height } = root.getBoundingClientRect()
      const reached = shown.filter((section) => section.getBoundingClientRect().top <= top + height / 3)
      setActiveId((reached.at(-1) ?? shown[0])?.dataset.sectionId)
    }
    const release = () => { requested.current = null }
    onScroll()
    root.addEventListener('scroll', onScroll, { passive: true })
    for (const act of ['wheel', 'pointerdown', 'keydown'] as const) root.addEventListener(act, release, { passive: true })
    return () => {
      root.removeEventListener('scroll', onScroll)
      for (const act of ['wheel', 'pointerdown', 'keydown'] as const) root.removeEventListener(act, release)
    }
  }, [visible, pages])

  const openSettingsFile = async (): Promise<void> => {
    try {
      await desktop!.openClientSettingsFile()
    } catch (err) {
      log.warn('could not open settings.json: %s', err)
    }
  }

  const restoreDefaults = (): void => {
    if (!confirmingReset) {
      setConfirmingReset(true)
      return
    }
    const store = clientSettings()
    for (const key of clientSettingsTable.keys) store?.reset(key)
    setConfirmingReset(false)
  }

  const jumpTo = (id: string): void => {
    requested.current = id
    setActiveId(id)
    scrollToPage(id)
  }

  const navPages = pages.filter((p) => !searching || visible.has(p.id))

  const renderPage = (page: SettingsPage): JSX.Element => {
    const sectionMatched = query !== '' && page.title.toLowerCase().includes(query)
    const hidden = query !== '' && !visible.has(page.id)
    const Page = page.component
    return (
      <section key={page.id} id={sectionDomId(page.id)} data-section-id={page.id} hidden={hidden} className="scroll-mt-5">
        <h3 className="text-sm font-medium text-secondary mb-2 px-1">{page.title}</h3>
        <div className="rounded-xl border border-subtle bg-surface-1 px-3 py-2 overflow-hidden">
          <SettingsSearchContext.Provider value={{ query, sectionMatched }}>
            <Page machine={machine} workspaceId={workspaceId} />
          </SettingsSearchContext.Provider>
        </div>
      </section>
    )
  }

  const navigation = (
    <div className="min-h-0 flex-1 flex flex-col text-primary">
      <div className="shrink-0 px-2 pt-1 pb-1">
        <SearchField aria-label="Search settings" value={rawQuery} onValueChange={setRawQuery} placeholder="Search settings…"
          containerClassName="!h-7 !px-1 !border-transparent !bg-transparent hover:!bg-[color-mix(in_srgb,var(--text-primary)_5%,transparent)] focus-within:!bg-[color-mix(in_srgb,var(--text-primary)_7%,transparent)]" />
      </div>
      <nav className="flex-1 overflow-y-auto px-2 pb-3">
        {SETTINGS_SCOPES.map((shown) => {
          const scoped = navPages.filter((p) => p.scope === shown)
          if (scoped.length === 0 && (searching || shown === 'client')) return null
          const ScopeIcon = SCOPE_ICONS[shown]
          return (
            <div key={shown} role="group" aria-label={scopeTitle(shown)} className="[&:not(:first-child)]:mt-5">
              {shown === 'machine' && several ? (
                <DropdownSelect
                  quiet
                  matchTriggerWidth
                  label="Computer"
                  tooltip={scopeDescription(shown)}
                  value={machine}
                  onChange={setPicked}
                  options={machines.map(({ key }) => ({ value: key, label: machineTitle(key) }))}
                  icon={<ScopeIcon size={13} className="shrink-0" />}
                  className="mb-1 flex h-7 w-full min-w-0 items-center gap-2 rounded-md px-2 text-left text-[13px] text-secondary hover:bg-hover hover:text-primary"
                />
              ) : (
                <div title={scopeDescription(shown)} className="flex h-7 items-center gap-2 px-2 mb-1 text-[13px] text-muted">
                  <ScopeIcon size={13} className="shrink-0" />
                  <span className="truncate">{scopeTitle(shown)}</span>
                </div>
              )}
              {scoped.map(({ id, title, icon: PageIcon }) => (
                <button
                  type="button"
                  key={id}
                  onClick={() => jumpTo(id)}
                  aria-current={id === activeId ? 'page' : undefined}
                  className={`mb-0.5 w-full h-[30px] px-2 flex items-center gap-2 rounded-md text-[13px] font-medium ${
                    id === activeId ? 'bg-row-selected text-primary' : 'text-secondary hover:bg-hover hover:text-primary'
                  }`}
                >
                  <PageIcon size={15} className="shrink-0" />
                  {title}
                </button>
              ))}
            </div>
          )
        })}
        {navPages.length === 0 && <span className="block px-3 py-2 text-xs text-muted">No matches</span>}
      </nav>
    </div>
  )

  const content = (
    <main className="relative h-full min-w-0 flex-1 flex flex-col text-primary">
      <OverlayHeader title="Settings">
        {desktop && (
          <Tooltip label="Open the file with your personal settings">
            <button
              onClick={() => void openSettingsFile()}
              className="flex items-center gap-1.5 px-2 h-7 rounded-md text-secondary hover:bg-hover hover:text-primary text-xs"
            >
              <BracketsCurly size={14} />
              Open settings.json
            </button>
          </Tooltip>
        )}
        <Tooltip label="Restore your personal settings to their defaults (the Workspaces settings stay)">
          <button
            type="button"
            onClick={restoreDefaults}
            aria-label={confirmingReset ? 'Confirm restore' : 'Restore defaults'}
            className={`flex items-center justify-center gap-1.5 h-7 rounded-md text-secondary hover:bg-hover hover:text-primary text-xs ${confirmingReset ? 'px-2' : 'w-7'}`}
          >
            <RotateCcw size={14} />
            {confirmingReset && 'Confirm restore'}
          </button>
        </Tooltip>
      </OverlayHeader>
      <div ref={scrollRef} className="flex-1 overflow-y-auto px-6 py-5">
        <div className="w-full max-w-[860px] mx-auto flex flex-col gap-16 pb-12">
          {SETTINGS_SCOPES.map((shown) => {
            const scoped = pages.filter((p) => p.scope === shown)
            if (!allPages.some((p) => p.scope === shown)) return null
            const hidden = searching && !scoped.some((p) => visible.has(p.id))
            return (
              <div key={shown} data-scope={shown} hidden={hidden} className="flex scroll-mt-5 flex-col gap-7">
                <header className="px-1 border-b border-subtle pb-3">
                  <h2 className="text-base font-semibold text-primary truncate">{scopeTitle(shown)}</h2>
                  <p className="text-xs text-muted mt-0.5">{scopeDescription(shown)}</p>
                </header>
                {shown === 'machine' ? <WhileConnected machine={machine}>{scoped.map(renderPage)}</WhileConnected> : scoped.map(renderPage)}
              </div>
            )
          })}
          {query !== '' && visible.size === 0 && (
            <div className="py-10 text-center text-sm text-muted">No settings match “{rawQuery.trim()}”.</div>
          )}
        </div>
      </div>
    </main>
  )

  return (
    // Escape clears the search first, then closes.
    <OverlayModal onClose={onClose} label="Settings" onEscape={() => (rawQuery ? setRawQuery('') : onClose())}>
      <div className="flex min-h-0 flex-1 flex-row">
        <aside className="flex w-[220px] shrink-0 flex-col border-r border-subtle bg-surface-0/40 pt-3">{navigation}</aside>
        {content}
      </div>
    </OverlayModal>
  )
}
