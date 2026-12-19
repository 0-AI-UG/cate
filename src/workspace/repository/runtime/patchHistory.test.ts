import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import path from 'node:path'
import os from 'node:os'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { parseReviewPatch } from '../contract'
import { createPatchHistory, type TrackedPatch } from './patchHistory'

const exec = promisify(execFile)
let cwd: string
const git = async (...args: string[]) => (await exec('git', args, { cwd, env: { ...process.env, GIT_OPTIONAL_LOCKS: '0' } })).stdout
const commit = async (message: string) => { await git('add', '.'); await git('-c', 'user.name=Test', '-c', 'user.email=test@example.test', 'commit', '-qm', message); return (await git('rev-parse', 'HEAD')).trim() }
beforeEach(async () => {
  cwd = await mkdtemp(path.join(os.tmpdir(), 'cate-patch-history-'))
  await git('init', '-q')
  await writeFile(path.join(cwd, 'file.txt'), 'before\n')
  await commit('Initial')
})
afterEach(async () => { await rm(cwd, { recursive: true, force: true }) })

const prepare = async () => {
  const read = vi.fn((_cwd: string, args: string[]) => git(...args))
  const history = createPatchHistory({ read })
  await writeFile(path.join(cwd, 'file.txt'), 'after\n')
  const hunks = parseReviewPatch(await git('diff'))
  const baseCommit = await history.capture(cwd, [{ path: 'file.txt', hunks }])
  const file: TrackedPatch = { key: 'edit:file.txt', path: 'file.txt', createdAt: new Date().toISOString(), hunks, baseCommit }
  return { history, file, read }
}

it('tracks uncommitted edits, groups the committed edit, and retains it after restart', async () => {
  const { history, file } = await prepare()
  expect(file.baseCommit).toBeTruthy()
  expect((await history.reconcile(cwd, [file])).get(file.key)).toEqual({ uncommitted: true })
  const hash = await commit('Implement feature')
  expect((await history.reconcile(cwd, [file])).get(file.key)).toMatchObject({ uncommitted: false, commit: { hash, message: 'Implement feature' } })
  const restarted = createPatchHistory({ read: (_cwd, args) => git(...args) })
  expect((await restarted.reconcile(cwd, [file])).get(file.key)?.commit?.hash).toBe(hash)
})

it('prunes a fully reverted pending edit even with unrelated dirty files', async () => {
  const { history, file } = await prepare()
  await writeFile(path.join(cwd, 'file.txt'), 'before\n')
  await writeFile(path.join(cwd, 'unrelated.txt'), 'keep me\n')
  expect((await history.reconcile(cwd, [file])).get(file.key)?.reverted).toBe(true)
})

it('recognizes an explicit Git revert and keeps later modifications with uncertain attribution', async () => {
  const { history, file } = await prepare()
  const hash = await commit('Feature')
  await writeFile(path.join(cwd, 'file.txt'), 'different\n')
  expect((await history.reconcile(cwd, [file])).get(file.key)?.reverted).not.toBe(true)
  await git('restore', 'file.txt')
  await git('-c', 'user.name=Test', '-c', 'user.email=test@example.test', 'revert', '--no-edit', hash)
  expect((await history.reconcile(cwd, [file])).get(file.key)?.reverted).toBe(true)
})

it('finds commits for older records without a captured baseline and never infers a revert from a clean status alone', async () => {
  const { history, file } = await prepare()
  delete file.baseCommit
  const hash = await commit('Existing capture')
  expect((await history.reconcile(cwd, [file])).get(file.key)?.commit?.hash).toBe(hash)
  const unknown = { ...file, key: 'unknown', hunks: parseReviewPatch('@@ -1 +1 @@\n-unrelated\n+something else\n') }
  expect((await history.reconcile(cwd, [unknown])).get(unknown.key)).toEqual({ uncommitted: false })
})

it('reuses commit evidence on idle reads and invalidates it when file content changes', async () => {
  const { history, file, read } = await prepare()
  await commit('Feature')
  await history.reconcile(cwd, [file])
  read.mockClear()
  await history.reconcile(cwd, [file])
  expect(read.mock.calls.map(([, args]) => args)).toEqual([['rev-parse', '--verify', 'HEAD'], ['rev-parse', '--git-path', 'index'], ['for-each-ref', '--format=%(objectname)']])
  await writeFile(path.join(cwd, 'file.txt'), 'before\n')
  expect((await history.reconcile(cwd, [file])).get(file.key)?.reverted).toBe(true)
})

it('tracks added files and prunes them only after deletion', async () => {
  const history = createPatchHistory({ read: (_cwd, args) => git(...args) })
  await writeFile(path.join(cwd, 'new.txt'), 'new content\n')
  const hunks = parseReviewPatch('@@ -0,0 +1 @@\n+new content\n')
  const baseCommit = await history.capture(cwd, [{ path: 'new.txt', hunks }])
  expect(baseCommit).toBeTruthy()
  const file = { path: 'new.txt', key: 'new', hunks, baseCommit, createdAt: new Date().toISOString() }
  expect((await history.reconcile(cwd, [file])).get('new')).toEqual({ uncommitted: true })
  await rm(path.join(cwd, 'new.txt'))
  expect((await history.reconcile(cwd, [file])).get('new')?.reverted).toBe(true)
})

it('keeps committed edits when switching to a branch that does not contain them', async () => {
  const { history, file } = await prepare()
  const original = await git('branch', '--show-current')
  await git('switch', '-c', 'feature')
  const hash = await commit('Feature on another branch')
  await git('switch', original.trim())
  const result = (await history.reconcile(cwd, [file])).get(file.key)
  expect(result?.commit?.hash).toBe(hash)
  expect(result?.reverted).not.toBe(true)
})

it('does not prune staged edits when the working file was restored', async () => {
  const { history, file } = await prepare()
  await git('add', 'file.txt')
  await writeFile(path.join(cwd, 'file.txt'), 'before\n')
  expect((await history.reconcile(cwd, [file])).get(file.key)).toEqual({ uncommitted: true })
  await git('restore', '--staged', 'file.txt')
  expect((await history.reconcile(cwd, [file])).get(file.key)?.reverted).toBe(true)
})

it('batches distinct paths and keeps staged, unstaged and untracked evidence separate', async () => {
  const unusual = process.platform === 'win32' ? 'two words.txt' : 'line\nbreak.txt'
  const paths = ['file.txt', 'literal[match].txt', unusual, 'pending.txt', 'unchanged.txt']
  for (const name of paths.filter((name) => name !== 'pending.txt')) await writeFile(path.join(cwd, name), 'before\n')
  const baseCommit = await commit('Add batch fixture')
  const hunks = (text: string) => parseReviewPatch(`@@ -1 +1 @@\n-before\n+${text}\n`)
  await writeFile(path.join(cwd, paths[0]), 'working\n')
  await writeFile(path.join(cwd, paths[1]), 'stage\n')
  await git('--literal-pathspecs', 'add', '--', paths[1])
  await writeFile(path.join(cwd, paths[1]), 'before\n')
  await writeFile(path.join(cwd, paths[2]), 'different\n')
  await writeFile(path.join(cwd, paths[3]), 'added\n')
  const read = vi.fn((_cwd: string, args: string[]) => git(...args))
  const history = createPatchHistory({ read })
  const edits = paths.map((path, index) => ({ key: path, path, baseCommit, createdAt: new Date().toISOString(),
    hunks: index === 3 ? parseReviewPatch('@@ -0,0 +1 @@\n+added\n') : hunks(index === 1 ? 'stage' : 'working') }))
  const evidence = await history.reconcile(cwd, edits)
  expect(paths.map((file) => evidence.get(file))).toEqual([
    { uncommitted: true }, { uncommitted: true }, { uncommitted: false }, { uncommitted: true }, { uncommitted: false, reverted: true },
  ])
  expect(read.mock.calls.filter(([, args]) => args[1] === 'diff')).toHaveLength(2)
  expect(read.mock.calls.filter(([, args]) => args[1] === 'log')).toHaveLength(0)
})

it('skips absent histories in bulk while still matching commits on another branch', async () => {
  const name = process.platform === 'win32' ? 'side branch.txt' : '\nbranch.txt'
  const original = (await git('branch', '--show-current')).trim()
  const baseCommit = (await git('rev-parse', 'HEAD')).trim()
  await git('switch', '-c', 'batch-feature')
  await writeFile(path.join(cwd, name), 'other branch\n')
  const hash = await commit('Patch on branch')
  await git('switch', original)
  const read = vi.fn((_cwd: string, args: string[]) => git(...args))
  const history = createPatchHistory({ read })
  const hunks = parseReviewPatch('@@ -0,0 +1 @@\n+other branch\n')
  const paths = [name, ...Array.from({ length: 10 }, (_, i) => `unused-${i}.txt`)]
  const result = await history.reconcile(cwd, paths.map((path) => ({ key: path, path, hunks, baseCommit, createdAt: new Date().toISOString() })))
  expect(result.get(name)).toMatchObject({ commit: { hash }, uncommitted: false })
  expect(result.get(paths[1])).toEqual({ uncommitted: false, reverted: true })
  expect(read.mock.calls.filter(([, args]) => args[1] === 'log')).toHaveLength(2)
})

it('prunes edits rolled back with reset, but preserves commits still referenced on another branch', async () => {
  const { history, file } = await prepare()
  const hash = await commit('Feature')
  file.commit = { hash, message: 'Feature', date: new Date().toISOString() }
  await git('branch', 'keep-feature')
  await git('reset', '--hard', file.baseCommit!)
  expect((await history.reconcile(cwd, [file])).get(file.key)?.reverted).not.toBe(true)
  await git('branch', '-D', 'keep-feature')
  expect((await history.reconcile(cwd, [file])).get(file.key)?.reverted).toBe(true)
})

it('snapshots the checkout into its own index, so every change since the last snapshot is one patch', async () => {
  const state = await mkdtemp(path.join(os.tmpdir(), 'cate-snapshot-'))
  const history = createPatchHistory({ read: async (_cwd, args, env) => (await exec('git', args, { cwd, env: { ...process.env, ...env } })).stdout })
  try {
    await writeFile(path.join(cwd, 'dirty.txt'), 'before the baseline\n')
    expect(await history.snapshot(cwd, state)).toBe('')
    await writeFile(path.join(cwd, 'file.txt'), 'after\n')
    await mkdir(path.join(cwd, '.github'))
    await writeFile(path.join(cwd, '.github', 'ci.yml'), 'on: push\n')
    await rm(path.join(cwd, 'dirty.txt'))
    const patch = await history.snapshot(cwd, state)
    expect(patch.match(/^diff --git .*$/gm)).toEqual(['diff --git a/.github/ci.yml b/.github/ci.yml', 'diff --git a/dirty.txt b/dirty.txt', 'diff --git a/file.txt b/file.txt'])
    expect(patch.match(/^[+-](?![+-]).*$/gm)).toEqual(['+on: push', '-before the baseline', '-before', '+after'])
    expect(await history.snapshot(cwd, state)).toBe('')
    // The checkout's own index and objects are untouched.
    expect(await git('status', '--porcelain')).toBe(' M file.txt\n?? .github/\n')
    await expect(git('cat-file', '-e', 'HEAD:file.txt')).resolves.toBe('')
    expect((await exec('git', ['count-objects'], { cwd })).stdout).toMatch(/^3 objects/)
  } finally { await rm(state, { recursive: true, force: true }) }
})

it('has nothing to snapshot outside a Git checkout', async () => {
  const plain = await mkdtemp(path.join(os.tmpdir(), 'cate-plain-'))
  const history = createPatchHistory({ read: async (dir, args, env) => (await exec('git', args, { cwd: plain, env: { ...process.env, ...env, GIT_CEILING_DIRECTORIES: path.dirname(plain) } })).stdout })
  try { expect(await history.snapshot(plain, path.join(plain, 'state'))).toBe('') } finally { await rm(plain, { recursive: true, force: true }) }
})

it('keeps what changed for the next snapshot when a diff fails, and reads past the person\'s diff settings', async () => {
  const state = await mkdtemp(path.join(os.tmpdir(), 'cate-snapshot-'))
  let fail = false
  const history = createPatchHistory({ read: async (_cwd, args, env) => {
    if (fail && args.includes('diff')) throw new Error('timed out')
    return (await exec('git', args, { cwd, env: { ...process.env, ...env } })).stdout
  } })
  try {
    await git('config', 'diff.noprefix', 'true')
    await history.snapshot(cwd, state)
    await mkdir(path.join(cwd, 'b'))
    await writeFile(path.join(cwd, 'b', 'z.txt'), 'z\n')
    fail = true
    await expect(history.snapshot(cwd, state)).rejects.toThrow('timed out')
    fail = false
    expect((await history.snapshot(cwd, state)).match(/^diff --git .*$/gm)).toEqual(['diff --git a/b/z.txt b/b/z.txt'])
  } finally { await rm(state, { recursive: true, force: true }) }
})

it('only names the files of a diff too large as a whole', async () => {
  const state = await mkdtemp(path.join(os.tmpdir(), 'cate-snapshot-'))
  const history = createPatchHistory({ read: async (_cwd, args, env) => (await exec('git', args, { cwd, env: { ...process.env, ...env }, maxBuffer: 10_000 })).stdout })
  try {
    await history.snapshot(cwd, state)
    for (const name of ['one.txt', 'two.txt']) await writeFile(path.join(cwd, name), 'line\n'.repeat(2000))
    const patch = await history.snapshot(cwd, state)
    expect(patch.match(/^diff --git .*$/gm)).toHaveLength(2)
    expect(patch).not.toContain('+line')
  } finally { await rm(state, { recursive: true, force: true }) }
})
