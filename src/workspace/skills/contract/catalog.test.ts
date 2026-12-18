import { describe, expect, it } from 'vitest'
import { skillRows, skillSearchTerms, skillSourceUrl, skillToReinstall } from './catalog'
import type { SkillEntry, WorkspaceSkill } from './types'

const entry = (id: string, patch: Partial<SkillEntry> = {}): SkillEntry => ({
  id, name: id, description: '', tags: [], format: 'skill-md',
  source: { repo: 'org/repo', ref: 'main', path: id }, provenance: 'curated', sourceId: 'curated', ...patch,
})
const here = (name: string, patch: Partial<WorkspaceSkill> = {}): WorkspaceSkill =>
  ({ name, title: name, description: '', state: 'installed', path: `/w/${name}`, ...patch })

describe('skillRows', () => {
  it('shows each skill once: the workspace\'s, then Cate\'s own and the rest by stars', () => {
    const index = [entry('b', { stars: 1 }), entry('a', { stars: 5 }), entry('cate', { firstParty: true }), entry('done')]
    const rows = skillRows(index, [here('done', { id: 'done' }), here('by-hand')], [])
    expect(rows.workspace.map((s) => s.name)).toEqual(['done', 'by-hand'])
    expect(rows.catalog.map((e) => e.id)).toEqual(['cate', 'a', 'b'])
  })

  it('puts the skill a search names first', () => {
    const index = [entry('canvas', { stars: 9, description: 'makes a pdf' }), entry('pdf-tools', { stars: 5 }), entry('pdf', { stars: 1 })]
    expect(skillRows(index, [], ['pdf']).catalog.map((row) => row.id)).toEqual(['pdf', 'pdf-tools', 'canvas'])
  })

  it('filters both by all search terms', () => {
    const index = [entry('pdf-tools', { description: 'Merge PDFs' }), entry('other')]
    const rows = skillRows(index, [here('notes'), here('x', { description: 'merge a pdf' })], skillSearchTerms('  PDF  merge '))
    expect(rows.catalog.map((e) => e.id)).toEqual(['pdf-tools'])
    expect(rows.workspace.map((s) => s.name)).toEqual(['x'])
  })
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
