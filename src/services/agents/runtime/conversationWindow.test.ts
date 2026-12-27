import { describe, expect, it } from 'vitest'
import { agentStepGroups, applyAgentConversationChange, type AgentConversation, type AgentConversationChange, type AgentConversationMessage, type AgentConversationPart } from '../contract'
import { conversationFrom, createConversationWindow } from './conversationWindow'

const at = (second: number): string => new Date(Date.UTC(2026, 0, 1, 0, 0, second)).toISOString()
const messages = (count: number): AgentConversationMessage[] => Array.from({ length: count }, (_, i) => ({
  role: i % 4 === 0 ? 'user' : 'assistant', text: `message ${i}`, createdAt: at(i * 10),
}))
const steps = (count: number) => Array.from({ length: count }, (_, i) => ({ id: `c${i}`, state: 'done' as const, tool: 'Bash', subject: `step ${i}`, at: at(i * 10 + 5) }))
const conversation = (patch: Partial<AgentConversation> = {}): AgentConversation => ({
  generation: 0, status: 'running', canReceivePrompt: false, messages: messages(40), steps: steps(40), stepsSince: at(0), prompts: [], ...patch,
})

/** A client: what it was sent, and the conversation it has from it. */
function client(part: AgentConversationPart) {
  const sent: Array<AgentConversation | AgentConversationChange> = []
  let has: AgentConversation | null = null
  const show = createConversationWindow(part, {
    snapshot: (next) => { sent.push(next); has = next },
    change: (change) => { sent.push(change); has = applyAgentConversationChange(has!, change) },
  })
  return { show, sent, has: () => has! }
}

describe('conversation window', () => {
  it('opens on the latest messages with what ran between them', () => {
    const { show, has } = client({ latest: 10 })
    show(conversation({ subagents: [
      { id: 'old', title: 'Old', startedAt: at(20), finished: true },
      { id: 'new', title: 'New', startedAt: at(350), finished: false },
    ] }))
    expect(has().start).toBe(30)
    expect(has().messages.map(({ text }) => text)).toEqual(messages(40).slice(30).map(({ text }) => text))
    expect(has().steps.map(({ subject }) => subject)).toEqual(Array.from({ length: 11 }, (_, i) => `step ${29 + i}`))
    expect(has().subagents?.map(({ id }) => id)).toEqual(['new'])
  })

  it('puts the steps where the whole conversation has them, wherever the part begins', () => {
    const whole = conversation({ status: 'waitingForInput' })
    for (let start = 1; start < 40; start++) {
      expect(agentStepGroups(conversationFrom(whole, start))).toEqual(agentStepGroups(whole).filter(({ before }) => before >= start))
    }
  })

  it('marks turns from before the steps were kept, also one that begins before the part', () => {
    const whole = conversation({ status: 'waitingForInput', steps: [], stepsSince: at(100_000) })
    expect(agentStepGroups(conversationFrom(whole, 30))).toEqual(agentStepGroups(whole).filter(({ before }) => before >= 30))
  })

  it('sends a growing reply as the text added, and what follows it', () => {
    const { show, sent, has } = client({ latest: 10 })
    const before = conversation()
    show(before)
    const grown = [...before.messages.slice(0, -1), { ...before.messages[39], text: 'message 39 goes on' }]
    show({ ...before, messages: grown })
    expect(sent[1]).toEqual({ from: 9, append: ' goes on', messages: [] })
    const next = { role: 'user' as const, text: 'next', createdAt: at(500) }
    show({ ...before, messages: [...grown.slice(0, -1), { ...grown[39], text: 'message 39 goes on.' }, next] })
    expect(sent[2]).toEqual({ from: 9, append: '.', messages: [next] })
    expect(has().messages.slice(-2)).toEqual([{ ...grown[39], text: 'message 39 goes on.' }, next])
    // Text that changed otherwise goes out whole.
    show({ ...before, messages: [...grown.slice(0, -1), { ...grown[39], text: 'Rewritten' }, next] })
    expect(sent[3]).toMatchObject({ from: 9, messages: [{ text: 'Rewritten' }, next] })
    expect(sent[3]).not.toHaveProperty('append')
  })

  it('says nothing about a change before the part, and keeps its start as the chat grows', () => {
    const { show, sent, has } = client({ latest: 10 })
    const before = conversation()
    show(before)
    show({ ...before, messages: [{ ...before.messages[0], text: 'edited' }, ...before.messages.slice(1)] })
    expect(sent).toHaveLength(1)
    show({ ...before, messages: messages(45) })
    expect(sent).toHaveLength(2)
    expect(has()).toMatchObject({ start: 30 })
    expect(has().messages).toHaveLength(15)
  })

  it('begins earlier when asked to, and never later than the latest messages', () => {
    const earlier = client({ latest: 10, from: 5 })
    earlier.show(conversation())
    expect(earlier.has()).toMatchObject({ start: 5 })
    const past = client({ latest: 10, from: 38 })
    past.show(conversation())
    expect(past.has()).toMatchObject({ start: 30 })
  })

  it('chooses the part again for another conversation, a shorter one, and a history that came in late', () => {
    const { show, sent, has } = client({ latest: 10, from: 5 })
    show(conversation({ messages: [], steps: [] }))
    show(conversation())
    expect(has()).toMatchObject({ start: 30 })
    show(conversation({ generation: 1, messages: messages(20) }))
    expect(has()).toMatchObject({ generation: 1, start: 10 })
    show(conversation({ generation: 1, messages: messages(3) }))
    expect(has().start ?? 0).toBe(0)
    expect(has().messages).toHaveLength(3)
    expect(sent).toHaveLength(4)
  })

  it('gives a client that asks for no part the whole conversation, a grown reply whole', () => {
    const { show, sent } = client({})
    const before = conversation()
    show(before)
    expect(sent[0]).toEqual(before)
    const reply = { ...before.messages[39], text: 'message 39 goes on' }
    show({ ...before, messages: [...before.messages.slice(0, -1), reply] })
    expect(sent[1]).toEqual({ from: 39, messages: [reply] })
  })
})
