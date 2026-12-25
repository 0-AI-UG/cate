import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mkdtemp, rm, mkdir, symlink, readFile, readdir } from 'node:fs/promises'
import path from 'node:path'
import os from 'node:os'
import { createAgentChangesStore, type AgentChangesStore } from './store'
import { editedPaths, filesFromPatch } from './edits'
import { filterAgentChanges } from '../../contract'
import { AGENT_HOOK_SPECS, normalizeAgentHookPayload } from '../../contract'
import type { AgentId } from '../../contract'
import { createAgentHooks } from '../hooks/agentHooks'

import type { PatchHistory } from '@workspace/repository/runtime'
import type { StoredAgentChange } from './store'
/** Stored records as the agents core resolves them: their panel. */
const shown = (records: StoredAgentChange[]) => records.map((record) => ({
  ...record,
  panelIds: record.panelId ? [record.panelId] : [],
}))


const patch = (file: string, before = 'old', after = 'new') => `diff --git a/${file} b/${file}\n--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n-${before}\n+${after}\n`
let directory: string
beforeEach(async () => { directory = await mkdtemp(path.join(os.tmpdir(), 'cate-changes-test-')) })
afterEach(async () => { await rm(directory, { recursive: true, force: true }) })

/** A Git stand-in: each snapshot returns the next queued patch. */
function scripted(history: Partial<PatchHistory> = {}) {
  const patches: string[] = []
  return {
    patches,
    history: { snapshot: async () => patches.shift() ?? '', capture: async () => undefined, reconcile: async () => new Map(), ...history } satisfies PatchHistory,
  }
}

/** One tool call of a CLI that announces tool starts, during which the
 *  checkout changed by `written`. */
function runTool(store: AgentChangesStore, patches: string[], written: string, { terminal = 'pty', agentId = 'codex' as AgentId, sessionId = 'session', callId = 'call' } = {}) {
  store.ingestHook(terminal, agentId, null, null, { sessionId, name: 'Bash', input: {}, output: null, callId })
  patches.push(written)
  store.ingestHook(terminal, agentId, null, { sessionId, name: 'Bash', input: {}, output: null, callId }, null)
}

describe('captured agent changes', () => {
  it('records what changed during a tool call, labelled with its tool, once', async () => {
    const { history, patches } = scripted()
    const store = createAgentChangesStore(directory, undefined, history)
    store.registerTerminal('pty', { cwd: '/repo', panelId: 'panel' })
    runTool(store, patches, patch('a.ts') + patch('.github/ci.yml'))
    // A retried end of the same call opens nothing new.
    store.ingestHook('pty', 'codex', null, { sessionId: 'session', name: 'Bash', input: {}, output: null, callId: 'call' }, null)
    const records = await store.list('/repo')
    expect(records).toHaveLength(1)
    expect(records[0]).toMatchObject({ agentId: 'codex', sessionId: 'session', panelId: 'panel', tool: 'Bash' })
    expect(records[0].files.map((file) => file.path)).toEqual(['a.ts', '.github/ci.yml'])
    expect(records[0].files[0]).toMatchObject({ coverage: 'patch', additions: 1, deletions: 1 })
  })

  it('gives a CLI that announces no tool start its whole turn as one span', async () => {
    const { history, patches } = scripted()
    const store = createAgentChangesStore(directory, undefined, history)
    store.registerTerminal('pty', { cwd: '/repo', panelId: 'panel' })
    const status = (type: string) => normalizeAgentHookPayload('opencode', 'pty', { type: 'session.status', sessionID: 'session', status: { type } })
    store.ingestHook('pty', 'opencode', status('busy'), null)
    patches.push(patch('a.ts'))
    store.ingestHook('pty', 'opencode', status('idle'), null)
    const [record] = await store.list('/repo')
    expect(record).toMatchObject({ agentId: 'opencode', sessionId: 'session', files: [{ path: 'a.ts' }] })
    expect(record).not.toHaveProperty('tool')
    expect(record.turnId.startsWith('unscoped:')).toBe(false)
  })

  it('records nothing for changes made while no span was open', async () => {
    const { history, patches } = scripted()
    const store = createAgentChangesStore(directory, undefined, history)
    store.registerTerminal('pty', { cwd: '/repo' })
    runTool(store, patches, patch('agent.ts'))
    await store.list('/repo')
    // The next snapshot (another terminal's baseline) finds a later change.
    patches.push(patch('user.ts'))
    store.registerTerminal('other', { cwd: '/repo' })
    expect((await store.list('/repo')).flatMap((record) => record.files.map((file) => file.path))).toEqual(['agent.ts'])
  })

  it('records a change made while two agents ran tools for both, marked ambiguous', async () => {
    const { history, patches } = scripted()
    const store = createAgentChangesStore(directory, undefined, history)
    store.registerTerminal('one', { cwd: '/repo', panelId: 'panel-one' })
    store.registerTerminal('two', { cwd: '/repo', panelId: 'panel-two' })
    await store.list('/repo')
    const call = (sessionId: string) => ({ sessionId, name: 'Bash', input: {}, output: null, callId: sessionId })
    store.ingestHook('one', 'codex', null, null, call('first'))
    store.ingestHook('two', 'claude-code', null, null, call('second'))
    patches.push(patch('shared.ts'))
    store.ingestHook('one', 'codex', null, call('first'), null)
    const records = await store.list('/repo')
    expect(records.map((record) => record.panelId).sort()).toEqual(['panel-one', 'panel-two'])
    expect(records.every((record) => record.files[0].ambiguous)).toBe(true)
  })

  it('closes a turn\'s open tool spans when the turn ends', async () => {
    const { history, patches } = scripted()
    const store = createAgentChangesStore(directory, undefined, history)
    store.registerTerminal('pty', { cwd: '/repo' })
    // A refused call starts and never reports an end.
    store.ingestHook('pty', 'codex', null, null, { sessionId: 'session', name: 'Bash', input: {}, output: null, callId: 'refused' })
    patches.push(patch('a.ts'))
    store.ingestHook('pty', 'codex', { terminalId: 'pty', agentId: 'codex', kind: 'turn-end', sessionId: 'session', raw: {} }, null)
    expect(await store.list('/repo')).toHaveLength(1)
    patches.push(patch('later.ts'))
    store.registerTerminal('other', { cwd: '/repo' })
    expect(await store.list('/repo')).toHaveLength(1)
  })

  it('ends the open spans of a terminal that is gone', async () => {
    const { history, patches } = scripted()
    const store = createAgentChangesStore(directory, undefined, history)
    store.registerTerminal('pty', { cwd: '/repo' })
    store.ingestHook('pty', 'codex', null, null, { sessionId: 'session', name: 'Bash', input: {}, output: null, callId: 'killed' })
    patches.push(patch('a.ts'))
    store.unregisterTerminal('pty')
    expect(await store.list('/repo')).toHaveLength(1)
    patches.push(patch('later.ts'))
    store.registerTerminal('other', { cwd: '/repo' })
    expect(await store.list('/repo')).toHaveLength(1)
  })

  it('retains the source title after its panel and terminal are gone and the store restarts', async () => {
    let title: string | undefined = 'Fix checkout races'
    const { history, patches } = scripted()
    const store = createAgentChangesStore(directory, () => title, history)
    store.registerTerminal('pty', { cwd: '/repo', panelId: 'panel' })
    runTool(store, patches, patch('a.ts'))
    await store.list('/repo')
    title = undefined
    store.unregisterTerminal('pty')
    expect((await createAgentChangesStore(directory).list('/repo'))[0].panelTitles).toEqual({ panel: 'Fix checkout races' })
  })

  it('joins canonical and symlinked checkout paths into one history', async () => {
    const cwd = path.join(directory, 'repo')
    const alias = path.join(directory, 'alias')
    await mkdir(cwd)
    await symlink(cwd, alias, 'dir')
    const { history, patches } = scripted()
    const store = createAgentChangesStore(path.join(directory, 'history'), undefined, history)
    store.registerTerminal('pty', { cwd: alias, panelId: 'panel' })
    runTool(store, patches, patch('a.ts'))
    expect(filterAgentChanges(shown(await store.list(cwd)), { panelId: 'panel' })).toHaveLength(1)
  })

  it('ingests real HTTP hook posts with source-bound authorization', async () => {
    const { history, patches } = scripted()
    const hooks = createAgentHooks({ hooksDir: directory, changesDir: path.join(directory, 'history'), patchHistory: history })
    hooks.registerChangeTerminal('pty', { cwd: '/repo', panelId: 'terminal-panel' })
    const endpoint = await hooks.endpoint()
    const post = (source: string, payload: unknown, tokenSource = source) => fetch(endpoint.url + '/hook', {
      method: 'POST', headers: { 'content-type': 'application/json', authorization: `Bearer ${endpoint.tokenFor(tokenSource)}` },
      body: JSON.stringify({ terminalId: source, agentId: 'claude-code', payload }),
    })
    try {
      const call = { session_id: 'cli-session', tool_use_id: 'edit', tool_name: 'Edit', tool_input: { file_path: 'cli.ts' } }
      expect((await post('pty', { ...call, hook_event_name: 'PreToolUse' }, 'other')).status).toBe(401)
      expect((await post('pty', { ...call, hook_event_name: 'PreToolUse' })).status).toBe(204)
      patches.push(patch('cli.ts'))
      expect((await post('pty', { ...call, hook_event_name: 'PostToolUse' })).status).toBe(204)
      expect((await hooks.listChanges('/repo')).map((r) => [r.tool, r.panelId, r.files.map((f) => f.path)])).toEqual([['Edit', 'terminal-panel', ['cli.ts']]])
    } finally { hooks.dispose() }
  })

  it.each<AgentId>(['claude-code', 'codex'])('reads %s tool starts and ends from its own payloads', (agentId) => {
    const payload = { session_id: 'session', tool_use_id: 'call', tool_name: 'Bash', tool_input: { command: 'make' } }
    expect(AGENT_HOOK_SPECS[agentId].toolStart?.({ ...payload, hook_event_name: 'PreToolUse' })).toMatchObject({ sessionId: 'session', callId: 'call', name: 'Bash' })
    expect(AGENT_HOOK_SPECS[agentId].toolStart?.({ ...payload, hook_event_name: 'PostToolUse' })).toBeNull()
    expect(AGENT_HOOK_SPECS[agentId].toolCall({ ...payload, hook_event_name: 'PostToolUse' })).toMatchObject({ callId: 'call' })
  })

  it('parses multi-file patches, deletes, quoted paths and rejects traversal', () => {
    const files = filesFromPatch('/repo', patch('a.ts') + patch('b.ts') + patch('../secret'))
    expect(files.map((file) => file.path)).toEqual(['a.ts', 'b.ts'])
    expect(files[0]).toMatchObject({ additions: 1, deletions: 1, coverage: 'patch' })
    expect(filesFromPatch('/repo', patch('a.ts').replace('+++ b/a.ts', '+++ /dev/null'))[0].path).toBe('a.ts')
    expect(filesFromPatch('/repo', 'diff --git "a/a b.ts" "b/a b.ts"\n--- "a/a b.ts"\n+++ "b/a b.ts"\n@@ -1 +1 @@\n-a\n+b\n')[0].path).toBe('a b.ts')
  })

  it('names the checkout files a tool call says it edited, however the CLI reports them', () => {
    expect(editedPaths('/repo', 'Write', { file_path: '/repo/a.ts', content: 'hello' })).toEqual(['a.ts'])
    expect(editedPaths('/repo', 'Read', { file_path: 'a.ts' })).toEqual([])
    expect(editedPaths('/repo', 'Edit', { file_path: '/another/a.ts', old_string: 'a', new_string: 'b' })).toEqual([])
    expect(editedPaths('/repo', 'edit', {}, { content: [{ type: 'diff', path: 'a.ts', oldText: 'a\n', newText: 'b\n' }] })).toEqual(['a.ts'])
    expect(editedPaths('/repo', 'fileChange', { changes: [{ path: 'deleted.ts', diff: '@@ -1 +0,0 @@\n-a\n' }] })).toEqual(['deleted.ts'])
    expect(editedPaths('/repo', 'edit', {}, { diff: patch('a.ts') + patch('b.ts') })).toEqual(['a.ts', 'b.ts'])
    expect(editedPaths('/repo', 'edit', { filePath: 'b.ts' }, null, '/repo/src')).toEqual(['src/b.ts'])
  })

})

it('stores a patch once and reconstructs its hunks after restart', async () => {
  const { history, patches } = scripted()
  const store = createAgentChangesStore(directory, undefined, history)
  store.registerTerminal('pty', { cwd: '/repo' })
  runTool(store, patches, patch('a.ts'))
  const original = await store.list('/repo')
  const [folder] = await readdir(directory)
  const [name] = (await readdir(path.join(directory, folder))).filter((entry) => entry.endsWith('.json'))
  const disk = JSON.parse(await readFile(path.join(directory, folder, name), 'utf8'))
  expect(disk.record.files[0].patch).toBe(patch('a.ts'))
  expect(disk.record.files[0]).not.toHaveProperty('hunks')
  expect(await createAgentChangesStore(directory).list('/repo')).toEqual(original)
  expect(original[0].files[0].hunks).toHaveLength(1)
})

it('persists commit attribution, prunes reverted files and invalidates revisions without losing other files', async () => {
  const commit = { hash: 'abc', message: 'Feature', date: '2026-11-13' }
  let reverted = false
  const { history, patches } = scripted({
    capture: async () => 'base',
    reconcile: async (_cwd, files) => new Map(files.map((file) => [file.key, { commit, uncommitted: false, reverted: reverted && file.path === 'a.ts' }])),
  })
  const store = createAgentChangesStore(directory, undefined, history)
  store.registerTerminal('pty', { cwd: '/repo' })
  runTool(store, patches, patch('a.ts') + patch('b.ts'))
  const first = await store.readChanges('/repo')
  expect(first.records?.[0].files.map((file) => file.commit)).toEqual([commit, commit])
  const restarted = createAgentChangesStore(directory)
  expect((await restarted.list('/repo'))[0].files[0].commit).toEqual(commit)
  expect(await store.readChanges('/repo', first.revision)).toEqual({ revision: first.revision })
  reverted = true
  const next = await store.readChanges('/repo', first.revision)
  expect(next.revision).not.toBe(first.revision)
  expect(next.records?.[0].files.map((file) => file.path)).toEqual(['b.ts'])
  expect((await createAgentChangesStore(directory).list('/repo'))[0].files.map((file) => file.path)).toEqual(['b.ts'])
})

it('removes fully reverted records from disk', async () => {
  let reverted = false
  const { history, patches } = scripted({ capture: async () => 'base', reconcile: async (_cwd, files) => new Map(files.map((file) => [file.key, { uncommitted: !reverted, reverted }])) })
  const store = createAgentChangesStore(directory, undefined, history)
  store.registerTerminal('pty', { cwd: '/repo' })
  runTool(store, patches, patch('a.ts'))
  expect(await store.list('/repo')).toHaveLength(1)
  reverted = true
  expect(await store.list('/repo')).toEqual([])
  expect(await createAgentChangesStore(directory).list('/repo')).toEqual([])
})

it('retains the PR checkout at capture and notifies only after edits are readable', async () => {
  const { history, patches } = scripted()
  const store = createAgentChangesStore(directory, undefined, history, () => 42)
  const notifications: string[] = []
  const off = store.onChange((cwd) => notifications.push(cwd))
  store.registerTerminal('pty', { cwd: '/repo', panelId: 'panel' })
  runTool(store, patches, patch('a.ts'))
  await vi.waitFor(() => expect(notifications).toEqual([path.resolve('/repo')]))
  off()
  const records = await createAgentChangesStore(directory).list('/repo')
  expect(records[0]).toMatchObject({ prNumber: 42, sessionId: 'session' })
})

it('reports a snapshot that fails and keeps capturing', async () => {
  const errors: unknown[] = []
  const { history, patches } = scripted()
  let fail = false
  const store = createAgentChangesStore(directory, undefined, { ...history, snapshot: async () => { if (fail) throw new Error('git failed'); return patches.shift() ?? '' } }, undefined, (error) => errors.push(error))
  store.registerTerminal('pty', { cwd: '/repo' })
  fail = true
  runTool(store, patches, patch('lost.ts'), { callId: 'first' })
  expect(await store.list('/repo')).toEqual([])
  expect(errors).toHaveLength(1)
  fail = false
  patches.length = 0
  runTool(store, patches, patch('a.ts'), { callId: 'second' })
  expect((await store.list('/repo')).flatMap((record) => record.files.map((file) => file.path))).toContain('a.ts')
})

it('coalesces concurrent readers and reruns once if a capture lands during reconciliation', async () => {
  let finish!: (value: Map<string, never>) => void
  const reconcile = vi.fn().mockImplementationOnce(() => new Promise((resolve) => { finish = resolve })).mockResolvedValue(new Map())
  const { history, patches } = scripted({ reconcile })
  const store = createAgentChangesStore(directory, undefined, history)
  store.registerTerminal('pty', { cwd: '/repo' })
  const saved = async () => {
    const [folder] = await readdir(directory)
    return (await readdir(path.join(directory, folder))).filter((name) => name.endsWith('.json')).length
  }
  runTool(store, patches, patch('first.ts'), { callId: 'first' })
  await vi.waitFor(async () => expect(await saved()).toBe(1))
  const first = store.readChanges('/repo')
  const parallel = store.readChanges('/repo')
  const firstTotals = store.listForTotals('/repo')
  await vi.waitFor(() => expect(reconcile).toHaveBeenCalledOnce())
  runTool(store, patches, patch('second.ts'), { callId: 'second' })
  await vi.waitFor(async () => expect(await saved()).toBe(2))
  const afterWrite = store.readChanges('/repo')
  const nextTotals = store.listForTotals('/repo')
  finish(new Map<string, never>())
  expect((await firstTotals).map((record) => record.files[0].path)).toEqual(['first.ts'])
  expect(await nextTotals).toHaveLength(2)
  const snapshots = await Promise.all([first, parallel, afterWrite])
  expect(snapshots.every((snapshot) => snapshot.records?.length === 2)).toBe(true)
  expect(reconcile).toHaveBeenCalledTimes(2)
  expect(store.cached('/repo')?.records).toHaveLength(2)
})

it('answers a reader while calls keep ending, with every edit made before it asked', async () => {
  const { history, patches } = scripted()
  const store = createAgentChangesStore(directory, undefined, { ...history, snapshot: async () => {
    const next = patches.shift() ?? ''
    await new Promise((resolve) => setTimeout(resolve, 20))
    return next
  } })
  store.registerTerminal('pty', { cwd: '/repo' })
  await store.list('/repo')
  runTool(store, patches, patch('first.ts'), { callId: 'first' })
  let answered = false
  const listed = store.list('/repo').finally(() => { answered = true })
  for (let index = 0; index < 60 && !answered; index++) {
    runTool(store, patches, patch(`later-${index}.ts`), { callId: `later-${index}` })
    await new Promise((resolve) => setTimeout(resolve, 10))
  }
  expect(answered).toBe(true)
  expect((await listed).flatMap((record) => record.files.map((file) => file.path))).toContain('first.ts')
  // The last calls are still being recorded: they finish before the folder goes.
  await store.dispose()
})
