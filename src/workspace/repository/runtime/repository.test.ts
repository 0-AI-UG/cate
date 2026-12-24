import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { simpleGit } from 'simple-git'
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest'
import { isRpcError, RpcError } from '@kernel/rpc/contract'
import type { CallContext } from '@kernel/rpc/runtime'
import {
  applyOp,
  createDocument,
  opChanges,
  type DocBatch,
  type DocChange,
  type PanelRecord,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import { pathKey } from '@workspace/files/contract'
import { parseReviewPatch, samePath } from '../contract'
import { createRepositoryRuntime, vcsCapabilityImpl, type RepositoryRuntime } from './repository'

/** Applies ops with the real reducer and records them. */
function fakeDocument() {
  let doc: WorkspaceDocument = createDocument()
  const ops: Array<DocChange | DocBatch> = []
  return {
    ops,
    changes: () => ops.flatMap((op) => opChanges(op)),
    get: () => doc,
    async apply(op: DocChange | DocBatch) {
      const result = applyOp(doc, op)
      if (result.error) throw new RpcError(result.error.code, result.error.message)
      ops.push(op)
      doc = result.doc
    },
  }
}

const addPanel = (record: PanelRecord): DocChange => ({
  kind: 'addPanel',
  record,
  at: { to: 'window', windowId: 'main' },
})

const terminal = (id: string, worktreeId?: string): PanelRecord =>
  ({ id, type: 'terminal', title: id, fields: {}, ...(worktreeId ? { worktreeId } : {}) })

describe('worktree lifecycle', () => {
  let root: string
  let trusted: boolean
  let closePanels: boolean
  /** Panels that would lose work. */
  const busy = new Set<string>()
  let document: ReturnType<typeof fakeDocument>
  let checkouts: Set<string>
  let repo: RepositoryRuntime
  let ids: number

  beforeEach(async () => {
    root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'cate-repo-')))
    const git = simpleGit(root)
    await git.init()
    await git.addConfig('user.name', 'Cate Test')
    await git.addConfig('user.email', 'cate@example.test')
    await fs.writeFile(path.join(root, 'README.md'), 'hello\n')
    await git.add('README.md')
    await git.commit('initial')
    trusted = true
    closePanels = true
    busy.clear()
    ids = 0
    document = fakeDocument()
    checkouts = new Set()
    repo = createRepositoryRuntime({
      root,
      env: () => process.env,
      trust: {
        isTrusted: () => trusted,
        requireTrusted: () => { if (!trusted) throw new RpcError('untrusted') },
      },
      paths: {
        resolveDir: (dir) => dir,
        addCheckout: (p) => checkouts.add(p),
        removeCheckout: (p) => checkouts.delete(p),
      },
      document,
      settings: { get: () => closePanels },
      checkRemoval: async (removing, discard) => {
        for (const id of removing) if (busy.has(id) && !discard.has(id)) throw new RpcError('dirty', `${id} is busy`)
      },
      newId: () => `wt-${++ids}`,
    })
  })

  afterEach(async () => {
    repo.dispose()
    await fs.rm(root, { recursive: true, force: true, maxRetries: 10 })
  })

  const statuses = () => document.changes().flatMap((c) =>
    c.kind === 'setWorktree' ? [`${c.worktree.id}:${c.worktree.status}`] : c.kind === 'removeWorktree' ? [`${c.id}:gone`] : [])

  test('provides trust-gated patch evidence through the repository runtime', async () => {
    await fs.writeFile(path.join(root, 'README.md'), 'updated\n')
    const hunks = parseReviewPatch(await simpleGit(root).diff())
    const baseCommit = await repo.patchHistory.capture(root, [{ path: 'README.md', hunks }])
    expect(baseCommit).toBeTruthy()
    const evidence = await repo.patchHistory.reconcile(root, [{ key: 'edit', path: 'README.md', hunks, baseCommit, createdAt: new Date().toISOString() }])
    expect(evidence.get('edit')).toEqual({ uncommitted: true })
    trusted = false
    expect(() => repo.patchHistory.reconcile(root, [])).toThrow('untrusted')
  })

  test('create writes creating, then ready, and makes the checkout', async () => {
    const meta = await repo.createWorktree({ branch: 'fix the bug' })

    const target = path.join(root, '.cate', 'worktrees', 'fix-the-bug')
    expect(meta).toMatchObject({ id: 'wt-1', path: target, label: 'fix the bug', status: 'ready', color: 'green' })
    expect(statuses()).toEqual(['wt-1:creating', 'wt-1:ready'])
    expect(document.get().worktrees['wt-1'].status).toBe('ready')
    expect((await simpleGit(target).branchLocal()).current).toBe('fix-the-bug')
    expect(checkouts.has(target)).toBe(true)
  })

  test('a create or remove a crash interrupted is finished at start', async () => {
    // A remove that got as far as marking the record, and a create that never
    // made its checkout.
    const leftover = path.join(root, '.cate', 'worktrees', 'leftover')
    await simpleGit(root).raw(['worktree', 'add', '-b', 'leftover', leftover])
    await document.apply({ kind: 'setWorktree', worktree: { id: 'wt-gone', path: leftover, color: 'blue', status: 'removing' } })
    await document.apply({ kind: 'setWorktree', worktree: { id: 'wt-half', path: path.join(root, '.cate', 'worktrees', 'half'), color: 'red', status: 'creating' } })
    await repo.reconcileWorktrees()
    const left = document.get().worktrees
    expect(left['wt-half']).toBeUndefined()
    expect(left['wt-gone']).toBeUndefined()
    expect(Object.values(left).map((w) => w.path)).not.toContain(leftover)
    await expect(fs.stat(leftover)).rejects.toThrow()
  })

  test('a new branch starts at the base it was given, not at what the main checkout shows', async () => {
    const git = simpleGit(root)
    const base = (await git.revparse(['--abbrev-ref', 'HEAD'])).trim()
    const start = (await git.revparse(['HEAD'])).trim()
    await git.checkoutLocalBranch('elsewhere')
    await fs.writeFile(path.join(root, 'README.md'), 'moved on\n')
    await git.commit('moved on', ['README.md'])
    const meta = await repo.createWorktree({ branch: 'feature', base })
    expect((await simpleGit(meta.path).revparse(['HEAD'])).trim()).toBe(start)
  })

  test('an existing branch is checked out as it is, keeping its name', async () => {
    await simpleGit(root).branch(['review/write-capture'])
    const meta = await repo.createWorktree({ branch: 'review/write-capture', existing: true })
    expect(meta.label).toBeUndefined()
    expect((await simpleGit(meta.path).branchLocal()).current).toBe('review/write-capture')
    await expect(repo.createWorktree({ branch: '--force', existing: true })).rejects.toSatisfy((e) => isRpcError(e, 'rejected'))
  })

  test('a branch only on the remote is checked out under its own name, following the remote one', async () => {
    const git = simpleGit(root)
    const remote = path.join(root, '..', `${path.basename(root)}-origin.git`)
    try {
      await git.raw(['init', '-q', '--bare', remote])
      await git.addRemote('origin', remote)
      await git.raw(['push', '-q', 'origin', 'HEAD:refs/heads/spike'])
      await git.fetch('origin')
      const meta = await repo.createWorktree({ branch: 'origin/spike', existing: true })
      expect((await simpleGit(meta.path).branchLocal()).current).toBe('spike')
      expect((await git.raw(['for-each-ref', '--format=%(upstream:short)', 'refs/heads/spike'])).trim()).toBe('origin/spike')
    } finally {
      await fs.rm(remote, { recursive: true, force: true })
    }
  })

  test('a second identical create joins the running one', async () => {
    const [a, b] = await Promise.all([
      repo.createWorktree({ branch: 'feature' }),
      repo.createWorktree({ branch: 'feature' }),
    ])
    expect(a).toBe(b)
    expect(statuses()).toEqual(['wt-1:creating', 'wt-1:ready'])
    await expect(repo.createWorktree({ branch: 'feature' })).rejects.toSatisfy((e) => isRpcError(e, 'rejected'))
  })

  test('a failed create drops its metadata', async () => {
    await expect(repo.createWorktree({ branch: 'broken', base: 'no-such-ref' })).rejects.toThrow()
    expect(statuses()).toEqual(['wt-1:creating', 'wt-1:gone'])
    expect(document.get().worktrees).toEqual({})
  })

  test('remove closes bound panels, deletes the branch and drops the metadata', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await document.apply({ kind: 'batch', changes: [addPanel(terminal('t1', meta.id)), addPanel(terminal('t2'))] })

    expect(await repo.removeWorktree({ worktreeId: meta.id })).toEqual({})

    expect(statuses()).toEqual(['wt-1:creating', 'wt-1:ready', 'wt-1:removing', 'wt-1:gone'])
    expect(Object.keys(document.get().panels)).toEqual(['t2'])
    expect(document.get().worktrees).toEqual({})
    await expect(fs.stat(meta.path)).rejects.toMatchObject({ code: 'ENOENT' })
    expect((await simpleGit(root).branchLocal()).all).not.toContain('feature')
    expect(checkouts.has(meta.path)).toBe(false)
  })

  test('work nobody agreed to lose stops a removal before anything is gone; agreed work goes with the panels', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await document.apply(addPanel(terminal('t1', meta.id)))
    busy.add('t1')
    await expect(repo.removeWorktree({ worktreeId: meta.id, discard: [] })).rejects.toMatchObject({ code: 'dirty' })
    await expect(fs.stat(meta.path)).resolves.toBeDefined()
    expect(document.get().worktrees[meta.id].status).toBe('ready')
    await repo.removeWorktree({ worktreeId: meta.id, discard: ['t1'] })
    expect(document.ops.flatMap((op) => opChanges(op))).toContainEqual(expect.objectContaining({ kind: 'removePanels', ids: ['t1'], discard: ['t1'] }))
    expect(document.get().panels).toEqual({})
  })

  test('panels that move to the main checkout are never in the way, and a client that sends no `discard` is not checked', async () => {
    const [kept, old] = [await repo.createWorktree({ branch: 'one' }), await repo.createWorktree({ branch: 'two' })]
    await document.apply({ kind: 'batch', changes: [addPanel(terminal('t1', kept.id)), addPanel(terminal('t2', old.id))] })
    busy.add('t1').add('t2')
    closePanels = false
    await repo.removeWorktree({ worktreeId: kept.id, discard: [] })
    expect(document.get().panels.t1.worktreeId).toBeUndefined()
    closePanels = true
    await repo.removeWorktree({ worktreeId: old.id })
    expect(Object.keys(document.get().panels)).toEqual(['t1'])
  })

  test('pruning is stopped by work nobody agreed to lose as well', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await document.apply(addPanel(terminal('t1', meta.id)))
    await fs.rm(meta.path, { recursive: true, force: true })
    busy.add('t1')
    await expect(repo.pruneWorktrees({ discard: [] })).rejects.toMatchObject({ code: 'dirty' })
    expect(document.get().worktrees[meta.id]).toBeDefined()
    expect((await repo.pruneWorktrees({ discard: ['t1'] })).removed).toEqual([meta.id])
    expect(document.get().panels).toEqual({})
  })

  test('remove cleans up a checkout whose folder was deleted externally', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await document.apply(addPanel(terminal('t1', meta.id)))
    await fs.rm(meta.path, { recursive: true, force: true })

    expect(await repo.removeWorktree({ worktreeId: meta.id })).toEqual({})
    expect(document.get().worktrees[meta.id]).toBeUndefined()
    expect(document.get().panels.t1).toBeUndefined()
    expect(checkouts.has(meta.path)).toBe(false)
    expect((await simpleGit(root).raw(['worktree', 'list', '--porcelain']))).not.toContain(meta.path)
    expect((await simpleGit(root).branchLocal()).all).not.toContain('feature')
  })

  test('a broken .git link is cleaned up while preserving remaining files and branch', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    const content = await fs.readFile(path.join(meta.path, 'README.md'))
    await fs.rm(path.join(meta.path, '.git'))
    expect(await repo.removeWorktree({ worktreeId: meta.id, force: true })).toEqual({ preservedPath: meta.path })
    expect(document.get().worktrees[meta.id]).toBeUndefined()
    expect(await fs.readFile(path.join(meta.path, 'README.md'))).toEqual(content)
    expect((await simpleGit(root).branchLocal()).all).toContain('feature')
    await repo.reconcileWorktrees()
    expect(Object.values(document.get().worktrees).some((w) => w.path === meta.path)).toBe(false)
  })

  test('remove cleans up metadata after Git has already removed the worktree', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await simpleGit(root).raw(['worktree', 'remove', meta.path])
    expect(await repo.removeWorktree({ worktreeId: meta.id })).toEqual({})
    expect(document.get().worktrees[meta.id]).toBeUndefined()
    // Without Git’s registration there is no reliable branch identity to delete.
    expect((await simpleGit(root).branchLocal()).all).toContain('feature')
  })

  test('forgetting an unregistered worktree preserves a replacement folder and branch', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await simpleGit(root).raw(['worktree', 'remove', meta.path])
    await fs.mkdir(meta.path, { recursive: true })
    await fs.writeFile(path.join(meta.path, 'keep.txt'), 'unrelated files')
    expect(await repo.removeWorktree({ worktreeId: meta.id, force: true })).toEqual({ preservedPath: meta.path })
    expect(document.get().worktrees[meta.id]).toBeUndefined()
    expect(await fs.readFile(path.join(meta.path, 'keep.txt'), 'utf8')).toBe('unrelated files')
    expect((await simpleGit(root).branchLocal()).all).toContain('feature')
  })

  test('missing-checkout metadata can be removed even when Git is unavailable', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await fs.rm(meta.path, { recursive: true, force: true })
    await fs.rename(path.join(root, '.git'), path.join(root, 'git-backup'))
    expect(await repo.removeWorktree({ worktreeId: meta.id })).toEqual({})
    expect(document.get().worktrees[meta.id]).toBeUndefined()
    expect(checkouts.has(meta.path)).toBe(false)
  })

  test('filesystem access errors preserve the entry and files', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    const content = await fs.readFile(path.join(meta.path, 'README.md'))
    const original = fs.lstat.bind(fs)
    const spy = vi.spyOn(fs, 'lstat').mockImplementation((async (target: string, ...args: unknown[]) => {
      if (target === meta.path) throw Object.assign(new Error('Permission denied'), { code: 'EACCES' })
      return original(target, ...args as [])
    }) as typeof fs.lstat)
    try {
      await expect(repo.removeWorktree({ worktreeId: meta.id, force: true })).rejects.toMatchObject({ code: 'EACCES' })
      expect(document.get().worktrees[meta.id].status).toBe('ready')
      expect(await fs.readFile(path.join(meta.path, 'README.md'))).toEqual(content)
    } finally {
      spy.mockRestore()
    }
  })

  test('remove moves bound panels to the main checkout when closing is off', async () => {
    closePanels = false
    await repo.reconcileWorktrees()
    const main = Object.values(document.get().worktrees).find((w) => samePath(w.path, root))!
    const meta = await repo.createWorktree({ branch: 'feature' })
    await document.apply(addPanel(terminal('t1', meta.id)))

    await repo.removeWorktree({ worktreeId: meta.id, deleteBranch: false })

    expect(document.get().panels.t1.worktreeId).toBe(main.id)
    expect(Object.keys(document.get().worktrees)).toEqual([main.id])
    expect((await simpleGit(root).branchLocal()).all).toContain('feature')
  })

  test('a second identical remove joins the running one', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    const [a, b] = await Promise.all([
      repo.removeWorktree({ worktreeId: meta.id }),
      repo.removeWorktree({ worktreeId: meta.id }),
    ])
    expect(a).toBe(b)
    expect(statuses().filter((s) => s.endsWith(':removing'))).toHaveLength(1)
    await expect(repo.removeWorktree({ worktreeId: meta.id })).rejects.toSatisfy((e) => isRpcError(e, 'gone'))
  })

  test('a failed remove restores the status', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await fs.writeFile(path.join(meta.path, 'dirty.txt'), 'x\n')
    await simpleGit(meta.path).add('dirty.txt')

    await expect(repo.removeWorktree({ worktreeId: meta.id })).rejects.toThrow()
    expect(document.get().worktrees[meta.id].status).toBe('ready')
    await repo.removeWorktree({ worktreeId: meta.id, force: true })
    expect(document.get().worktrees).toEqual({})
  })

  test('the main checkout cannot be removed', async () => {
    await repo.reconcileWorktrees()
    const [main] = Object.values(document.get().worktrees)
    await expect(repo.removeWorktree({ worktreeId: main.id })).rejects.toSatisfy((e) => isRpcError(e, 'rejected'))
  })

  test('reconcile adds metadata for checkouts made outside Cate, once', async () => {
    const outside = path.join(root, '.cate', 'worktrees', 'cli')
    await simpleGit(root).raw(['worktree', 'add', '-b', 'cli', outside])
    await repo.reconcileWorktrees()
    await repo.reconcileWorktrees()
    // Git for Windows lists checkouts with forward slashes.
    const paths = Object.values(document.get().worktrees).map((w) => pathKey(w.path)).sort()
    expect(paths).toEqual([root, outside].map(pathKey).sort())
    const { color } = await repo.createWorktree({ branch: 'feature' })
    expect([...Object.values(document.get().worktrees).map((w) => w.color)].sort()).toEqual(['blue', 'green', 'magenta'])
    expect(color).toBe('blue')
  })

  test('prune drops metadata whose checkout is gone, with its panels', async () => {
    const meta = await repo.createWorktree({ branch: 'feature' })
    await document.apply(addPanel(terminal('t1', meta.id)))
    await fs.rm(meta.path, { recursive: true, force: true })

    const result = await repo.pruneWorktrees()

    expect(result.removed).toEqual([meta.id])
    expect(document.get().worktrees[meta.id]).toBeUndefined()
    expect(document.get().panels.t1).toBeUndefined()
  })

  test('an untrusted workspace runs no git at all', async () => {
    trusted = false
    const impl = vcsCapabilityImpl(repo)
    const ctx = { connection: { id: 1 }, signal: new AbortController().signal } as unknown as CallContext
    const untrusted = (e: unknown) => isRpcError(e, 'untrusted')

    expect(() => repo.createWorktree({ branch: 'x' })).toThrow(RpcError)
    expect(() => repo.removeWorktree({ worktreeId: 'x' })).toThrow(RpcError)
    await expect(Promise.resolve().then(() => impl.readStatus({}, ctx))).rejects.toSatisfy(untrusted)
    await expect(Promise.resolve().then(() => impl.isRepo({}, ctx))).rejects.toSatisfy(untrusted)
    await expect(Promise.resolve().then(() => impl.commit({ message: 'm' }, ctx))).rejects.toSatisfy(untrusted)
    await expect(Promise.resolve().then(() => impl.githubConnection(undefined, ctx))).rejects.toSatisfy(untrusted)
    // The status stream waits for trust: no snapshot, no git.
    const emit = vi.fn()
    const stop = await impl.status({}, { emit } as never, ctx)
    await new Promise((r) => setTimeout(r, 50))
    expect(emit).not.toHaveBeenCalled()
    await repo.reconcileWorktrees()
    expect(document.ops).toEqual([])

    trusted = true
    repo.trustChanged()
    await vi.waitFor(() => expect(emit).toHaveBeenCalled())
    stop?.()
  })

  test.skipIf(process.platform === 'win32')('an untrusted workspace watches nothing and runs no git on a file change', async () => {
    // A `git` on PATH that records every call.
    const bin = await fs.mkdtemp(path.join(os.tmpdir(), 'cate-fake-git-'))
    const log = path.join(bin, 'calls')
    await fs.writeFile(path.join(bin, 'git'), `#!/bin/sh\necho "$*" >> '${log}'\nexit 1\n`, { mode: 0o755 })
    const gitCalls = async () => (await fs.readFile(log, 'utf-8').catch(() => '')).split('\n').filter(Boolean).length
    const changes: Array<(changedPath: string) => void> = []
    const watch = vi.fn((_dir: string, onChange: (changedPath: string) => void) => {
      changes.push(onChange)
      return () => {}
    })
    const spied = createRepositoryRuntime({
      root,
      env: () => ({ ...process.env, PATH: bin }),
      trust: {
        isTrusted: () => trusted,
        requireTrusted: () => { if (!trusted) throw new RpcError('untrusted') },
      },
      paths: { resolveDir: (dir) => dir, addCheckout: () => {}, removeCheckout: () => {} },
      document,
      settings: { get: () => closePanels },
      checkRemoval: async () => {},
      watch,
    })
    const ctx = { connection: { id: 1 }, signal: new AbortController().signal } as unknown as CallContext
    const settle = () => new Promise((r) => setTimeout(r, 400))
    try {
      trusted = false
      const stop = await vcsCapabilityImpl(spied).status({}, { emit: vi.fn() } as never, ctx)
      await settle()
      expect(watch).not.toHaveBeenCalled()
      expect(await gitCalls()).toBe(0)

      // Trusted: the monitor watches and reads. Revoked: a file change reads nothing.
      trusted = true
      spied.trustChanged()
      await vi.waitFor(() => expect(watch).toHaveBeenCalledTimes(1))
      // Watch registration precedes the asynchronous initial git probe. Wait
      // for that probe before revoking trust, otherwise it can be cancelled
      // and the baseline below stays zero even though revocation works.
      await vi.waitFor(async () => expect(await gitCalls()).toBeGreaterThan(0))
      trusted = false
      spied.trustChanged()
      await settle()
      const before = await gitCalls()
      expect(before).toBeGreaterThan(0)
      for (const onChange of changes) onChange(path.join(root, 'README.md'))
      await settle()
      expect(await gitCalls()).toBe(before)
      if (typeof stop === 'function') stop()
    } finally {
      spied.dispose()
      await fs.rm(bin, { recursive: true, force: true })
    }
  })

  test('the status stream sends a snapshot and follows writes', async () => {
    const impl = vcsCapabilityImpl(repo)
    const ctx = { connection: { id: 1 }, signal: new AbortController().signal } as unknown as CallContext
    const events: Array<{ dirty: boolean; files: unknown[] }> = []
    const sink = { emit: (e: { kind: string; snapshot?: never; change?: never }) => events.push(e.snapshot ?? e.change!) } as never
    const stop = await impl.status({}, sink, ctx)
    await vi.waitFor(() => expect(events).toHaveLength(1))
    expect(events[0]).toMatchObject({ isRepo: true, dirty: false, files: [] })

    await fs.writeFile(path.join(root, 'README.md'), 'changed\n')
    await impl.stageAll({}, ctx)
    await vi.waitFor(() => expect(events.at(-1)).toMatchObject({ dirty: true }))
    if (typeof stop === 'function') stop()
  })
})
