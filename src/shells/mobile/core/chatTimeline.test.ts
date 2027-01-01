import { describe, expect, it, vi } from 'vitest'
import type { AgentConversation, AgentConversationMessage, AgentPrompt, AgentStatus, AgentStep } from '@services/agents/contract'
import { PROMPT_NOT_TAKEN } from '@services/agents/contract'
import { createChatTimeline } from './chatTimeline'

const at = (second: number) => new Date(Date.UTC(2026, 0, 1, 0, 0, second)).toISOString()
const user = (text: string, second: number): AgentConversationMessage => ({ role: 'user', text, createdAt: at(second) })
const reply = (text: string, second: number): AgentConversationMessage => ({ role: 'assistant', text, createdAt: at(second) })
const step = (tool: string, second: number): AgentStep => ({ id: `${tool}${second}`, state: 'done', tool, at: at(second) })
const prompt = (id: string, text: string, state: AgentPrompt['state'], attachments: string[] = []): AgentPrompt => ({ id, text, attachments, state })

function chat(status: AgentStatus | null, messages: AgentConversationMessage[], extra: Partial<AgentConversation> = {}): AgentConversation {
  return { generation: 0, status, canReceivePrompt: status === 'waitingForInput', messages, steps: [], stepsSince: at(0), prompts: [], ...extra }
}

describe('chat timeline', () => {
  it('only reads text for rendered messages while keeping older steps in their place', () => {
    const timeline = createChatTimeline()
    const olderText = vi.fn(() => 'Earlier prompt')
    const older: AgentConversationMessage = { role: 'user', createdAt: at(1), get text() { return olderText() } }
    const steps = [step('Read', 3)]
    const visible = timeline.update(chat('waitingForInput', [older, reply('Earlier answer', 4), user('Next', 5)], { steps }), 2)
    expect(visible.items.map((item) => item.id)).toEqual(['m2'])
    expect(olderText).not.toHaveBeenCalled()

    const delayed = [older, reply('Read late', 2), reply('Earlier answer', 4), user('Next', 5)]
    const paged = timeline.update(chat('waitingForInput', delayed, { steps }))
    expect(paged.items.map((item) => item.id)).toEqual(['m0', 'm1', 's2', 'm2', 'm3'])
    expect(olderText).toHaveBeenCalledOnce()
  })

  it('drops a held prompt when an empty conversation is replaced by another empty one', () => {
    const timeline = createChatTimeline()
    timeline.update(chat('waitingForInput', [], { prompts: [prompt('a', 'old pending prompt', 'sending')] }))
    expect(timeline.update(chat('waitingForInput', [], { generation: 1 }))).toMatchObject({ items: [], turn: null })
  })

  it('drops a completed /clear prompt and the old chat without waiting for a new message', () => {
    const timeline = createChatTimeline()
    const history = [user('hi', 1), reply('Hello.', 2)]
    timeline.update(chat('waitingForInput', history, { prompts: [prompt('a', '/clear', 'sending')] }))
    expect(timeline.update(chat('waitingForInput', history))).toMatchObject({ turn: null })
    expect(timeline.update(chat('waitingForInput', []))).toMatchObject({ items: [], turn: null })
    // A command sent into an already empty session also starts no turn.
    timeline.update(chat('waitingForInput', [], { prompts: [prompt('b', '/clear', 'sending')] }))
    expect(timeline.update(chat('waitingForInput', []))).toMatchObject({ items: [], turn: null })
  })

  it('shows subagents in the turn they started in, and images under a reply instead of their Markdown', () => {
    const subagent = (id: string, second: number) => ({ id, title: id, startedAt: at(second), finished: true })
    const items = createChatTimeline().update(chat('waitingForInput', [
      user('go', 1),
      { ...reply('Done.\n\n![shot](out/a.png)', 5), files: ['/repo/out/a.png'] },
      reply('See ![web](https://x.test/a.png)', 6),
    ], { subagents: [subagent('one', 2), subagent('two', 3), subagent('late', 9)] })).items
    expect(items).toEqual([
      { kind: 'prompt', id: 'm0', text: 'go', sent: true },
      { kind: 'subagents', id: 'a1', subagents: [subagent('one', 2), subagent('two', 3)] },
      { kind: 'reply', id: 'm1', text: 'Done.', createdAt: at(5), files: ['/repo/out/a.png'] },
      { kind: 'reply', id: 'm2', text: 'See ![web](https://x.test/a.png)', createdAt: at(6) },
      { kind: 'subagents', id: 'a3', subagents: [subagent('late', 9)] },
    ])
  })

  it('keeps reply timestamps so delayed history is not animated as new output', () => {
    const timeline = createChatTimeline()
    timeline.update(chat('notRunning', []))
    expect(timeline.update(chat('waitingForInput', [user('earlier prompt', 1), reply('earlier reply', 2)])).items)
      .toContainEqual({ kind: 'reply', id: 'm1', text: 'earlier reply', createdAt: at(2) })
  })

  it('is not loaded before the conversation was read, and a new agent\'s first prompt opens its turn', () => {
    expect(createChatTimeline().update(null)).toMatchObject({ loaded: false, turn: null, items: [], queued: [], failed: [] })
    const timeline = createChatTimeline('go')
    expect(timeline.update(null)).toMatchObject({
      loaded: false, turn: { state: 'starting' }, items: [{ kind: 'prompt', id: 'm0', text: 'go', sent: false }],
    })
    // Until the conversation has a prompt of the person's, whatever its text.
    expect(timeline.update(chat('running', [])).items).toEqual([{ kind: 'prompt', id: 'm0', text: 'go', sent: false }])
    expect(timeline.update(chat('running', [user('[Image #1] go', 1)])).items).toEqual([{ kind: 'prompt', id: 'm0', text: '[Image #1] go', sent: true }])
  })

  it('shows a new agent\'s first prompt once, from waiting for the agent to its turn', () => {
    const timeline = createChatTimeline('go')
    const waiting = { items: [{ kind: 'prompt', id: 'm0', text: 'go', sent: false }], queued: [], failed: [] }
    // The runtime holds it until the CLI is up; a second one waits behind it.
    expect(timeline.update(chat('notRunning', [], { prompts: [prompt('a', 'go', 'queued')] }))).toMatchObject({ ...waiting, turn: { state: 'starting' } })
    expect(timeline.update(chat('notRunning', [], { prompts: [prompt('a', 'go', 'queued'), prompt('b', 'go', 'queued')] })))
      .toMatchObject({ ...waiting, queued: [{ id: 'b', text: 'go' }] })
    expect(timeline.update(chat('waitingForInput', [], { prompts: [prompt('a', 'go', 'sending')] }))).toMatchObject(waiting)
    // Refused untyped, it waits again.
    expect(timeline.update(chat('waitingForInput', [], { prompts: [prompt('a', 'go', 'queued')] }))).toMatchObject(waiting)
    timeline.update(chat('waitingForInput', [], { prompts: [prompt('a', 'go', 'sending')] }))
    expect(timeline.update(chat('running', []))).toMatchObject(waiting)
    expect(timeline.update(chat('running', [user('go', 1)])).items).toEqual([{ kind: 'prompt', id: 'm0', text: 'go', sent: true }])
  })

  it('shows a new agent\'s first prompt only as failed when it was not taken, and not at all once taken back', () => {
    const failed = createChatTimeline('go')
    failed.update(chat('waitingForInput', [], { prompts: [prompt('a', 'go', 'sending')] }))
    expect(failed.update(chat('waitingForInput', [], { prompts: [prompt('a', 'go', 'failed')] }))).toMatchObject({ items: [], turn: null, failed: [{ id: 'a' }] })
    const withdrawn = createChatTimeline('go')
    withdrawn.update(chat('notRunning', [], { prompts: [prompt('a', 'go', 'queued')] }))
    expect(withdrawn.update(chat('waitingForInput', []))).toMatchObject({ items: [], turn: null, queued: [] })
  })

  it('keeps a prompt being sent under one id and its turn open from sending to the reply', () => {
    const timeline = createChatTimeline()
    const history = [user('hi', 1), reply('Hello.', 2)]
    timeline.update(chat('waitingForInput', history))
    const sending = timeline.update(chat('waitingForInput', history, { prompts: [prompt('a', 'fix it', 'sending')] }))
    expect(sending.items.at(-1)).toEqual({ kind: 'prompt', id: 'm2', text: 'fix it', sent: false })
    expect(sending.turn).toEqual({ state: 'sending' })

    // Taken: the runtime let go of it before the store shows it; it stays.
    expect(timeline.update(chat('running', history)).items.at(-1)).toEqual({ kind: 'prompt', id: 'm2', text: 'fix it', sent: false })

    // The store shows it, as the agent wrote it: the same item, sent.
    const shown = timeline.update(chat('running', [...history, user('[Image #1] fix it', 3)]))
    expect(shown.items.at(-1)).toEqual({ kind: 'prompt', id: 'm2', text: '[Image #1] fix it', sent: true })
    expect(shown.turn).toEqual({ state: 'working' })

    const done = timeline.update(chat('waitingForInput', [...history, user('fix it', 3), reply('Fixed.', 9)]))
    expect(done.turn).toBeNull()
    expect(done.items.map((item) => item.id)).toEqual(['m0', 'm1', 'm2', 'm3'])
  })

  it('keeps showing a taken prompt until the conversation has a new message, however long it takes', () => {
    const timeline = createChatTimeline()
    timeline.update(chat('waitingForInput', [], { prompts: [prompt('a', 'go', 'sending')] }))
    for (let i = 0; i < 3; i++) {
      expect(timeline.update(chat('waitingForInput', [])).items).toEqual([{ kind: 'prompt', id: 'm0', text: 'go', sent: false }])
    }
    expect(timeline.update(chat('waitingForInput', [user('go', 1)])).items).toEqual([{ kind: 'prompt', id: 'm0', text: 'go', sent: true }])
  })

  it('keeps showing a taken prompt when only the reply before it is read late', () => {
    const timeline = createChatTimeline()
    const before = [user('one', 1)]
    timeline.update(chat('waitingForInput', before, { prompts: [prompt('b', 'two', 'sending')] }))
    const late = [...before, reply('First answer.', 2)]
    for (const status of ['running', 'waitingForInput'] as const) {
      const now = timeline.update(chat(status, late))
      expect(now.items.at(-1)).toEqual({ kind: 'prompt', id: 'm2', text: 'two', sent: false })
      expect(now.turn).not.toBeNull()
    }
    const shown = timeline.update(chat('waitingForInput', [...late, user('two', 3), reply('Second answer.', 4)]))
    expect(shown.items.map((item) => item.id)).toEqual(['m0', 'm1', 'm2', 'm3'])
    expect(shown.turn).toBeNull()
  })

  it('keeps showing a prompt being sent when the one before it is read late', () => {
    const timeline = createChatTimeline()
    const history = [user('go', 1), reply('Done.', 2)]
    timeline.update(chat('waitingForInput', history, { prompts: [prompt('a', 'first', 'sending'), prompt('b', 'second', 'queued')] }))
    timeline.update(chat('waitingForInput', history, { prompts: [prompt('b', 'second', 'sending')] }))
    timeline.update(chat('waitingForInput', history))
    const late = [...history, user('first', 3), reply('One.', 4)]
    expect(timeline.update(chat('waitingForInput', late))).toMatchObject({
      turn: { state: 'sending' },
      items: [{ text: 'go' }, { text: 'Done.' }, { text: 'first', sent: true }, { text: 'One.' }, { text: 'second', sent: false }],
    })
    expect(timeline.update(chat('waitingForInput', [...late, user('second', 5)]))).toMatchObject({ turn: null })
  })

  it('keeps every taken prompt until its own message, when quick turns are read late', () => {
    const timeline = createChatTimeline()
    const sent = (text: string) => ({ kind: 'prompt', text, sent: true })
    const waiting = (text: string) => ({ kind: 'prompt', text, sent: false })
    const start = [user('go', 1), reply('Ok.', 2)]
    timeline.update(chat('waitingForInput', start, { prompts: [prompt('a', 'one', 'sending'), prompt('b', 'two', 'queued')] }))
    // The first turn is over before the store shows its prompt.
    const both = timeline.update(chat('waitingForInput', start, { prompts: [prompt('b', 'two', 'sending')] }))
    expect(both.items.slice(2)).toMatchObject([waiting('one'), waiting('two')])
    expect(new Set(both.items.map((item) => item.id)).size).toBe(4)
    const first = timeline.update(chat('waitingForInput', [...start, user('one ', 3)]))
    expect(first.items.slice(2)).toMatchObject([sent('one '), waiting('two')])
    expect(first.turn).not.toBeNull()
    const done = timeline.update(chat('waitingForInput', [...start, user('one ', 3), reply('1', 4), user('two', 5), reply('2', 6)]))
    expect(done.items.map((item) => item.kind)).toEqual(['prompt', 'reply', 'prompt', 'reply', 'prompt', 'reply'])
    expect(done.turn).toBeNull()
  })

  it('shows a prompt once when the conversation has it before the runtime lets go of it', () => {
    const timeline = createChatTimeline()
    const sending = { prompts: [prompt('a', 'go', 'sending')] }
    timeline.update(chat('waitingForInput', [], sending))
    const during = timeline.update(chat('waitingForInput', [user('go', 1)], sending))
    expect(during.items).toMatchObject([{ id: 'm0', text: 'go', sent: true }])
    expect(during.turn).toEqual({ state: 'sending' })
    expect(timeline.update(chat('waitingForInput', [user('go', 1), reply('Ok.', 2)]))).toMatchObject({ turn: null, items: [{ id: 'm0' }, { id: 'm1' }] })
  })

  it('lets go of a prompt the CLI never recorded once a later one shows', () => {
    const timeline = createChatTimeline()
    timeline.update(chat('waitingForInput', [], { prompts: [prompt('a', 'cancelled', 'sending')] }))
    timeline.update(chat('waitingForInput', [], { prompts: [prompt('b', 'next', 'sending')] }))
    expect(timeline.update(chat('running', [user('next', 3)])).items).toMatchObject([{ text: 'next', sent: true }])
    // Recorded in other words than it was sent.
    timeline.update(chat('waitingForInput', [user('next', 3)], { prompts: [prompt('c', 'look', 'sending')] }))
    expect(timeline.update(chat('running', [user('next', 3), user('look [Image #1]', 4)])).items).toHaveLength(2)
  })

  it('shows prompts not taken as failed, and the queued ones in order, as the runtime keeps them', () => {
    const timeline = createChatTimeline()
    timeline.update(chat('waitingForInput', [], { prompts: [prompt('a', 'go', 'sending')] }))
    const failed = timeline.update(chat('waitingForInput', [], {
      prompts: [prompt('a', 'go', 'failed'), prompt('b', '', 'queued', ['/data/photo.jpg']), prompt('c', 'then', 'queued')],
    }))
    expect(failed.items).toEqual([])
    expect(failed.turn).toBeNull()
    expect(failed.failed).toEqual([{ id: 'a', text: 'go', message: PROMPT_NOT_TAKEN }])
    expect(failed.queued).toEqual([{ id: 'b', text: 'See the attached files.' }, { id: 'c', text: 'then' }])
  })

  it('shows the running turn\'s steps at its end, and the running tool as what the agent does', () => {
    const timeline = createChatTimeline()
    const view = timeline.update(chat('running', [user('go', 1)], { steps: [step('Read', 2), step('Bash', 3)] }))
    expect(view.items).toEqual([
      { kind: 'prompt', id: 'm0', text: 'go', sent: true },
      { kind: 'steps', id: 's1', steps: [step('Read', 2), step('Bash', 3)], ghost: false },
    ])
    // Steps are what it did: what it does now is the runtime's to say.
    expect(view).toMatchObject({ turn: { state: 'working' }, now: { kind: 'thinking' } })
    const activity = { kind: 'tool' as const, tool: 'Bash', subject: 'npm test' }
    expect(timeline.update(chat('running', [user('go', 1)], { activity })).now).toEqual({ kind: 'tool', text: 'Bash · npm test' })
    // How a turn ended shows between turns only, and not once a prompt is on its way.
    const interrupted = { kind: 'interrupted' as const }
    expect(timeline.update(chat('running', [user('go', 1)], { activity: interrupted })).now).toEqual({ kind: 'thinking', text: 'Thinking' })
    expect(timeline.update(chat('waitingForInput', [user('go', 1)], { activity: interrupted })).now).toEqual({ kind: 'interrupted', text: 'Interrupted' })
    expect(timeline.update(chat('waitingForInput', [user('go', 1)], { activity: interrupted, prompts: [prompt('b', 'on', 'sending')] })))
      .toMatchObject({ turn: { state: 'sending' }, now: { kind: 'sending' } })
  })

  it('shows a step under its prompt, also when the CLI records the prompt after the step', () => {
    const timeline = createChatTimeline()
    const ran = step('Bash', 2)
    const kinds = (messages: AgentConversationMessage[], steps: AgentStep[]) => timeline.update(chat('running', messages, { steps })).items.map(({ kind }) => kind)
    expect(kinds([], [ran])).toEqual(['steps'])
    expect(kinds([user('one', 1)], [ran])).toEqual(['prompt', 'steps'])
    const again = step('Read', 6)
    kinds([user('one', 1), reply('done', 3)], [ran, again])
    expect(kinds([user('one', 1), reply('done', 3), user('two', 5)], [ran, again])).toEqual(['prompt', 'steps', 'reply', 'prompt', 'steps'])
  })

  it('says what runs beside the turn, how many, and what more a turn runs', () => {
    const now = (status: AgentStatus, extra: Partial<AgentConversation>) => createChatTimeline().update(chat(status, [user('go', 1)], extra)).now
    const work = (id: string, kind: 'command' | 'agent') => ({ id, kind, title: id, startedAt: at(2) })
    expect(now('waitingForInput', { background: [work('build', 'command')] })).toEqual({ kind: 'background', text: 'Running in background · build', since: at(2) })
    expect(now('waitingForInput', { background: [work('a', 'agent'), work('b', 'agent'), work('c', 'command')] })?.text).toBe('2 agents and 1 command running in background')
    expect(now('waitingForInput', { background: [work('a', 'agent')], activity: { kind: 'asking', message: 'rm -rf build' } })).toEqual({ kind: 'asking', text: 'rm -rf build' })
    expect(now('waitingForInput', { background: [work('a', 'agent')], activity: { kind: 'interrupted' } })?.text).toBe('Interrupted. Agent working · a')
    const running = (id: string, second: number): AgentStep => ({ id, state: 'running', tool: 'Bash', subject: id, description: `Do ${id}`, at: at(second) })
    expect(now('running', { steps: [running('one', 2), running('two', 3)], activity: { kind: 'tool', tool: 'Bash', subject: 'two' } }))
      .toEqual({ kind: 'tool', text: 'Bash · Do two (+1)', since: at(3) })
  })

  it('shows an agent it started between the steps before and after it', () => {
    const subagent = (id: string, second: number) => ({ id, title: id, startedAt: at(second), finished: false })
    const items = createChatTimeline().update(chat('running', [user('go', 1)], { steps: [step('Read', 2), step('Bash', 5)], subagents: [subagent('two', 6), subagent('one', 3)] })).items
    expect(items.map((item) => item.id)).toEqual(['m0', 's1', 'a1', 's1.1', 'a1.1'])
    expect(items.slice(1)).toMatchObject([{ steps: [{ tool: 'Read' }] }, { subagents: [{ id: 'one' }] }, { steps: [{ tool: 'Bash' }] }, { subagents: [{ id: 'two' }] }])
  })

  it('shows no tools that are the agent\'s own business, neither as steps nor as what it does now', () => {
    const steps = [step('ToolSearch', 2), step('Bash', 3), step('mcp__mail__list', 4), { ...step('mcp__draw__make', 5), file: '/tmp/a.png' }]
    const items = createChatTimeline().update(chat('waitingForInput', [user('go', 1), reply('Done.', 9)], { steps })).items
    expect(items).toMatchObject([{ kind: 'prompt' }, { kind: 'steps', steps: [{ tool: 'Bash' }, { tool: 'mcp__draw__make' }] }, { kind: 'reply' }])
    expect(createChatTimeline().update(chat('waitingForInput', [user('go', 1), reply('Done.', 9)], { steps: [step('ToolSearch', 2)] })).items.map(({ kind }) => kind)).toEqual(['prompt', 'reply'])
    const running = (tool: string, second: number, subject = 'x'): AgentStep => ({ id: `${second}`, tool, subject, state: 'running', at: at(second) })
    const now = (tool: string, steps: AgentStep[]) => createChatTimeline().update(chat('running', [user('go', 1)], { steps, activity: { kind: 'tool', tool, subject: 'x' } })).now
    expect(now('ToolSearch', [running('ToolSearch', 2)])).toEqual({ kind: 'thinking', text: 'Thinking' })
    expect(now('ToolSearch', [running('Bash', 2, 'make'), running('ToolSearch', 3)])).toMatchObject({ kind: 'tool', text: 'Bash · make' })
    expect(now('Agent', [running('Agent', 2)])).toMatchObject({ kind: 'tool', text: 'Agent · x' })
  })

  it('puts a message read late before the steps that came after it, as a chat opened anew does', () => {
    const timeline = createChatTimeline()
    const steps = [step('Read', 2), step('Bash', 4)]
    timeline.update(chat('running', [user('go', 1)], { steps }))
    // Written at 3, between the steps, read only now.
    const read = chat('running', [user('go', 1), reply('Looking.', 3)], { steps: [...steps, step('Edit', 5)] })
    const late = timeline.update(read)
    expect(late.items.map((item) => item.id)).toEqual(['m0', 's1', 'm1', 's2'])
    expect(late.items[1]).toMatchObject({ steps: [step('Read', 2)] })
    expect(late.items[3]).toMatchObject({ steps: [step('Bash', 4), step('Edit', 5)] })
    expect(createChatTimeline().update(read).items).toEqual(late.items)
  })

  it('shows a ghost where steps ran before the runtime kept them', () => {
    const timeline = createChatTimeline()
    const conversation = chat('waitingForInput', [user('go', 1), reply('Done.', 30)], { stepsSince: at(200) })
    expect(timeline.update(conversation).items[1])
      .toEqual({ kind: 'steps', id: 's1', steps: [], ghost: true })
  })
})
