// Longer stories of an agent chat, over the real runtime path like
// agentStates.test.ts: prompts that wait while much happens, work that runs on
// beside the turn, agents an agent started, and what a CLI says late, twice or
// not at all. The same story runs for every CLI that can tell it.

import { appendFileSync, mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { AGENTS, type AgentId } from '@services/agents/contract'
import { AGENT_WAIT_SETTLE_MS } from '@services/agents/runtime/settle'
import { agentCliPayloads } from '../../../test/agentCliPayloads'
import { createAgentChatHarness, STAND_IN_PID as PID } from '../../../test/agentChatHarness'

// Each waits for the runtime's own timers.
vi.setConfig({ testTimeout: 20_000 })

const context = async (agentId: AgentId, dir: string) => {
  const cli = agentCliPayloads(agentId, dir)
  const harness = await createAgentChatHarness(agentId, dir)
  const answers: Array<Promise<void>> = []
  let turns = 0
  const story = {
    dir,
    cli,
    harness,
    async say(payloads: object[], from?: { pid: number; agentId?: AgentId }) { for (const payload of payloads) await harness.post(payload, from) },
    shows: (expected: object, timeout = 6000) => vi.waitFor(() => expect(harness.chat()).toMatchObject(expected), { timeout }),
    steps: (chat = harness.chat()) => chat.items.flatMap((item) => item.kind === 'steps' ? item.steps : []),
    queue: () => harness.chat().queued.map(({ text }) => text),
    typedBecomes: (typed: string[], timeout = 6000) => vi.waitFor(() => expect(harness.typed).toEqual(typed), { timeout }),
    /** What the CLI does with each prompt typed into it. */
    onPrompt: (answer: (text: string) => Promise<void>) => harness.onPrompt((text) => { answers.push(answer(text)) }),
    async finishes(reply: string) {
      harness.reply(reply)
      await story.say(cli.end())
    },
  }
  // Unless a story says otherwise it takes each, as a turn of its own.
  story.onPrompt((text) => {
    harness.prompt(text)
    return story.say(cli.start(`typed-${++turns}`))
  })
  return { story, answered: () => Promise.all(answers) }
}

/** Runs a story in a chat of its own, so that stories run beside each other. */
const story = (agentId: AgentId, tell: (story: Awaited<ReturnType<typeof context>>['story']) => Promise<void>) => async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cate-agent-scenarios-'))
  const { story, answered } = await context(agentId, dir)
  try {
    await tell(story)
  } finally {
    await answered()
    await story.harness.dispose()
    rmSync(dir, { recursive: true, force: true })
  }
}

describe.each(AGENTS.map(({ id }) => id))('a chat with %s', (agentId) => {
  it.concurrent('sends queued prompts in order, one per turn, whatever the turns did', story(agentId, async ({ cli, harness, say, shows, queue, typedBecomes, finishes }) => {
    harness.prompt('go')
    await say(cli.start())
    harness.send('one')
    harness.send('two')
    harness.send('three')
    await say(cli.tool('a'))
    await say(cli.toolDone('a', { output: 'ok' }))
    await shows({ status: 'running' })
    expect(queue()).toEqual(['one', 'two', 'three'])
    expect(harness.typed).toEqual([])

    await finishes('Went.')
    await typedBecomes(['one'])
    await shows({ status: 'running', turn: { state: 'working' } })
    expect(queue()).toEqual(['two', 'three'])

    await say([...cli.permit(), ...cli.allowed()])
    await finishes('One.')
    await typedBecomes(['one', 'two'])
    await shows({ status: 'running', turn: { state: 'working' } })

    await say(cli.tool('b'))
    await say(cli.interrupt())
    await typedBecomes(['one', 'two', 'three'])
    await shows({ status: 'running', queued: [] })
    await finishes('Three.')
    await shows({ turn: null, now: null, canReceivePrompt: true, queued: [], failed: [] })
  }))

  it.concurrent('holds a queued prompt while it asks, and sends it after the answer and the end', story(agentId, async ({ cli, harness, say, shows, queue, typedBecomes, finishes }) => {
    await say(cli.start())
    await say(cli.permit())
    await shows({ now: { kind: 'asking', text: 'rm -rf build' }, canReceivePrompt: false })
    harness.send('next')
    await shows({ now: { kind: 'asking' } })
    expect(harness.typed).toEqual([])
    await say(cli.allowed())
    await shows({ now: { kind: 'thinking' } })
    expect(queue()).toEqual(['next'])
    await finishes('Removed.')
    await typedBecomes(['next'])
  }))

  it.concurrent('sends a queued prompt after a turn that failed', story(agentId, async ({ cli, harness, say, typedBecomes }) => {
    await say(cli.start())
    harness.send('try again')
    await say(cli.fail('Overloaded'))
    await typedBecomes(['try again'])
  }))

  it.concurrent('is not held up by another agent CLI it runs in a command, killed before it said it ended', story(agentId, async ({ dir, cli, harness, say, shows, steps, typedBecomes }) => {
    const other: AgentId = agentId === 'claude-code' ? 'codex' : 'claude-code'
    harness.present(PID, [[2, 'zsh'], [3, agentId === 'opencode' ? 'opencode' : agentId === 'claude-code' ? 'claude' : agentId], [4, 'sh']])
    await say(cli.start(), { pid: PID })
    await say(cli.tool('a', 'ask the others'), { pid: PID })
    harness.send('next')
    // One of its own kind, and one of another.
    await say(agentCliPayloads(agentId, dir, 'inner').start('inner-turn'), { pid: 4 })
    await say(agentCliPayloads(agentId, dir, 'inner').tool('x', 'inner work'), { pid: 4 })
    harness.present(PID, [[2, 'zsh'], [5, other === 'codex' ? 'codex' : 'claude'], [6, 'sh']])
    await say(agentCliPayloads(other, dir, 'other').start('other-turn'), { pid: 6, agentId: other })
    harness.present(PID)
    await shows({ status: 'running', now: { kind: 'tool', text: expect.stringMatching(/ask the others|Run a/) } })
    expect(steps().map(({ id }) => id)).toEqual(['a'])

    await say(cli.toolDone('a', { command: 'ask the others' }), { pid: PID })
    harness.reply('Asked.')
    await say(cli.end(), { pid: PID })
    await typedBecomes(['next'])
  }))

  it.concurrent('shows a command from its start to its end, with what it runs and what came of it', story(agentId, async ({ cli, harness, say, steps }) => {
    const script = 'npm test\nnpm run lint'
    await say(cli.start())
    await say(cli.tool('a', script))
    await vi.waitFor(() => expect(steps()).toMatchObject([{ id: 'a', state: 'running', tool: 'Bash', subject: 'npm test', detail: script }]), { timeout: 6000 })
    expect(steps()[0].endedAt).toBeUndefined()
    expect(harness.chat().now).toMatchObject({ kind: 'tool', since: steps()[0].at })
    await say(cli.toolDone('a', { command: script, output: '2 failed', exit: 1 }))
    // Codex's rollout alone says how it exited, a moment later.
    await vi.waitFor(() => expect(steps()).toMatchObject([{ id: 'a', state: 'failed', output: expect.stringContaining('2 failed'), endedAt: expect.any(String) }]), { timeout: 3000 })
    await say(cli.tool('b', 'true'))
    await say(cli.toolDone('b', { command: 'true', output: 'fine' }))
    await vi.waitFor(() => expect(steps()).toMatchObject([{ state: 'failed' }, { id: 'b', state: 'done', output: 'fine' }]), { timeout: 6000 })
  }))

  it.concurrent('leaves no step running once its process is gone', story(agentId, async ({ cli, harness, say, shows, steps }) => {
    harness.present(PID)
    await say(cli.start(), { pid: PID })
    await say(cli.tool('a'), { pid: PID })
    await vi.waitFor(() => expect(steps()).toMatchObject([{ state: 'running' }]), { timeout: 6000 })
    harness.gone()
    await shows({ status: 'finished', turn: null, now: null })
    expect(steps()).toMatchObject([{ state: 'stopped' }])
  }))

  it.concurrent('keeps what an agent it started does in that agent\'s own chat', story(agentId, async ({ cli, harness, say, shows, steps, finishes }) => {
    const { subagent } = cli
    await say(cli.start())
    await say(subagent.start())
    harness.subagents.push({ id: subagent.id, title: 'Look around', startedAt: new Date().toISOString(), finished: false })
    const own = harness.openSubagent(subagent.id)
    await say(subagent.tool('deep'))
    await vi.waitFor(() => expect(own()).toMatchObject({ status: 'running', now: { kind: 'tool', text: 'Bash · sleep 12'.replace('sleep 12', agentId === 'claude-code' || agentId === 'opencode' ? 'Run deep' : 'sleep 12') } }), { timeout: 4000 })
    expect(steps(own())).toMatchObject([{ id: 'deep', state: 'running' }])
    // The agent's own row stands for the call that started it.
    expect(steps().map(({ id }) => id)).toEqual([])
    // The row it opens from says it too.
    await vi.waitFor(() => expect(harness.chat().items.find(({ kind }) => kind === 'subagents')).toMatchObject({ subagents: [{ finished: false, doing: 'Bash · sleep 12' }] }), { timeout: 4000 })

    await say(subagent.toolDone('deep', 'Found it'))
    await vi.waitFor(() => expect(own()).toMatchObject({ now: { kind: 'thinking' } }), { timeout: 4000 })
    expect(steps(own())).toMatchObject([{ id: 'deep', state: 'done', output: 'Found it' }])
    harness.subagents[0] = { ...harness.subagents[0], finished: true }
    await say(subagent.end())
    await vi.waitFor(() => expect(own()).toMatchObject({ status: 'finished', turn: null, now: null }), { timeout: 4000 })
    await finishes('Looked.')
    await shows({ turn: null, now: null, canReceivePrompt: true })
    expect(steps()).toEqual([])
  }))
})

/** Longer than a wait must last to reach the person. */
const waitTime = () => new Promise((resolve) => setTimeout(resolve, AGENT_WAIT_SETTLE_MS + 700))
const NEEDS_INPUT = [{ kind: 'agent.needsInput' }]
const replied = (running: string) => ({ kind: 'agent.needsInput', title: expect.stringContaining('has replied'), body: expect.stringContaining(running) })

describe.each(AGENTS.map(({ id }) => id))('when %s needs attention', (agentId) => {
  it.concurrent('does so once its turn is over and nothing runs', story(agentId, async ({ cli, harness, say, finishes }) => {
    await say(cli.start())
    await finishes('Done.')
    await vi.waitFor(() => expect(harness.notifications).toMatchObject(NEEDS_INPUT), { timeout: 5000 })
    expect(harness.phase()).toBe('attention')
  }))

  it.skipIf(agentId === 'opencode' || agentId === 'pi').concurrent('is told of the reply at once while a command it left runs on', story(agentId, async ({ cli, harness, say }) => {
    await say(cli.start())
    await say(cli.background!.leave('build', 'npm run build'))
    harness.reply('Building.')
    await say(cli.background!.end('build', 'npm run build'))
    await vi.waitFor(() => expect(harness.notifications).toMatchObject([replied('1 command is still running.')]), { timeout: 5000 })
    expect(harness.phase()).toBe('running')
    harness.reply('Built.')
    await say(cli.background!.done('build'))
    await waitTime()
    expect(harness.phase()).toBe('attention')
    // Claude Code says that it ended in a turn of its own, whose reply is told
    // too; the end of the command alone says nothing.
    expect(harness.notifications).toHaveLength(agentId === 'claude-code' ? 2 : 1)
  }))

  // Pi runs the agents it starts inside its turn.
  it.skipIf(agentId === 'pi').concurrent('is told of the reply at once while an agent it started works on, and not again when that ends', story(agentId, async ({ cli, harness, say, finishes }) => {
    await say(cli.start())
    await say(cli.subagent.start())
    harness.subagents.push({ id: cli.subagent.id, title: 'Look around', startedAt: new Date().toISOString(), finished: false })
    await finishes('Started one.')
    await vi.waitFor(() => expect(harness.notifications).toMatchObject([replied('1 agent is still running.')]), { timeout: 5000 })
    expect(harness.phase()).toBe('running')
    harness.subagents[0] = { ...harness.subagents[0], finished: true }
    await say(cli.subagent.end())
    await waitTime()
    expect(harness.phase()).toBe('attention')
    expect(harness.notifications).toHaveLength(1)
  }))
})

it.concurrent('pi needs attention after a turn whose agent was cut off', story('pi', async ({ cli, harness, say, finishes }) => {
  await say(cli.start())
  await say(cli.subagent.start())
  harness.subagents.push({ id: cli.subagent.id, title: 'Look around', startedAt: new Date().toISOString(), finished: false })
  await finishes('Stopped.')
  await vi.waitFor(() => expect(harness.notifications).toMatchObject(NEEDS_INPUT), { timeout: 5000 })
  expect(harness.phase()).toBe('attention')
}))

describe.each(['claude-code', 'codex'] as const)('what %s leaves running', (agentId) => {
  it.concurrent('says that a command runs on after the turn, takes prompts meanwhile, and says when it ended', story(agentId, async ({ cli, harness, say, shows, steps, typedBecomes }) => {
    const background = cli.background!
    harness.prompt('go')
    await say(cli.start())
    await say(background.leave('build', 'npm run build'))
    harness.reply('Building.')
    await say(background.end('build', 'npm run build'))
    await shows({ turn: null, canReceivePrompt: true, now: { kind: 'background', text: expect.stringMatching(/^Running in background · (npm run build|Run build)$/), since: expect.any(String) } })
    expect(steps()).toMatchObject([{ id: 'build', state: 'running', background: true }])

    harness.send('meanwhile')
    await typedBecomes(['meanwhile'])
    await shows({ now: { kind: 'thinking' } })
    harness.reply('Sure.')
    await say(background.end('build', 'npm run build'))
    await shows({ turn: null, now: { kind: 'background' } })

    harness.reply('Built.')
    await say(background.done('build'))
    await shows({ turn: null, now: null, canReceivePrompt: true })
    expect(steps()).toMatchObject([{ id: 'build', state: 'done', background: true, output: expect.any(String) }])
  }))

  it.concurrent('stops showing a command as running when the agent quits', story(agentId, async ({ cli, harness, say, shows, steps }) => {
    harness.present(PID)
    await say(cli.start(), { pid: PID })
    await say(cli.background!.leave('serve', 'npm run dev'), { pid: PID })
    harness.reply('Serving.')
    await say(cli.background!.end('serve', 'npm run dev'), { pid: PID })
    await shows({ now: { kind: 'background' } })
    harness.gone()
    await shows({ status: 'finished', now: null })
    expect(steps()).toMatchObject([{ state: 'stopped' }])
  }))

  it.concurrent('says that an agent works on after the turn, until it ended', story(agentId, async ({ cli, harness, say, shows, finishes }) => {
    await say(cli.start())
    await say(cli.subagent.start())
    harness.subagents.push({ id: 'sub-1', title: 'Look around', startedAt: new Date().toISOString(), finished: false })
    await finishes('Started one.')
    await shows({ turn: null, canReceivePrompt: true, now: { kind: 'background', text: 'Agent working · Look around' } })
    harness.subagents[0] = { ...harness.subagents[0], finished: true }
    await say(cli.subagent.end())
    await shows({ now: null })
  }))

  it.concurrent('sends what waits although a tool\'s end arrives after the interrupt', story(agentId, async ({ cli, harness, say, shows, typedBecomes }) => {
    await say(cli.start())
    await say(cli.tool('a'))
    await say(cli.interrupt())
    await say(cli.toolDone('a'))
    await shows({ turn: null, canReceivePrompt: true })
    harness.send('next')
    await typedBecomes(['next'])
  }))
})

describe('codex', () => {
  it.concurrent('says that a command runs on after an interrupt until it ended', story('codex', async ({ cli, harness, say, shows, steps }) => {
    await say(cli.start())
    await say(cli.background!.leave('build', 'npm run build'))
    await say(cli.interrupt())
    await shows({ turn: null, now: { kind: 'interrupted', text: expect.stringContaining('Running in background') } })
    expect(steps()).toMatchObject([{ state: 'running', background: true }])
    await say(cli.background!.done('build'))
    await shows({ turn: null, now: { kind: 'interrupted', text: 'Interrupted' }, canReceivePrompt: true })
    expect(steps()).toMatchObject([{ state: 'done' }])
    expect(harness.phase()).toBe('attention')
  }))
})

describe('claude', () => {
  const agentId = 'claude-code'
  const hook = (name: string, extra: object = {}) => ({ hook_event_name: name, session_id: 's', ...extra })
  /** Typed while a turn runs: Claude holds it. */
  const holds = (prompt: string) => hook('UserPromptSubmit', { prompt })

  it.concurrent('works on with a prompt it held, and ends with that one', story(agentId, async ({ cli, harness, say, shows, queue, typedBecomes, finishes }) => {
    await say(cli.start('t1'))
    await say([holds('go')])
    await finishes('First.')
    await say(cli.start('t2'))
    await shows({ status: 'running', turn: { state: 'working' }, canReceivePrompt: false })
    // One from the chat waits for it like for any turn.
    harness.send('from the chat')
    await waitTime()
    expect(harness.chat()).toMatchObject({ status: 'running' })
    expect(queue()).toEqual(['from the chat'])
    expect(harness.notifications).toEqual([])
    await finishes('Second.')
    await typedBecomes(['from the chat'])
  }))

  it.concurrent('works on when an interrupt lets a held prompt go', story(agentId, async ({ cli, say, shows, steps, finishes }) => {
    await say(cli.start('t1'))
    await say(cli.tool('a'))
    await say([holds('go')])
    await say(cli.interrupt())
    await say(cli.start('t2'))
    await shows({ status: 'running', now: { kind: 'thinking' }, canReceivePrompt: false })
    expect(steps()).toMatchObject([{ state: 'stopped' }])
    await finishes('Answered.')
    await shows({ turn: null, now: null, canReceivePrompt: true })
  }))

  it.concurrent('does not take the late end of a turn for that of the turn that followed it', story(agentId, async ({ cli, say, shows }) => {
    await say(cli.start('t1'))
    const late = cli.interrupt()
    await say(cli.start('t2'))
    await say(late)
    await waitTime()
    await shows({ status: 'running', now: { kind: 'thinking' } })
    await say(cli.interrupt())
    await shows({ status: 'waitingForInput', now: { kind: 'interrupted' }, canReceivePrompt: true })
  }))

  /** Claude prepares a summary ahead of time, in a turn and while it idles, and
   *  says only that it begins; it uses it at a later prompt, or never. */
  const prepares = { hook_event_name: 'PreCompact', trigger: 'auto', session_id: 's' }

  it.concurrent('takes prompts while Claude summarizes an idle conversation ahead of time', story(agentId, async ({ cli, harness, say, shows, typedBecomes, finishes }) => {
    await say(cli.start('t1'))
    await finishes('Done.')
    await say([prepares])
    await waitTime()
    await shows({ status: 'waitingForInput', turn: null, now: null, canReceivePrompt: true })
    harness.send('next')
    await typedBecomes(['next'])
  }))

  it.concurrent('says what the turn does while Claude summarizes ahead of time', story(agentId, async ({ cli, say, shows, finishes }) => {
    await say(cli.start('t1'))
    await say([prepares])
    await shows({ status: 'running', now: { kind: 'thinking' } })
    await say(cli.tool('a'))
    await shows({ now: { kind: 'tool' } })
    await say(cli.toolDone('a'))
    await finishes('Done.')
    await shows({ turn: null, now: null, canReceivePrompt: true })
  }))

  const agent = { agent_id: 'sub-1', agent_type: 'general-purpose' }
  const write = { tool_name: 'Bash', tool_use_id: 'w', tool_input: { command: 'touch made' } }

  it.concurrent('asks for an agent that works on after the turn, and is at its prompt again once answered', story(agentId, async ({ cli, harness, say, shows, finishes }) => {
    await say(cli.start('t1'))
    await say(cli.subagent.start())
    harness.subagents.push({ id: 'sub-1', title: 'Look around', startedAt: new Date().toISOString(), finished: false })
    await finishes('Started one.')
    await say([hook('PreToolUse', { ...agent, ...write }), hook('Ask', { ...agent, ...write, ask_id: 'w' })])
    await shows({ status: 'waitingForInput', canReceivePrompt: false, now: { kind: 'asking', text: 'touch made' } })
    await vi.waitFor(() => expect(harness.notifications.at(-1)).toMatchObject({ kind: 'agent.needsPermission', body: 'touch made' }), { timeout: 5000 })
    const told = harness.notifications.length
    expect(harness.phase()).toBe('blocked')
    await say([hook('AskEnd', { ...agent, ask_id: 'w' })])
    await shows({ turn: null, status: 'waitingForInput', canReceivePrompt: true, now: { kind: 'background' } })
    expect(harness.phase()).toBe('running')
    harness.subagents[0] = { ...harness.subagents[0], finished: true }
    await say(cli.subagent.end())
    await waitTime()
    expect(harness.notifications).toHaveLength(told)
  }))

  it.concurrent('does not take the turn a background command starts for the prompt it was sent', story(agentId, async ({ cli, harness, say, shows, typedBecomes, onPrompt }) => {
    await say(cli.start())
    await say(cli.background!.leave('build', 'npm run build'))
    harness.reply('Building.')
    await say(cli.background!.end('build', 'npm run build'))
    await shows({ canReceivePrompt: true })
    let taken = async () => {}
    // The command ends just as the prompt is typed.
    onPrompt(async () => {
      await say(cli.background!.done('build').slice(0, 2))
      taken = () => say(cli.start('mine'))
    })
    harness.send('mine')
    await typedBecomes(['mine'])
    await shows({ status: 'running' })
    expect(harness.chat().items.at(-1)).toMatchObject({ kind: 'prompt', text: 'mine', sent: false })
    await taken()
    harness.prompt('mine')
    await vi.waitFor(() => expect(harness.chat().items.at(-1)).toMatchObject({ kind: 'prompt', text: 'mine', sent: true }), { timeout: 6000 })
    expect(harness.chat().failed).toEqual([])
  }))

  it.concurrent('works on in a turn a stop hook of the person\'s sent it back to', story(agentId, async ({ cli, say, shows, finishes }) => {
    await say(cli.start('t1'))
    await say(cli.end())
    await say(cli.tool('again'))
    await shows({ status: 'running', now: { kind: 'tool' } })
    await say(cli.toolDone('again'))
    await finishes('Now done.')
    await shows({ turn: null, now: null, canReceivePrompt: true })
  }))
})
