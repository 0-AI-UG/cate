import { describe, expect, it, vi } from 'vitest'
import type { AgentConversation, AgentConversationMessage, AgentPrompt, AgentStatus, AgentStep } from '@services/agents/contract'
import { PROMPT_NOT_TAKEN } from '@services/agents/contract'
import { createChatTimeline } from './chatTimeline'

const at = (second: number) => new Date(Date.UTC(2026, 0, 1, 0, 0, second)).toISOString()
const user = (text: string, second: number): AgentConversationMessage => ({ role: 'user', text, createdAt: at(second) })
const reply = (text: string, second: number): AgentConversationMessage => ({ role: 'assistant', text, createdAt: at(second) })
const step = (tool: string, second: number): AgentStep => ({ tool, at: at(second) })
const prompt = (id: string, text: string, state: AgentPrompt['state'], attachments: string[] = []): AgentPrompt => ({ id, text, attachments, state })

function chat(status: AgentStatus | null, messages: AgentConversationMessage[], extra: Partial<AgentConversation> = {}): AgentConversation {
  return { generation: 0, status, canReceivePrompt: status === 'waitingForInput', messages, steps: [], stepsSince: at(0), prompts: [], ...extra }
}

describe('chat timeline', () => {
  it('only reads text for rendered messages while retaining older step anchors', () => {
    const timeline = createChatTimeline()
    const olderText = vi.fn(() => 'Earlier prompt')
    const older: AgentConversationMessage = { role: 'user', createdAt: at(1), get text() { return olderText() } }
    const steps = [step('Read', 3)]
    const visible = timeline.update(chat('waitingForInput', [older, reply('Earlier answer', 4), user('Next', 5)], { steps }), 2)
    expect(visible.items.map((item) => item.id)).toEqual(['m2'])
    expect(olderText).not.toHaveBeenCalled()

    const delayed = [older, reply('Read late', 2), reply('Earlier answer', 4), user('Next', 5)]
    const paged = timeline.update(chat('waitingForInput', delayed, { steps }))
    expect(paged.items.map((item) => item.id)).toEqual(['m0', 's1', 'm1', 'm2', 'm3'])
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
    expect(view).toMatchObject({ turn: { state: 'working' }, activity: null })
    const activity = { kind: 'tool' as const, tool: 'Bash', subject: 'npm test' }
    expect(timeline.update(chat('running', [user('go', 1)], { activity })).activity).toEqual(activity)
    // How a turn ended shows between turns only, and not once a prompt is on its way.
    const interrupted = { kind: 'interrupted' as const }
    expect(timeline.update(chat('running', [user('go', 1)], { activity: interrupted })).activity).toBeNull()
    expect(timeline.update(chat('waitingForInput', [user('go', 1)], { activity: interrupted })).activity).toEqual(interrupted)
    expect(timeline.update(chat('waitingForInput', [user('go', 1)], { activity: interrupted, prompts: [prompt('b', 'on', 'sending')] })))
      .toMatchObject({ turn: { state: 'sending' }, activity: null })
  })

  it('leaves steps on screen where they are when a message dated before them is read late', () => {
    const timeline = createChatTimeline()
    const steps = [step('Read', 2), step('Bash', 4)]
    timeline.update(chat('running', [user('go', 1)], { steps }))
    // Written at 3, between the steps, read only now.
    const late = timeline.update(chat('running', [user('go', 1), reply('Looking.', 3)], { steps: [...steps, step('Edit', 5)] }))
    expect(late.items.map((item) => item.id)).toEqual(['m0', 's1', 'm1', 's2'])
    expect(late.items[1]).toMatchObject({ steps })
    expect(late.items[3]).toMatchObject({ steps: [step('Edit', 5)] })
  })

  it('shows a ghost where steps ran before the runtime kept them', () => {
    const timeline = createChatTimeline()
    const conversation = chat('waitingForInput', [user('go', 1), reply('Done.', 30)], { stepsSince: at(200) })
    expect(timeline.update(conversation).items[1])
      .toEqual({ kind: 'steps', id: 's1', steps: [], ghost: true })
  })
})
