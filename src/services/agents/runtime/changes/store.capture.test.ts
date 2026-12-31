// Change capture against a real Git checkout: what a span's tool call wrote,
// however it wrote it, told apart from writes made outside every span.
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { chmod, mkdir, mkdtemp, readdir, realpath, rename, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { createGitHost } from '@workspace/repository/runtime'
import { createAgentChangesStore } from './store'

// Dozens of Git processes a test; Windows starts them slowly.
vi.setConfig({ testTimeout: 30_000 })

const exec = promisify(execFile)
let directory: string
let cwd: string
let store: ReturnType<typeof createAgentChangesStore>
let errors: unknown[]
/** Runs before the next snapshot reads the checkout. */
let duringSnapshot: (() => Promise<void>) | undefined
/** Moves on past the clock tick files are stamped with, so what follows is
 *  told apart from what came before. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 40))
const write = (file: string, content: string) => writeFile(path.join(cwd, file), content)
const call = (callId: string) => ({ sessionId: 'session', name: 'Bash', input: {}, output: null, callId })
const git = (...args: string[]) => exec('git', ['-c', 'user.name=Test', '-c', 'user.email=test@example.test', ...args], { cwd })
const changed = async () => (await store.list(cwd)).map((record) => [record.panelId, record.files.map((file) => file.path), record.files.some((file) => file.ambiguous) || undefined])

beforeEach(async () => {
  directory = await realpath(await mkdtemp(path.join(os.tmpdir(), 'cate-capture-')))
  cwd = path.join(directory, 'repo')
  await mkdir(cwd)
  await git('init', '-q')
  await git('config', 'core.autocrlf', 'false')
  await write('file.txt', 'before\n')
  await git('add', '.')
  await git('commit', '-qm', 'Initial')
  const { patchHistory } = createGitHost({ env: () => process.env, resolveDir: (dir) => dir ?? cwd, addCheckout: () => undefined, removeCheckout: () => undefined })
  errors = []
  duringSnapshot = undefined
  store = createAgentChangesStore(path.join(directory, 'history'), undefined, { ...patchHistory, snapshot: async (...args) => {
    const run = duringSnapshot
    duringSnapshot = undefined
    await run?.()
    return patchHistory.snapshot(...args)
  } }, undefined, (error) => errors.push(error))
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

/** One call of `terminal`'s agent around `work`, recorded. */
async function during(work: () => Promise<unknown>, { terminal = 'one', id = 'call' } = {}) {
  store.ingestHook(terminal, 'codex', null, null, call(id))
  await work()
  store.ingestHook(terminal, 'codex', null, call(id), null)
  await store.list(cwd)
  await settle()
}
const gitState = async () => path.join(directory, 'history', (await readdir(path.join(directory, 'history')))[0], 'git')

it('gives a write made while a snapshot runs to the call that made it', async () => {
  store.ingestHook('one', 'codex', null, null, call('first'))
  await write('first.txt', 'one\n')
  await settle()
  duringSnapshot = async () => {
    await settle()
    store.ingestHook('two', 'codex', null, null, call('second'))
    await write('second.txt', 'two\n')
  }
  store.ingestHook('one', 'codex', null, call('first'), null)
  await store.list(cwd)
  store.ingestHook('two', 'codex', null, call('second'), null)
  expect((await changed()).sort()).toEqual([['panel-one', ['first.txt'], undefined], ['panel-two', ['second.txt'], undefined]])
})

it('records a write inside one agent\'s overlapping calls once, for the latest', async () => {
  store.ingestHook('one', 'codex', null, null, { ...call('task'), name: 'Task' })
  await settle()
  await during(() => write('file.txt', 'after\n'))
  store.ingestHook('one', 'codex', null, { ...call('task'), name: 'Task' }, null)
  expect((await store.list(cwd)).map((record) => [record.tool, record.files.length, record.files[0].ambiguous])).toEqual([['Bash', 1, undefined]])
})

it('records a moved folder under its new paths too', async () => {
  await mkdir(path.join(cwd, 'src'))
  await write('src/a.txt', 'a\n')
  await settle()
  await during(async () => {}) // The folder is in a snapshot, outside every call.
  await during(() => rename(path.join(cwd, 'src'), path.join(cwd, 'lib')), { id: 'move' })
  expect((await changed()).at(-1)).toEqual(['panel-one', ['lib/a.txt', 'src/a.txt'], undefined])
})

it('records nothing for undoing an edit, and drops the undone one', async () => {
  await during(() => write('file.txt', 'after\n'))
  expect(errors).toEqual([])
  expect(await changed()).toHaveLength(1)
  await during(() => git('checkout', '--', 'file.txt'), { id: 'undo' })
  expect(await changed()).toEqual([])
})

const recorded = async () => (await store.list(cwd)).map((record) => record.files.map((file) => file.path))
/** A branch `other` from HEAD that changes `theirs.txt`, removes `gone.txt`
 *  and adds `added.txt`; the checkout ends on `main`, in a snapshot. */
async function withOther() {
  await git('branch', '-M', 'main')
  await write('theirs.txt', 'base\n')
  await write('gone.txt', 'base\n')
  await git('add', '.')
  await git('commit', '-qm', 'Base')
  await git('switch', '-qc', 'other')
  await write('theirs.txt', 'theirs\n')
  await write('added.txt', 'theirs\n')
  await rm(path.join(cwd, 'gone.txt'))
  await git('add', '.')
  await git('commit', '-qm', 'Theirs')
  await git('switch', '-q', 'main')
  await settle()
  await during(async () => {}, { terminal: 'two', id: 'baseline' })
}
const commitEdit = async (file = 'file.txt') => { await write(file, 'mine\n'); await git('add', file); await git('commit', '-qm', 'Mine') }
const rebase = (...args: string[]) => git('-c', 'core.editor=true', 'rebase', ...args)

it('keeps an edit its own call committed', async () => {
  await during(commitEdit)
  expect((await store.list(cwd))[0].files).toMatchObject([{ path: 'file.txt', commit: { message: 'Mine' } }])
})

it('keeps an edit with its commit also when the call ended seconds after it', async () => {
  const clock = Date.now
  try {
    await during(async () => {
      await commitEdit()
      vi.spyOn(Date, 'now').mockImplementation(() => clock() + 2_000)
    })
  } finally { vi.restoreAllMocks() }
  expect((await store.list(cwd))[0].files).toMatchObject([{ path: 'file.txt', commit: { message: 'Mine' } }])
})

it.each<[string, () => Promise<unknown>]>([
  ['switch', () => git('switch', '-q', 'other')],
  ['fast-forward pull', () => git('pull', '-q', '--ff-only', '.', 'other')],
  ['reset', () => git('reset', '-q', '--hard', 'other')],
])('records nothing for a %s', async (_name, move) => {
  await withOther()
  await during(move)
  expect(await recorded()).toEqual([])
})

it('records nothing for a merge, or for rebasing commits made in earlier calls', async () => {
  await withOther()
  await during(commitEdit)
  await during(() => git('switch', '-qc', 'copy'), { id: 'branch' })
  await during(() => git('merge', '-q', '--no-edit', 'other'), { id: 'merge' })
  await during(() => git('switch', '-q', 'main'), { id: 'back' })
  await during(() => rebase('-q', 'other'), { id: 'rebase' })
  expect((await git('log', '--format=%s')).stdout).toBe('Mine\nTheirs\nBase\nInitial\n')
  expect(await recorded()).toEqual([['file.txt']])
})

it.each<[string, () => Promise<unknown>]>([
  ['rebased', () => rebase('-q', 'other')],
  ['merged', () => git('merge', '-q', '--no-edit', 'other')],
  ['rebased by a pull', () => git('pull', '-q', '--rebase', '.', 'other')],
])('records an edit committed and %s in one call, without what came in', async (_name, move) => {
  await withOther()
  await during(async () => { await commitEdit(); await move() })
  expect(await recorded()).toEqual([['file.txt']])
})

it('records an edit carried over a switch in one call, not one committed before leaving its branch', async () => {
  await withOther()
  await during(async () => { await write('file.txt', 'mine\n'); await git('switch', '-q', 'other') })
  expect(await recorded()).toEqual([['file.txt']])
  await during(async () => { await commitEdit('theirs.txt'); await git('switch', '-q', 'main') }, { id: 'left' })
  expect(await recorded()).toEqual([['file.txt']])
})

it('records the conflict an agent resolved, not the files a merge brought', async () => {
  await withOther()
  await during(() => commitEdit('theirs.txt'))
  await during(() => git('merge', '-q', 'other').catch(() => undefined), { id: 'merge' })
  // The conflicted file holds markers, which are nobody's content.
  expect((await recorded()).at(-1)).toEqual(['theirs.txt'])
  expect((await recorded()).flat()).not.toContain('added.txt')
  await during(async () => { await write('theirs.txt', 'both\n'); await git('add', '.'); await git('commit', '-q', '--no-edit') }, { id: 'resolve' })
  expect((await store.list(cwd)).at(-1)?.files.map((file) => [file.path, file.hunks.flatMap((hunk) => hunk.lines).find((line) => line.kind === 'add')?.text])).toEqual([['theirs.txt', 'both']])
})

it('still records with no reflog to tell a switch by', async () => {
  await withOther()
  await git('config', 'core.logAllRefUpdates', 'false')
  await rm(path.join(cwd, '.git', 'logs'), { recursive: true })
  await during(commitEdit)
  expect(await recorded()).toEqual([['file.txt']])
  expect(errors).toEqual([])
})

it('follows a linked worktree by its own HEAD', async () => {
  await withOther()
  const main = cwd
  cwd = path.join(directory, 'linked')
  await exec('git', ['worktree', 'add', '-q', '-b', 'linked', cwd], { cwd: main })
  store.registerTerminal('linked', { cwd, panelId: 'panel-linked' })
  await store.list(cwd)
  await during(() => git('merge', '-q', '--ff-only', 'other'), { terminal: 'linked' })
  expect(await recorded()).toEqual([])
  await during(commitEdit, { terminal: 'linked', id: 'edit' })
  expect(await recorded()).toEqual([['file.txt']])
})

it('records the removal of a file never committed', async () => {
  await write('untracked.txt', 'the person\'s\n')
  await during(async () => {}, { terminal: 'two', id: 'baseline' })
  await during(() => rm(path.join(cwd, 'untracked.txt')))
  expect((await store.list(cwd))[0].files).toMatchObject([{ path: 'untracked.txt', deletions: 1 }])
})

it('ends what an agent had open when it quits without saying so', async () => {
  store.ingestHook('one', 'codex', null, null, call('killed'))
  store.agentGone('one')
  await store.list(cwd)
  await settle()
  await write('user.txt', 'by the user\n')
  await settle()
  await during(async () => {}, { terminal: 'two' })
  expect(await changed()).toEqual([])
})

it.skipIf(process.platform === 'win32')('records around a file Git cannot read and a repository without commits', async () => {
  await during(async () => {
    await write('secret.txt', 'x\n')
    await chmod(path.join(cwd, 'secret.txt'), 0)
    await mkdir(path.join(cwd, 'nested'))
    await exec('git', ['init', '-q'], { cwd: path.join(cwd, 'nested') })
    await write('nested/x.txt', 'x\n')
    await write('file.txt', 'after\n')
  })
  expect(await changed()).toEqual([['panel-one', ['file.txt'], undefined]])
  expect(errors).toEqual([])
})

it('lists a file too large to diff without its lines, beside the others', async () => {
  await during(async () => { await write('big.txt', 'x'.repeat(3 * 1024 * 1024)); await write('file.txt', 'after\n') })
  expect((await store.list(cwd))[0].files.map((file) => [file.path, file.coverage, file.additions])).toEqual([['big.txt', 'unavailable', 0], ['file.txt', 'patch', 1]])
})

it('outlives a dead lock, and starts over from broken private state', async () => {
  await writeFile(path.join(await gitState(), 'index.lock'), '')
  await during(() => write('file.txt', 'after\n'))
  expect(await changed()).toHaveLength(1)
  await writeFile(path.join(await gitState(), 'index'), 'broken')
  await during(() => write('lost.txt', 'x\n'), { id: 'broken' })
  expect(errors).toHaveLength(1)
  await during(async () => {}, { id: 'baseline' })
  await during(() => write('next.txt', 'x\n'), { id: 'next' })
  expect((await changed()).map(([, files]) => files)).toEqual([['file.txt'], ['next.txt']])
})

it('reads many new files in a few Git calls', async () => {
  const reads: string[][] = []
  const { createPatchHistory } = await import('@workspace/repository/runtime/patchHistory')
  const history = createPatchHistory({ read: async (dir, args, env) => { reads.push(args); return (await exec('git', args, { cwd: dir, env: { ...process.env, ...env }, maxBuffer: 1 << 26 })).stdout } })
  const files = Array.from({ length: 200 }, (_, index) => `new-${index}.txt`)
  for (const file of files) await write(file, 'x\n')
  const hunks = [{ oldStart: 0, oldLines: 0, newStart: 1, newLines: 1, header: '@@ -0,0 +1 @@', lines: [{ kind: 'add' as const, text: 'x' }] }]
  expect(await history.capture(cwd, files.map((file) => ({ path: file, hunks: hunks as never })))).toBe((await git('rev-parse', 'HEAD')).stdout.trim())
  expect(reads.length).toBeLessThan(8)
})

it('disposed, waits for the snapshot that runs and takes no more', async () => {
  let release!: () => void
  let snapshots = 0
  duringSnapshot = () => {
    snapshots++
    return new Promise<void>((resolve) => { release = resolve })
  }
  store.ingestHook('one', 'codex', null, call('first'), null)
  await vi.waitFor(() => expect(snapshots).toBe(1))
  let disposed = false
  const disposing = store.dispose().then(() => { disposed = true })
  await settle()
  expect(disposed).toBe(false)
  release()
  await disposing
  duringSnapshot = async () => { snapshots++ }
  store.ingestHook('one', 'codex', null, call('last'), null)
  await settle()
  expect(snapshots).toBe(1)
})

it('a call its CLI did not wait for Cate with counts from when the CLI says it started', async () => {
  const startedAt = Date.now()
  await settle()
  await write('fast.txt', 'one\n')
  await settle()
  store.ingestHook('one', 'codex', null, null, { ...call('fast'), startedAt })
  store.ingestHook('one', 'codex', null, call('fast'), null)
  expect(await changed()).toEqual([['panel-one', ['fast.txt'], undefined]])
})
