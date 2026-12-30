import { afterEach, expect, it, vi } from 'vitest'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import type { ChannelEvent } from '@kernel/rpc/contract'
import type { AgentConversation, AgentConversationChange, AgentPrompt } from '../contract'
import { watchAgentChat } from './conversation'
import { fakeStream } from './testing'

type ConversationEvent = ChannelEvent<AgentConversation, AgentConversationChange>

const conversation = (patch: Partial<AgentConversation> = {}): AgentConversation => ({
  generation: 0,
  status: 'waitingForInput', canReceivePrompt: true, messages: [], steps: [], stepsSince: '2026-01-01T00:00:00.000Z', prompts: [], ...patch,
})

let stop = () => {}
const chats: ReturnType<typeof watchAgentChat>[] = []
afterEach(() => {
  for (const chat of chats.splice(0)) chat.release()
  stop()
})

it('shows the conversation with the prompts the runtime keeps, and sends nothing itself', () => {
  const stream = fakeStream<ConversationEvent>()
  const send = vi.fn()
  const runtime = { agents: { conversation: vi.fn(() => stream.sub), send } }
  stop = setWorkspaceResolver((id) => (id === 'ws' ? (runtime as never) : null))
  const chat = watchAgentChat('ws', 'p1')
  chats.push(chat)
  expect(chat.get()).toBeNull()

  const queued: AgentPrompt = { id: 'q1', text: 'next', attachments: [], state: 'queued' }
  stream.emit({ kind: 'snapshot', rev: 1, snapshot: conversation({
    status: 'running',
    canReceivePrompt: false,
    messages: [{ role: 'user', text: 'Say hi' }],
    prompts: [queued],
  }) })
  expect(chat.get()).toMatchObject({ messages: [{ role: 'user', text: 'Say hi' }], prompts: [queued] })

  // The agent can take it: the runtime sends it, the chat only follows.
  const sending: AgentPrompt = { ...queued, state: 'sending' }
  stream.emit({ kind: 'change', rev: 2, change: { status: 'waitingForInput', canReceivePrompt: true, prompts: [sending] } })
  expect(chat.get()?.prompts).toEqual([sending])
  stream.emit({ kind: 'change', rev: 3, change: { status: 'running', canReceivePrompt: false, prompts: [] } })
  expect(chat.get()?.prompts).toEqual([])
  expect(send).not.toHaveBeenCalled()
})

it('goes on once the runtime takes it again after refusing it, with what came meanwhile', async () => {
  const live = fakeStream<ConversationEvent>()
  const again = fakeStream<ConversationEvent>()
  const refusal = () => ({ ...fakeStream<ConversationEvent>().sub, done: Promise.reject(new Error('not open yet')) })
  let end = () => {}
  const first = { ...live.sub, done: new Promise<unknown>((resolve) => { end = () => resolve(undefined) }) }
  const open = vi.fn().mockReturnValueOnce(first).mockImplementationOnce(refusal).mockReturnValue(again.sub)
  const runtime = { agents: { conversation: open } }
  const resolver = (id: string) => (id === 'ws' ? (runtime as never) : null)
  stop = setWorkspaceResolver(resolver)
  const chat = watchAgentChat('ws', 'p1')
  chats.push(chat)
  live.emit({ kind: 'snapshot', rev: 0, snapshot: conversation({ messages: [{ role: 'user', text: 'one' }] }) })
  end()
  await vi.waitFor(() => expect(open).toHaveBeenCalledTimes(2))
  await new Promise((resolve) => setTimeout(resolve, 0))
  expect(chat.get()?.messages).toHaveLength(1)
  // The connection is back: every live view is told.
  stop = setWorkspaceResolver(resolver)
  await vi.waitFor(() => expect(open).toHaveBeenCalledTimes(3))
  again.emit({ kind: 'snapshot', rev: 0, snapshot: conversation({ messages: [{ role: 'user', text: 'one' }, { role: 'assistant', text: 'two' }] }) })
  expect(chat.get()?.messages.map(({ text }) => text)).toEqual(['one', 'two'])
})
