// =============================================================================
// Unit tests for the per-agent hook declarations. Payload fixtures mirror
// shapes captured live from the real CLIs.
// =============================================================================

import { describe, expect, test } from 'vitest'
import {
  AGENT_HOOK_SPECS,
  CATE_HOOK_MARKER,
  normalizeAgentHookPayload,
  type HookInjectionContext,
} from './hooks'

const ctx: HookInjectionContext = {
  bridgeCommand: '/cate/hooks/cate-hook-bridge-x',
}

const norm = (agentId: string, payload: Record<string, unknown>) =>
  normalizeAgentHookPayload(agentId, 'term-1', payload)

describe('claude spec', () => {
  const spec = AGENT_HOOK_SPECS['claude-code']
  const base = {
    session_id: '11111111-2222-4333-8444-555555555555',
    transcript_path: '/home/u/.claude/projects/slug/1111.jsonl',
    cwd: '/home/u/proj',
  }

  const file = spec.projectFiles![0]

  test('creates .claude/settings.local.json with the bridge on the lifecycle and approval hooks', () => {
    expect(file.relPath).toBe('.claude/settings.local.json')
    const out = file.build(null, ctx)!
    const parsed = JSON.parse(out) as { hooks: Record<string, Array<{ hooks: Array<{ type: string; command: string }> }>> }
    expect(Object.keys(parsed.hooks).sort()).toEqual(
      [
        'PermissionRequest', 'Notification', 'PermissionDenied', 'PostToolUseFailure', 'PostToolUse', 'PreToolUse', 'SessionEnd',
        'SessionStart', 'Stop', 'StopFailure', 'UserPromptSubmit', 'Interrupt', 'PreCompact', 'PostCompact',
        'SubagentStart', 'SubagentStop',
      ].sort(),
    )
    for (const groups of Object.values(parsed.hooks)) {
      expect(groups).toHaveLength(1)
      expect(groups[0].hooks[0]).toEqual({ type: 'command', command: ctx.bridgeCommand })
    }
  })

  test('merges into an existing settings.local.json: user fields/hooks kept, stale Cate groups refreshed', () => {
    const existing = JSON.stringify({
      permissions: { allow: ['Bash(npm test)'] }, // claude's own "always allow" grants
      hooks: {
        Stop: [
          { matcher: '*', hooks: [{ type: 'command', command: '/home/u/my-stop-hook.sh' }] },
          { hooks: [{ type: 'command', command: `/old-boot-dir/${CATE_HOOK_MARKER}-bridge-claude-code` }] },
        ],
      },
    })
    const out = file.build(existing, ctx)!
    const parsed = JSON.parse(out) as {
      permissions: unknown
      hooks: Record<string, Array<{ matcher?: string; hooks: Array<{ command: string }> }>>
    }
    expect(parsed.permissions).toEqual({ allow: ['Bash(npm test)'] })
    const stopCommands = parsed.hooks.Stop.flatMap((g) => g.hooks.map((h) => h.command))
    expect(stopCommands).toContain('/home/u/my-stop-hook.sh')
    expect(stopCommands).toContain(ctx.bridgeCommand)
    expect(stopCommands).not.toContain(`/old-boot-dir/${CATE_HOOK_MARKER}-bridge-claude-code`)
    // Every tracked event gained our group.
    expect(parsed.hooks.UserPromptSubmit.flatMap((g) => g.hooks.map((h) => h.command))).toContain(ctx.bridgeCommand)
  })

  test('leaves an unparseable settings file alone; identical rewrite is a no-op', () => {
    expect(file.build('{not json', ctx)).toBeNull()
    const fresh = file.build(null, ctx)!
    expect(file.build(fresh, ctx)).toBeNull()
  })

  test('lifecycle events normalize with identity fields', () => {
    const start = norm('claude-code', { hook_event_name: 'SessionStart', source: 'startup', ...base })
    expect(start).toMatchObject({
      agentId: 'claude-code',
      terminalId: 'term-1',
      kind: 'session-start',
      sessionId: base.session_id,
      cwd: base.cwd,
      transcriptPath: base.transcript_path,
    })
    expect(norm('claude-code', { hook_event_name: 'UserPromptSubmit', ...base })?.kind).toBe('turn-start')
    expect(norm('claude-code', { hook_event_name: 'Stop', ...base })?.kind).toBe('turn-end')
    expect(norm('claude-code', { hook_event_name: 'StopFailure', ...base })?.kind).toBe('turn-end')
    expect(norm('claude-code', { hook_event_name: 'SessionEnd', reason: 'clear', ...base })).toMatchObject({ kind: 'session-end', conversationReset: true })
    expect(norm('claude-code', { hook_event_name: 'SessionEnd', reason: 'logout', ...base })?.conversationReset).toBeUndefined()
  })

  test('only a human-prompt notification maps to permission-wait', () => {
    expect(
      norm('claude-code', {
        hook_event_name: 'PermissionRequest',
        tool_name: 'Bash',
        tool_input: { command: 'touch needs-approval.txt' },
        ...base,
      })?.kind,
    ).toBe('permission-check')
    expect(
      norm('claude-code', { hook_event_name: 'Notification', notification_type: 'permission_prompt', ...base })?.kind,
    ).toBe('permission-wait')
    expect(norm('claude-code', { hook_event_name: 'Notification', notification_type: 'idle_prompt', ...base })).toBeNull()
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
    expect(file.build(null, ctx)).toContain('PostToolUse')
  })
})

describe('codex spec', () => {
  const spec = AGENT_HOOK_SPECS.codex
  const file = spec.projectFiles![0]

  test('creates .codex/hooks.json with native Interrupt and its three-second timeout', () => {
    expect(file.relPath).toBe('.codex/hooks.json')
    const parsed = JSON.parse(file.build(null, ctx)!) as {
      hooks: Record<string, Array<{ hooks: Array<{ type: string; command: string; timeout: number }> }>>
    }
    expect(Object.keys(parsed.hooks).sort()).toEqual(
      ['Interrupt', 'PermissionRequest', 'PostCompact', 'PostToolUse', 'PreCompact', 'PreToolUse', 'SessionStart', 'Stop', 'UserPromptSubmit'].sort(),
    )
    expect(parsed.hooks.Interrupt).toEqual([
      { hooks: [{ type: 'command', command: ctx.bridgeCommand, timeout: 3 }] },
    ])
    expect(parsed.hooks.Stop).toEqual([
      { hooks: [{ type: 'command', command: ctx.bridgeCommand, timeout: 60 }] },
    ])
  })

  test('merges into an existing hooks.json: user hooks/fields kept, stale Cate groups refreshed', () => {
    const existing = JSON.stringify({
      notifications: true, // a foreign top-level field survives
      hooks: {
        Stop: [
          { hooks: [{ type: 'command', command: '/home/u/my-codex-hook.sh', timeout: 5 }] },
          { hooks: [{ type: 'command', command: `/old-boot-dir/${CATE_HOOK_MARKER}-bridge-codex`, timeout: 60 }] },
        ],
      },
    })
    const out = file.build(existing, ctx)!
    const parsed = JSON.parse(out) as {
      notifications: unknown
      hooks: Record<string, Array<{ hooks: Array<{ command: string }> }>>
    }
    expect(parsed.notifications).toBe(true)
    const stopCommands = parsed.hooks.Stop.flatMap((g) => g.hooks.map((h) => h.command))
    expect(stopCommands).toContain('/home/u/my-codex-hook.sh')
    expect(stopCommands).toContain(ctx.bridgeCommand)
    expect(stopCommands).not.toContain(`/old-boot-dir/${CATE_HOOK_MARKER}-bridge-codex`)
    // Every tracked event gained our group.
    expect(parsed.hooks.PermissionRequest.flatMap((g) => g.hooks.map((h) => h.command))).toContain(ctx.bridgeCommand)
  })

  test('a "hooks": [] value is replaced, never silently swallowed', () => {
    // [] passes typeof-object checks, and named keys assigned onto an array
    // vanish in JSON.stringify — this exact bug shipped in an old hook-file
    // merge. The guard must rebuild hooks as a real object.
    const out = file.build(JSON.stringify({ hooks: [] }), ctx)!
    const parsed = JSON.parse(out) as { hooks: Record<string, Array<{ hooks: Array<{ command: string }> }>> }
    expect(Array.isArray(parsed.hooks)).toBe(false)
    expect(parsed.hooks.SessionStart[0].hooks[0].command).toBe(ctx.bridgeCommand)
  })

  test('leaves an unparseable hooks.json alone; identical rewrite is a no-op', () => {
    expect(file.build('{not json', ctx)).toBeNull()
    const fresh = file.build(null, ctx)!
    expect(file.build(fresh, ctx)).toBeNull()
  })

  test('normalizes lifecycle + PermissionRequest', () => {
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
    expect(norm('codex', { hook_event_name: 'UserPromptSubmit', turn_id: 'turn-1', ...base })).toMatchObject({
      kind: 'turn-start',
      turnId: 'turn-1',
    })
    const perm = norm('codex', {
      hook_event_name: 'PermissionRequest',
      ...base,
      turn_id: 'turn-1',
      tool_name: 'Bash',
      tool_input: { command: 'touch needs-approval.txt' },
    })
    expect(perm?.kind).toBe('permission-check')
    expect(perm?.turnId).toBe('turn-1')
    expect(perm?.raw.turn_id).toBe('turn-1')
    expect(
      norm('codex', { hook_event_name: 'PreToolUse', tool_name: 'Bash', tool_input: { command: 'touch x' }, ...base })
        ?.kind,
    ).toBe('turn-resume')
    expect(
      norm('codex', { hook_event_name: 'PostToolUse', tool_name: 'Bash', tool_input: { command: 'touch x' }, ...base })
        ?.kind,
    ).toBe('turn-resume')
    expect(norm('codex', { hook_event_name: 'Stop', ...base })?.kind).toBe('turn-end')
    expect(norm('codex', { hook_event_name: 'Interrupt', turn_id: 'turn-1', ...base })).toMatchObject({
      kind: 'turn-end',
      turnId: 'turn-1',
      interrupted: true,
    })
  })
})

describe('opencode spec', () => {
  const spec = AGENT_HOOK_SPECS.opencode

  test('the plugin lands where opencode scans, and Cate owns it outright', () => {
    const pf = spec.projectFiles![0]
    // opencode scans `{plugin,plugins}/*.{ts,js}` under its config dirs — .mjs
    // would never be picked up.
    expect(pf.relPath).toBe('.opencode/plugin/cate-hook.js')

    const source = pf.build(null, ctx)!
    // Cate owns the file outright: marked, never rewritten when current,
    // reclaimed on 'off', and a same-named user file is left alone.
    expect(source).toContain(CATE_HOOK_MARKER)
    expect(source).toContain('props.info?.parentID')
    expect(pf.build(source, ctx)).toBeNull()
    expect(pf.strip!(source)).toEqual({ delete: true })
    expect(pf.strip!('// my own plugin\n')).toBeNull()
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
    expect(spec.projectFiles![0].build(null, ctx)).toContain('permission.replied')
  })
})

describe('normalizeAgentHookPayload', () => {
  test('unknown agents and untracked payloads drop; raw payload rides along', () => {
    expect(normalizeAgentHookPayload('not-an-agent', 't', { hook_event_name: 'Stop' })).toBeNull()
    const payload = { hook_event_name: 'Stop', session_id: 'sid', extra: { deep: true } }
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
    expect(normalizeAgentHookPayload('claude-code', 't', { hook_event_name: 'PermissionRequest', session_id: 's', tool_name: 'Bash', tool_input: { command: 'touch x' } })?.permission)
      .toBe('touch x')
    expect(normalizeAgentHookPayload('codex', 't', { hook_event_name: 'PermissionRequest', session_id: 's', tool_name: 'Bash', tool_input: { command: ' touch x ' } })?.permission)
      .toBe('touch x')
    expect(normalizeAgentHookPayload('codex', 't', { hook_event_name: 'PermissionRequest', session_id: 's', tool_name: 'Bash' })?.permission).toBe('Bash')
    expect(normalizeAgentHookPayload('opencode', 't', { type: 'permission.asked', sessionID: 's', metadata: { command: 'rm -rf ./dist' } })?.permission)
      .toBe('rm -rf ./dist')
    expect(normalizeAgentHookPayload('opencode', 't', { type: 'permission.asked', sessionID: 's' })).not.toHaveProperty('permission')
  })
})

describe('interrupt', () => {
  test('every agent pushes a hook for it, so none is read off a transcript', () => {
    const hook = (agent: Parameters<typeof normalizeAgentHookPayload>[0], payload: Record<string, unknown>) => normalizeAgentHookPayload(agent, 't', payload)
    expect(hook('claude-code', { hook_event_name: 'Interrupt', session_id: 's' })).toMatchObject({ kind: 'turn-end', interrupted: true })
    expect(hook('codex', { hook_event_name: 'Interrupt', session_id: 's' })).toMatchObject({ kind: 'turn-end', interrupted: true })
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

  test('a question to the person waits, with the question', () => {
    const input = { questions: [{ question: 'Which color?' }] }
    expect(read('claude-code', { hook_event_name: 'PreToolUse', tool_name: 'AskUserQuestion', tool_input: input }))
      .toMatchObject({ kind: 'permission-wait', permission: 'Which color?' })
    expect(read('claude-code', { hook_event_name: 'PreToolUse', tool_name: 'ExitPlanMode', tool_input: {} })?.kind).toBe('permission-wait')
    expect(read('codex', { hook_event_name: 'PreToolUse', tool_name: 'request_user_input', tool_input: input }))
      .toMatchObject({ kind: 'permission-wait', permission: 'Which color?' })
    expect(read('opencode', { type: 'question.asked', ...input })).toMatchObject({ kind: 'permission-wait', permission: 'Which color?' })
    expect(read('opencode', { type: 'question.replied' })?.kind).toBe('turn-resume')
  })

  test('failures and compaction, and nothing only one CLI reports', () => {
    expect(read('claude-code', { hook_event_name: 'StopFailure', error: 'rate_limit', last_assistant_message: 'API Error: 429' }))
      .toMatchObject({ kind: 'turn-end', error: 'API Error: 429' })
    expect(read('claude-code', { hook_event_name: 'StopFailure', agent_id: 'a', last_assistant_message: 'API Error: 400' }))
      .toMatchObject({ kind: 'activity', compactionError: 'API Error: 400' })
    for (const agent of ['claude-code', 'codex'] as const) {
      expect(read(agent, { hook_event_name: 'PreCompact' })?.compacting).toBe(true)
      expect(read(agent, { hook_event_name: 'PostCompact' })?.compacting).toBe(false)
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

  test('claude reads an interrupt off its transcript, and not words about one', () => {
    const end = AGENT_HOOK_SPECS['claude-code'].unreportedEnd!
    const line = (type: string, content: unknown, extra = {}) => JSON.stringify({ type, message: { role: type, content }, ...extra })
    const marker = '[Request interrupted by user for tool use]'
    expect(end(line('user', [{ type: 'text', text: marker }]), undefined, 0)).toEqual({ interrupted: true })
    expect(end(line('user', [{ type: 'text', text: marker }], { isSidechain: true }), undefined, 0)).toBeNull()
    expect(end(line('assistant', [{ type: 'text', text: marker }]), undefined, 0)).toBeNull()
    expect(end(line('user', [{ type: 'tool_result', content: marker }]), undefined, 0)).toBeNull()
    expect(end(line('user', [{ type: 'text', text: `What does ${marker} mean?` }]), undefined, 0)).toBeNull()
  })

  test('claude reads a turn that just finished off its transcript, and not the end of the turn before', () => {
    const end = AGENT_HOOK_SPECS['claude-code'].unreportedEnd!
    const finished = (at: string, extra = {}) => JSON.stringify({ type: 'system', subtype: 'turn_duration', durationMs: 5, timestamp: at, ...extra })
    const since = Date.parse('2026-01-01T00:00:10Z')
    expect(end(finished('2026-01-01T00:00:12Z'), undefined, since)).toEqual({})
    expect(end(finished('2026-01-01T00:00:09Z'), undefined, since)).toBeNull()
    expect(end(finished('2026-01-01T00:00:12Z', { isSidechain: true }), undefined, since)).toBeNull()
  })

  test('codex reads a failed turn off its rollout, and only that turn', () => {
    const failure = AGENT_HOOK_SPECS.codex.unreportedEnd!
    const line = (turn: string, error: object | null) => JSON.stringify({ type: 'event_msg', payload: { type: 'task_complete', turn_id: turn, error } })
    expect(failure(line('t1', { message: '{"error":{"message":"PROBE no"}}' }), 't1', 0)).toEqual({ error: 'PROBE no' })
    expect(failure(line('t1', { message: 'unexpected status 529' }), 't1', 0)).toEqual({ error: 'unexpected status 529' })
    expect(failure(line('t0', { message: 'old' }), 't1', 0)).toBeNull()
    // Its Stop hook can be lost: the rollout says it just finished.
    expect(failure(line('t1', null), 't1', 0)).toEqual({})
    expect(failure(line('t0', null), 't1', 0)).toBeNull()
  })
})
