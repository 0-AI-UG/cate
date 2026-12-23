import { describe, expect, it } from 'vitest'
import { ensureSkillName, parseFrontmatter, parseRepo, parseSkillRepo, skillPathSegments, slugifySkillName } from '../contract'

describe('parseFrontmatter', () => {
  it('extracts name, description and tags', () => {
    const { fm, tags } = parseFrontmatter(`---\nname: pdf-tools\ndescription: Fill and merge PDFs\ntags: pdf, documents\n---\n\nBody`)
    expect(fm.name).toBe('pdf-tools')
    expect(fm.description).toBe('Fill and merge PDFs')
    expect(tags).toEqual(['pdf', 'documents'])
  })

  it('strips wrapping quotes from values', () => {
    expect(parseFrontmatter(`---\nname: "quoted"\n---\n`).fm.name).toBe('quoted')
  })

  it('returns empty maps when there is no frontmatter', () => {
    expect(parseFrontmatter('just a body')).toEqual({ fm: {}, tags: [] })
  })

  it.each([
    ['>', 'First line second line'],
    ['|', 'First line\nsecond line'],
  ])('parses %s block descriptions', (style, expected) => {
    expect(parseFrontmatter(`---\nname: demo\ndescription: ${style}\n  First line\n  second line\n---\n`).fm.description).toBe(expected)
  })

  it.each(['\n', '\r\n'])('parses Vercel-style plain multiline descriptions with %j line endings', (newline) => {
    const text = [
      '---',
      'name: vercel-composition-patterns',
      'description:',
      '  React composition patterns that scale. Use when refactoring components with',
      '  boolean prop proliferation, building flexible component libraries, or',
      '  designing reusable APIs.',
      'license: MIT',
      'metadata:',
      '  author: vercel',
      'tags: [react, composition]',
      '---',
    ].join(newline)
    const { fm, tags } = parseFrontmatter(text)
    expect(fm.description).toBe('React composition patterns that scale. Use when refactoring components with boolean prop proliferation, building flexible component libraries, or designing reusable APIs.')
    expect(fm.license).toBe('MIT')
    expect(fm.metadata).toBe('')
    expect(tags).toEqual(['react', 'composition'])
  })

  it('folds plain descriptions that start inline and preserves paragraph breaks', () => {
    const { fm } = parseFrontmatter('---\ndescription: First line\n  continued here.\n\n  Second paragraph.\nname: demo\n---')
    expect(fm.description).toBe('First line continued here.\nSecond paragraph.')
    expect(fm.name).toBe('demo')
  })

  it('preserves quoted descriptions and empty description values', () => {
    expect(parseFrontmatter('---\ndescription: "Use React: composition patterns"\n---').fm.description).toBe('Use React: composition patterns')
    expect(parseFrontmatter('---\ndescription:\nname: demo\n---').fm.description).toBe('')
  })
})

describe('ensureSkillName', () => {
  it('replaces an existing name', () => {
    const out = ensureSkillName(`---\nname: old\ndescription: d\n---\nbody`, 'new')
    expect(out).toContain('name: new')
    expect(out).not.toContain('name: old')
    expect(out).toContain('description: d')
    expect(out).toContain('body')
  })

  it('adds a name when the frontmatter has none', () => {
    const out = ensureSkillName(`---\ndescription: d\n---\nbody`, 'added')
    expect(out).toContain('name: added')
    expect(out).toContain('description: d')
  })

  it('prepends a frontmatter block when the file has none', () => {
    const out = ensureSkillName('just a body', 'fresh')
    expect(out.startsWith('---\nname: fresh\n---')).toBe(true)
    expect(out).toContain('just a body')
  })
})

describe('parseRepo', () => {
  it('parses owner/name and GitHub URLs', () => {
    expect(parseRepo('anthropics/skills')).toEqual({ owner: 'anthropics', name: 'skills' })
    expect(parseRepo('https://github.com/foo/bar.git')).toEqual({ owner: 'foo', name: 'bar' })
    expect(parseRepo('github.com/foo/bar/')).toEqual({ owner: 'foo', name: 'bar' })
  })

  it('throws on an invalid repo', () => {
    expect(() => parseRepo('not-a-repo')).toThrow()
  })
})

describe('slugifySkillName', () => {
  it('produces an OpenCode-safe slug', () => {
    expect(slugifySkillName('PDF Tools!')).toBe('pdf-tools')
    expect(slugifySkillName('  Weird __ Name -- ')).toBe('weird-name')
    expect(slugifySkillName('   ')).toBe('skill')
  })
})

describe('skillPathSegments', () => {
  it('rejects paths that escape the bundle', () => {
    expect(skillPathSegments('references/guide.md')).toEqual(['references', 'guide.md'])
    for (const bad of ['../x', '/abs', 'a//b', './a', 'C:\\x']) expect(() => skillPathSegments(bad)).toThrow('Unsafe')
  })
})

it('parseSkillRepo reads a repo, its address or a folder in it, and nothing else', () => {
  expect(parseSkillRepo(' owner/repo ')).toEqual({ repo: 'owner/repo' })
  expect(parseSkillRepo('https://github.com/owner/my.repo.git')).toEqual({ repo: 'owner/my.repo' })
  expect(parseSkillRepo('github.com/owner/repo/tree/main/a/skills/?tab=readme')).toEqual({ repo: 'owner/repo', ref: 'main', path: 'a/skills' })
  expect(parseSkillRepo('https://github.com/owner/repo/blob/main/a/SKILL.md')).toEqual({ repo: 'owner/repo', ref: 'main', path: 'a' })
  for (const text of ['', 'owner', 'github.com/owner', 'https://gitlab.com/owner/repo', 'a/b/c']) expect(parseSkillRepo(text)).toBeNull()
})
