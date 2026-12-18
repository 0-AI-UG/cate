import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { mkdtemp, rm, readFile, readdir } from 'node:fs/promises'
import { execFile } from 'node:child_process'
import path from 'node:path'
import os from 'node:os'
import { createAgentHooks } from '../hooks/agentHooks'
import { createAgentChangesStore } from './store'
import { filesFromTool } from './edits'
import { filterAgentChanges } from '../../contract'
import type { AgentId, AgentToolCall } from '../../contract'
import { agentStepOf } from '../steps'

import type { StoredAgentChange } from './store'
/** Stored records as the agents core resolves them: their panel. */
const shown = (records: StoredAgentChange[]) => records.map((record) => ({
  ...record,
  panelIds: record.panelId ? [record.panelId] : [],
}))

const patch = (file: string, after = 'new') => `diff --git a/${file} b/${file}\n--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n-old\n+${after}\n`

// Deliberately provider-shaped fixtures, not generated from our normalizer.
// `start` is the payload announcing the call, for the CLIs that send one.
const adapters = [
  { id: 'claude-code', tool: 'Edit',
    lifecycle: (start: boolean, session: string) => ({ hook_event_name: start ? 'UserPromptSubmit' : 'Stop', session_id: session }),
    start: (input: unknown, session: string, call: string) => ({ hook_event_name: 'PreToolUse', session_id: session, tool_use_id: call, tool_name: 'Edit', tool_input: input }),
    wrap: (input: unknown, output: unknown, session: string, call: string) => ({ hook_event_name: 'PostToolUse', session_id: session, tool_use_id: call, tool_name: 'Edit', tool_input: input, tool_response: output }) },
  { id: 'codex', tool: 'apply_patch',
    lifecycle: (start: boolean, session: string) => ({ hook_event_name: start ? 'UserPromptSubmit' : 'Stop', session_id: session }),
    start: (input: unknown, session: string, call: string) => ({ hook_event_name: 'PreToolUse', session_id: session, tool_use_id: call, tool_name: 'apply_patch', tool_input: input }),
    wrap: (input: unknown, output: unknown, session: string, call: string) => ({ hook_event_name: 'PostToolUse', session_id: session, tool_use_id: call, tool_name: 'apply_patch', tool_input: input, tool_response: output }) },
  { id: 'opencode', tool: 'edit',
    lifecycle: (start: boolean, session: string) => ({ type: 'session.status', sessionID: session, status: { type: start ? 'busy' : 'idle' } }),
    start: undefined,
    wrap: (input: unknown, output: unknown, session: string, call: string) => ({ type: 'message.part.updated', sessionID: session, part: { type: 'tool', tool: 'edit', callID: call, state: { status: 'completed', input, metadata: output } } }) },
] as const
let directory: string
let hooks: ReturnType<typeof createAgentHooks>
let patches: string[]
beforeEach(async () => {
  directory = await mkdtemp(path.join(os.tmpdir(), 'cate-capture-regression-'))
  patches = []
  const patchHistory = { snapshot: async () => patches.shift() ?? '', capture: async () => undefined, reconcile: async () => new Map() }
  hooks = createAgentHooks({ hooksDir: path.join(directory, 'hooks'), changesDir: path.join(directory, 'history'), patchHistory })
  hooks.registerChangeTerminal('one', { cwd: '/repo', panelId: 'panel-one' })
  hooks.registerChangeTerminal('two', { cwd: '/repo', panelId: 'panel-two' })
  await hooks.listChanges('/repo')
})
afterEach(async () => { hooks.dispose(); await rm(directory, { recursive: true, force: true }) })
async function post(agentId: AgentId, payload: unknown, terminalId = 'one') {
  const endpoint = await hooks.endpoint()
  const response = await fetch(endpoint.url + '/hook', { method: 'POST', headers: { 'content-type': 'application/json', authorization: `Bearer ${endpoint.tokenFor(terminalId)}` }, body: JSON.stringify({ agentId, terminalId, payload }) })
  expect(response.status).toBe(204)
}

describe.each(adapters)('$id capture contract', (adapter) => {
  /** One turn of `session` in which a tool call changed the checkout by `written`. */
  async function turn(session: string, written: string, { terminal = 'one', call = 'call', extra = {} as Record<string, unknown> } = {}) {
    const input = { file_path: 'same.ts', old_string: 'old', new_string: 'new' }
    await post(adapter.id, { ...adapter.lifecycle(true, session), ...extra }, terminal)
    if (adapter.start) await post(adapter.id, { ...adapter.start(input, session, call), ...extra }, terminal)
    patches.push(written)
    await post(adapter.id, { ...adapter.wrap(input, { privateMetadata: 'DO_NOT_PERSIST' }, session, call), ...extra }, terminal)
    await post(adapter.id, { ...adapter.lifecycle(false, session), ...extra }, terminal)
    await hooks.listChanges('/repo')
  }

  it('tracks successive turn boundaries without merging reused tool-call IDs', async () => {
    await turn('session', patch('same.ts', 'first'))
    await turn('session', patch('same.ts', 'second'))
    const records = await hooks.listChanges('/repo')
    expect(records).toHaveLength(2)
    expect(new Set(records.map((record) => record.turnId)).size).toBe(2)
    expect(records.every((record) => !record.turnId.startsWith('unscoped:'))).toBe(true)
    expect(records.every((record) => adapter.start ? record.tool === adapter.tool : record.tool === undefined)).toBe(true)
  })

  it('keeps changes isolated by session and panel, and persists only change data', async () => {
    await turn('session-one', patch('shared.ts'), { extra: { prompt: 'DO_NOT_PERSIST' } })
    await turn('session-two', patch('shared.ts', 'other-agent'), { terminal: 'two' })
    const records = await hooks.listChanges('/repo')
    expect(records).toHaveLength(2)
    const own = filterAgentChanges(shown(records), { agentId: adapter.id, panelId: 'panel-one' })
    expect(own).toHaveLength(1)
    expect(own[0]).toMatchObject({ sessionId: 'session-one', files: [{ path: 'shared.ts', coverage: 'patch', additions: 1, deletions: 1 }] })
    expect(own[0].files[0].hunks.flatMap((h) => h.lines.map((l) => l.text))).toEqual(['old', 'new'])
    expect(filterAgentChanges(shown(records), { panelId: 'panel-two' })).toHaveLength(1)
    expect(await createAgentChangesStore(path.join(directory, 'history')).list('/repo')).toEqual(records)
    expect(await hooks.listChanges('/other-repo')).toEqual([])
    for (const file of await readdir(path.join(directory, 'history'), { recursive: true, withFileTypes: true })) {
      if (file.isFile()) expect(await readFile(path.join(file.parentPath, file.name), 'utf8')).not.toContain('DO_NOT_PERSIST')
    }
  })

  it('opens no span for sessionless posts', async () => {
    await turn('', patch('a.ts'))
    expect(await hooks.listChanges('/repo')).toEqual([])
  })

  if (adapter.start) it.skipIf(process.platform === 'win32')('runs the materialized stdin bridge through HTTP to durable capture', async () => {
    const calls: Array<[string, AgentToolCall]> = []
    hooks.onToolCall((terminalId, call) => calls.push([terminalId, call]))
    const env = await hooks.envForPty('one', { PATH: process.env.PATH ?? '' })
    const endpoint = await hooks.endpoint()
    const bridge = (payload: unknown) => new Promise<void>((resolve, reject) => {
      const child = execFile(path.join(endpoint.dir, `cate-hook-bridge-${adapter.id}`), [], { env, timeout: 10000 }, (error) => error ? reject(error) : resolve())
      child.stdin!.end(JSON.stringify(payload))
    })
    const input = { file_path: 'bridge.ts', old_string: 'a', new_string: 'b' }
    await bridge(adapter.start(input, 'bridge-session', 'bridge-call'))
    patches.push(patch('bridge.ts'))
    await bridge(adapter.wrap(input, {}, 'bridge-session', 'bridge-call'))
    expect((await hooks.listChanges('/repo')).flatMap((record) => record.files)).toMatchObject([{ path: 'bridge.ts', additions: 1, deletions: 1 }])
    // The same call is the panel's chat step, named by the file.
    expect(calls.map(([terminalId, call]) => [terminalId, agentStepOf(call, '/repo', 't')])).toEqual([['one', { tool: adapter.tool, subject: 'bridge.ts', at: 't' }]])
  })
})

it('preserves provider-specific multiline, multi-edit, create, delete and Codex patch shapes', () => {
  expect(filesFromTool('/repo', 'MultiEdit', { file_path: 'a.ts', edits: [{ old_string: 'a\nb', new_string: 'c' }, { old_string: 'd', new_string: 'e\nf' }] })[0]).toMatchObject({ additions: 3, deletions: 3, coverage: 'fragment' })
  expect(filesFromTool('/repo', 'Write', { file_path: 'new.ts', content: 'a\nb\n' }, { type: 'create' })[0]).toMatchObject({ additions: 2, deletions: 0, coverage: 'patch' })
  expect(filesFromTool('/repo', 'fileChange', { changes: [{ path: 'deleted.ts', diff: '@@ -1,2 +0,0 @@\n-a\n-b\n' }] })[0]).toMatchObject({ additions: 0, deletions: 2, coverage: 'patch' })
  expect(filesFromTool('/repo', 'apply_patch', '*** Begin Patch\n*** Update File: a.ts\n@@\n-old\n+new\n*** Add File: b.ts\n+created\n*** End Patch')[1]).toMatchObject({ path: 'b.ts', additions: 1, coverage: 'fragment' })
})

it('executes the generated OpenCode plugin and gives a subagent\'s writes to its parent\'s turn', async () => {
  await hooks.prepareWorkspace(directory, { opencode: 'on' })
  const env = await hooks.envForPty('one', { PATH: process.env.PATH ?? '' })
  const plugin = await readFile(path.join(directory, '.opencode/plugin/cate-hook.js'), 'utf8')
  const status = (type: string) => `await bridge.event({ event: { type: 'session.status', properties: { sessionID: 'parent', status: { type: '${type}' } } } });`
  const script = `
    const { CateHookBridge } = await import(${JSON.stringify('data:text/javascript;base64,' + Buffer.from(plugin).toString('base64'))});
    const bridge = await CateHookBridge();
    ${status('busy')}
    await bridge.event({ event: { type: 'session.created', properties: { info: { id: 'child', parentID: 'parent' } } } });
    await bridge.event({ event: { type: 'message.part.updated', properties: { part: { sessionID: 'child', type: 'tool', tool: 'edit', callID: 'edit', state: { status: 'completed', input: { filePath: 'plugin.ts', oldString: 'old', newString: 'new' } } } } } });
    await bridge.event({ event: { type: 'message.part.updated', properties: { part: { sessionID: 'child', type: 'tool', tool: 'bash', callID: 'running', state: { status: 'running', input: { command: 'npm test' } } } } } });
    await bridge.event({ event: { type: 'message.part.updated', properties: { part: { sessionID: 'child', type: 'tool', tool: 'bash', callID: 'refused', state: { status: 'error', input: { command: 'rm -rf build' }, error: 'The user rejected permission to use this specific tool call.' } } } } });
    ${status('idle')}
  `
  const calls: AgentToolCall[] = []
  hooks.onToolCall((_terminalId, call) => calls.push(call))
  patches.push(patch('plugin.ts'))
  await new Promise<void>((resolve, reject) => execFile(process.execPath, ['--input-type=module', '-e', script], { env, timeout: 10000 }, (error) => error ? reject(error) : resolve()))
  await expect.poll(async () => filterAgentChanges(shown(await hooks.listChanges('/repo')), { sessionId: 'parent' }))
    .toMatchObject([{ agentId: 'opencode', sessionId: 'parent', files: [{ path: 'plugin.ts', additions: 1, deletions: 1 }] }])
  // Steps are the calls that ran: not one still running, nor an errored one
  // (OpenCode's refused calls are errored parts).
  expect(calls.map((call) => agentStepOf(call, '/repo', 't').subject)).toEqual(['plugin.ts'])
})
