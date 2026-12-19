import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createLogger } from '@kernel/log/contract'
import { MAIN_WINDOW, type Json, type PanelRecord } from '@workspace/document/contract'
import { createDocumentService, type DocumentService } from '@workspace/document/runtime'
import type { RepoStatus } from '@workspace/repository/contract'
import type { AgentChangeRecord } from '@services/agents/contract'
import type { SessionKit, SessionStore } from '@panels/framework/runtime'
import type { ReviewOp, ReviewSnapshot, ReviewState } from './contract'
import { ReviewSession, type ReviewSessionDeps } from './session'

const file = { path: 'src/a.ts', status: 'modified', additions: 1, deletions: 0, binary: false, staged: false, working: true }
const diff = {
  path: 'src/a.ts', binary: false, tooLarge: false, byteLength: 1, patch: 'PATCH',
  hunks: [{ header: '@@', oldStart: 1, oldLines: 1, newStart: 4, newLines: 1, lines: [{ kind: 'add' as const, text: 'return safe()', oldLine: null, newLine: 4 }] }],
}
const repoStatus = (files: string[]): RepoStatus => ({
  isRepo: true, branch: 'main', dirty: true, tracking: null, ahead: 0, behind: 0,
  files: files.map((p) => ({ path: p, index: ' ', working_dir: 'M' })), branches: [], worktrees: [],
})

let dir: string
let document: DocumentService
let stored: Json | undefined
let statusListeners: Array<(status: RepoStatus) => void>
let changeListeners: Array<(cwd: string) => void>
let records: AgentChangeRecord[]
let deps: ReviewSessionDeps
let repo: Record<string, ReturnType<typeof vi.fn>>
let session: ReviewSession

const snap = () => session.snapshot() as unknown as ReviewSnapshot
const saved = () => stored as unknown as ReviewState
const op = (value: ReviewOp) => session.handleOp(value, { clientId: 'c', connectionId: 1 })

function makeSession(record: PanelRecord): ReviewSession {
  const store: SessionStore = { read: () => stored, write: (value) => { stored = value }, flush: async () => {} }
  const kit: SessionKit = {
    panelId: record.id, document, store, log: createLogger('test'),
    surface: async () => undefined,
  }
  return new ReviewSession(kit, record, deps)
}

async function start(fields: Record<string, Json> = { repoPath: '/repo' }): Promise<void> {
  const record: PanelRecord = { id: 'review', type: 'review', title: 'Review', fields }
  if (!document.get().panels.review) {
    document.apply({ kind: 'addPanel', record, at: { to: 'window', windowId: MAIN_WINDOW } })
  }
  session = makeSession(document.get().panels.review)
  await session.start()
}

beforeEach(async () => {
  dir = mkdtempSync(path.join(os.tmpdir(), 'review-session-'))
  document = createDocumentService({ file: path.join(dir, 'document.json'), debounceMs: 60_000 })
  stored = undefined
  statusListeners = []
  changeListeners = []
  records = []
  repo = {
    compare: vi.fn(async () => ({ spec: { kind: 'uncommitted' }, files: [file], additions: 1, deletions: 0, currentBranch: 'feature' })),
    fileDiff: vi.fn(async () => diff),
    fileContent: vi.fn(async ({ side }: { side: string }) => ({ exists: true, size: 1, base64: side })),
    stage: vi.fn(async () => {}),
    unstage: vi.fn(async () => {}),
    discardFile: vi.fn(async () => {}),
    commit: vi.fn(async () => {}),
    log: vi.fn(async () => []),
    branchList: vi.fn(async () => ({ current: 'main', branches: [] })),
    readStatus: vi.fn(async () => ({ files: [], current: 'main', tracking: null, ahead: 0, behind: 0 })),
    createPr: vi.fn(async () => ({ ok: true, created: true, url: 'https://example.test/pr/1' })),
    refreshStatus: vi.fn(),
  }
  deps = {
    root: '/repo',
    repository: {
      ...(repo as unknown as ReviewSessionDeps['repository']),
      watchStatus: (_cwd, listener) => {
        statusListeners.push(listener)
        return () => { statusListeners = statusListeners.filter((l) => l !== listener) }
      },
    },
    agents: {
      cachedChanges: vi.fn(() => undefined),
      readChanges: vi.fn(async () => ({ revision: String(records.length), records })),
      readiness: vi.fn(async () => [{ agentId: 'codex' as const, ready: true }]),
      start: vi.fn(async () => ({ panelId: 'worker' })),
      onChanges: (listener) => {
        changeListeners.push(listener)
        return () => { changeListeners = changeListeners.filter((l) => l !== listener) }
      },
    },
  }
  await start()
  for (const listener of statusListeners) listener(repoStatus([]))
  await vi.waitFor(() => expect(snap().recorded.loading).toBe(false))
})

afterEach(() => {
  session.dispose('shutdown')
  document.dispose()
  rmSync(dir, { recursive: true, force: true })
})




it('merges an open request, keeping local state, and reveals its file once', async () => {
  expect(snap().reveal).toBeNull()
  await op({ kind: 'retarget', request: { agentChanges: { panelId: 'term' }, focusedFile: 'src/a.ts' } })
  expect(saved()).toMatchObject({ agentChanges: { panelId: 'term' } })
  expect(saved()).not.toHaveProperty('focusedFile')
  const reveal = snap().reveal
  expect(reveal).toMatchObject({ path: 'src/a.ts' })
  await op({ kind: 'retarget', request: { agentChanges: { panelId: 'term' }, focusedFile: 'src/a.ts' } })
  expect(snap().reveal!.seq).toBeGreaterThan(reveal!.seq)
})

it('switches worktrees by id and follows the checkout in the record', async () => {
  document.apply({ kind: 'setWorktree', worktree: { id: 'main', path: '/repo', color: 'green', status: 'ready' } })
  document.apply({ kind: 'setWorktree', worktree: { id: 'feature', path: '/feature', color: 'blue', status: 'ready' } })
  await op({ kind: 'updateFilter', patch: { sessionId: 'main-session' } })
  await op({ kind: 'switchWorktree', worktreeId: 'feature' })
  expect(saved().repoPath).toBe('/feature')
  expect(saved().agentChanges).toEqual({})
  expect(document.get().panels.review).toMatchObject({ worktreeId: 'feature', fields: { repoPath: '/feature' } })
  await op({ kind: 'switchWorktree', worktreeId: null })
  expect(saved().repoPath).toBe('/repo')
  expect(saved().agentChanges?.sessionId).toBe('main-session')
})




it('defaults new Reviews to agent edits and returns bounded diff pages without a full patch', async () => {
  session.dispose('shutdown')
  stored = undefined
  document.apply({ kind: 'updatePanel', id: 'review', patch: { fields: { request: null } } })
  await start({ repoPath: '/repo' })
  expect(snap().review.agentChanges).toEqual({})
  records = [{ id: 'long', agentId: 'codex', sessionId: 's', turnId: 't', panelIds: ['closed'], panelTitles: { closed: 'Implement login' }, cwd: '/repo', createdAt: '1', files: [{
    path: 'src/a.ts', patch: 'FULL PATCH MUST NOT TRAVEL', additions: 1000, deletions: 0, coverage: 'patch',
    hunks: [{ ...diff.hunks[0], lines: Array.from({ length: 1000 }, (_, index) => ({ kind: 'add', text: `line ${index + 1}`, oldLine: null, newLine: index + 1 })) }],
  }] }]
  for (const listener of statusListeners) listener(repoStatus(['src/a.ts']))
  await vi.waitFor(() => expect(snap().recorded.files).toHaveLength(1))
  const page = await op({ kind: 'recordedDiff', recordId: 'long', path: 'src/a.ts', page: 2 }) as { page: number; pageCount: number; patch?: string; hunks: typeof diff.hunks }
  expect(page).toMatchObject({ page: 2, pageCount: 5, totalLines: 1000 })
  expect(page.hunks.flatMap((hunk) => hunk.lines)).toHaveLength(200)
  expect(page.hunks[0].lines[0].newLine).toBe(401)
  expect(page.patch).toBeUndefined()
  await op({ kind: 'updateFilter', patch: { panelId: 'different' } })
  expect(snap().recorded.files).toHaveLength(0)
  expect(snap().recorded.panels).toEqual([{ id: 'closed', title: 'Implement login' }])
})

it('shows all agents by default and scopes by terminal, conversation, or turn', async () => {
  session.dispose('shutdown')
  stored = undefined
  document.apply({ kind: 'updatePanel', id: 'review', patch: { fields: { request: null } } })
  const record = (id: string, agentId: AgentChangeRecord['agentId'], panel: string, paths: string[]): AgentChangeRecord => ({
    id, agentId, sessionId: id, turnId: 't', panelIds: [panel], panelTitles: { [panel]: `Task ${panel}` }, cwd: '/repo', createdAt: id,
    files: paths.map((path) => ({ path, uncommitted: agentId !== 'opencode', hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' })),
  })
  records = [record('1', 'claude-code', 'shared', ['c.ts']), record('2', 'codex', 'shared', ['a.ts', 'b.ts']), record('3', 'opencode', 'old', ['old1', 'old2', 'old3'])]
  await start({ repoPath: '/repo' })
  for (const listener of statusListeners) listener(repoStatus(['a.ts', 'b.ts', 'c.ts']))
  await vi.waitFor(() => expect(snap().recorded.files).toHaveLength(6))
  expect(snap().review.agentChanges).toEqual({})
  await op({ kind: 'retarget', request: { agentChanges: { panelId: 'shared' } } })
  expect(snap().recorded.files.map((file) => file.path)).toEqual(['c.ts', 'a.ts', 'b.ts'])
  await op({ kind: 'retarget', request: { agentChanges: { panelId: 'shared', sessionId: '1', turnId: 't' } } })
  expect(snap().recorded.files.map((file) => file.path)).toEqual(['c.ts'])
  expect(snap().recorded.panels).toHaveLength(2)
  await op({ kind: 'updateFilter', patch: { panelId: null, sessionId: null, turnId: null } })
  expect(snap().recorded.files).toHaveLength(6)
})

it('scopes to a canvas area: the edits of its panels, following them as they move', async () => {
  const canvas = { canvasId: 'cv', stackId: 'k' }
  document.apply({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: 'cv', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
  const at = (nodeId: string, x: number) => ({ to: 'canvas' as const, ...canvas, nodeId, stackId: `k-${nodeId}`, rect: { origin: { x, y: 0 }, size: { width: 100, height: 100 } } })
  document.apply({ kind: 'addPanel', record: { id: 'inside', type: 'terminal', title: 'In', fields: {} }, at: at('n1', 0) })
  document.apply({ kind: 'addPanel', record: { id: 'outside', type: 'terminal', title: 'Out', fields: {} }, at: at('n2', 5000) })
  document.apply({ kind: 'addArea', canvasId: 'cv', area: { id: 'api', rect: { origin: { x: -50, y: -50 }, size: { width: 1000, height: 1000 } }, title: 'API' } })
  const record = (id: string, panel: string): AgentChangeRecord => ({
    id, agentId: 'codex', sessionId: id, turnId: 't', panelIds: [panel], cwd: '/repo', createdAt: id,
    files: [{ path: `${panel}.ts`, uncommitted: true, hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' }],
  })
  records = [record('1', 'inside'), record('2', 'outside')]
  for (const listener of changeListeners) listener('/repo')
  await vi.waitFor(() => expect(snap().recorded.files).toHaveLength(2))
  await op({ kind: 'updateFilter', patch: { areaId: 'api' } })
  expect(snap().recorded.files.map((file) => file.path)).toEqual(['inside.ts'])
  document.apply({ kind: 'setNodeRects', canvasId: 'cv', rects: [{ nodeId: 'n2', rect: { origin: { x: 200, y: 0 }, size: { width: 100, height: 100 } } }] })
  await vi.waitFor(() => expect(snap().recorded.files).toHaveLength(2))
  await op({ kind: 'updateFilter', patch: { areaId: null } })
  expect(snap().review.agentChanges).toEqual({})
})

it('does not accept the old Git panel operations', async () => {
  for (const kind of ['stage', 'unstage', 'discard', 'commit', 'createPullRequest', 'applyCommand', 'diff', 'images', 'selectComparison', 'setSpec', 'update']) {
    await expect(op({ kind } as ReviewOp)).rejects.toThrow()
  }
  expect(repo.compare).not.toHaveBeenCalled()
  expect(repo.commit).not.toHaveBeenCalled()
})

it('retains saved edits in a clean checkout and groups summaries by commit', async () => {
  const commit = { hash: 'abc', message: 'Implement login', date: '2026-11-13' }
  const base = { agentId: 'codex' as const, sessionId: 's', turnId: 't', panelIds: [], cwd: '/repo', createdAt: '1' }
  const file = { path: 'src/a.ts', hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' as const }
  records = [
    { ...base, id: 'committed', files: [{ ...file, commit }] },
    { ...base, id: 'pending', files: [{ ...file, uncommitted: true }] },
    { ...base, id: 'older', files: [file] },
    { ...base, id: 'same-commit', files: [{ ...file, commit }] },
  ]
  await op({ kind: 'refresh' })
  expect(snap().recorded.files.map((file) => file.recordId)).toEqual(['pending', 'committed', 'same-commit', 'older'])
  expect(snap().recorded.files[1].commit).toEqual(commit)
  expect(snap().review).not.toHaveProperty('showHistory')
})

it('restores all recorded edits despite a previously saved agent preference', async () => {
  session.dispose('shutdown')
  stored = { repoPath: '/repo', spec: { kind: 'uncommitted' }, showHistory: false, agentChanges: { agentId: 'codex' }, notes: [] }
  const savedRecord: AgentChangeRecord = { id: 'saved', agentId: 'codex', sessionId: 's', turnId: 't', panelIds: ['closed'], cwd: '/repo', createdAt: '1', files: [{ path: 'src/a.ts', hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' }] }
  records = [savedRecord, { ...savedRecord, id: 'other', agentId: 'claude-code' }]
  await start()
  for (const listener of statusListeners) listener(repoStatus([]))
  await vi.waitFor(() => expect(snap().recorded.files).toHaveLength(2))
  expect(snap().review.agentChanges).toEqual({})
  expect(snap().review).not.toHaveProperty('showHistory')
  expect(snap().review).not.toHaveProperty('spec')
})


it('updates recorded edits when a hook arrives without any Git status change', async () => {
  records = [{ id: 'hook', agentId: 'codex', sessionId: 's', turnId: 't', panelIds: ['term'], cwd: '/repo', createdAt: '1', files: [{ path: 'src/a.ts', hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' }] }]
  for (const listener of changeListeners) listener('/repo')
  await vi.waitFor(() => expect(snap().recorded.files.map((file) => file.recordId)).toEqual(['hook']))
  session.dispose('shutdown')
  expect(changeListeners).toHaveLength(0)
})

it('starts a terminal review with the selected edits and no Review CLI dependency', async () => {
  records = [{ id: 'hook', agentId: 'codex', sessionId: 's', turnId: 't', panelIds: ['term'], cwd: '/repo', createdAt: '1', files: [{ path: 'src/a.ts', patch: '+safe', hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' }] }]
  await op({ kind: 'refresh' })
  expect(await op({ kind: 'reviewWithAgent', agentId: 'codex' })).toBe(true)
  expect(deps.agents.start).toHaveBeenCalledWith('review', expect.objectContaining({ prompt: expect.stringContaining('+safe') }))
  expect(vi.mocked(deps.agents.start).mock.calls[0][1].prompt).not.toContain('cate review note')
  expect(snap().review).not.toHaveProperty('agentReview')
})

it('starts the reviewer in the checkout the review shows', async () => {
  document.apply({ kind: 'setWorktree', worktree: { id: 'main', path: '/repo', color: 'green', status: 'ready' } })
  document.apply({ kind: 'setWorktree', worktree: { id: 'feature', path: '/feature', color: 'blue', status: 'ready' } })
  await op({ kind: 'switchWorktree', worktreeId: 'feature' })
  records = [{ id: 'hook', agentId: 'codex', sessionId: 's', turnId: 't', panelIds: ['term'], cwd: '/feature', createdAt: '1', files: [{ path: 'src/a.ts', patch: '+safe', hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' }] }]
  await op({ kind: 'refresh' })
  expect(await op({ kind: 'reviewWithAgent', agentId: 'codex' })).toBe(true)
  expect(deps.agents.start).toHaveBeenCalledWith('review', expect.objectContaining({ worktreeId: 'feature' }))
})

it('does not wait for Git status before showing recorded edits', async () => {
  session.dispose('shutdown')
  vi.mocked(deps.agents.readChanges).mockImplementation(async (_cwd, revision) => revision ? { revision } : { revision: 'empty', records: [] })
  await start()
  await vi.waitFor(() => expect(snap().recorded.loading).toBe(false))
})

it('refuses an oversized reviewer prompt without starting a partial review', async () => {
  records = [{ id: 'large', agentId: 'codex', sessionId: 's', turnId: 't', panelIds: ['term'], cwd: '/repo', createdAt: '1', files: [{ path: 'large.ts', patch: 'x'.repeat(120001), hunks: [], additions: 1, deletions: 0, coverage: 'patch' }] }]
  await op({ kind: 'refresh' })
  expect(await op({ kind: 'reviewWithAgent', agentId: 'codex' })).toBe(false)
  expect(deps.agents.start).not.toHaveBeenCalled()
  expect(snap().error).toContain('too large for one review')
})

it('shows cached records immediately while Git attribution refresh is pending', async () => {
  session.dispose('shutdown')
  const cached: AgentChangeRecord[] = [{ id: 'warm', agentId: 'codex', sessionId: 's', turnId: 't', panelIds: ['term'], cwd: '/repo', createdAt: '1', files: [{ path: 'src/a.ts', hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' }] }]
  vi.mocked(deps.agents.cachedChanges).mockReturnValue({ revision: 'cached', records: cached })
  vi.mocked(deps.agents.readChanges).mockReturnValue(new Promise(() => {}))
  await start()
  expect(snap().recorded.loading).toBe(false)
  expect(snap().recorded.files.map((file) => file.recordId)).toEqual(['warm'])
})

it('shows a cold disk snapshot before Git attribution finishes', async () => {
  session.dispose('shutdown')
  vi.mocked(deps.agents.readChanges).mockReturnValue(new Promise(() => {}))
  await start()
  expect(snap().recorded.loading).toBe(true)
  const cached: AgentChangeRecord[] = [{ id: 'disk', agentId: 'codex', sessionId: 's', turnId: 't', panelIds: ['term'], cwd: '/repo', createdAt: '1', files: [{ path: 'src/a.ts', hunks: diff.hunks, additions: 1, deletions: 0, coverage: 'patch' }] }]
  vi.mocked(deps.agents.cachedChanges).mockReturnValue({ revision: 'disk', records: cached })
  for (const listener of changeListeners) listener('/repo')
  expect(snap().recorded.loading).toBe(false)
  expect(snap().recorded.files.map((file) => file.recordId)).toEqual(['disk'])
})
