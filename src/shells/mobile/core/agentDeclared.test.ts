// What a CLI declares about itself (OSC 7501) against what its hooks said, over
// the real runtime path. A hook that never comes must not leave a thread
// working for ever, asking for nothing or keeping prompts back. What the chat
// shows, what threads show (`phase`) and what notifies must agree.

import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import type { AgentId } from '@services/agents/contract'
import { DECLARED_MS } from '@services/agents/runtime/terminal'
import { agentCliPayloads } from '../../../test/agentCliPayloads'
import { createAgentChatHarness } from '../../../test/agentChatHarness'

vi.setConfig({ testTimeout: 20_000 })
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

const story = (agentId: AgentId, tell: (story: {
  harness: Awaited<ReturnType<typeof createAgentChatHarness>>
  cli: ReturnType<typeof agentCliPayloads>
  say(payloads: object[]): Promise<void>
  shows(chat: object, phase: string): Promise<void>
}) => Promise<void>) => async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cate-agent-declared-'))
  const cli = agentCliPayloads(agentId, dir)
  const harness = await createAgentChatHarness(agentId, dir)
  try {
    await tell({
      harness, cli,
      async say(payloads) { for (const payload of payloads) await harness.post(payload) },
      shows: (chat, phase) => vi.waitFor(() => {
        expect(harness.chat()).toMatchObject(chat)
        expect(harness.phase()).toBe(phase)
      }, { timeout: 8000 }),
    })
  } finally {
    await harness.dispose()
    rmSync(dir, { recursive: true, force: true })
  }
}
const over = { status: 'waitingForInput', turn: null, canReceivePrompt: true }

// OpenCode declares nothing: its server's own status is the hook.
describe.each(['claude-code', 'codex', 'pi'] as AgentId[])('%s declares its status', (agentId) => {
  it.concurrent.each([
    ['done', null, 1], ['idle', { kind: 'interrupted' }, 0], ['error', { kind: 'failed' }, 1],
  ] as const)('%s ends a turn whose end no hook said', (state, now, told) => story(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.start())
    await say(cli.tool('a'))
    await shows({ status: 'running' }, 'running')
    // Codex leaves a command running, and threads go on showing that.
    if (agentId === 'codex') await say(cli.toolDone('a'))
    harness.declare('working')
    harness.declare(state)
    await shows({ ...over, now }, 'attention')
    // The person hears of an end, not of an interrupt of theirs.
    await pause(2000)
    expect(harness.notifications).toHaveLength(told)
  })())

  it.concurrent('sends a prompt that waited for an end no hook said', story(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.start())
    await shows({ status: 'running' }, 'running')
    harness.send('next')
    harness.declare('done')
    await vi.waitFor(() => expect(harness.typed).toEqual(['next']), { timeout: 8000 })
    await say(cli.start('t2'))
    await shows({ status: 'running', queued: [], failed: [] }, 'running')
  }))

  it.concurrent('blocked asks for the person although no hook does, until it works again', story(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.start())
    harness.declare('blocked')
    harness.send('next')
    // Nothing a client could answer: it is answered in the terminal.
    await shows({ now: { kind: 'asking' }, ask: null, canReceivePrompt: false }, 'blocked')
    await vi.waitFor(() => expect(harness.notifications).toHaveLength(1), { timeout: 4000 })
    expect(harness.typed).toEqual([])
    harness.declare('working')
    await shows({ status: 'running' }, 'running')
  }))

  it.concurrent('working ends a question whose answer no hook said', story(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.start())
    await say(cli.permit().slice(0))
    harness.declare('blocked')
    await shows({ now: { kind: 'asking' } }, 'blocked')
    harness.declare('working')
    await shows({ status: 'running', ask: null }, 'running')
  }))

  it.concurrent('leaves a turn alone that its hooks say goes on', story(agentId, async ({ harness, cli, say, shows }) => {
    await say(cli.start())
    harness.declare('done')
    await pause(300)
    harness.declare('working')
    await pause(DECLARED_MS + 500)
    await shows({ status: 'running' }, 'running')
    expect(harness.notifications).toEqual([])
  }))
})

it.concurrent('another program that declares itself says nothing about the agent', story('codex', async ({ harness, cli, say, shows }) => {
  await say(cli.start())
  harness.declare('done', 'make')
  await pause(DECLARED_MS + 500)
  await shows({ status: 'running' }, 'running')
}))

it.concurrent.each(['opencode', 'pi'] as AgentId[])('%s is told to stop, once, and gets the prompt when it did', (agentId) => story(agentId, async ({ harness, cli, say, shows }) => {
  await say(cli.start())
  await shows({ status: 'running' }, 'running')
  // A turn is interrupted once it is a moment old.
  await pause(1100)
  harness.sendNow('stop that')
  await vi.waitFor(() => expect(harness.did).toEqual(['interrupt']), { timeout: 5000 })
  await pause(1500)
  expect(harness.did).toEqual(['interrupt'])
  await say(cli.interrupt())
  await vi.waitFor(() => expect(harness.did).toEqual(['interrupt', 'prompt:stop that']), { timeout: 5000 })
  expect(harness.written).toEqual([])
})())
