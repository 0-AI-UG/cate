// The settings window: a nav (search, the topics, scroll-spy) beside a
// scrollable column of pages, one list. With several machines known, the one
// picker at the top says whose settings the machine rows of every page show
// (`ComputerSettings`): the shown workspace's machine unless picked.
//
// The search box filters rows across every page (SettingsSearchContext from
// kernel/interaction); empty pages collapse and the nav lists only pages with matches.
// It is a modal over the workspace: the nav on the left of the card, the
// pages beside it.

import { DropdownSelect, SearchField, Tooltip } from '../../kernel/interaction'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { Braces as BracketsCurly, Laptop, RotateCcw } from 'lucide-react'
import { machineOf, THIS_MACHINE } from '@client/machines'
import { SettingsSearchContext } from '../../kernel/interaction'
import { clientSettingsTable } from '../../../settings'
import { clientSettings } from '../../kernel/settings'
import { createLogger } from '@kernel/log/contract'
import { OverlayHeader, OverlayModal } from '../chrome/chrome'
import { useDesktopPort } from '../desktop'
import { clientApp } from '../app'
import { useMachineList } from '../../client/machines'
import { resolveSectionId, useSettingsPages, type SettingsPage } from './registry'

const log = createLogger('settings')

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

export function SettingsWindow({ workspaceId: activeId, section, machine: asked, onClose }: SettingsWindowProps): JSX.Element {
  const { machines, open } = useMachineList(clientApp().machines)
  const [picked, setPicked] = useState(asked)
  useEffect(() => setPicked(asked), [asked, activeId])
  const machine = picked && machines.some((known) => known.key === picked) ? picked : activeId ? machineOf(activeId) : THIS_MACHINE
  const workspaceId = activeId && machineOf(activeId) === machine ? activeId : open.find((id) => machineOf(id) === machine) ?? null
  const pages = useSettingsPages()
  const desktop = useDesktopPort()
  const scrollRef = useRef<HTMLDivElement>(null)
  const [rawQuery, setRawQuery] = useState('')
  const [confirmingReset, setConfirmingReset] = useState(false)
  const [activeIds, setActiveIds] = useState<Set<string>>(() => new Set())
  const [visible, setVisible] = useState<Set<string>>(() => new Set(pages.map((p) => p.id)))
  const query = rawQuery.trim().toLowerCase()

  // Scroll to the requested page on open.
  useEffect(() => {
    setRawQuery('')
    setConfirmingReset(false)
    const target = resolveSectionId(section, pages)
    if (!target) return
    setActiveIds(new Set([target]))
    const root = scrollRef.current
    const show = () => root?.querySelector(`#${sectionDomId(target)}`)?.scrollIntoView?.({ block: 'start', behavior: 'auto' })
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

  // Scroll-spy: every page overlapping the viewport is active.
  useEffect(() => {
    const root = scrollRef.current
    if (!root) return
    const onScroll = () => {
      const sections = Array.from(root.querySelectorAll<HTMLElement>('[data-section-id]'))
      const rootRect = root.getBoundingClientRect()
      const inView = sections
        .filter((s) => {
          if (s.hidden) return false
          const rect = s.getBoundingClientRect()
          return rect.bottom > rootRect.top && rect.top < rootRect.bottom
        })
        .map((s) => s.dataset.sectionId)
        .filter((id): id is string => Boolean(id))
      const fallback = sections.find((s) => !s.hidden)?.dataset.sectionId
      setActiveIds(new Set(inView.length > 0 ? inView : fallback ? [fallback] : []))
    }
    onScroll()
    root.addEventListener('scroll', onScroll, { passive: true })
    return () => root.removeEventListener('scroll', onScroll)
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
    scrollRef.current?.querySelector(`#${sectionDomId(id)}`)?.scrollIntoView?.({ block: 'start', behavior: 'auto' })
    setActiveIds(new Set([id]))
  }

  const navPages = pages.filter((p) => query === '' || visible.has(p.id))

  const renderPage = (page: SettingsPage): JSX.Element => {
    const sectionMatched = query !== '' && page.title.toLowerCase().includes(query)
    const hidden = query !== '' && !visible.has(page.id)
    const Page = page.component
    return (
      <section key={page.id} id={sectionDomId(page.id)} data-section-id={page.id} hidden={hidden} className="scroll-mt-8">
        <h2 className="text-sm font-medium text-secondary mb-2 px-1">{page.title}</h2>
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
        {navPages.map(({ id, title, icon: PageIcon }) => {
          const active = activeIds.has(id)
          return (
            <button
              type="button"
              key={id}
              onClick={() => jumpTo(id)}
              aria-current={active ? 'page' : undefined}
              className={`mb-0.5 flex h-[30px] w-full items-center gap-2 rounded-md px-2 text-[13px] font-medium ${active ? 'bg-row-selected text-primary' : 'text-secondary hover:bg-hover hover:text-primary'}`}
            >
              <PageIcon size={15} className="shrink-0" />
              <span className="truncate">{title}</span>
            </button>
          )
        })}
        {navPages.length === 0 && <span className="block px-3 py-2 text-xs text-muted">No matches</span>}
      </nav>
    </div>
  )

  const content = (
    <main className="relative h-full min-w-0 flex-1 flex flex-col text-primary">
      <OverlayHeader title="Settings">
        {machines.length > 1 && (
          <DropdownSelect
            quiet
            label="Computer"
            tooltip="The computer whose settings show"
            value={machine}
            onChange={setPicked}
            options={machines.map((known) => ({ value: known.key, label: known.name }))}
            icon={<Laptop size={14} className="shrink-0" />}
            className="flex h-7 min-w-0 max-w-56 items-center gap-1.5 rounded-md px-2 text-xs text-secondary hover:bg-hover hover:text-primary"
          />
        )}
        {desktop && (
          <Tooltip label="Open this device's settings.json">
            <button
              onClick={() => void openSettingsFile()}
              className="flex items-center gap-1.5 px-2 h-7 rounded-md text-secondary hover:bg-hover hover:text-primary text-xs"
            >
              <BracketsCurly size={14} />
              Open settings.json
            </button>
          </Tooltip>
        )}
        <Tooltip label="Restore this device's settings to their defaults (a computer's own settings stay)">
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
        <div className="w-full max-w-[860px] mx-auto flex flex-col gap-7 pb-12">
          {pages.map(renderPage)}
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
