// "What's New": a modal with the notes of what changed. After an update
// (the sidebar's update button signals it) it shows every release since the
// version last seen; from the welcome page, the Help menu and the palette,
// this version's notes. A picker shows any older release; the full changelog
// is one link away.

import { useEffect, useMemo, useState, type ReactNode } from 'react'
import { SquareArrowOutUpRight } from 'lucide-react'
import { DropdownSelect, Tooltip } from '../../kernel/interaction'
import changelogMarkdown from '../../../../../../CHANGELOG.md?raw'
import { CHANGELOG_URL, findChangelogRelease, parseChangelog, releasesSince, type ChangelogRelease } from '../dialogs/changelog'
import { openLink } from '../dialogs/WelcomeDialog'
import { tryClientApp } from '../app'
import { TELEMETRY_NOTICE_VERSION, setUiState, useUiState } from '../../kernel/state'
import { useUIStore } from '../state/uiStore'
import type { OverlayViewProps } from '../overlays'
import { OverlayHeader, OverlayModal } from './chrome'

const releases = parseChangelog(changelogMarkdown)

/** The marker color of a changelog section, by its Keep a Changelog title. */
const SECTION_COLORS: Record<string, string> = {
  Added: 'var(--git-added)',
  Changed: 'var(--git-modified)',
  Fixed: 'var(--focus-blue)',
  Removed: 'var(--git-deleted)',
}

/** What a launch does about "What's New": show it once for a new version,
 *  or, on a first install (the tour is its welcome), only note the version. */
export function whatsNewOnLaunch(input: { version: string; seen: string; onboardingCompleted: boolean; hasNotes: boolean }): 'show' | 'record' | 'none' {
  const { version, seen, onboardingCompleted, hasNotes } = input
  if (!version || seen === version) return 'none'
  if (!seen && !onboardingCompleted) return 'record'
  return onboardingCompleted && hasNotes ? 'show' : 'none'
}

export const WHATS_NEW_VIEW = 'whatsNew'

const appVersion = () => tryClientApp()?.version ?? ''

/** Whether this version's notes are waiting to be read: the update button
 *  signals it. A first install only records the version (the tour is its welcome). */
export function useWhatsNewPending(): { pending: boolean; open: () => void } {
  const { loaded, telemetryNoticeAcknowledgedVersion, onboardingCompleted, whatsNewSeenVersion } = useUiState()
  const version = appVersion()
  const ready = loaded && telemetryNoticeAcknowledgedVersion >= TELEMETRY_NOTICE_VERSION
  const next = ready
    ? whatsNewOnLaunch({ version, seen: whatsNewSeenVersion, onboardingCompleted, hasNotes: !!findChangelogRelease(releases, version) })
    : 'none'
  useEffect(() => {
    if (next === 'record') setUiState('whatsNewSeenVersion', version)
  }, [next, version])
  return {
    pending: next === 'show',
    // The version seen before travels as the section: the notes since then show.
    open: () => {
      setUiState('whatsNewSeenVersion', version)
      useUIStore.getState().openOverlay({ view: WHATS_NEW_VIEW, ...(whatsNewSeenVersion && whatsNewSeenVersion !== version ? { section: whatsNewSeenVersion } : {}) })
    },
  }
}

/** Inline Markdown of a changelog line: bold, code, links (as their text). */
function Inline({ text }: { text: string }): JSX.Element {
  const parts: ReactNode[] = []
  const pattern = /\*\*([^*]+)\*\*|`([^`]+)`|\[([^\]]+)\]\([^)]+\)/g
  let last = 0
  for (let m = pattern.exec(text); m; m = pattern.exec(text)) {
    if (m.index > last) parts.push(text.slice(last, m.index))
    if (m[1] !== undefined) parts.push(<strong key={m.index} className="font-medium text-primary">{m[1]}</strong>)
    else if (m[2] !== undefined) parts.push(<code key={m.index} className="rounded bg-surface-3 px-1 py-px font-mono text-[0.92em]">{m[2]}</code>)
    else parts.push(m[3])
    last = m.index + m[0].length
  }
  if (last < text.length) parts.push(text.slice(last))
  return <>{parts}</>
}

function ReleaseNotes({ release, current }: { release: ChangelogRelease; current: boolean }): JSX.Element {
  return (
    <section data-release={release.version} className="border-t border-subtle pt-8 first:border-t-0 first:pt-0">
      <h2 className="flex items-baseline gap-3 text-[18px] font-semibold text-primary">
        Cate {release.version}
        {current && <span className="rounded-full bg-surface-3 px-2 py-0.5 text-[11px] font-medium text-secondary">This version</span>}
      </h2>
      {(release.date || release.note) && (
        <p className="mt-1 text-[12px] text-muted">{[release.date, release.note].filter(Boolean).join(' · ')}</p>
      )}
      {release.summary && (
        <p className="mt-4 text-[14px] leading-relaxed text-primary"><Inline text={release.summary} /></p>
      )}
      {release.sections.map((section) => (
        <div key={section.title} className="mt-6">
          <h3 className="flex items-center gap-2 border-b border-subtle pb-2 text-[15px] font-semibold text-primary">
            <span aria-hidden="true" className="h-2 w-2 rounded-full" style={{ background: SECTION_COLORS[section.title] ?? 'var(--text-muted)' }} />
            {section.title}
          </h3>
          {section.groups.map((group, index) => (
            <div key={group.title ?? index} className="mt-5">
              {group.title && <h4 className="mb-2 text-[13px] font-medium text-primary">{group.title}</h4>}
              <ul className="flex list-disc flex-col gap-2 pl-5 marker:text-muted">
                {group.items.map((item) => (
                  <li key={item} className="text-[13px] leading-relaxed text-secondary"><Inline text={item} /></li>
                ))}
              </ul>
            </div>
          ))}
        </div>
      ))}
    </section>
  )
}

/** The "What's New" modal. `section` is the version seen before an update:
 *  the notes since then show. Showing it counts as seen. */
export function WhatsNewOverlay({ section, onClose }: OverlayViewProps): JSX.Element {
  const version = appVersion()
  const current = findChangelogRelease(releases, version)
  const fresh = useMemo(() => releasesSince(releases, version, section ?? ''), [version, section])
  const [picked, setPicked] = useState<string | null>(null)
  const pickedRelease = picked ? findChangelogRelease(releases, picked) : null
  const shown = pickedRelease ? [pickedRelease] : fresh.length > 0 ? fresh : releases.slice(0, 1)
  useEffect(() => {
    if (version) setUiState('whatsNewSeenVersion', version)
  }, [version])

  const title = !pickedRelease && fresh.length > 1 && section ? `What's New since ${section}` : "What's New"
  const options = useMemo(() => releases.map((release) => ({
    value: release.version,
    label: release === current ? `${release.version} (installed)` : release.version,
  })), [current])

  return (
    <OverlayModal onClose={onClose} label="What's New" width="min(640px, 92vw)" height="min(680px, 76vh)">
      <OverlayHeader title={title}>
        {releases.length > 1 && (
          <DropdownSelect
            quiet
            label="Version"
            value={shown[0]?.version ?? ''}
            onChange={setPicked}
            options={options}
            className="flex h-7 items-center gap-1.5 rounded-md px-2 text-[12px] tabular-nums text-secondary transition-colors hover:bg-hover hover:text-primary"
          />
        )}
        <Tooltip label="Full changelog on GitHub">
          <button
            type="button"
            aria-label="Full changelog on GitHub"
            onClick={() => openLink(CHANGELOG_URL, 'full_changelog')}
            className="flex h-7 w-7 items-center justify-center rounded-md text-muted hover:bg-hover hover:text-primary"
          >
            <SquareArrowOutUpRight size={14} />
          </button>
        </Tooltip>
      </OverlayHeader>
      <div className="min-h-0 flex-1 overflow-y-auto">
        <article data-whats-new className="flex flex-col gap-10 px-6 pb-8 pt-3">
          {shown.map((release) => <ReleaseNotes key={release.version} release={release} current={release === current} />)}
        </article>
      </div>
    </OverlayModal>
  )
}
