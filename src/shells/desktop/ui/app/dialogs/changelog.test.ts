import { describe, expect, it } from 'vitest'
import { findChangelogRelease, parseChangelog, releasesSince } from './changelog'

const markdown = `# Changelog

## [Unreleased]

### Added

- Not shipped yet.

## [1.2.0-beta.2] - 2026-07-25

A focused beta release.

### Added

- **Browser controls**: Agents can inspect pages.

#### Profiles

- Credential profiles.

### Fixed

- Browser startup.

## [1.1.1] - 2026-07-21 (withdrawn)

- Pulled.

## [1.1.0] - 2026-07-20

### Changed

- Previous change.
`

describe('parseChangelog', () => {
  it('parses release metadata, summaries, sections, and items', () => {
    expect(parseChangelog(markdown)).toEqual([
      {
        version: '1.2.0-beta.2',
        date: '2026-07-25',
        summary: 'A focused beta release.',
        sections: [
          {
            title: 'Added',
            groups: [
              { items: ['**Browser controls**: Agents can inspect pages.'] },
              { title: 'Profiles', items: ['Credential profiles.'] },
            ],
          },
          { title: 'Fixed', groups: [{ items: ['Browser startup.'] }] },
        ],
      },
      {
        version: '1.1.1',
        date: '2026-07-21',
        note: 'withdrawn',
        sections: [{ title: 'Highlights', groups: [{ items: ['Pulled.'] }] }],
      },
      {
        version: '1.1.0',
        date: '2026-07-20',
        sections: [{ title: 'Changed', groups: [{ items: ['Previous change.'] }] }],
      },
    ])
  })

  it('finds an exact version and tolerates a leading v', () => {
    const releases = parseChangelog(markdown)
    expect(findChangelogRelease(releases, 'v1.2.0-beta.2')?.summary).toBe('A focused beta release.')
    expect(findChangelogRelease(releases, '1.2.1')).toBeNull()
  })
})

describe('releasesSince', () => {
  const releases = parseChangelog(markdown)
  const versions = (list: { version: string }[]) => list.map((r) => r.version)

  it('lists every release newer than the one last seen, newest first', () => {
    expect(versions(releasesSince(releases, '1.2.0-beta.2', '1.1.0'))).toEqual(['1.2.0-beta.2', '1.1.1'])
  })

  it('shows only this version when nothing older was seen', () => {
    expect(versions(releasesSince(releases, '1.1.1', ''))).toEqual(['1.1.1'])
    expect(versions(releasesSince(releases, '1.1.1', '1.2.0-beta.2'))).toEqual(['1.1.1'])
  })

  it('has nothing for a version the changelog does not list', () => {
    expect(releasesSince(releases, '9.9.9', '1.1.0')).toEqual([])
  })
})
