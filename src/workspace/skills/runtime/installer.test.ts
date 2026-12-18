import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import type { SkillFile, SkillToInstall } from '../contract'
import { createDirLocks, nodeSkillFiles, type SkillFiles } from './files'
import { createSkillInstaller } from './installer'
import { memorySkillFiles } from './testSupport'

const norm = (value: string): string => value.replace(/\\/g, '/')
const skill = (name: string, extra: Partial<SkillToInstall> = {}): SkillToInstall =>
  ({ id: `owner/${name}`, name, description: `About ${name}`, source: { repo: 'owner/repo', ref: 'main', path: `skills/${name}` }, ...extra })
const body = (text = 'body'): SkillFile[] => [{ relPath: 'SKILL.md', text }]

describe('installer on an in-memory workspace', () => {
  const WS = '/workspace'
  const MANIFEST = `${WS}/.cate/skills.json`
  let files: Map<string, string>
  let dirs: Set<string>
  let installer: ReturnType<typeof createSkillInstaller>

  beforeEach(() => {
    files = new Map()
    dirs = new Set([WS])
    installer = createSkillInstaller({ files: memorySkillFiles(files, dirs), withDirs: createDirLocks(), root: WS })
  })

  it('installs into .cate/skills once and lists where the skill came from, without paths', async () => {
    await installer.install(skill('Demo Skill'), [{ relPath: 'SKILL.md', text: '---\nname: wrong\n---\nbody' }, { relPath: 'references/guide.md', text: 'guide' }])
    expect([...files.keys()].sort()).toEqual([MANIFEST, `${WS}/.cate/skills/demo-skill/SKILL.md`, `${WS}/.cate/skills/demo-skill/references/guide.md`])
    expect(files.get(`${WS}/.cate/skills/demo-skill/SKILL.md`)).toContain('name: demo-skill')
    expect(JSON.parse(files.get(MANIFEST)!)).toEqual({ skills: [{
      name: 'demo-skill', description: 'About Demo Skill', id: 'owner/Demo Skill', source: { repo: 'owner/repo', ref: 'main', path: 'skills/Demo Skill' },
    }] })
    expect(files.get(MANIFEST)).not.toContain(WS)

    await installer.uninstall('demo-skill')
    expect([...files.keys()]).toEqual([MANIFEST])
    expect(await installer.readManifest()).toEqual([])
  })

  it('ignores rows of another shape and names that are no folder name', async () => {
    const good = { name: 'ok', description: '', id: 'a/ok', source: { repo: 'a/b', ref: 'main', path: '' } }
    files.set(MANIFEST, JSON.stringify({
      skills: [
        { skillId: 'owner/demo', name: 'demo', targetId: 'codex', path: '/w/.codex/skills/demo/SKILL.md', origin: 'local' },
        { ...good, name: '../../escape' }, { ...good, name: 'no-source', source: null }, null, good,
      ],
      seeded: ['cate/cate-cli:codex'],
    }))
    expect(await installer.readManifest()).toEqual([good])
  })

  it('rejects traversal paths before changing the workspace or manifest', async () => {
    files.set(MANIFEST, 'before')
    const beforeDirs = new Set(dirs)
    await expect(installer.install(skill('demo'), [...body(), { relPath: '../../outside.md', text: 'escaped' }])).rejects.toThrow('Unsafe skill file path')
    expect(dirs).toEqual(beforeDirs)
    expect(files.get(MANIFEST)).toBe('before')
    await expect(installer.uninstall('../..')).rejects.toThrow('Unsafe')
  })
})

describe('installer on disk', () => {
  let cwd: string
  let host: SkillFiles
  let installer: ReturnType<typeof createSkillInstaller>
  const at = (rel: string) => path.join(cwd, '.cate/skills', rel)
  const read = (rel: string) => fs.readFile(at(rel), 'utf8')

  beforeEach(async () => {
    cwd = await fs.mkdtemp(path.join(os.tmpdir(), 'cate-skill-lifecycle-'))
    host = { ...nodeSkillFiles }
    installer = createSkillInstaller({ files: host, withDirs: createDirLocks(), root: cwd })
  })
  afterEach(async () => { await fs.rm(cwd, { recursive: true, force: true }) })

  it('serializes installations against one manifest', async () => {
    await Promise.all([installer.install(skill('second'), body()), installer.install(skill('first'), body())])
    expect((await installer.readManifest()).map((row) => row.name)).toEqual(['first', 'second'])
  })

  it('an update replaces the skill\'s files and keeps a person\'s own', async () => {
    await installer.install(skill('demo'), [...body('v1'), { relPath: 'asset.bin', base64: Buffer.from([0xff, 0]).toString('base64') }])
    await fs.writeFile(at('demo/user.md'), 'my notes')
    await installer.install(skill('demo'), body('v2'))
    expect(await read('demo/SKILL.md')).toContain('v2')
    expect(await read('demo/user.md')).toBe('my notes')
    expect(await fs.readFile(at('demo/asset.bin'))).toEqual(Buffer.from([0xff, 0]))
  })

  it('refuses a folder another skill or a person has', async () => {
    await installer.install(skill('review'), body('mine'))
    await expect(installer.install(skill('review', { id: 'other/review' }), body('other'))).rejects.toThrow(/already in this workspace/)
    expect(await read('review/SKILL.md')).toContain('mine')
    await fs.mkdir(at('by-hand'))
    await fs.writeFile(at('by-hand/SKILL.md'), 'hand')
    await expect(installer.install(skill('by-hand'), body())).rejects.toThrow(/already in this workspace/)
    expect(await read('by-hand/SKILL.md')).toBe('hand')
  })

  it('rolls the files back when they or the manifest cannot be published', async () => {
    await installer.install(skill('owned'), body('v1'))
    const manifest = await installer.readManifest()
    for (const fails of ['/owned', '/.cate/skills.json']) {
      host.rename = async (from, to) => {
        if (norm(to).endsWith(fails) && !norm(from).includes('.skills-backup-')) throw new Error('injected')
        return nodeSkillFiles.rename(from, to)
      }
      await expect(installer.install(skill('owned'), body('v2'))).rejects.toThrow('injected')
      host.rename = nodeSkillFiles.rename
      expect(await read('owned/SKILL.md')).toContain('v1')
      expect(await installer.readManifest()).toEqual(manifest)
      expect((await fs.readdir(path.join(cwd, '.cate'))).sort()).toEqual(['skills', 'skills.json'])
    }
  })

  it('keeps the skill when its folder cannot be removed', async () => {
    await installer.install(skill('demo'), body())
    host.rename = async () => { throw new Error('locked') }
    await expect(installer.uninstall('demo')).rejects.toThrow('locked')
    expect(await installer.readManifest()).toHaveLength(1)
    expect(await read('demo/SKILL.md')).toContain('body')
  })
})
