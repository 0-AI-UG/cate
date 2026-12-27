// What an agent chat says an agent is doing, over the real runtime path: the
// payloads each CLI's hooks post (recorded from claude 2.1.358, codex 0.180.0,
// opencode 1.19.6 and pi 1.4.0, trimmed) go to the hook endpoint, through the
// agents core and its conversation channel into the chat timeline. The same
// states against the real CLIs and their screens:
// services/agents/runtime/live/agentStates.itest.ts.

import { appendFileSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentId } from '@services/agents/contract'
import { AGENT_WAIT_SETTLE_MS } from '@services/agents/runtime/settle'
import { createAgentChatHarness, type AgentChatHarness } from '../../../test/agentChatHarness'

let dir: string
let harness: AgentChatHarness

afterEach(async () => {
  await harness.dispose()
  rmSync(dir, { recursive: true, force: true })
})

/** Sooner than a chat would give up on a reply that is not coming. */
const AT_ONCE = 1000
/** Past the time a notification is held back. */
const notificationTime = () => new Promise((resolve) => setTimeout(resolve, AGENT_WAIT_SETTLE_MS + 200))

/** How one CLI says each thing. */
interface Cli {
  start(): object[]
  tool(id: string): object[]
  toolDone(id: string): object[]
  end(): object[]
  ask(): object[]
  answer(): object[]
  compact(): object[]
  compacted(): object[]
  fail(message: string): object[]
  interrupt(): object[]
  /** Asks to run `rm -rf build`, and the person allows it. */
  permit(): object[]
  allowed(): object[]
  compactFailed(message: string): object[]
  /** After the person pressed Esc. */
  compactCancelled(): object[]
}

const remove = { tool_name: 'Bash', tool_input: { command: 'rm -rf build' } }
const questions = [{ question: 'Which color?' }]

const snake = (extra: object) => ({ session_id: 's', turn_id: 't1', ...extra })
const claude = (name: string, extra: object = {}) => ({ hook_event_name: name, session_id: 's', ...extra })
const codex = (name: string, extra: object = {}) => ({ hook_event_name: name, ...snake(extra) })
const bash = (id: string) => ({ tool_use_id: id, tool_name: 'Bash', tool_input: { command: 'sleep 12' } })
const opencode = (type: string, extra: object = {}) => ({ type, sessionID: 's', ...extra })
const part = (callID: string, status: string) => opencode('message.part.updated', {
  part: { type: 'tool', tool: 'bash', callID, state: { status, input: { command: 'sleep 12' } } },
})
const pi = (type: string, extra: object = {}) => ({ type, sessionId: 's', ...extra })

/** Codex's rollout, which alone says that a turn failed. */
let rollout: string

const CLIS: Record<AgentId, Cli> = {
  'claude-code': {
    start: () => [claude('UserPromptSubmit', { prompt: 'go' })],
    tool: (id) => [claude('PreToolUse', bash(id))],
    toolDone: (id) => [claude('PostToolUse', bash(id))],
    end: () => [claude('Stop')],
    ask: () => [claude('PreToolUse', { tool_use_id: 'q', tool_name: 'AskUserQuestion', tool_input: { questions } })],
    answer: () => [claude('PostToolUse', { tool_use_id: 'q', tool_name: 'AskUserQuestion' })],
    compact: () => [claude('PreCompact', { trigger: 'manual' })],
    compacted: () => [claude('SessionStart', { source: 'compact' }), claude('PostCompact', { trigger: 'manual' })],
    fail: (message) => [claude('StopFailure', { error: 'unknown', last_assistant_message: message })],
    interrupt: () => [claude('Interrupt', { source: 'user' })],
    permit: () => [
      claude('PreToolUse', { tool_use_id: 'p', ...remove }), claude('PermissionRequest', remove),
      claude('Notification', { notification_type: 'permission_prompt', message: 'Claude needs your permission to use Bash' }),
    ],
    allowed: () => [claude('PostToolUse', { tool_use_id: 'p', ...remove })],
    // Said by the agent that compacts.
    compactFailed: (message) => [claude('StopFailure', { agent_id: 'compactor', last_assistant_message: message })],
    compactCancelled: () => [],
  },
  codex: {
    start: () => [codex('UserPromptSubmit', { prompt: 'go', transcript_path: rollout })],
    tool: (id) => [codex('PreToolUse', bash(id))],
    toolDone: (id) => [codex('PostToolUse', bash(id))],
    end: () => [codex('Stop')],
    ask: () => [codex('PreToolUse', { tool_use_id: 'q', tool_name: 'request_user_input', tool_input: { questions } })],
    answer: () => [codex('PostToolUse', { tool_use_id: 'q', tool_name: 'request_user_input' })],
    compact: () => [codex('PreCompact', { trigger: 'manual', turn_id: 'c1', transcript_path: rollout })],
    compacted: () => [codex('PostCompact', { trigger: 'manual', turn_id: 'c1' })],
    // No hook: the CLI only writes it down.
    fail: (message) => {
      appendFileSync(rollout, `${JSON.stringify({ type: 'event_msg', payload: { type: 'task_complete', turn_id: 't1', error: { message } } })}\n`)
      return []
    },
    interrupt: () => [codex('Interrupt')],
    permit: () => [codex('PermissionRequest', { cwd: dir, ...remove })],
    allowed: () => [codex('PreToolUse', { tool_use_id: 'p', ...remove }), codex('PostToolUse', { tool_use_id: 'p', ...remove })],
    compactFailed: (message) => {
      appendFileSync(rollout, `${JSON.stringify({ type: 'event_msg', payload: { type: 'task_complete', turn_id: 'c1', error: { message } } })}\n`)
      return []
    },
    compactCancelled: () => [codex('Interrupt', { turn_id: 'c1' })],
  },
  opencode: {
    start: () => [opencode('session.status', { status: { type: 'busy' } })],
    tool: (id) => [part(id, 'running')],
    toolDone: (id) => [part(id, 'completed')],
    end: () => [opencode('session.status', { status: { type: 'idle' } })],
    ask: () => [opencode('question.asked', { questions })],
    answer: () => [opencode('question.replied')],
    compact: () => [opencode('message.part.updated', { part: { type: 'compaction', auto: false } }), opencode('session.status', { status: { type: 'busy' } })],
    compacted: () => [opencode('session.compacted'), opencode('session.status', { status: { type: 'idle' } })],
    fail: (message) => [
      opencode('session.error', { error: { name: 'APIError', data: { message } } }),
      opencode('session.status', { status: { type: 'idle' } }),
    ],
    interrupt: () => [
      opencode('session.error', { error: { name: 'MessageAbortedError', data: { message: 'Aborted' } } }),
      opencode('session.status', { status: { type: 'idle' } }),
    ],
    permit: () => [part('p', 'running'), opencode('permission.asked', { permission: 'bash', metadata: { command: 'rm -rf build' } })],
    allowed: () => [opencode('permission.replied'), part('p', 'completed')],
    compactFailed: (message) => CLIS.opencode.fail(message),
    compactCancelled: () => CLIS.opencode.interrupt(),
  },
  pi: {
    start: () => [pi('before_agent_start')],
    tool: (id) => [pi('tool_execution_start', { toolCallId: id, toolName: 'bash', input: { command: 'sleep 12' } })],
    toolDone: (id) => [pi('tool_execution_end', { toolCallId: id, toolName: 'bash' })],
    end: () => [pi('agent_settled', { aborted: false })],
    ask: () => [pi('ui_prompt_start', { title: 'Which color?' })],
    answer: () => [pi('ui_prompt_end', { idle: false })],
    compact: () => [pi('session_before_compact', { reason: 'manual' })],
    compacted: () => [pi('session_compact', { reason: 'manual' })],
    fail: (message) => [pi('agent_settled', { aborted: false, error: message })],
    interrupt: () => [pi('agent_settled', { aborted: true })],
    // Pi asks through its extensions, in their words.
    permit: () => [pi('ui_prompt_start', { title: 'rm -rf build' })],
    allowed: () => [pi('ui_prompt_end', { idle: false })],
    compactFailed: (message) => [pi('session_compact_failed', { reason: 'manual', error: message })],
    compactCancelled: () => [pi('session_compact_failed', { reason: 'manual', aborted: true })],
  },
}

describe.each(Object.keys(CLIS) as AgentId[])('the chat of %s', (agentId) => {
  const cli = CLIS[agentId]
  const say = async (payloads: object[]) => { for (const payload of payloads) await harness.post(payload) }
  const shows = (expected: object, timeout = 4000) => vi.waitFor(() => expect(harness.chat()).toMatchObject(expected), { timeout })
  const running = (activity: object | null) => shows({ status: 'running', turn: { state: 'working' }, activity })

  beforeEach(async () => {
    dir = mkdtempSync(path.join(os.tmpdir(), 'cate-agent-states-'))
    rollout = path.join(dir, 'rollout.jsonl')
    writeFileSync(rollout, '')
    harness = await createAgentChatHarness(agentId, dir)
  })

  const tool = { kind: 'tool', tool: 'Bash', subject: 'sleep 12' }

  it('thinks, names the tool it runs, and thinks again after it', async () => {
    await say(cli.start())
    await running(null)
    await say(cli.tool('a'))
    await running(tool)
    await say(cli.toolDone('a'))
    await running(null)
    harness.reply('Done.')
    await say(cli.end())
    await shows({ turn: null, activity: null, canReceivePrompt: true })
    expect(harness.chat().items.at(-1)).toMatchObject({ kind: 'reply', text: 'Done.' })
  })

  it('waits for the person while it asks', async () => {
    await say(cli.start())
    await say(cli.ask())
    await shows({ status: 'waitingForInput', turn: null, activity: null, canReceivePrompt: false })
    await say(cli.answer())
    await running(null)
  })

  it('compacts its context, and takes no prompt meanwhile', async () => {
    await say(cli.start())
    harness.reply('Before.')
    await say(cli.end())
    await shows({ turn: null, canReceivePrompt: true })
    await vi.waitFor(() => expect(harness.notifications).toHaveLength(1), { timeout: 4000 })
    // A compaction adds no reply: the chat ends in the prompt before it.
    harness.prompt('/compact')
    await say(cli.compact())
    await shows({ status: 'running', canReceivePrompt: false, activity: { kind: 'compacting' } })
    await say(cli.compacted())
    // At once: a compaction has no reply to wait for.
    await shows({ turn: null, activity: null, canReceivePrompt: true }, AT_ONCE)
    // Nor did any work finish to tell of.
    await notificationTime()
    expect(harness.notifications).toHaveLength(1)
  })

  it('says why a compaction failed, without notifying', async () => {
    await say(cli.compact())
    await shows({ activity: { kind: 'compacting' } })
    await say(cli.compactFailed('Too long'))
    await shows({ turn: null, activity: { kind: 'failed', message: 'Too long' }, canReceivePrompt: true }, AT_ONCE)
    await notificationTime()
    expect(harness.notifications).toEqual([])
  })

  it('says that a compaction was interrupted, without notifying', async () => {
    await say(cli.compact())
    await shows({ activity: { kind: 'compacting' } })
    harness.type('\x1b')
    await say(cli.compactCancelled())
    await shows({ turn: null, activity: { kind: 'interrupted' }, canReceivePrompt: true }, AT_ONCE)
    await notificationTime()
    expect(harness.notifications).toEqual([])
  })

  it('asks for permission with what it wants to do', async () => {
    await say(cli.start())
    await running(null)
    await say(cli.permit())
    await shows({ status: 'waitingForInput', turn: null, activity: null, canReceivePrompt: false })
    await vi.waitFor(() => expect(harness.notifications).toMatchObject([{ kind: 'agent.needsPermission', body: 'rm -rf build' }]), { timeout: 4000 })
    await say(cli.allowed())
    await running(null)
  })

  it('says why a turn failed, until the next one', async () => {
    await say(cli.start())
    await running(null)
    await say(cli.fail('The provider says no'))
    // Codex's rollout is looked at on a timer; the others push it.
    await shows({ turn: null, activity: { kind: 'failed', message: 'The provider says no' } }, AT_ONCE)
    await say(cli.start())
    await running(null)
  })

  it('says that its turn was interrupted, without notifying', async () => {
    await say(cli.start())
    await say(cli.tool('a'))
    await say(cli.interrupt())
    await shows({ turn: null, activity: { kind: 'interrupted' } }, AT_ONCE)
    await notificationTime()
    expect(harness.notifications).toEqual([])
  })
})
