// What an agent chat says an agent is doing, over the real runtime path: the
// payloads each CLI's hooks post (test/agentCliPayloads.ts) go to the hook
// endpoint, through the agents core and its conversation channel into the chat
// timeline. The same
// states against the real CLIs and their screens:
// services/agents/runtime/live/agentStates.itest.ts.

import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { AGENTS, type AgentId } from '@services/agents/contract'
import { AGENT_WAIT_SETTLE_MS } from '@services/agents/runtime/settle'
import { agentCliPayloads, type AgentCliPayloads } from '../../../test/agentCliPayloads'
import { createAgentChatHarness, type AgentChatHarness } from '../../../test/agentChatHarness'

// Each waits for the runtime's own timers.
vi.setConfig({ testTimeout: 20_000 })



/** Sooner than a chat would give up on a reply that is not coming. */
const AT_ONCE = 1000
/** Past the time a notification is held back. */
const notificationTime = () => new Promise((resolve) => setTimeout(resolve, AGENT_WAIT_SETTLE_MS + 200))

const context = (harness: AgentChatHarness, cli: AgentCliPayloads) => {
  const shows = (expected: object, timeout = 4000) => vi.waitFor(() => expect(harness.chat()).toMatchObject(expected), { timeout })
  return {
    harness,
    cli,
    shows,
    say: async (payloads: object[]) => { for (const payload of payloads) await harness.post(payload) },
    running: (now: object | null) => shows({ status: 'running', turn: { state: 'working' }, now: now ?? { kind: 'thinking', text: 'Thinking' } }),
  }
}

/** Runs a test in a chat of its own, so that they run beside each other. */
const inChat = (agentId: AgentId, run: (chat: ReturnType<typeof context>) => Promise<void>) => async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cate-agent-states-'))
  const harness = await createAgentChatHarness(agentId, dir)
  try {
    await run(context(harness, agentCliPayloads(agentId, dir)))
  } finally {
    await harness.dispose()
    rmSync(dir, { recursive: true, force: true })
  }
}

describe.each(AGENTS.map(({ id }) => id))('the chat of %s', (agentId) => {
  const tool = { kind: 'tool', text: expect.stringMatching(/^Bash · (sleep 12|Run a)$/) }

  it.concurrent('thinks, names the tool it runs, and thinks again after it', inChat(agentId, async ({ harness, cli, say, shows, running }) => {
    await say(cli.start())
    await running(null)
    await say(cli.tool('a'))
    await running(tool)
    await say(cli.toolDone('a'))
    await running(null)
    harness.reply('Done.')
    await say(cli.end())
    await shows({ turn: null, now: null, canReceivePrompt: true })
    expect(harness.chat().items.at(-1)).toMatchObject({ kind: 'reply', text: 'Done.' })
  }))

  it.concurrent('waits for the person while it asks', inChat(agentId, async ({ cli, say, shows, running }) => {
    await say(cli.start())
    await say(cli.ask())
    await shows({ status: 'waitingForInput', turn: null, now: { kind: 'asking' }, canReceivePrompt: false })
    await say(cli.answer())
    await running(null)
  }))

  it.concurrent('compacts its context, and takes no prompt meanwhile', inChat(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.start())
    harness.reply('Before.')
    await say(cli.end())
    await shows({ turn: null, canReceivePrompt: true })
    await vi.waitFor(() => expect(harness.notifications).toHaveLength(1), { timeout: 4000 })
    // A compaction adds no reply: the chat ends in the prompt before it.
    harness.prompt('/compact')
    await say(cli.compact())
    await shows({ status: 'running', canReceivePrompt: false, now: { kind: 'compacting' } })
    await say(cli.compacted())
    // At once: a compaction has no reply to wait for.
    await shows({ turn: null, now: null, canReceivePrompt: true }, AT_ONCE)
    // Nor did any work finish to tell of.
    await notificationTime()
    expect(harness.notifications).toHaveLength(1)
  }))

  it.concurrent('says why a compaction failed, without notifying', inChat(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.compact())
    await shows({ now: { kind: 'compacting' } })
    await say(cli.compactFailed('Too long'))
    await shows({ turn: null, now: { kind: 'failed', text: 'Too long' }, canReceivePrompt: true }, AT_ONCE)
    await notificationTime()
    expect(harness.notifications).toEqual([])
  }))

  it.concurrent('says that a compaction was interrupted, without notifying', inChat(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.compact())
    await shows({ now: { kind: 'compacting' } })
    harness.type('\x1b')
    await say(cli.compactCancelled())
    await shows({ turn: null, now: { kind: 'interrupted' }, canReceivePrompt: true }, AT_ONCE)
    await notificationTime()
    expect(harness.notifications).toEqual([])
  }))

  it.concurrent('asks for permission with what it wants to do', inChat(agentId, async ({ harness, cli, say, shows, running }) => {
    await say(cli.start())
    await running(null)
    await say(cli.permit())
    await shows({ status: 'waitingForInput', turn: null, now: { kind: 'asking', text: 'rm -rf build' }, canReceivePrompt: false })
    await vi.waitFor(() => expect(harness.notifications).toMatchObject([{ kind: 'agent.needsPermission', body: 'rm -rf build' }]), { timeout: 4000 })
    await say(cli.allowed())
    await running(null)
  }))

  it.concurrent('offers a permission to be answered in the chat, and takes the answer', inChat(agentId, async ({ harness, cli, say, shows, running }) => {
    await say(cli.start())
    await say(cli.permit())
    await shows({ status: 'waitingForInput', now: { kind: 'asking' }, ask: { request: 'rm -rf build' } })
    const { id } = harness.chat().ask!
    // Nothing is typed for an answer to something else.
    expect(await harness.answer({ kind: 'allow' }, `${id}x`)).toMatchObject({ ok: false })
    const answering = harness.answer({ kind: 'allow' }, id)
    // Its card goes as soon as it is being answered.
    await shows({ ask: null })
    await vi.waitFor(() => expect(harness.did).toEqual(['answer:allow']), { timeout: 4000 })
    await say(cli.allowed())
    expect(await answering).toEqual({ ok: true })
    await running(null)
    expect(harness.chat().ask).toBeNull()
  }))

  it.concurrent('offers a question to be answered in the chat, and takes the answer', inChat(agentId, async ({ harness, cli, say, shows, running }) => {
    await say(cli.start())
    await say(cli.ask())
    await shows({ now: { kind: 'asking', text: 'Which color?' }, ask: { kind: 'questions', questions: [{ question: 'Which color?', options: [{ label: 'Red' }, { label: 'Blue' }] }] } })
    // No answer to it.
    expect(await harness.answer({ kind: 'allow' })).toMatchObject({ ok: false })
    expect(await harness.answer({ kind: 'answers', answers: [[]] })).toMatchObject({ ok: false })
    const answering = harness.answer({ kind: 'answers', answers: [['Blue']] })
    await vi.waitFor(() => expect(harness.did).toEqual(['answer:[["Blue"]]']), { timeout: 4000 })
    await say(cli.answer())
    expect(await answering).toEqual({ ok: true })
    await running(null)
    expect(harness.chat().ask).toBeNull()
  }))

  it.concurrent('takes the answer to what it asks, whatever the person picked in the terminal, and only once', inChat(agentId, async ({ harness, cli, say, shows, running }) => {
    await say(cli.start())
    await say(cli.permit())
    await shows({ ask: { request: 'rm -rf build' } })
    const { id } = harness.chat().ask!
    harness.type('\x1b[B')
    await shows({ now: { kind: 'asking' }, ask: { id } })
    const answering = harness.answer({ kind: 'allow' }, id)
    await vi.waitFor(() => expect(harness.did).toEqual(['answer:allow']), { timeout: 4000 })
    await say(cli.allowed())
    expect(await answering).toEqual({ ok: true })
    await running(null)
    expect(await harness.answer({ kind: 'allow' }, id)).toMatchObject({ ok: false })
    expect(harness.did).toEqual(['answer:allow'])
  }))

  // Codex alone ends its turn with a plan; Claude's is asked like a permission.
  it.runIf(agentId === 'codex').concurrent('offers a plan at its prompt, and closes the menu its terminal has for it', inChat(agentId, async ({ harness, cli, say, shows, running }) => {
    const planned = async (id: string) => {
      await say(cli.start(id))
      const [end] = cli.end()
      await say([{ ...end, plan: '# Paint', ask_id: `plan:${id}` }])
      await shows({ status: 'waitingForInput', turn: null, now: { kind: 'asking' }, ask: { id: `plan:${id}`, kind: 'plan', plan: '# Paint' }, canReceivePrompt: true })
    }
    await planned('t1')
    await vi.waitFor(() => expect(harness.notifications).toMatchObject([{ kind: 'agent.needsPermission', body: 'The plan is ready for your approval.' }]), { timeout: 4000 })
    const answering = harness.answer({ kind: 'revise', text: 'Blue' })
    await vi.waitFor(() => expect(harness.did).toEqual(['key:\x1b', 'answer:revise Blue']), { timeout: 4000 })
    expect(harness.written).toEqual(['\x1b'])
    await planned('t2')
    expect(await answering).toEqual({ ok: true })
    // Another prompt is an answer too.
    await say(cli.start('t3'))
    await running(null)
    expect(harness.chat().ask).toBeNull()
  }))

  // Codex alone asks and works on.
  it.runIf(agentId === 'codex').concurrent('offers a question it does not wait for, while it works and after its turn', inChat(agentId, async ({ harness, cli, say, shows, running }) => {
    await say(cli.start())
    const [ask] = cli.ask() as [Record<string, unknown>]
    const open = { ask: { id: 'q1', kind: 'questions', questions: [{ question: 'Which color?' }] } }
    await say([{ ...ask, ask_id: 'q1', standing: true }])
    await running(null)
    await shows(open)
    await vi.waitFor(() => expect(harness.notifications).toMatchObject([{ kind: 'agent.question', askId: expect.any(String), body: expect.stringContaining('Which color?') }]), { timeout: 4000 })
    await say(cli.tool('a'))
    await running(tool)
    await shows(open)
    await say(cli.toolDone('a'))
    harness.reply('Which color?')
    await say(cli.end())
    await shows({ ...open, turn: null, now: { kind: 'asking' }, canReceivePrompt: true })
    const answering = harness.answer({ kind: 'answers', answers: [['Blue']] })
    await vi.waitFor(() => expect(harness.did).toEqual(['answer:[["Blue"]]']), { timeout: 4000 })
    // No key goes to the terminal: Esc would stop a turn.
    expect(harness.written).toEqual([])
    await say(cli.start('t2'))
    expect(await answering).toEqual({ ok: true })
    await running(null)
    expect(harness.chat().ask).toBeNull()
  }))

  it.concurrent('says why a turn failed, until the next one', inChat(agentId, async ({ cli, say, shows, running }) => {
    await say(cli.start())
    await running(null)
    await say(cli.fail('The provider says no'))
    await shows({ turn: null, now: { kind: 'failed', text: 'The provider says no' } }, AT_ONCE)
    await say(cli.start())
    await running(null)
  }))

  it.concurrent('says that its turn was interrupted, without notifying', inChat(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.start())
    await say(cli.tool('a'))
    await say(cli.interrupt())
    await shows({ turn: null, now: { kind: 'interrupted' } }, AT_ONCE)
    await notificationTime()
    expect(harness.notifications).toEqual([])
  }))
})
