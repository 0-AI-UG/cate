import { describe, expect, it } from 'vitest'
import { NO_SKILL_FILTER, skillCatalog, skillsByRepo, skillSearchTerms, skillSourceUrl, skillToReinstall } from './catalog'
import type { SkillEntry, WorkspaceSkill } from './types'

const entry = (id: string, patch: Partial<SkillEntry> = {}): SkillEntry => ({
  id, name: id, description: '', tags: [], format: 'skill-md',
  source: { repo: 'org/repo', ref: 'main', path: id }, provenance: 'curated', sourceId: 'curated', ...patch,
})
const here = (name: string, patch: Partial<WorkspaceSkill> = {}): WorkspaceSkill =>
  ({ name, title: name, description: '', state: 'installed', path: `/w/${name}`, ...patch })

describe('skillCatalog', () => {
  const ids = (entries: SkillEntry[]) => entries.map((entry) => entry.id)

  it('puts Cate\'s own first, then the rest in the order asked for', () => {
    const index = [
      entry('b', { stars: 1, updatedAt: '2026-12-02T00:00:00Z' }),
      entry('a', { stars: 5, updatedAt: '2026-12-01T00:00:00Z' }),
      entry('cate', { firstParty: true }),
    ]
    expect(ids(skillCatalog(index, [], NO_SKILL_FILTER))).toEqual(['cate', 'a', 'b'])
    expect(ids(skillCatalog(index, [], { order: 'updated' }))).toEqual(['cate', 'b', 'a'])
    expect(ids(skillCatalog([...index].reverse(), [], { order: 'name' }))).toEqual(['cate', 'a', 'b'])
  })

  it('finds skills by all search terms, the one named first', () => {
    const index = [entry('canvas', { stars: 9, description: 'makes a pdf' }), entry('pdf-tools', { stars: 5, description: 'Merge PDFs' }), entry('pdf', { stars: 1 })]
    expect(ids(skillCatalog(index, ['pdf'], NO_SKILL_FILTER))).toEqual(['pdf', 'pdf-tools', 'canvas'])
    expect(ids(skillCatalog(index, skillSearchTerms('  PDF  merge '), NO_SKILL_FILTER))).toEqual(['pdf-tools'])
  })

  it('narrows to a repository, recent changes and what is not added', () => {
    const now = Date.parse('2026-12-19T00:00:00Z')
    const index = [
      entry('new', { updatedAt: '2026-12-10T00:00:00Z' }),
      entry('old', { updatedAt: '2026-01-10T00:00:00Z', source: { repo: 'x/y', ref: 'main', path: '' } }),
      entry('undated'),
    ]
    expect(ids(skillCatalog(index, [], { order: 'stars', repo: 'x/y' }))).toEqual(['old'])
    expect(ids(skillCatalog(index, [], { order: 'stars', recent: true }, [], now))).toEqual(['new'])
    expect(ids(skillCatalog(index, [], { order: 'name', hideAdded: true }, [here('new', { id: 'new' })]))).toEqual(['undated', 'old'])
  })
})

it('groups catalog skills by repository in the order they come', () => {
  const from = (id: string, repo: string) => entry(id, { source: { repo, ref: 'main', path: id } })
  const groups = skillsByRepo([from('a', 'o/one'), from('b', 'o/two'), from('c', 'o/one')])
  expect(groups.map(({ repo, skills }) => [repo, skills.map((skill) => skill.id)])).toEqual([['o/one', ['a', 'c']], ['o/two', ['b']]])
})

describe('skillToReinstall', () => {
  const source = { repo: 'a/b', ref: 'main', path: 'pdf' }
  it('takes the known source, else the one catalog skill of that name', () => {
    expect(skillToReinstall('pdf', here('pdf', { state: 'missing', id: 'x/pdf', source }), [])).toMatchObject({ id: 'x/pdf', name: 'pdf', source })
    expect(skillToReinstall('pdf-tools', undefined, [entry('one', { name: 'PDF Tools' }), entry('two')])?.id).toBe('one')
    expect(skillToReinstall('pdf', undefined, [entry('a/pdf', { name: 'pdf' }), entry('b/pdf', { name: 'pdf' })])).toBeNull()
  })
})

it('links to a skill\'s folder on GitHub', () => {
  expect(skillSourceUrl({ repo: 'a/b', ref: 'main', path: 'skills/pdf' })).toBe('https://github.com/a/b/tree/main/skills/pdf')
  expect(skillSourceUrl({ repo: 'a/b', ref: '', path: '' })).toBe('https://github.com/a/b')
})
