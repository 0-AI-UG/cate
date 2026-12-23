import { describe, it, expect, vi } from 'vitest'
import { curateSkills, foundOrKept, isSourceSkill } from './build-skills-index.mjs'

// The registry curation applies two independent quality floors:
//   - description floor: applies to EVERYONE (a descriptionless skill renders as
//     a broken empty row in the skills menu, no matter who authored it).
//   - star floor: waived for first-party skills (Cate's own ship regardless of
//     adoption), enforced for everyone else.
describe('curateSkills', () => {
  const firstPartyIds = new Set(['cate'])

  const entry = (over) => ({
    id: 'cate/example',
    name: 'Example',
    description: 'A described skill.',
    tags: [],
    format: 'skill-md',
    source: { repo: '0-AI-UG/cate', ref: 'main', path: 'skills/example' },
    provenance: 'curated',
    sourceId: 'cate',
    ...over,
  })

  it('drops a first-party skill with no description (description floor is not waived)', () => {
    const entries = [
      entry({ id: 'cate/described', description: 'Has a description.' }),
      entry({ id: 'cate/blank', description: '' }),
      entry({ id: 'cate/whitespace', description: '   ' }),
    ]
    const curated = curateSkills(entries, firstPartyIds)
    const ids = curated.map((s) => s.id)
    expect(ids).toContain('cate/described')
    expect(ids).not.toContain('cate/blank')
    expect(ids).not.toContain('cate/whitespace')
  })

  it('keeps a described first-party skill below the star floor (star floor is waived)', () => {
    const entries = [
      entry({ id: 'cate/low-stars', description: 'Described.', stars: 3 }),
    ]
    const curated = curateSkills(entries, firstPartyIds)
    expect(curated.map((s) => s.id)).toContain('cate/low-stars')
    expect(curated[0].firstParty).toBe(true)
  })

  it('enforces both floors for third-party skills', () => {
    const entries = [
      entry({ id: 'other/no-desc', sourceId: 'other', description: '', stars: 50_000 }),
      entry({ id: 'other/low-stars', sourceId: 'other', description: 'Described.', stars: 5 }),
      entry({ id: 'other/good', sourceId: 'other', description: 'Described.', stars: 50_000 }),
    ]
    const ids = curateSkills(entries, firstPartyIds).map((s) => s.id)
    expect(ids).toEqual(['other/good'])
  })

  it('requires at least 10,000 stars for every external source', () => {
    const entries = [
      entry({ id: 'openai-plugins/example', sourceId: 'openai-plugins', stars: 7_000 }),
      entry({ id: 'other/below', sourceId: 'other', stars: 9_999 }),
      entry({ id: 'other/unknown', sourceId: 'other' }),
      entry({ id: 'other/at-floor', sourceId: 'other', stars: 10_000 }),
    ]
    const curated = curateSkills(entries, firstPartyIds)
    expect(curated.map((s) => s.id)).toEqual(['other/at-floor'])
    expect(curated[0].firstParty).toBeUndefined()
  })
})

it('keeps what the last index had of a source that gives nothing, and warns', () => {
  const log = vi.spyOn(console, 'log').mockImplementation(() => {})
  const last = [{ id: 'a/x', sourceId: 'a' }, { id: 'b/y', sourceId: 'b' }]
  const src = { id: 'a', repo: 'o/a', path: 'skills' }
  expect(foundOrKept(src, [{ id: 'a/z', sourceId: 'a' }], last)).toEqual([{ id: 'a/z', sourceId: 'a' }])
  expect(log).not.toHaveBeenCalled()
  expect(foundOrKept(src, [], last)).toEqual([last[0]])
  expect(foundOrKept(src, [], last, 'GitHub 500')).toEqual([last[0]])
  expect(log.mock.calls.map(([line]) => line)).toEqual([
    expect.stringContaining('::warning title=Skill source o/a::no SKILL.md under "skills"'),
    expect.stringContaining('GitHub 500'),
  ])
  log.mockRestore()
})

it('waives the star floor, not the description, for a trusted publisher', () => {
  const skill = (id, description) => ({ id, sourceId: 'maker', description, stars: 90 })
  expect(curateSkills([skill('maker/a', 'Described.'), skill('maker/b', '')], new Set(), new Set(['maker'])).map((s) => s.id)).toEqual(['maker/a'])
})

it('takes skills under the source path, not those in hidden folders, fixtures or retired ones there', () => {
  const taken = (paths, base) => paths.filter((p) => isSourceSkill(p, base))
  expect(taken(['SKILL.md', 'a/SKILL.md', '.claude/skills/b/SKILL.md', 'test/fixtures/c/SKILL.md', 'deprecated/d/SKILL.md', 'a/README.md'], '')).toEqual(['SKILL.md', 'a/SKILL.md'])
  expect(taken(['skills/.curated/a/SKILL.md', 'skills/.system/b/SKILL.md', 'skills/.curated/SKILL.md'], 'skills/.curated')).toEqual(['skills/.curated/a/SKILL.md', 'skills/.curated/SKILL.md'])
})
