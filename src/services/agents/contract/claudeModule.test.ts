// Cate's module as Claude Code runs it: what it says of a turn and what it
// asks, and what it does with an answer. The events come as recorded from the
// real CLI; that it still sends them so is checked live (live/*.itest.ts).

import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { createServer, type Server } from 'node:http'
import type { AddressInfo } from 'node:net'
import { createRequire } from 'node:module'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { CLAUDE_MODULE_FILES, CLAUDE_MODULE_ENV } from './claudeModule'

const RULES = [{ type: 'addRules', behavior: 'allow', destination: 'session', rules: [{ toolName: 'Bash', ruleContent: 'ls:*' }] }]

type Own = (e: unknown) => Promise<unknown>
interface Live { transcriptPath?: string; cwd?: string; agents?: Array<{ id: string; cwd: string }> }
interface Engine { fire(event: string, e?: object, own?: Own, signal?: AbortSignal): Promise<unknown>; hooks: number }
const { createClaudeEngine } = createRequire(import.meta.url)('../../../test/claudeEngine.cjs') as {
  createClaudeEngine(options: { env: Record<string, string>; transcriptPath: string; cwd: string; live?: Live; abort?: (which: unknown) => void }): Promise<Engine>
}

let dir: string, server: Server, env: Record<string, string>
/** What Cate heard, as `Name` or `Name detail`, and in full. */
let heard: string[], payloads: Array<Record<string, unknown>>
/** Posts Cate is too busy to answer. */
let busy: number
/** Cate's answer to one ask, and its next command. */
let answers: Map<string, object>, commands: object[]
let nested: boolean

beforeEach(async () => {
  dir = mkdtempSync(path.join(os.tmpdir(), 'cate-claude-module-'))
  for (const [file, content] of Object.entries(CLAUDE_MODULE_FILES)) {
    mkdirSync(path.dirname(path.join(dir, file)), { recursive: true })
    writeFileSync(path.join(dir, file), content)
  }
  heard = []; payloads = []; busy = 0; answers = new Map(); commands = []; nested = false
  server = createServer((request, response) => {
    let text = ''
    request.on('data', (chunk) => { text += chunk })
    request.on('end', () => {
      const body = JSON.parse(text) as { payload: Record<string, unknown>; askId?: string; hello?: boolean }
      const reply = (status: number, value?: string) => { response.writeHead(status); response.end(value) }
      if (request.headers.authorization !== 'Bearer token') { reply(401); return }
      if (request.url === '/hook') {
        if (busy > 0) { busy--; request.socket.destroy(); return }
        payloads.push(body.payload)
        const { hook_event_name: name, state, ask_id: ask, interrupted, error } = body.payload
        heard.push([name, state ?? ask ?? (interrupted ? 'interrupted' : error)].filter(Boolean).join(' '))
        reply(204)
      } else if (request.url === '/prompt-context') reply(200, 'Use the browser.')
      else if (body.hello) reply(nested ? 403 : 204)
      else {
        const look = setInterval(() => {
          const answer = body.askId ? answers.get(body.askId) : undefined
          const command = body.askId ? answer && { kind: 'answer', answer } : commands.shift()
          if (command) { clearInterval(look); reply(200, JSON.stringify(command)) }
        }, 10)
        response.on('close', () => { clearInterval(look) })
      }
    })
  })
  await new Promise<void>((resolve) => { server.listen(0, '127.0.0.1', resolve) })
  env = { [CLAUDE_MODULE_ENV]: dir, CATE_HOOK_ENDPOINT: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, CATE_HOOK_TOKEN: 'token', CATE_TERMINAL_ID: 't' }
})
afterEach(() => {
  server.close(); server.closeAllConnections()
  rmSync(dir, { recursive: true, force: true })
})

async function session(abort?: (which: unknown) => void) {
  const live: Live = {}
  const engine = await createClaudeEngine({ env, transcriptPath: '/p/s1.jsonl', cwd: '/repo', live, abort })
  await engine.fire('session.start', { cwd: '/repo', isInteractive: true })
  const state = (status: string, waitingFor?: string) => engine.fire('session.state', { status, waitingFor })
  return {
    engine, state, live,
    /** Claude calls a tool that comes to `result`, or never does. */
    calls: (id: string, own: Own, extra: object = {}, signal?: AbortSignal) =>
      engine.fire('tool.call', { tool: 'Bash', tool_use_id: id, command: 'ls', ...extra }, own, signal),
    async start(turnId = 't1') { await state('busy'); await engine.fire('turn.start', { turnId, text: 'go' }) },
    end: (turnId = 't1', reason = 'answer') => engine.fire('turn.complete', { turnId, reason }),
    /** Claude asks about a command; resolves to what its hook decided. */
    async asks(id: string, signal?: AbortSignal, tool = 'Bash', input: object = { command: 'ls' }, extra: object = {}) {
      await engine.fire('tool.check', { tool, tool_use_id: id }, async () => ({ decision: 'ask' }))
      const decided = engine.fire('classic.PermissionRequest', { tool_name: tool, tool_input: input, ...extra }, async () => undefined, signal)
      await state('waiting', 'permission prompt')
      return { decided }
    },
  }
}
/** All Cate heard after the session began, or only what is called `name`. */
const hears = (expected: string[], name = '') => vi.waitFor(() =>
  expect(heard.filter((one) => one.startsWith(name) && one !== 'SessionStart')).toEqual(expected), { timeout: 3000 })

describe('a turn', () => {
  it('is said to start and end, once', async () => {
    const { start, end, state } = await session()
    await start(); await end(); await state('idle')
    await hears(['State working', 'TurnStart', 'TurnEnd', 'State idle'])
  })

  it('is said to be interrupted, or to have failed', async () => {
    const { engine, start, end } = await session()
    await start()
    await end('t1', 'aborted')
    await start('t2')
    await engine.fire('classic.StopFailure', { last_assistant_message: 'Overloaded' })
    await end('t2', 'error')
    // Without its reason it failed all the same.
    await start('t3')
    await end('t3', 'error')
    await hears(['TurnEnd interrupted', 'TurnEnd Overloaded', 'TurnEnd The request failed.'], 'TurnEnd')
  })

  it('ends when Claude rests without having said so', async () => {
    const { start, state } = await session()
    await start(); await state('idle')
    await hears(['State working', 'TurnStart', 'TurnEnd interrupted'])
  })

  it('is stopped when Cate says so, only while it runs', async () => {
    const abort = vi.fn()
    const { start, end } = await session(abort)
    commands.push({ kind: 'interrupt' })
    await vi.waitFor(() => expect(commands).toEqual([]))
    await start()
    expect(abort).not.toHaveBeenCalled()
    commands.push({ kind: 'interrupt' })
    await vi.waitFor(() => expect(abort).toHaveBeenCalledExactlyOnceWith({ turnId: 't1' }))
    await end()
  })

  it('is interrupted when the person refused what it asked, although Claude calls that an answer', async () => {
    const { calls, start, end } = await session()
    const refused = new AbortController()
    const refuses: Own = async () => { refused.abort(); return { result: 'Error: rejected', isError: true } }
    await start()
    await calls('c1', refuses, {}, refused.signal)
    await end()
    await hears(['TurnEnd interrupted'], 'TurnEnd')
    expect(heard).not.toContain('PostToolUseFailure')
  })

  it('is not interrupted when Claude went on after a refusal', async () => {
    const { engine, calls, start, end } = await session()
    const refused = new AbortController()
    await start()
    await calls('c1', async () => { refused.abort(); return { result: 'Error: rejected', isError: true } }, {}, refused.signal)
    await engine.fire('classic.Stop', { background_tasks: [] })
    await end()
    await hears(['TurnEnd'], 'TurnEnd')
  })

  it('of a subagent is the subagent\'s, which works where it was put', async () => {
    const { engine, calls, live, start } = await session()
    await start()
    live.agents = [{ id: 'child', cwd: '/repo/.worktrees/child' }]
    await engine.fire('turn.start', { turnId: 'x', agentId: 'child', text: 'look' })
    await calls('c1', async () => ({ result: {} }), { agentId: 'child' })
    await engine.fire('turn.complete', { turnId: 'x', agentId: 'child', reason: 'answer' })
    await hears(['State working', 'TurnStart', 'SubagentStart', 'PreToolUse', 'PostToolUse', 'SubagentStop'])
    expect(payloads.slice(-4)).toMatchObject(Array(4).fill({ agent_id: 'child', cwd: '/repo/.worktrees/child', session_id: 's1' }))
    expect(payloads.at(-5)).toMatchObject({ hook_event_name: 'TurnStart', cwd: '/repo' })
  })
})

describe('what Claude asks', () => {
  it.each([
    ['allow', {}, { behavior: 'allow' }],
    ['allow', { always: true }, { behavior: 'allow', updatedPermissions: RULES }],
    ['deny', {}, { behavior: 'deny', message: expect.any(String), interrupt: true }],
  ])('is answered by Cate: %s %j', async (kind, extra, decision) => {
    const { asks, start } = await session()
    await start()
    const { decided } = await asks('c1', undefined, 'Bash', { command: 'ls' }, { permission_suggestions: RULES })
    await hears(['State working', 'TurnStart', 'Ask c1'])
    answers.set('c1', { kind, ...extra })
    expect(await decided).toEqual({ decision })
  })

  it('gets the answers to its questions', async () => {
    const { asks, start } = await session()
    await start()
    const input = { questions: [{ question: 'Which color?' }, { question: 'Which rooms?' }] }
    const { decided } = await asks('q', undefined, 'AskUserQuestion', input)
    answers.set('q', { kind: 'answers', answers: [['Sky'], ['Hall', 'Bath']] })
    expect(await decided).toEqual({ decision: { behavior: 'allow', updatedInput: { ...input, answers: { 'Which color?': 'Sky', 'Which rooms?': 'Hall, Bath' } } } })
  })

  it.each([
    // It plans on: no interrupt.
    [{ kind: 'revise', text: 'Blue' }, { behavior: 'deny', message: expect.stringMatching(/\nBlue$/) }],
    [{ kind: 'allow' }, { behavior: 'allow', updatedInput: { plan: '# Paint' } }],
    [{ kind: 'allow', always: true }, { behavior: 'allow', updatedInput: { plan: '# Paint' }, updatedPermissions: [{ type: 'setMode', mode: 'acceptEdits', destination: 'session' }] }],
  ])('gets the word on its plan: %j', async (answer, decision) => {
    const { asks, start } = await session()
    await start()
    const { decided } = await asks('p', undefined, 'ExitPlanMode', { plan: '# Paint' })
    answers.set('p', answer)
    expect(await decided).toEqual({ decision })
  })

  it('is over once the person answered in the terminal, or refused', async () => {
    const { engine, asks, start, end } = await session()
    await start()
    const first = await asks('c1')
    await engine.fire('tool.run', { tool_use_id: 'c1' })
    expect(await first.decided).toBeUndefined()
    const refused = new AbortController()
    const second = await asks('c2', refused.signal)
    refused.abort()
    expect(await second.decided).toBeUndefined()
    await end()
    await hears(['State working', 'TurnStart', 'Ask c1', 'AskEnd c1', 'Ask c2', 'AskEnd c2', 'TurnEnd interrupted'])
  })

  it('is not said while Claude only checks it', async () => {
    const { engine, start } = await session()
    await start()
    await engine.fire('tool.check', { tool: 'Bash', tool_use_id: 'c1' }, async () => ({ decision: 'allow' }))
    await engine.fire('tool.run', { tool_use_id: 'c1' })
    await hears(['State working', 'TurnStart'])
  })
})

describe('a call', () => {
  it('is said with what came of it, and where Claude works then', async () => {
    const { calls, live } = await session()
    await calls('c1', async () => { live.cwd = '/repo/sub'; return { result: { stdout: 'a.txt' } } })
    await calls('c2', async () => ({ result: 'Error: no', text: 'no', isError: true }))
    await calls('c3', async () => ({ deny: 'not here' }))
    await expect(calls('c4', async () => { throw new Error('broke') })).rejects.toThrow('broke')
    const said = payloads.filter(({ hook_event_name: name }) => String(name).startsWith('PostToolUse'))
    expect(said).toMatchObject([
      { hook_event_name: 'PostToolUse', tool_use_id: 'c1', tool_name: 'Bash', tool_input: { command: 'ls' }, tool_response: { stdout: 'a.txt' }, cwd: '/repo/sub' },
      { hook_event_name: 'PostToolUseFailure', tool_use_id: 'c2', error: 'no' },
      { hook_event_name: 'PostToolUseFailure', tool_use_id: 'c3', error: 'not here' },
      { hook_event_name: 'PostToolUseFailure', tool_use_id: 'c4', error: expect.stringContaining('broke') },
    ])
  })
})

describe('a compaction', () => {
  it('is said to begin, and to end or fail with Claude\'s words', async () => {
    const { engine } = await session()
    const compacts = (own: Own, extra: object = {}) => engine.fire('session.compact', { trigger: 'manual', messages: [], ...extra }, own)
    await compacts(async () => ({ messages: [] }))
    await expect(compacts(async () => { throw new Error('HooksError: Error during compaction: API Error: 400') })).rejects.toThrow()
    // An agent's own.
    await compacts(async () => ({ messages: [] }), { agentId: 'child' })
    await hears(['PreCompact', 'PostCompact', 'PreCompact', 'CompactFailed API Error: 400'])
  })
})

describe('the conversation', () => {
  it('is said first, and each one after a /clear by its own id before anything else of it', async () => {
    const { engine, live, start } = await session()
    await vi.waitFor(() => expect(payloads[0]).toMatchObject({ hook_event_name: 'SessionStart', session_id: 's1', transcript_path: '/p/s1.jsonl', cwd: '/repo' }))
    await engine.fire('session.end', { reason: 'clear', sessionId: 's1' })
    // The next id comes only after a prompt is on its way.
    const started = start('t2')
    await new Promise((resolve) => setTimeout(resolve, 250))
    live.transcriptPath = '/p/s2.jsonl'
    await started
    await vi.waitFor(() => expect(payloads.slice(1).map(({ hook_event_name: name, session_id: id }) => `${name} ${id}`))
      .toEqual(['SessionEnd s1', 'SessionStart s2', 'State s2', 'TurnStart s2']))
  })

  it('ends with Claude, but not with this module alone', async () => {
    const { engine } = await session()
    await engine.fire('session.end', { reason: 'unload', sessionId: 's1' })
    await engine.fire('session.end', { reason: 'prompt_input_exit', sessionId: 's1' })
    await vi.waitFor(() => expect(payloads.map(({ hook_event_name: name }) => name)).toEqual(['SessionStart', 'SessionEnd']))
  })
})

it('says everything, in order, also when Cate was too busy for a while', async () => {
  const { start, end, calls } = await session()
  await vi.waitFor(() => expect(payloads).toHaveLength(1))
  busy = 2
  const story = (async () => { await start(); await calls('c1', async () => ({ result: {} })); await end() })()
  await vi.waitFor(() => expect(heard).toEqual(['SessionStart', 'State working', 'TurnStart', 'PreToolUse', 'PostToolUse', 'TurnEnd']), { timeout: 6000 })
  await story
}, 10_000)

it('holds Claude up no longer when much waits for a busy Cate', async () => {
  const { engine } = await session()
  await vi.waitFor(() => expect(payloads).toHaveLength(1))
  busy = Infinity
  const since = Date.now()
  await Promise.all(['a', 'b', 'c'].map((turnId) => engine.fire('turn.start', { turnId, text: 'go' })))
  expect(Date.now() - since).toBeLessThan(5000)
}, 20_000)

it('gives a prompt Cate\'s context, beside that of others', async () => {
  const { engine } = await session()
  const submit = (text: string, kind: string) => engine.fire('prompt.submit', { text, origin: { kind }, context: ['theirs'] }, async (e) => e)
  expect(await submit('go', 'composer')).toMatchObject({ text: 'go', context: ['theirs', 'Use the browser.'] })
  expect(await submit('<task-notification>done</task-notification>', 'task-notification')).toMatchObject({ context: ['theirs'] })
})

it('takes no commands in a Claude that another agent runs', async () => {
  nested = true
  const abort = vi.fn()
  const { start } = await session(abort)
  await start()
  commands.push({ kind: 'interrupt' })
  await new Promise((resolve) => setTimeout(resolve, 100))
  expect(abort).not.toHaveBeenCalled()
  expect(commands).toHaveLength(1)
})

it('does nothing outside Cate\'s terminals, and holds nothing up when Cate is gone', async () => {
  const run = async () => { const { start, end, asks } = await session(); await start(); const { decided } = await asks('c1'); await end(); return decided }
  const { CATE_HOOK_TOKEN: _token, ...outside } = env
  const inside = env
  env = outside
  expect(await run()).toBeUndefined()
  expect(heard).toEqual([])
  env = inside
  server.close(); server.closeAllConnections()
  expect(await run()).toBeUndefined()
})
