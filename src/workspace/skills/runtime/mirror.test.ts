import path from 'node:path'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createLogger } from '@kernel/log/contract'
import { createDirLocks } from './files'
import { createSkillMirror, type DesiredSkills } from './mirror'
import { memorySkillFiles } from './testSupport'

const TARGET = '/repo/.cate/worktrees/feature'
const DEMO = `${TARGET}/.cate/skills/demo/SKILL.md`
const OWNED = `${TARGET}/.cate/skills-mirror.json`

const warn = vi.fn()
let files: Map<string, string>
let dirs: Set<string>
let failRename: (to: string) => boolean
let gitignores: string[]
let sync: ReturnType<typeof createSkillMirror>['sync']

const want = (skills: Record<string, string | null>): DesiredSkills =>
  new Map(Object.entries(skills).map(([name, text]) => [name, text === null ? null : [{ relPath: 'SKILL.md', bytes: Buffer.from(text) }]]))
const owned = () => Object.keys(JSON.parse(files.get(OWNED) ?? '{"skills":{}}').skills)

beforeEach(() => {
  files = new Map()
  dirs = new Set([TARGET])
  failRename = () => false
  gitignores = []
  warn.mockReset()
  const memory = memorySkillFiles(files, dirs)
  ;({ sync } = createSkillMirror({
    files: { ...memory, rename: async (from, to) => { if (failRename(to)) throw new Error('injected'); return memory.rename(from, to) } },
    withDirs: createDirLocks(),
    log: { ...createLogger('test'), warn },
    ensureCateGitignore: async (dir) => { gitignores.push(dir) },
  }))
})

describe('skill copies', () => {
  it('copies, updates and removes what Cate wrote, and records it', async () => {
    await sync(TARGET, want({ demo: 'one' }))
    expect(files.get(DEMO)).toBe('one')
    expect(owned()).toEqual(['demo'])
    expect(gitignores).toEqual([path.join(TARGET, '.cate')])
    await sync(TARGET, want({ demo: 'two' }))
    expect(files.get(DEMO)).toBe('two')
    await sync(TARGET, want({}))
    expect([...files.keys()]).toEqual([OWNED])
    expect(owned()).toEqual([])
  })

  it('never touches a copy a person edited, neither to update nor to remove it', async () => {
    await sync(TARGET, want({ demo: 'one' }))
    files.set(DEMO, 'mine')
    await sync(TARGET, want({ demo: 'two' }))
    expect(files.get(DEMO)).toBe('mine')
    expect(owned()).toEqual([])
    await sync(TARGET, want({}))
    expect(files.get(DEMO)).toBe('mine')
  })

  it('never touches a folder a person put there', async () => {
    files.set(DEMO, 'mine')
    await sync(TARGET, want({ demo: 'one' }))
    await sync(TARGET, want({}))
    expect(files.get(DEMO)).toBe('mine')
    expect(files.has(OWNED)).toBe(false)
  })

  it('keeps a copy whose source files are missing, and restores a deleted one', async () => {
    await sync(TARGET, want({ demo: 'one' }))
    await sync(TARGET, want({ demo: null }))
    expect(files.get(DEMO)).toBe('one')
    files.delete(DEMO)
    dirs.delete(`${TARGET}/.cate/skills/demo`)
    await sync(TARGET, want({ demo: 'one' }))
    expect(files.get(DEMO)).toBe('one')
  })

  it('looks at one skill only when asked to', async () => {
    await sync(TARGET, want({ demo: 'one', other: 'x' }))
    await sync(TARGET, want({ demo: 'two' }), 'demo')
    expect(files.get(DEMO)).toBe('two')
    expect(owned().sort()).toEqual(['demo', 'other'])
  })

  it('a failed update leaves the old copy and is only logged', async () => {
    await sync(TARGET, want({ demo: 'one' }))
    failRename = (to) => to.endsWith('skills-mirror.json')
    await sync(TARGET, want({ demo: 'two' }))
    expect(files.get(DEMO)).toBe('one')
    expect(warn).toHaveBeenCalled()
    failRename = () => false
    await sync(TARGET, want({ demo: 'two' }))
    expect(files.get(DEMO)).toBe('two')
  })
})
