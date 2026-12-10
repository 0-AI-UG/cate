import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mkdtemp, rm, mkdir, symlink, readFile, readdir } from 'node:fs/promises'
import path from 'node:path'
import os from 'node:os'
import { createAgentChangesStore } from './store'
import { filesFromPatch, filesFromTool } from './edits'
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

describe('reported agent changes', () => {
  it('retains the source title after its panel and terminal are gone and the store restarts', async () => {
    let title: string | undefined = 'Fix checkout races'
    const store = createAgentChangesStore(directory, () => title)
    store.registerTerminal('pty', { cwd: '/repo', panelId: 'panel' })
    await store.ingestHook('pty', 'codex', null, { sessionId: 'session', name: 'apply_patch', input: { patch: patch('a.ts') }, output: null, callId: 'call' })
    title = undefined
    store.unregisterTerminal('pty')
    expect((await createAgentChangesStore(directory).list('/repo'))[0].panelTitles).toEqual({ panel: 'Fix checkout races' })
  })
  it.each([false, true])('captures Cursor afterFileEdit once alongside its Write completion (reverse=%s)', async (reverse) => {
    const store = createAgentChangesStore(directory)
    store.registerTerminal('pty', { cwd: '/repo', panelId: 'panel' })
    const base = { session_id: 'cursor-session', workspace_roots: ['/repo'] }
    const payloads = [
      { ...base, hook_event_name: 'afterFileEdit', file_path: '/repo/target.txt', edits: [{ old_string: 'before', new_string: 'after' }] },
      { ...base, hook_event_name: 'postToolUse', tool_name: 'Write', tool_use_id: 'call', tool_input: { file_path: '/repo/target.txt', content: 'after\n' }, tool_output: '{"success":true}' },
    ]
    for (const raw of reverse ? payloads.reverse() : payloads) await store.ingestHook('pty', 'cursor', normalizeAgentHookPayload('cursor', 'pty', raw), AGENT_HOOK_SPECS['cursor'].toolCall(raw))
    const records = await createAgentChangesStore(directory).list('/repo')
    expect(records).toHaveLength(1)
    expect(records[0]).toMatchObject({ agentId: 'cursor', sessionId: 'cursor-session', panelId: 'panel', files: [{ path: 'target.txt', coverage: 'fragment', additions: 1, deletions: 1 }] })
    expect(records[0].files[0].hunks[0].lines.map((line) => line.text)).toEqual(['before', 'after'])
  })
  it('preserves repeated Cursor edits to the same path without unsafe path-based deduplication', async () => {
    const store = createAgentChangesStore(directory)
    store.registerTerminal('pty', { cwd: '/repo' })
    for (const [before, after] of [['before', 'middle'], ['middle', 'after'], ['before', 'middle']]) {
      const raw = { session_id: 'cursor-session', hook_event_name: 'afterFileEdit', file_path: '/repo/target.txt', edits: [{ old_string: before, new_string: after }] }
      await store.ingestHook('pty', 'cursor', normalizeAgentHookPayload('cursor', 'pty', raw), AGENT_HOOK_SPECS['cursor'].toolCall(raw))
    }
    expect(await createAgentChangesStore(directory).list('/repo')).toHaveLength(3)
  })
  it('uses the dedicated Cursor edit hook instead of generic Write, while retaining other tools', async () => {
    const store = createAgentChangesStore(directory)
    store.registerTerminal('pty', { cwd: '/repo' })
    await store.ingestHook('pty', 'cursor', null, AGENT_HOOK_SPECS.cursor.toolCall({ session_id: 'session', hook_event_name: 'postToolUse', tool_name: 'Write', tool_input: { file_path: 'target.txt', content: 'after' } }))
    expect(await store.list('/repo')).toEqual([])
    await store.ingestHook('pty', 'cursor', null, AGENT_HOOK_SPECS.cursor.toolCall({ session_id: 'session', hook_event_name: 'postToolUse', tool_name: 'apply_patch', tool_input: { patch: patch('target.txt') } }))
    expect(await store.list('/repo')).toHaveLength(1)
  })
  it('joins canonical and symlinked checkout paths into one history', async () => {
    const cwd = path.join(directory, 'repo')
    const alias = path.join(directory, 'alias')
    await mkdir(cwd)
    await symlink(cwd, alias, 'dir')
    const store = createAgentChangesStore(path.join(directory, 'history'))
    store.registerTerminal('pty', { cwd, panelId: 'panel' })
    await store.ingestHook('pty', 'codex', null, { sessionId: 'session', name: 'apply_patch', input: { patch: patch('a.ts') }, output: null, callId: 'call' })
    expect(filterAgentChanges(shown(await store.list(alias)), { panelId: 'panel' })).toHaveLength(1)
  })
  it('ingests real HTTP hook posts with source-bound authorization', async () => {
    const hooks = createAgentHooks({ hooksDir: directory, changesDir: path.join(directory, 'history') })
    hooks.registerChangeTerminal('pty', { cwd: '/repo', panelId: 'terminal-panel' })
    const endpoint = await hooks.endpoint()
    const post = (route: string, source: string, payload: unknown, tokenSource = source) => fetch(endpoint.url + route, {
      method: 'POST', headers: { 'content-type': 'application/json', authorization: `Bearer ${endpoint.tokenFor(tokenSource)}` },
      body: JSON.stringify({ terminalId: source, agentId: 'claude-code', payload }),
    })
    try {
      const edit = { hook_event_name: 'PostToolUse', session_id: 'cli-session', tool_name: 'Edit', tool_input: { file_path: 'cli.ts', old_string: 'a', new_string: 'b' } }
      expect((await post('/hook', 'pty', edit, 'other')).status).toBe(401)
      expect((await post('/hook', 'pty', edit)).status).toBe(204)
      expect((await hooks.listChanges('/repo')).flatMap((r) => r.files.map((f) => f.path))).toEqual(['cli.ts'])
    } finally { hooks.dispose() }
  })
  it('parses multi-file patches, deletes, quoted paths and rejects traversal', () => {
    const files = filesFromPatch('/repo', patch('a.ts') + patch('b.ts') + patch('../secret'))
    expect(files.map((file) => file.path)).toEqual(['a.ts', 'b.ts'])
    expect(files[0]).toMatchObject({ additions: 1, deletions: 1, coverage: 'patch' })
    expect(filesFromPatch('/repo', patch('a.ts').replace('+++ b/a.ts', '+++ /dev/null'))[0].path).toBe('a.ts')
    expect(filesFromPatch('/repo', 'diff --git "a/a b.ts" "b/a b.ts"\n--- "a/a b.ts"\n+++ "b/a b.ts"\n@@ -1 +1 @@\n-a\n+b\n')[0].path).toBe('a b.ts')
  })

  it('does not invent before images for Write, or absolute line numbers for Edit', () => {
    expect(filesFromTool('/repo', 'Write', { file_path: '/repo/a.ts', content: 'hello' })[0]).toMatchObject({ coverage: 'unavailable', hunks: [] })
    expect(filesFromTool('/repo', 'Edit', { file_path: '/repo/a.ts', old_string: 'a', new_string: 'b' })[0]).toMatchObject({ coverage: 'fragment', additions: 1, deletions: 1 })
    expect(filesFromTool('/repo', 'Read', { file_path: 'a.ts' })).toEqual([])
    expect(filesFromTool('/repo', 'Edit', { file_path: '/another/a.ts', old_string: 'a', new_string: 'b' })).toEqual([])
  })

  it('preserves successful ACP and Claude structured patches without reading the checkout', () => {
    const files = filesFromTool('/repo', 'edit', {}, { content: [{ type: 'diff', path: 'a.ts', oldText: 'a\nsame\n', newText: 'b\nsame\n' }] })
    expect(files[0]).toMatchObject({ coverage: 'patch', additions: 1, deletions: 1 })
    expect(filesFromTool('/repo', 'Edit', { file_path: 'b.ts' }, { structuredPatch: [{ oldStart: 20, oldLines: 1, newStart: 20, newLines: 1, lines: ['-a', '+b'] }] })[0].hunks[0].oldStart).toBe(20)
  })

  it.each<AgentId>(['claude-code', 'codex', 'cursor', 'grok', 'kiro', 'opencode'])('records successful %s hooks using session ownership and panel association', async (agentId) => {
    const store = createAgentChangesStore(directory)
    store.registerTerminal('pty', { cwd: '/repo', panelId: 'panel' })
    const input = { file_path: 'a.ts', old_string: 'before', new_string: 'after' }
    const raw = agentId === 'opencode'
      ? { type: 'message.part.updated', sessionID: 'session', part: { type: 'tool', tool: 'edit', callID: 'edit', state: { status: 'completed', input } } }
      : agentId === 'grok'
        ? { hookEventName: 'post_tool_use', sessionId: 'session', toolName: 'replace_file_content', toolInput: input, toolUseId: 'edit' }
        : { hook_event_name: agentId === 'cursor' ? 'postToolUse' : 'PostToolUse', session_id: 'session', tool_name: 'Edit', tool_input: input, tool_use_id: 'edit' }
    await store.ingestHook('pty', agentId, normalizeAgentHookPayload(agentId, 'pty', raw), AGENT_HOOK_SPECS[agentId].toolCall(raw))
    await store.ingestHook('pty', agentId, normalizeAgentHookPayload(agentId, 'pty', raw), AGENT_HOOK_SPECS[agentId].toolCall(raw))
    const records = await store.list('/repo')
    expect(records).toHaveLength(1)
    expect(records[0]).toMatchObject({ agentId, sessionId: 'session', panelId: 'panel', files: [{ path: 'a.ts' }] })
  })
})

it('stores a patch once and reconstructs its hunks after restart', async () => {
  const store = createAgentChangesStore(directory)
  store.registerTerminal('pty', { cwd: '/repo' })
  await store.ingestHook('pty', 'codex', null, { sessionId: 'session', name: 'apply_patch', input: { patch: patch('a.ts') }, output: null, callId: 'call' })
  const [folder] = await readdir(directory)
  const [name] = await readdir(path.join(directory, folder))
  const disk = JSON.parse(await readFile(path.join(directory, folder, name), 'utf8'))
  expect(disk.record.files[0].patch).toBe(patch('a.ts'))
  expect(disk.record.files[0]).not.toHaveProperty('hunks')
  const original = await store.list('/repo')
  expect(await createAgentChangesStore(directory).list('/repo')).toEqual(original)
  expect(original[0].files[0].hunks).toHaveLength(1)
})

it('persists commit attribution, prunes reverted files and invalidates revisions without losing other files', async () => {
  const commit = { hash: 'abc', message: 'Feature', date: '2026-11-13' }
  let reverted = false
  const history: PatchHistory = {
    capture: async () => 'base',
    reconcile: async (_cwd, patches) => new Map(patches.map((file) => [file.key, { commit, uncommitted: false, reverted: reverted && file.path === 'a.ts' }])),
  }
  const store = createAgentChangesStore(directory, undefined, history)
  store.registerTerminal('pty', { cwd: '/repo' })
  await store.ingestHook('pty', 'codex', null, { sessionId: 'session', name: 'apply_patch', input: { patch: patch('a.ts') + patch('b.ts') }, output: null, callId: 'call' })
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
  const history: PatchHistory = { capture: async () => 'base', reconcile: async (_cwd, patches) => new Map(patches.map((file) => [file.key, { uncommitted: !reverted, reverted }])) }
  const store = createAgentChangesStore(directory, undefined, history)
  store.registerTerminal('pty', { cwd: '/repo' })
  await store.ingestHook('pty', 'codex', null, { sessionId: 'session', name: 'apply_patch', input: { patch: patch('a.ts') }, output: null, callId: 'call' })
  expect(await store.list('/repo')).toHaveLength(1)
  reverted = true
  expect(await store.list('/repo')).toEqual([])
  expect(await createAgentChangesStore(directory).list('/repo')).toEqual([])
})

it('retains the PR checkout at capture and notifies only after edits are readable', async () => {
  const store = createAgentChangesStore(directory, undefined, undefined, () => 42)
  const notifications: string[] = []
  const off = store.onChange((cwd) => notifications.push(cwd))
  store.registerTerminal('pty', { cwd: '/repo', panelId: 'panel' })
  await store.ingestHook('pty', 'codex', null, { sessionId: 'session', name: 'apply_patch', input: { patch: patch('a.ts') }, output: null, callId: 'call' })
  expect(notifications).toEqual([path.resolve('/repo')])
  off()
  const records = await createAgentChangesStore(directory).list('/repo')
  expect(records[0]).toMatchObject({ prNumber: 42, sessionId: 'session' })
})

it('coalesces concurrent readers and reruns once if a hook writes during reconciliation', async () => {
  let finish!: (value: Map<string, never>) => void
  const reconcile = vi.fn().mockImplementationOnce(() => new Promise((resolve) => { finish = resolve })).mockResolvedValue(new Map())
  const store = createAgentChangesStore(directory, undefined, { capture: async () => undefined, reconcile })
  store.registerTerminal('pty', { cwd: '/repo' })
  const call = (id: string) => ({ sessionId: 'session', name: 'apply_patch', input: { patch: patch(id + '.ts') }, output: null, callId: id })
  await store.ingestHook('pty', 'codex', null, call('first'))
  const first = store.readChanges('/repo')
  const parallel = store.readChanges('/repo')
  const firstTotals = store.listForTotals('/repo')
  await vi.waitFor(() => expect(reconcile).toHaveBeenCalledOnce())
  await store.ingestHook('pty', 'codex', null, call('second'))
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
