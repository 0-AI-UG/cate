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
interface Engine { fire(event: string, e?: object, own?: Own, signal?: AbortSignal): Promise<unknown>; hooks: number }
const { createClaudeEngine } = createRequire(import.meta.url)('../../../test/claudeEngine.cjs') as {
  createClaudeEngine(options: { env: Record<string, string>; transcriptPath: string; abort?: (which: unknown) => void }): Promise<Engine>
}

let dir: string, server: Server, env: Record<string, string>
/** What Cate heard, as `Name` or `Name detail`. */
let heard: string[]
/** Cate's answer to one ask, and its next command. */
let answers: Map<string, object>, commands: object[]
let nested: boolean

beforeEach(async () => {
  dir = mkdtempSync(path.join(os.tmpdir(), 'cate-claude-module-'))
  for (const [file, content] of Object.entries(CLAUDE_MODULE_FILES)) {
    mkdirSync(path.dirname(path.join(dir, file)), { recursive: true })
    writeFileSync(path.join(dir, file), content)
  }
  heard = []; answers = new Map(); commands = []; nested = false
  server = createServer((request, response) => {
    let text = ''
    request.on('data', (chunk) => { text += chunk })
    request.on('end', () => {
      const body = JSON.parse(text) as { payload: Record<string, unknown>; askId?: string; hello?: boolean }
      const reply = (status: number, value?: string) => { response.writeHead(status); response.end(value) }
      if (request.headers.authorization !== 'Bearer token') { reply(401); return }
      if (request.url === '/hook') {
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
  const engine = await createClaudeEngine({ env, transcriptPath: '/p/s1.jsonl', abort })
  await engine.fire('session.start', { cwd: '/repo', isInteractive: true })
  const state = (status: string, waitingFor?: string) => engine.fire('session.state', { status, waitingFor })
  return {
    engine, state,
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
const hears = (expected: string[]) => vi.waitFor(() => expect(heard).toEqual(expected), { timeout: 3000 })

describe('a turn', () => {
  it('is said to start and end, once', async () => {
    const { start, end, state } = await session()
    await start(); await end(); await state('idle')
    await hears(['State working', 'TurnStart', 'TurnEnd', 'State idle'])
  })

  it('is said to be interrupted, or to have failed', async () => {
    const { engine, start, end } = await session()
    await start()
    await engine.fire('classic.Interrupt', {})
    await end()
    await start('t2')
    await engine.fire('classic.StopFailure', { last_assistant_message: 'Overloaded' })
    await end('t2')
    await hears(['State working', 'TurnStart', 'TurnEnd interrupted', 'State working', 'TurnStart', 'TurnEnd Overloaded'])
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

  it('of a subagent is not the conversation\'s', async () => {
    const { engine } = await session()
    await engine.fire('turn.start', { turnId: 'x', agentId: 'child', text: 'look' })
    await engine.fire('turn.complete', { turnId: 'x', agentId: 'child', reason: 'answer' })
    expect(heard).toEqual([])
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

it('gives a prompt Cate\'s context, beside that of others', async () => {
  const { engine } = await session()
  const submit = (prompt: string) => engine.fire('classic.UserPromptSubmit', { prompt, session_id: 's1' }, async () => ({ additionalContext: ['theirs'] }))
  expect(await submit('go')).toEqual({ additionalContext: ['theirs', 'Use the browser.'] })
  expect(await submit('<task-notification>done</task-notification>')).toEqual({ additionalContext: ['theirs'] })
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
