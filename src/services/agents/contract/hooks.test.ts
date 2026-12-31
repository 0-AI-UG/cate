// =============================================================================
// Unit tests for the per-agent hook declarations. Payload fixtures mirror
// shapes captured live from the real CLIs.
// =============================================================================

import { takesReply } from './ask'
import { describe, expect, test } from 'vitest'
import {
  AGENT_HOOK_SPECS,
  CATE_HOOK_MARKER,
  type AgentCodeVariable,
  normalizeAgentHookPayload,
} from './hooks'

const norm = (agentId: string, payload: Record<string, unknown>) =>
  normalizeAgentHookPayload(agentId, 'term-1', payload)

describe('claude spec', () => {
  const spec = AGENT_HOOK_SPECS['claude-code']
  const base = {
    session_id: '11111111-2222-4333-8444-555555555555',
    transcript_path: '/home/u/.claude/projects/slug/1111.jsonl',
    cwd: '/home/u/proj',
  }

  const own = `/old-boot-dir/${CATE_HOOK_MARKER}-bridge-claude-code`

  test('takes out what Cate once wrote into a checkout', () => {
    const file = spec.leftover
    expect(file.relPath).toBe('.claude/settings.local.json')
    const theirs = { permissions: { allow: ['Bash(npm test)'] }, hooks: { Stop: [{ matcher: '*', hooks: [{ type: 'command', command: '/home/u/mine.sh' }] }] } }
    const before = { ...theirs, hooks: { Stop: [...theirs.hooks.Stop, { hooks: [{ type: 'command', command: own }] }], SessionStart: [{ hooks: [{ type: 'command', command: own }] }] } }
    expect(JSON.parse((file.strip(JSON.stringify(before)) as { content: string }).content)).toEqual(theirs)
    expect(file.strip(JSON.stringify(theirs))).toBeNull()
    expect(file.strip('{not json')).toBeNull()
  })

  test('its module is a complete plugin that carries Cate\'s marker', () => {
    const { folder, files } = spec.code
    expect(folder).toContain(CATE_HOOK_MARKER)
    expect(JSON.parse(files['.claude-plugin/plugin.json'])).toMatchObject({ name: 'cate' })
    for (const module of (JSON.parse(files['hooks/hooks.json']) as { modules: string[] }).modules) expect(files).toHaveProperty([`hooks/${module.replace('./', '')}`])
  })

  test('lifecycle events normalize with identity fields', () => {
    expect(norm('claude-code', { hook_event_name: 'SessionStart', source: 'startup', ...base })).toMatchObject({
      agentId: 'claude-code',
      terminalId: 'term-1',
      kind: 'session-start',
      sessionId: base.session_id,
      cwd: base.cwd,
      transcriptPath: base.transcript_path,
    })
    const start = norm('claude-code', { hook_event_name: 'TurnStart', turn_id: 't1', prompt: 'go', ...base })
    expect(start).toMatchObject({ kind: 'turn-start', turnId: 't1' })
    expect(start).not.toHaveProperty('automatic')
    // A turn nobody's prompt started.
    expect(norm('claude-code', { hook_event_name: 'TurnStart', turn_id: 't1', prompt: '', ...base })?.automatic).toBe(true)
    // Its submit may be held for later: it starts nothing.
    expect(norm('claude-code', { hook_event_name: 'UserPromptSubmit', prompt: 'go', ...base })).toBeNull()
    expect(norm('claude-code', { hook_event_name: 'TurnEnd', turn_id: 't1', ...base })).toMatchObject({ kind: 'turn-end', turnId: 't1' })
    expect(norm('claude-code', { hook_event_name: 'SessionEnd', reason: 'clear', ...base })).toMatchObject({ kind: 'session-end', conversationReset: true })
    expect(norm('claude-code', { hook_event_name: 'SessionEnd', reason: 'logout', ...base })?.conversationReset).toBeUndefined()
  })

  test('what it asks waits under the id its answer goes to, and ends under it', () => {
    const call = { tool_name: 'Bash', tool_use_id: 'c1', tool_input: { command: 'touch x' }, ask_id: 'c1', ...base }
    expect(norm('claude-code', { hook_event_name: 'Ask', ...call })).toMatchObject({ kind: 'permission-wait', permission: 'touch x', ask: { kind: 'permission', request: 'touch x' }, askId: 'c1' })
    expect(norm('claude-code', { hook_event_name: 'Ask', agent_id: 'child', ...call })).toMatchObject({ kind: 'permission-wait', askId: 'c1' })
    expect(norm('claude-code', { hook_event_name: 'AskEnd', ask_id: 'c1', ...base })).toMatchObject({ kind: 'turn-resume', askId: 'c1' })
  })

  test('says itself what it does now', () => {
    for (const state of ['working', 'blocked', 'idle']) expect(norm('claude-code', { hook_event_name: 'State', state, ...base })).toMatchObject({ kind: 'activity', state })
    expect(norm('claude-code', { hook_event_name: 'State', state: 'dancing', ...base })).toBeNull()
  })

  test('a subagent hook (agent_id set) never drives the parent terminal', () => {
    for (const agentId of ['claude-code', 'codex'] as const) {
      expect(norm(agentId, { hook_event_name: 'Stop', agent_id: 'child-agent', ...base })).toBeNull()
    }
  })

  test('PreToolUse and PostToolUse map to turn-resume', () => {
    expect(norm('claude-code', {
      hook_event_name: 'PreToolUse',
      tool_name: 'Bash',
      tool_input: { command: 'touch needs-approval.txt' },
      ...base,
    })?.kind).toBe('turn-resume')
    const resume = norm('claude-code', {
      hook_event_name: 'PostToolUse',
      tool_name: 'Bash',
      tool_input: { command: 'touch needs-approval.txt' },
      tool_response: { stdout: '', stderr: '', interrupted: false },
      ...base,
    })
    expect(resume?.kind).toBe('turn-resume')
    expect(resume?.sessionId).toBe(base.session_id)
  })
})

describe('codex spec', () => {
  const spec = AGENT_HOOK_SPECS.codex
  const file = spec.leftover

  test('takes out what Cate once wrote into a checkout', () => {
    expect(file.relPath).toBe('.codex/hooks.json')
    const own = { hooks: [{ type: 'command', command: `/old-boot-dir/${CATE_HOOK_MARKER}-bridge-codex`, timeout: 60 }] }
    const theirs = { notifications: true, hooks: { Stop: [{ hooks: [{ type: 'command', command: '/home/u/my-codex-hook.sh', timeout: 5 }] }] } }
    const before = { ...theirs, hooks: { Stop: [...theirs.hooks.Stop, own], Interrupt: [own] } }
    expect(JSON.parse((file.strip(JSON.stringify(before)) as { content: string }).content)).toEqual(theirs)
    expect(file.strip(JSON.stringify(theirs))).toBeNull()
    expect(file.strip('{not json')).toBeNull()
  })

  test('a terminal finds Cate\'s launcher under Codex\'s own name', () => {
    expect(spec.code.folder).toContain(CATE_HOOK_MARKER)
    expect(Object.keys(spec.code.files).sort()).toEqual(['bridge.mjs', 'codex', 'codex.cmd', 'launch.mjs'])
  })

  test('normalizes lifecycle and what it asks', () => {
    const base = {
      session_id: '99999999-1111-4222-8333-444444444444',
      cwd: '/w',
      transcript_path: '/home/u/.codex/sessions/rollout-x.jsonl',
    }
    expect(norm('codex', { hook_event_name: 'SessionStart', source: 'startup', ...base })).toMatchObject({
      kind: 'session-start',
      sessionId: base.session_id,
      transcriptPath: base.transcript_path,
    })
    expect(norm('codex', { hook_event_name: 'TurnStart', turn_id: 'turn-1', ...base })).toMatchObject({
      kind: 'turn-start',
      turnId: 'turn-1',
    })
    expect(norm('codex', {
      hook_event_name: 'Ask', ...base, turn_id: 'turn-1', ask_id: 's:4', tool_name: 'Bash', tool_input: { command: 'touch needs-approval.txt' },
    })).toMatchObject({ kind: 'permission-wait', turnId: 'turn-1', askId: 's:4', permission: 'touch needs-approval.txt', ask: { kind: 'permission', request: 'touch needs-approval.txt' } })
    const asks = (question: object, extra: object = {}) => norm('codex', { hook_event_name: 'Ask', ...base, ask_id: 's:5', ...extra, tool_name: 'request_user_input', tool_input: { questions: [{ question: 'Which color?', ...question }] } })
    expect(asks({})).toMatchObject({ kind: 'permission-wait', permission: 'Which color?', ask: { kind: 'questions', questions: [{ question: 'Which color?', options: [], own: true }] } })
    // One Cate cannot answer, and a secret, is only said.
    for (const only of [asks({}, { answerable: false }), asks({ isSecret: true })]) {
      expect(only).toMatchObject({ kind: 'permission-wait', permission: 'Which color?' })
      expect(only?.ask).toBeUndefined()
    }
    expect(norm('codex', { hook_event_name: 'TurnEnd', ...base, turn_id: 'turn-1', plan: '# Paint', ask_id: 'plan:turn-1' }))
      .toMatchObject({ kind: 'turn-end', ask: { kind: 'plan', plan: '# Paint' }, askId: 'plan:turn-1' })
    expect(norm('codex', { hook_event_name: 'AskEnd', ask_id: 's:4', ...base })).toMatchObject({ kind: 'turn-resume', askId: 's:4' })
    expect(
      norm('codex', { hook_event_name: 'PreToolUse', tool_name: 'Bash', tool_input: { command: 'touch x' }, ...base })
        ?.kind,
    ).toBe('turn-resume')
    expect(
      norm('codex', { hook_event_name: 'PostToolUse', turn_id: 'turn-1', tool_name: 'Bash', tool_input: { command: 'touch x' }, ...base })
        ?.kind,
    ).toBe('turn-resume')
    // A command that ran on after its turn ends: no turn goes on.
    expect(norm('codex', { hook_event_name: 'PostToolUse', tool_use_id: 'c', tool_name: 'Bash', ...base })).toMatchObject({ kind: 'activity', tool: { id: 'c', done: true } })
    expect(norm('codex', { hook_event_name: 'TurnEnd', ...base })?.kind).toBe('turn-end')
    expect(norm('codex', { hook_event_name: 'TurnEnd', interrupted: true, turn_id: 'turn-1', ...base })).toMatchObject({
      kind: 'turn-end',
      turnId: 'turn-1',
      interrupted: true,
    })
  })
})

describe('opencode spec', () => {
  const spec = AGENT_HOOK_SPECS.opencode

  test('takes only its own file out of a checkout', () => {
    expect(spec.leftover.relPath).toBe('.opencode/plugin/cate-hook.js')
    expect(spec.leftover.strip(`// ${CATE_HOOK_MARKER}: generated by Cate`)).toEqual({ delete: true })
    expect(spec.leftover.strip('// my own plugin\n')).toBeNull()
  })

  test('its plugin goes beside what the person configured by the same variable', () => {
    const via = spec.code.via as AgentCodeVariable
    const plugins = (value: string | null) => (JSON.parse(value!) as { plugin: string[] }).plugin
    const own = 'file:///Users/me/Application%20Support/cate-hook-opencode/cate-hook.js'
    const folder = '/Users/me/Application Support/cate-hook-opencode'
    expect(plugins(via.with(undefined, folder, ':'))).toEqual([own])
    expect(plugins(via.with(undefined, 'C:\\data\\cate-hook-opencode', ';'))).toEqual(['file:///C:/data/cate-hook-opencode/cate-hook.js'])
    const theirs = JSON.stringify({ model: 'a/b', plugin: ['mine'] })
    const both = via.with(theirs, folder, ':')!
    expect(JSON.parse(both)).toEqual({ model: 'a/b', plugin: ['mine', own] })
    // One of another Cate goes; what does not parse is the person's to mend.
    expect(plugins(via.with(via.with(theirs, '/other/cate-hook-opencode', ':')!, folder, ':'))).toEqual(['mine', own])
    expect(via.with('{broken', folder, ':')).toBeNull()
    expect(via.without(both, ':')).toBe(theirs)
    expect(via.without(via.with(undefined, folder, ':')!, ':')).toBeUndefined()
    expect(via.without('{broken', ':')).toBe('{broken')
  })

  test('normalizes canonical session.status busy and idle lifecycle events', () => {
    expect(norm('opencode', { type: 'session.created', sessionID: 'ses_1', directory: '/w' })).toMatchObject({
      kind: 'session-start',
      sessionId: 'ses_1',
      cwd: '/w',
    })
    expect(norm('opencode', { type: 'session.status', sessionID: 'ses_1', status: { type: 'busy' } })?.kind).toBe('turn-start')
    expect(norm('opencode', { type: 'session.status', sessionID: 'ses_1', status: { type: 'idle' } })?.kind).toBe('turn-end')
    expect(norm('opencode', { type: 'session.idle', sessionID: 'ses_1' })).toBeNull()
    const asked = norm('opencode', {
      type: 'permission.asked',
      sessionID: 'ses_1',
      permission: 'bash',
      metadata: { command: 'touch needs-approval.txt' },
    })
    expect(asked?.kind).toBe('permission-wait')
    expect(asked?.raw.metadata).toMatchObject({ command: 'touch needs-approval.txt' })
    // Any reply resumes the turn — even a rejection (the model receives the
    // denial and the turn runs on to its own end), so the plugin doesn't
    // forward the reply value at all.
    expect(norm('opencode', { type: 'permission.replied', sessionID: 'ses_1' })?.kind).toBe('turn-resume')
  })
})

describe('normalizeAgentHookPayload', () => {
  test('unknown agents and untracked payloads drop; raw payload rides along', () => {
    expect(normalizeAgentHookPayload('not-an-agent', 't', { hook_event_name: 'Stop' })).toBeNull()
    const payload = { hook_event_name: 'TurnEnd', session_id: 'sid', extra: { deep: true } }
    const event = normalizeAgentHookPayload('claude-code', 'term-9', payload)!
    expect(event.raw).toBe(payload)
    expect(event.terminalId).toBe('term-9')
  })
})

// The interrupt self-heal table, the declarative half of the contract whose
// live half was verified against the real CLIs. A plain unit assertion, so a
// careless flip is caught in the normal suite.
describe('permission detail', () => {
  test('each CLI names what it asks permission for on permission-wait', () => {
    expect(normalizeAgentHookPayload('claude-code', 't', { hook_event_name: 'Ask', session_id: 's', tool_name: 'Bash', tool_input: { command: 'touch x' } })?.permission)
      .toBe('touch x')
    expect(normalizeAgentHookPayload('codex', 't', { hook_event_name: 'Ask', session_id: 's', tool_name: 'Bash', tool_input: { command: ' touch x ' } })?.permission)
      .toBe('touch x')
    expect(normalizeAgentHookPayload('codex', 't', { hook_event_name: 'Ask', session_id: 's', tool_name: 'Bash' })?.permission).toBe('Bash')
    expect(normalizeAgentHookPayload('opencode', 't', { type: 'permission.asked', sessionID: 's', metadata: { command: 'rm -rf ./dist' } })?.permission)
      .toBe('rm -rf ./dist')
    expect(normalizeAgentHookPayload('opencode', 't', { type: 'permission.asked', sessionID: 's' })).not.toHaveProperty('permission')
  })
})

describe('interrupt', () => {
  test('every agent pushes a hook for it, so none is read off a transcript', () => {
    const hook = (agent: Parameters<typeof normalizeAgentHookPayload>[0], payload: Record<string, unknown>) => normalizeAgentHookPayload(agent, 't', payload)
    expect(hook('claude-code', { hook_event_name: 'TurnEnd', session_id: 's', interrupted: true })).toMatchObject({ kind: 'turn-end', interrupted: true })
    expect(hook('codex', { hook_event_name: 'TurnEnd', session_id: 's', interrupted: true })).toMatchObject({ kind: 'turn-end', interrupted: true })
    expect(hook('opencode', { type: 'session.error', sessionID: 's', error: { name: 'MessageAbortedError' } })).toMatchObject({ kind: 'activity', interrupted: true })
    expect(hook('opencode', { type: 'message.updated', sessionID: 's', error: { name: 'MessageAbortedError' } })).toMatchObject({ kind: 'activity', interrupted: true })
    expect(hook('pi', { type: 'agent_settled', sessionId: 's', aborted: true })).toMatchObject({ kind: 'turn-end', interrupted: true })
  })
})

describe('what an agent does beyond running', () => {
  const read = (agent: Parameters<typeof normalizeAgentHookPayload>[0], payload: object) =>
    normalizeAgentHookPayload(agent, 't', { session_id: 's', sessionID: 's', sessionId: 's', ...payload })

  test('a tool that starts and ends, in every CLI', () => {
    const tool = { id: 'c1', name: 'Bash', input: { command: 'ls' } }
    const done = { id: 'c1', done: true }
    for (const agent of ['claude-code', 'codex'] as const) {
      const payload = { tool_use_id: 'c1', tool_name: 'Bash', tool_input: { command: 'ls' } }
      expect(read(agent, { hook_event_name: 'PreToolUse', ...payload })?.tool).toEqual(tool)
      expect(read(agent, { hook_event_name: 'PostToolUse', ...payload })?.tool).toMatchObject(done)
    }
    const part = (status: string) => ({ type: 'message.part.updated', part: { type: 'tool', tool: 'Bash', callID: 'c1', state: { status, input: { command: 'ls' } } } })
    expect(read('opencode', part('running'))?.tool).toEqual(tool)
    expect(read('opencode', part('error'))?.tool).toMatchObject(done)
    expect(read('pi', { type: 'tool_execution_start', toolCallId: 'c1', toolName: 'Bash', input: { command: 'ls' } })?.tool).toEqual(tool)
    expect(read('pi', { type: 'tool_execution_end', toolCallId: 'c1', toolName: 'Bash' })?.tool).toMatchObject(done)
  })

  test('a question is told as one, and takes a typed reply, alike in every CLI', () => {
    const input = { questions: [{ question: 'Which color?' }] }
    const each = [
      read('claude-code', { hook_event_name: 'Ask', tool_name: 'AskUserQuestion', tool_input: input }),
      read('codex', { hook_event_name: 'Ask', tool_name: 'request_user_input', tool_input: input }),
      read('opencode', { type: 'question.asked', ...input }),
      read('pi', { type: 'ui_prompt_start', prompt: { id: 'p1', kind: 'input', title: 'Which color?' } }),
    ]
    for (const asked of each) {
      expect(asked).toMatchObject({ question: true, permission: 'Which color?' })
      expect(asked?.ask && takesReply(asked.ask)).toBe(true)
    }
    // One picked from a list, and a permission, take no typed words.
    const picked = read('pi', { type: 'ui_prompt_start', prompt: { id: 'p2', kind: 'select', title: 'Which color?', options: ['red'] } })
    expect(picked).toMatchObject({ question: true })
    expect(picked?.ask && takesReply(picked.ask)).toBe(false)
    for (const asked of [
      read('claude-code', { hook_event_name: 'Ask', tool_name: 'Bash', tool_input: { command: 'ls' } }),
      read('pi', { type: 'ui_prompt_start', prompt: { id: 'p3', kind: 'confirm', title: 'Run it?' } }),
    ]) expect(asked?.question).toBeUndefined()
  })

  test('a question to the person waits, with the question', () => {
    const input = { questions: [{ question: 'Which color?' }] }
    expect(read('claude-code', { hook_event_name: 'Ask', tool_name: 'AskUserQuestion', tool_input: input }))
      .toMatchObject({ kind: 'permission-wait', permission: 'Which color?' })
    expect(read('claude-code', { hook_event_name: 'Ask', tool_name: 'ExitPlanMode', tool_input: {} })?.kind).toBe('permission-wait')
    expect(read('codex', { hook_event_name: 'Ask', answerable: false, tool_name: 'request_user_input', tool_input: input }))
      .toMatchObject({ kind: 'permission-wait', permission: 'Which color?' })
    expect(read('opencode', { type: 'question.asked', ...input })).toMatchObject({ kind: 'permission-wait', permission: 'Which color?' })
    expect(read('opencode', { type: 'question.replied' })?.kind).toBe('turn-resume')
  })

  test('failures and compaction, and nothing only one CLI reports', () => {
    for (const agent of ['claude-code', 'codex'] as const) {
      expect(read(agent, { hook_event_name: 'TurnEnd', error: 'API Error: 429' })).toMatchObject({ kind: 'turn-end', error: 'API Error: 429' })
    }
    expect(read('claude-code', { hook_event_name: 'CompactFailed', error: 'API Error: 400' }))
      .toMatchObject({ kind: 'activity', compactionError: 'API Error: 400' })
    for (const agent of ['claude-code', 'codex'] as const) {
      expect(read(agent, { hook_event_name: 'PreCompact', trigger: 'manual' })?.compacting).toBe(true)
      expect(read(agent, { hook_event_name: 'PostCompact', trigger: 'manual' })?.compacting).toBe(false)
    }
    // Claude's own goes on beside its turn, often ahead of time.
    for (const trigger of ['auto', 'precompute']) for (const name of ['PreCompact', 'PostCompact']) {
      expect(read('claude-code', { hook_event_name: name, trigger })).toBeNull()
    }
    expect(read('opencode', { type: 'message.part.updated', part: { type: 'compaction' } })?.compacting).toBe(true)
    expect(read('opencode', { type: 'session.compacted' })?.compacting).toBe(false)
    expect(read('opencode', { type: 'session.status', status: { type: 'retry', message: 'overloaded' } })).toBeNull()
    expect(read('opencode', { type: 'session.error', error: { name: 'APIError', data: { message: 'no' } } })).toMatchObject({ kind: 'activity', error: 'no' })
    expect(read('pi', { type: 'session_before_compact' })).toMatchObject({ kind: 'turn-start', compacting: true })
    expect(read('pi', { type: 'session_compact_failed', reason: 'manual', error: 'too small' }))
      .toMatchObject({ kind: 'turn-end', compacting: false, error: 'too small' })
    expect(read('pi', { type: 'session_compact_failed', reason: 'manual', aborted: true })).toMatchObject({ kind: 'turn-end', interrupted: true })
    expect(read('pi', { type: 'agent_settled', aborted: false, error: '401' })).toMatchObject({ kind: 'turn-end', error: '401' })
  })
})
