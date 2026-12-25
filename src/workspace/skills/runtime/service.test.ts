import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { isRpcError, RpcError } from '@kernel/rpc/contract'
import { applyOp, createDocument, MAIN_WINDOW, opChanges, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import type { SkillEntry } from '../contract'
import { createSkillsRuntime, type SkillsRuntime, type SkillsRuntimeDeps } from './service'

const BUNDLED = path.join(process.cwd(), 'skills')

let tmp: string
let root: string
let dataDir: string
let trusted: boolean
let checkouts: string[]
let cliSkill: boolean
let online: boolean
let service: SkillsRuntime
let doc: WorkspaceDocument

const change = (next: DocChange) => {
  const result = applyOp(doc, next)
  if (result.error) throw new Error(result.error.message)
  doc = result.doc
}

// A GitHub stand-in serving one repo with one skill.
const fakeFetch = async (url: string): Promise<Response> => {
  if (!online) throw new Error('offline')
  if (url.endsWith('skills-index.json')) return new Response('{"skills":[]}', { status: 200 })
  if (url.includes('/git/trees/')) {
    return Response.json({ tree: [{ path: 'skills/demo/SKILL.md', type: 'blob' }, { path: 'skills/demo/refs/guide.md', type: 'blob' }], truncated: false })
  }
  if (url.startsWith('https://api.github.com/repos/')) return Response.json({ default_branch: 'main', stargazers_count: 1, pushed_at: '' })
  if (url.endsWith('/skills/demo/SKILL.md')) return new Response('---\nname: demo\ndescription: A demo\n---\nbody')
  if (url.endsWith('/skills/demo/refs/guide.md')) return new Response('guide')
  return new Response('missing', { status: 404 })
}

const demoEntry: SkillEntry = {
  id: 'owner-repo/demo', name: 'demo', description: 'A demo', tags: [], format: 'skill-md',
  source: { repo: 'owner/repo', ref: 'main', path: 'skills/demo' }, provenance: 'curated', sourceId: 'owner-repo',
}

const read = (rel: string) => fs.readFile(path.join(root, rel), 'utf8')
const exists = (rel: string) => fs.stat(path.join(root, rel)).then(() => true, () => false)

beforeEach(async () => {
  tmp = await fs.mkdtemp(path.join(os.tmpdir(), 'cate-skills-service-'))
  root = path.join(tmp, 'repo')
  dataDir = path.join(tmp, 'data')
  await fs.mkdir(root)
  trusted = true
  checkouts = []
  cliSkill = true
  online = true
  doc = createDocument()
  service = createService()
})

function createService(fetch: SkillsRuntimeDeps['fetch'] = fakeFetch): SkillsRuntime {
  return createSkillsRuntime({
    root,
    dataPaths: { skillSources: path.join(dataDir, 'skills/sources.json') },
    trust: {
      isTrusted: () => trusted,
      requireTrusted: () => { if (!trusted) throw new RpcError('untrusted') },
    },
    document: { get: () => doc, apply: (op) => { for (const next of opChanges(op)) change(next) } },
    cliEnabled: () => cliSkill,
    bundledSkillsDir: BUNDLED,
    fetch,
    githubToken: async () => undefined,
    listCheckouts: () => checkouts,
  })
}

afterEach(async () => {
  await service.dispose()
  await fs.rm(tmp, { recursive: true, force: true })
})

const MANIFEST = { skills: [{ name: 'demo', description: 'A demo', id: 'owner-repo/demo', source: demoEntry.source }] }
const skills = () => service.state().skills.map(({ name, state }) => `${name} ${state}`)
const put = async (rel: string, text: string) => {
  await fs.mkdir(path.dirname(path.join(root, rel)), { recursive: true })
  await fs.writeFile(path.join(root, rel), text)
}
const worktree = async (name: string) => {
  const checkout = path.join(root, '.cate/worktrees', name)
  await fs.mkdir(checkout, { recursive: true })
  checkouts.push(checkout)
  return checkout
}

describe('installing', () => {
  it('puts a skill into .cate/skills once, tells the clients and takes it away again', async () => {
    const seen: string[][] = []
    service.subscribe(() => { seen.push(skills()) })
    expect(await service.install(demoEntry)).toEqual({ name: 'demo' })
    expect(await read('.cate/skills/demo/SKILL.md')).toContain('body')
    expect(await read('.cate/skills/demo/refs/guide.md')).toBe('guide')
    expect(JSON.parse(await read('.cate/skills.json'))).toEqual(MANIFEST)
    expect((await fs.readdir(root))).toEqual(['.cate'])
    expect(service.state().skills[0]).toEqual({
      name: 'demo', title: 'demo', description: 'A demo', state: 'installed', path: path.join(root, '.cate/skills/demo/SKILL.md'),
      id: 'owner-repo/demo', source: demoEntry.source,
    })
    await service.uninstall('demo')
    expect(await exists('.cate/skills/demo')).toBe(false)
    expect(seen).toEqual([['demo installing'], ['demo installed'], []])
  })

  it('takes an uninstalled skill off every canvas, with its connections, and leaves the others', async () => {
    const rect = { origin: { x: 0, y: 0 }, size: { width: 240, height: 40 } }
    for (const id of ['one', 'two']) {
      change({ kind: 'addPanel', record: { id, type: 'canvas', title: id, canvasId: `c-${id}`, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
      change({ kind: 'addArea', canvasId: `c-${id}`, area: { id: `area-${id}`, rect, title: 'A' } })
      change({ kind: 'addSkill', canvasId: `c-${id}`, skill: { id: `demo-${id}`, names: ['demo'], rect } })
      change({ kind: 'addRelation', relation: { id: `line-${id}`, from: { kind: 'skill', id: `demo-${id}` }, to: { kind: 'area', id: `area-${id}`, port: 'in' } } })
    }
    change({ kind: 'addSkill', canvasId: 'c-one', skill: { id: 'other', names: ['other', 'demo'], rect } })
    await service.install(demoEntry)
    await service.uninstall('demo')
    expect(Object.values(doc.canvases).flatMap((canvas) => Object.values(canvas.skills))).toMatchObject([{ id: 'other', names: ['other'] }])
    expect(doc.relations).toEqual({})
  })

  it('reports a failed install until it works or is dismissed, and an update that failed not at all', async () => {
    online = false
    await expect(service.install(demoEntry)).rejects.toSatisfy((e) => isRpcError(e, 'rejected'))
    expect(service.state().skills[0]).toMatchObject({ name: 'demo', state: 'failed', error: 'offline', id: 'owner-repo/demo' })
    await service.uninstall('demo')
    expect(skills()).toEqual([])
    online = true
    await service.install(demoEntry)
    online = false
    await expect(service.install(demoEntry)).rejects.toThrow('offline')
    expect(skills()).toEqual(['demo installed'])
  })

  it('installs a skill asked for twice at once only once', async () => {
    await Promise.all([service.install(demoEntry), service.install(demoEntry)])
    expect(skills()).toEqual(['demo installed'])
  })

  it('offers the theme skill like any other and keeps cate-cli to itself', async () => {
    const index = await service.index()
    expect(index.filter((e) => e.provenance === 'bundled').map((e) => e.id)).toEqual(['cate/cate-theme'])
    expect(index.some((e) => e.name === 'cate-cli')).toBe(false)
    await service.install(index.find((e) => e.id === 'cate/cate-theme')!)
    expect(await read('.cate/skills/cate-theme/theme.schema.json')).toBe(await fs.readFile(path.join(BUNDLED, 'cate-theme/theme.schema.json'), 'utf8'))
    await expect(service.install({ ...demoEntry, name: 'cate-cli' })).rejects.toThrow(/comes with Cate/)
  })

  it('lists a folder a person put there, by its frontmatter', async () => {
    await put('.cate/skills/house-rules/SKILL.md', '---\nname: House rules\ndescription: How we work\n---\n')
    await put('.cate/skills/empty/readme.md', 'no skill')
    await service.rescan()
    expect(service.state().skills).toEqual([expect.objectContaining({ name: 'house-rules', title: 'House rules', description: 'How we work', state: 'installed' })])
    expect(service.state().skills[0].source).toBeUndefined()
  })
})

describe('opening a workspace', () => {
  it('fetches listed skills whose files are missing', async () => {
    await put('.cate/skills.json', JSON.stringify(MANIFEST))
    await service.rescan()
    expect(skills()).toEqual(['demo missing'])
    await service.restore()
    expect(skills()).toEqual(['demo installed'])
    expect(await read('.cate/skills/demo/SKILL.md')).toContain('body')
    expect(JSON.parse(await read('.cate/skills.json'))).toEqual(MANIFEST)
  })

  it('a skill it cannot fetch is a warning, and stays listed for next time', async () => {
    await put('.cate/skills.json', JSON.stringify(MANIFEST))
    online = false
    await service.restore()
    expect(skills()).toEqual(['demo failed'])
    expect(JSON.parse(await read('.cate/skills.json'))).toEqual(MANIFEST)
  })

  it('ignores the old manifest and leaves agent folders alone', async () => {
    await put('.claude/skills/demo/SKILL.md', 'old')
    await put('.cate/skills.json', JSON.stringify({ skills: [{ skillId: 'owner-repo/demo', name: 'demo', targetId: 'claude-code', path: path.join(root, '.claude/skills/demo/SKILL.md'), origin: 'local' }] }))
    await service.restore()
    expect(skills()).toEqual([])
    expect(await read('.claude/skills/demo/SKILL.md')).toBe('old')
  })
})

describe('closing a workspace', () => {
  it('ends a restore that fetches, and writes nothing after', async () => {
    await put('.cate/skills.json', JSON.stringify(MANIFEST))
    // One file of the skill arrives, the other hangs until it is cut off.
    let hanging = false
    service = createService(async (url, init) => {
      if (!url.endsWith('/refs/guide.md')) return fakeFetch(url)
      hanging = true
      return await new Promise<Response>((_resolve, reject) => {
        init?.signal?.addEventListener('abort', () => reject(new Error('aborted')))
      })
    })
    let restored = false
    const restoring = service.restore().finally(() => { restored = true })
    await vi.waitFor(() => expect(hanging).toBe(true))
    await service.dispose()
    expect(restored).toBe(true)
    await restoring
    expect(await exists('.cate/skills/demo')).toBe(false)
    await expect(service.install(demoEntry)).rejects.toMatchObject({ code: 'gone' })
    await expect(service.restore()).rejects.toMatchObject({ code: 'gone' })
    expect(await exists('.cate/skills/demo')).toBe(false)
  })
})

describe('what an agent is told', () => {
  it('the file in its own directory, in the root and in a worktree', async () => {
    const checkout = await worktree('feature')
    await service.install(demoEntry)
    const reference = { description: 'A demo', path: '.cate/skills/demo/SKILL.md' }
    expect(await service.reference('demo')).toEqual(reference)
    expect(await service.reference('demo', checkout)).toEqual(reference)
    expect(await fs.readFile(path.join(checkout, '.cate/skills/demo/SKILL.md'), 'utf8')).toContain('body')
    // An edit in the root reaches the copy before the agent is told.
    await put('.cate/skills/demo/SKILL.md', 'edited')
    await service.reference('demo', checkout)
    expect(await fs.readFile(path.join(checkout, '.cate/skills/demo/SKILL.md'), 'utf8')).toBe('edited')
  })

  it('the absolute file when its directory has none, and nothing when there is none', async () => {
    await service.install(demoEntry)
    const file = path.join(root, '.cate/skills/demo/SKILL.md')
    expect((await service.reference('demo', path.join(root, 'packages/app'))).path).toBe(file)
    expect((await service.reference('nope')).path).toBeNull()
    expect(service.mark('demo')).not.toBe(service.mark('nope'))
  })

  it('cate-cli, unless the person turned it off; an edited copy stays', async () => {
    const checkout = await worktree('feature')
    expect(service.automatic()).toEqual(['cate-cli'])
    await service.restore()
    expect((await service.reference('cate-cli', checkout)).path).toBe('.cate/skills/cate-cli/SKILL.md')
    expect(await fs.readdir(path.join(checkout, '.cate/skills/cate-cli'))).toContain('references')
    expect(skills()).toEqual([])
    expect(await exists('.cate/skills.json')).toBe(false)
    cliSkill = false
    expect(service.automatic()).toEqual([])
    await service.sync()
    expect(await exists('.cate/skills/cate-cli')).toBe(false)
    expect(await fs.readdir(path.join(checkout, '.cate/skills'))).toEqual([])
    cliSkill = true
    await service.sync()
    await put('.cate/skills/cate-cli/SKILL.md', 'mine')
    cliSkill = false
    await service.sync()
    expect(await read('.cate/skills/cate-cli/SKILL.md')).toBe('mine')
  })

  it('copies go into new worktrees and leave uninstalled skills behind nowhere', async () => {
    await service.install(demoEntry)
    const checkout = await worktree('feature')
    await service.syncCheckout(checkout)
    const copy = path.join(checkout, '.cate/skills/demo/SKILL.md')
    expect(await fs.readFile(copy, 'utf8')).toContain('body')
    await service.uninstall('demo')
    await expect(fs.stat(copy)).rejects.toMatchObject({ code: 'ENOENT' })
  })
})

describe('the rest', () => {
  it('reads and applies nothing while the workspace is untrusted', async () => {
    trusted = false
    await put('.cate/skills.json', JSON.stringify(MANIFEST))
    await put('.cate/skills/hand/SKILL.md', 'x')
    const untrusted = (e: unknown) => isRpcError(e, 'untrusted')
    await expect(service.install(demoEntry)).rejects.toSatisfy(untrusted)
    await expect(service.uninstall('hand')).rejects.toSatisfy(untrusted)
    await service.restore()
    expect(skills()).toEqual([])
    expect(service.automatic()).toEqual([])
    expect((await service.reference('hand')).path).toBeNull()
    expect((await fs.readdir(path.join(root, '.cate/skills')))).toEqual(['hand'])
  })

  it('keeps workspace skill sources in the data dir', async () => {
    service.addSource('https://github.com/Foo/Bar.git', { path: 'skills' })
    service.addSource('foo/bar', { path: 'skills' })
    expect(() => service.addSource('nope')).toThrow(RpcError)
    await service.dispose()
    const file = JSON.parse(await fs.readFile(path.join(dataDir, 'skills/sources.json'), 'utf8'))
    expect(file.sources).toEqual([{ id: expect.any(String), repo: 'Foo/Bar', path: 'skills' }])
    service = createService()
    await service.removeSource('foo/bar')
    expect(await service.listSources()).toEqual({ sources: [], removed: [] })
  })

  it('removes a repo of Cate\'s, and puts it back by name or with all the others', async () => {
    const repo = (await service.index())[0].source.repo
    const listed = async () => (await service.index()).some((entry) => entry.source.repo === repo)
    await service.removeSource(repo)
    expect(await listed()).toBe(false)
    expect((await service.listSources()).removed).toEqual([repo])
    service.addSource(repo.toUpperCase())
    expect(await listed()).toBe(true)
    expect(await service.listSources()).toEqual({ sources: [], removed: [] })
    await service.removeSource(repo)
    service.restoreSources()
    expect(await listed()).toBe(true)
  })
})
