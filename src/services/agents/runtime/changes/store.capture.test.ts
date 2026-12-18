// Change capture against a real Git checkout: what a span's tool call wrote,
// however it wrote it, told apart from writes made outside every span.
import { afterEach, beforeEach, expect, it } from 'vitest'
import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { createGitHost } from '@workspace/repository/runtime'
import { createAgentChangesStore } from './store'

const exec = promisify(execFile)
let directory: string
let cwd: string
let store: ReturnType<typeof createAgentChangesStore>
const settle = () => new Promise((resolve) => setTimeout(resolve, 20))
const write = (file: string, content: string) => writeFile(path.join(cwd, file), content)
const call = (callId: string) => ({ sessionId: 'session', name: 'Bash', input: {}, output: null, callId })
const changed = async () => (await store.list(cwd)).map((record) => [record.panelId, record.files.map((file) => file.path), record.files.some((file) => file.ambiguous) || undefined])

beforeEach(async () => {
  directory = await realpath(await mkdtemp(path.join(os.tmpdir(), 'cate-capture-')))
  cwd = path.join(directory, 'repo')
  await mkdir(cwd)
  const git = (...args: string[]) => exec('git', ['-c', 'user.name=Test', '-c', 'user.email=test@example.test', ...args], { cwd })
  await git('init', '-q')
  await write('file.txt', 'before\n')
  await git('add', '.')
  await git('commit', '-qm', 'Initial')
  const { patchHistory } = createGitHost({ env: () => process.env, resolveDir: (dir) => dir ?? cwd, addCheckout: () => undefined, removeCheckout: () => undefined })
  store = createAgentChangesStore(path.join(directory, 'history'), undefined, patchHistory)
  store.registerTerminal('one', { cwd, panelId: 'panel-one' })
  store.registerTerminal('two', { cwd, panelId: 'panel-two' })
  await store.list(cwd)
  await settle()
})
afterEach(async () => { await rm(directory, { recursive: true, force: true }) })

it('records every file a tool call wrote, hidden folders included, and nothing written between calls', async () => {
  store.ingestHook('one', 'codex', null, null, call('build'))
  await write('file.txt', 'after\n')
  await mkdir(path.join(cwd, '.github'))
  await write('.github/ci.yml', 'on: push\n')
  store.ingestHook('one', 'codex', null, call('build'), null)
  const [record] = await store.list(cwd)
  expect(record).toMatchObject({ tool: 'Bash', panelId: 'panel-one' })
  expect(record.files.map((file) => [file.path, file.coverage, file.hunks.flatMap((hunk) => hunk.lines.filter((line) => line.kind === 'add' || line.kind === 'delete').map((line) => line.text))]))
    .toEqual([['.github/ci.yml', 'patch', ['on: push']], ['file.txt', 'patch', ['before', 'after']]])

  await settle()
  await write('notes.txt', 'written by the user\n')
  await settle()
  store.ingestHook('one', 'codex', null, null, call('status'))
  store.ingestHook('one', 'codex', null, call('status'), null)
  expect(await changed()).toEqual([['panel-one', ['.github/ci.yml', 'file.txt'], undefined]])
})

it('tells two terminals\' writes apart by time, and marks a write made while both ran', async () => {
  store.ingestHook('one', 'codex', null, null, call('first'))
  await write('first.txt', 'one\n')
  store.ingestHook('one', 'codex', null, call('first'), null)
  await store.list(cwd)
  await settle()
  store.ingestHook('two', 'codex', null, null, call('second'))
  await write('second.txt', 'two\n')
  store.ingestHook('two', 'codex', null, call('second'), null)
  await store.list(cwd)
  await settle()
  store.ingestHook('one', 'codex', null, null, call('third'))
  store.ingestHook('two', 'codex', null, null, call('fourth'))
  await write('shared.txt', 'both\n')
  store.ingestHook('one', 'codex', null, call('third'), null)
  store.ingestHook('two', 'codex', null, call('fourth'), null)
  expect((await changed()).sort()).toEqual([
    ['panel-one', ['first.txt'], undefined],
    ['panel-one', ['shared.txt'], true],
    ['panel-two', ['second.txt'], undefined],
    ['panel-two', ['shared.txt'], true],
  ])
})
