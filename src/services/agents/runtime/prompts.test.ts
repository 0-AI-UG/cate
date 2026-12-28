import { describe, expect, it, vi } from 'vitest'
import type { AgentPanelStatesChange, AgentSendResult, AgentStatus, PanelAgentState } from '../contract'
import { createAgentPrompts } from './prompts'

function setup(retryMs?: number, beganMs = 0) {
  const states = new Map<string, PanelAgentState>()
  const listeners = new Set<(change: AgentPanelStatesChange) => void>()
  const panels = {
    state: (panelId: string) => states.get(panelId) ?? null,
    subscribe(listener: (change: AgentPanelStatesChange) => void) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
  const setStatus = (status: AgentStatus | null) => {
    if (status) {
      states.set('p1', {
        panelId: 'p1', agentId: 'claude-code', agentName: 'Claude Code', label: 'Claude Code', status,
        present: true, canReceivePrompt: status === 'waitingForInput', session: null,
      })
    } else {
      states.delete('p1')
    }
    for (const listener of [...listeners]) listener({ p1: states.get('p1') ?? null })
  }
  /** Each send waits until the test settles it. */
  const settles: Array<(result: AgentSendResult) => void> = []
  const send = vi.fn((_panelId: string, _text: string, _attachments?: readonly string[]) =>
    new Promise<AgentSendResult>((resolve) => { settles.push(resolve) }))
  /** Stops the turn unless the test says what else it does. */
  const interrupt = vi.fn(async (): Promise<AgentSendResult> => ({ ok: true }))
  let stops: 'turn' | 'question' | null | undefined
  const interruptible = () => stops !== undefined ? stops : states.get('p1')?.status === 'running' ? 'turn' as const : null
  const setInterruptible = (next: typeof stops) => { stops = next }
  let ids = 0
  const prompts = createAgentPrompts({ panels, terminals: { send, interrupt, interruptible }, dismissedMs: 20, beganMs, ...(retryMs ? { retryMs } : {}), newId: () => `p${++ids}` })
  /** Settles the send in flight and lets the prompts take its outcome. */
  const settle = async (result: AgentSendResult) => {
    settles.shift()!(result)
    await vi.waitFor(() => expect(prompts.of('p1').some((prompt) => prompt.state === 'sending')).toBe(false))
  }
  const states_ = () => prompts.of('p1').map((prompt) => `${prompt.text}:${prompt.state}`)
  return { prompts, setStatus, setInterruptible, interrupt, send, settles, settle, states: states_ }
}

const NOT_TAKEN = 'agent-prompt-not-taken: no turn'
const notTaken: AgentSendResult = { ok: false, error: NOT_TAKEN, typed: true }

describe('agent prompts', () => {
  it('sends a prompt at once when the agent can take one, and drops it once taken', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    const prompt = t.prompts.send('p1', 'fix it', ['/data/photo.jpg'])
    expect(prompt).toEqual({ id: 'p1', text: 'fix it', attachments: ['/data/photo.jpg'], state: 'sending' })
    expect(t.send).toHaveBeenCalledWith('p1', 'fix it', ['/data/photo.jpg'])
    t.setStatus('running')
    await t.settle({ ok: true })
    expect(t.prompts.of('p1')).toEqual([])
  })

  it('sends prompts in order, one at a time, once the agent can take one', async () => {
    const t = setup()
    t.setStatus('running')
    t.prompts.send('p1', 'one')
    t.prompts.send('p1', 'two')
    t.prompts.send('p1', 'three')
    expect(t.states()).toEqual(['one:queued', 'two:queued', 'three:queued'])
    expect(t.send).not.toHaveBeenCalled()

    t.setStatus('waitingForInput')
    expect(t.states()).toEqual(['one:sending', 'two:queued', 'three:queued'])
    // A state change while one is on its way sends nothing more.
    t.setStatus('waitingForInput')
    expect(t.send).toHaveBeenCalledTimes(1)
    t.setStatus('running')
    await t.settle({ ok: true })
    expect(t.states()).toEqual(['two:queued', 'three:queued'])
    t.setStatus('waitingForInput')
    t.setStatus('running')
    await t.settle({ ok: true })
    t.setStatus('waitingForInput')
    t.setStatus('running')
    await t.settle({ ok: true })
    expect(t.send.mock.calls.map((call) => call[1])).toEqual(['one', 'two', 'three'])
    expect(t.prompts.of('p1')).toEqual([])
  })

  it('keeps a prompt not taken as failed, holding the queue until a turn starts', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    t.prompts.send('p1', 'go')
    t.prompts.send('p1', 'next')
    await t.settle(notTaken)
    expect(t.prompts.of('p1')[0]).toEqual({ id: 'p1', text: 'go', attachments: [], state: 'failed', error: NOT_TAKEN })
    // Its text may still be in the input: nothing is typed over it.
    t.setStatus('waitingForInput')
    expect(t.send).toHaveBeenCalledTimes(1)
    expect(t.states()).toEqual(['go:failed', 'next:queued'])
    // The person pressed Enter: a turn starts, the input went with it.
    t.setStatus('running')
    expect(t.states()).toEqual(['next:queued'])
    t.setStatus('waitingForInput')
    expect(t.send).toHaveBeenLastCalledWith('p1', 'next', [])
  })

  it('lets the queue go on once a failed prompt is withdrawn', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    const failed = t.prompts.send('p1', 'look', ['/data/photo.jpg'])
    t.prompts.send('p1', 'next')
    await t.settle(notTaken)
    expect(t.send).toHaveBeenCalledTimes(1)
    expect(t.prompts.withdraw('p1', failed.id)).toEqual({ prompt: 'look', attachments: ['/data/photo.jpg'] })
    expect(t.states()).toEqual(['next:sending'])
    expect(t.prompts.withdraw('p1', failed.id)).toBeNull()
  })

  it('withdraws a queued prompt, never one on its way', () => {
    const t = setup()
    t.setStatus('waitingForInput')
    const sending = t.prompts.send('p1', 'one')
    const queued = t.prompts.send('p1', 'two', ['/data/photo.jpg'])
    expect(t.prompts.withdraw('p1', sending.id)).toBeNull()
    expect(t.prompts.withdraw('p1', queued.id)).toEqual({ prompt: 'two', attachments: ['/data/photo.jpg'] })
    expect(t.states()).toEqual(['one:sending'])
  })

  it('puts a prompt refused before it was typed back first in line', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    t.prompts.send('p1', 'one')
    t.prompts.send('p1', 'two')
    await t.settle({ ok: false, error: 'agent-busy' })
    expect(t.states()).toEqual(['one:queued', 'two:queued'])
    t.setStatus('waitingForInput')
    expect(t.send).toHaveBeenLastCalledWith('p1', 'one', [])
  })

  it('sends a prompt refused before it was typed again although the agent\'s state never changes', async () => {
    const t = setup(20)
    t.setStatus('waitingForInput')
    t.prompts.send('p1', 'one')
    t.settles.shift()!({ ok: false, error: 'agent-busy' })
    await vi.waitFor(() => expect(t.send).toHaveBeenCalledTimes(2))
    expect(t.states()).toEqual(['one:sending'])
    await t.settle({ ok: true })
    expect(t.prompts.of('p1')).toEqual([])
  })

  it('drops the prompts of a panel whose agent is gone', () => {
    const t = setup()
    t.setStatus('running')
    t.prompts.send('p1', 'go')
    t.setStatus(null)
    expect(t.prompts.of('p1')).toEqual([])
    t.setStatus('waitingForInput')
    expect(t.send).not.toHaveBeenCalled()
  })
  it('drops a failed prompt a late turn took, keeping the prompts after it in order', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    t.prompts.send('p1', 'late')
    t.prompts.send('p1', 'two')
    t.prompts.send('p1', 'three')
    await t.settle(notTaken)
    expect(t.states()).toEqual(['late:failed', 'two:queued', 'three:queued'])
    t.setStatus('running')
    expect(t.states()).toEqual(['two:queued', 'three:queued'])
    t.setStatus('waitingForInput')
    t.setStatus('running')
    await t.settle({ ok: true })
    t.setStatus('waitingForInput')
    t.setStatus('running')
    await t.settle({ ok: true })
    expect(t.send.mock.calls.map((call) => call[1])).toEqual(['late', 'two', 'three'])
    expect(t.prompts.of('p1')).toEqual([])
  })

  it('sends what was sent after a failed prompt once it is withdrawn, one at a time and in order', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    const failed = t.prompts.send('p1', 'lost')
    await t.settle(notTaken)
    for (const text of ['a', 'b', 'c']) t.prompts.send('p1', text)
    expect(t.states()).toEqual(['lost:failed', 'a:queued', 'b:queued', 'c:queued'])
    expect(t.send).toHaveBeenCalledTimes(1)
    t.prompts.withdraw('p1', failed.id)
    for (const text of ['a', 'b', 'c']) {
      expect(t.send).toHaveBeenLastCalledWith('p1', text, [])
      t.setStatus('running')
      await t.settle({ ok: true })
      t.setStatus('waitingForInput')
    }
    expect(t.send).toHaveBeenCalledTimes(4)
    expect(t.prompts.of('p1')).toEqual([])
  })

  it('a second failed prompt holds the queue again', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    const first = t.prompts.send('p1', 'one')
    t.prompts.send('p1', 'two')
    t.prompts.send('p1', 'three')
    await t.settle(notTaken)
    t.prompts.withdraw('p1', first.id)
    await t.settle(notTaken)
    expect(t.states()).toEqual(['two:failed', 'three:queued'])
    t.setStatus('waitingForInput')
    expect(t.send).toHaveBeenCalledTimes(2)
  })

  it('keeps a prompt whose send threw, first in line, and never as failed', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    t.send.mockImplementationOnce(() => Promise.reject(new Error('pty gone')))
    t.prompts.send('p1', 'one')
    t.prompts.send('p1', 'two')
    await vi.waitFor(() => expect(t.states()).toEqual(['one:queued', 'two:queued']))
    t.setStatus('waitingForInput')
    expect(t.send).toHaveBeenLastCalledWith('p1', 'one', [])
  })

  it('a turn starting while a prompt is on its way keeps it until its send settles', async () => {
    const t = setup()
    t.setStatus('waitingForInput')
    t.prompts.send('p1', 'one')
    t.setStatus('running')
    expect(t.states()).toEqual(['one:sending'])
    await t.settle({ ok: true })
    expect(t.states()).toEqual([])
  })

  it('takes back nothing it does not have', () => {
    const t = setup()
    t.setStatus('running')
    t.prompts.send('p1', 'one')
    expect(t.prompts.withdraw('p1', 'nope')).toBeNull()
    expect(t.prompts.withdraw('p2', 'p1')).toBeNull()
    expect(t.states()).toEqual(['one:queued'])
  })

  it('tells its listeners each time a panel\'s prompts change', async () => {
    const t = setup()
    const changes: string[] = []
    t.prompts.onChange((panelId) => changes.push(`${panelId}:${t.states().join(',')}`))
    t.setStatus('waitingForInput')
    t.prompts.send('p1', 'one')
    await t.settle(notTaken)
    t.setStatus('running')
    expect(changes).toEqual(['p1:one:queued', 'p1:one:sending', 'p1:one:failed', 'p1:'])
  })

  describe('sent now', () => {
    it('interrupts the turn once and goes before what is queued, which stays', async () => {
      const t = setup()
      t.setStatus('running')
      t.prompts.send('p1', 'later')
      expect(t.interrupt).not.toHaveBeenCalled()
      expect(t.prompts.send('p1', 'stop that', [], true)).toMatchObject({ state: 'queued', now: true })
      expect(t.states()).toEqual(['stop that:queued', 'later:queued'])
      expect(t.interrupt).toHaveBeenCalledTimes(1)
      expect(t.prompts.onItsWay('p1')).toBe(true)
      // The turn takes a moment to end: no second interrupt.
      t.setStatus('running')
      expect(t.interrupt).toHaveBeenCalledTimes(1)
      expect(t.send).not.toHaveBeenCalled()

      t.setStatus('waitingForInput')
      expect(t.states()).toEqual(['stop that:sending', 'later:queued'])
      t.setStatus('running')
      await t.settle({ ok: true })
      expect(t.interrupt).toHaveBeenCalledTimes(1)
      expect(t.states()).toEqual(['later:queued'])
      expect(t.prompts.onItsWay('p1')).toBe(false)
    })

    it('goes at once, and interrupts nothing, when the agent is at its prompt', () => {
      const t = setup()
      t.setStatus('waitingForInput')
      expect(t.prompts.send('p1', 'go', [], true)).toMatchObject({ state: 'sending' })
      expect(t.interrupt).not.toHaveBeenCalled()
    })

    it('waits, behind the first prompt, for an agent that has no turn to stop', () => {
      const t = setup()
      t.setStatus('running')
      t.setInterruptible(null)
      t.prompts.send('p1', 'first')
      t.prompts.send('p1', 'and this', [], true)
      expect(t.states()).toEqual(['first:queued', 'and this:queued'])
      expect(t.interrupt).not.toHaveBeenCalled()
    })

    it('several go in order, each interrupting the turn of the one before', async () => {
      const t = setup()
      t.setStatus('running')
      t.prompts.send('p1', 'one', [], true)
      t.prompts.send('p1', 'two', [], true)
      expect(t.states()).toEqual(['one:queued', 'two:queued'])
      expect(t.interrupt).toHaveBeenCalledTimes(1)
      t.setStatus('waitingForInput')
      t.setStatus('running')
      await t.settle({ ok: true })
      expect(t.interrupt).toHaveBeenCalledTimes(2)
      t.setStatus('waitingForInput')
      expect(t.send.mock.calls.map((call) => call[1])).toEqual(['\none', '\ntwo'])
    })

    it('interrupts a turn that only just started once the CLI runs it', async () => {
      const t = setup(undefined, 50)
      t.setStatus('running')
      t.prompts.send('p1', 'stop', [], true)
      t.prompts.send('p1', 'and this', [], true)
      expect(t.interrupt).not.toHaveBeenCalled()
      await vi.waitFor(() => expect(t.interrupt).toHaveBeenCalledTimes(1))
      t.setStatus('waitingForInput')
      expect(t.send).toHaveBeenCalledTimes(1)
    })

    it('goes on a line of its own after an interrupt, as the CLI may have put a prompt back in its input; a command does not', () => {
      for (const [text, typed] of [['stop', '\nstop'], ['/compact', '/compact']]) {
        const t = setup()
        t.setStatus('running')
        t.prompts.send('p1', text, [], true)
        t.setStatus('waitingForInput')
        expect(t.send).toHaveBeenCalledWith('p1', typed, [])
        expect(t.prompts.of('p1')[0].text).toBe(text)
      }
    })

    it('interrupts again when a dismissed question leaves the turn running', async () => {
      const t = setup()
      t.setStatus('running')
      t.setInterruptible('question')
      // The next question, then the turn itself; that only once.
      t.interrupt.mockImplementation(async () => {
        if (t.interrupt.mock.calls.length === 2) t.setInterruptible('turn')
        return { ok: true }
      })
      t.prompts.send('p1', 'no, this', [], true)
      expect(t.interrupt).toHaveBeenCalledTimes(1)
      await vi.waitFor(() => expect(t.interrupt).toHaveBeenCalledTimes(3))
      await new Promise((resolve) => setTimeout(resolve, 60))
      expect(t.interrupt).toHaveBeenCalledTimes(3)
    })

    it('does not interrupt again when dismissing the question ended the turn', async () => {
      const t = setup()
      t.setStatus('running')
      t.setInterruptible('question')
      t.prompts.send('p1', 'no, this', [], true)
      t.setInterruptible(null)
      t.setStatus('waitingForInput')
      t.setInterruptible('turn')
      t.setStatus('running')
      await t.settle({ ok: true })
      await new Promise((resolve) => setTimeout(resolve, 60))
      expect(t.interrupt).toHaveBeenCalledTimes(1)
    })

    it('waits behind a failed prompt, whose text may still be in the input', async () => {
      const t = setup()
      t.setStatus('waitingForInput')
      t.prompts.send('p1', 'lost')
      await t.settle(notTaken)
      t.prompts.send('p1', 'now', [], true)
      expect(t.states()).toEqual(['lost:failed', 'now:queued'])
      expect(t.send).toHaveBeenCalledTimes(1)
      expect(t.interrupt).not.toHaveBeenCalled()
      expect(t.prompts.onItsWay('p1')).toBe(false)
    })
  })
})
