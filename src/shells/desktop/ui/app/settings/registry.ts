// The settings window's pages: one list of topics. Each slice owner's page
// registers here (the window never imports a module's page by name): ui/app
// registers the pages of the modules below it at start, the desktop shell
// registers its own (General, Updates), and higher modules register theirs.
// A page edits this device's settings, a machine's, or both; rows of a
// machine sit in `ComputerSettings`.

import { useSyncExternalStore, type ComponentType } from 'react'
import type { LucideIcon } from 'lucide-react'

export interface SettingsPageProps {
  /** The machine whose settings show (its key). */
  machine: string
  /** A workspace open on that machine, the shown one if it is there. */
  workspaceId: string | null
}

export interface SettingsPage {
  /** Stable, lowercase; `openSettings(id)` scrolls to it. */
  id: string
  title: string
  icon: LucideIcon
  /** Position in the list; lower first. */
  order: number
  component: ComponentType<SettingsPageProps>
}

const pages = new Map<string, SettingsPage>()
const listeners = new Set<() => void>()
let snapshot: readonly SettingsPage[] = []

const changed = (): void => {
  snapshot = [...pages.values()].sort((a, b) => a.order - b.order)
  for (const l of [...listeners]) l()
}

/** Registers a page; a second page with the same id replaces the first. */
export function registerSettingsPage(page: SettingsPage): () => void {
  pages.set(page.id, page)
  changed()
  return () => {
    if (pages.get(page.id) !== page) return
    pages.delete(page.id)
    changed()
  }
}

export function settingsPages(): readonly SettingsPage[] {
  return snapshot
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function useSettingsPages(): readonly SettingsPage[] {
  return useSyncExternalStore(subscribe, settingsPages)
}

/** The page a section id or title names, else the first page. */
export function resolveSectionId(section: string | undefined, available: readonly SettingsPage[]): string | undefined {
  if (!section) return available[0]?.id
  const id = section.toLowerCase()
  return available.find((p) => p.id === id || p.title.toLowerCase() === id)?.id ?? available[0]?.id
}
