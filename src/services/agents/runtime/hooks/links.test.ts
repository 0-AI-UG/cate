import { describe, expect, it } from 'vitest'
import { createAgentLinks } from './links'

const here = () => new AbortController().signal

describe('what Cate wants from an agent', () => {
  it('goes to the side that waits for it, once', async () => {
    const links = createAgentLinks()
    const next = links.next('t', undefined, here())
    expect(await links.give('t', { kind: 'interrupt' })).toBe(true)
    expect(await next).toEqual({ kind: 'interrupt' })
  })

  it('waits a moment for an agent between two requests', async () => {
    const links = createAgentLinks()
    const given = links.give('t', { kind: 'prompt', text: 'go', sessionId: 's' })
    expect(await links.next('t', undefined, here())).toEqual({ kind: 'prompt', text: 'go', sessionId: 's' })
    expect(await given).toBe(true)
  })

  it('is not kept for an agent that does not come, or for another terminal or ask', async () => {
    const links = createAgentLinks()
    const gone = new AbortController()
    const left = links.next('t', undefined, gone.signal)
    gone.abort()
    expect(await left).toBeNull()
    let taken = false
    for (const [terminal, ask] of [['other', undefined], ['t', 'ask-1']] as const) void links.next(terminal, ask, here()).then((command) => { taken ||= command !== null })
    expect(await links.give('t', { kind: 'interrupt' })).toBe(false)
    expect(taken).toBe(false)
    links.forget('t'); links.forget('other')
  })

  it('an answer goes to its ask, until that is settled', async () => {
    const links = createAgentLinks()
    const [one, two] = ['one', 'two'].map((id) => links.next('t', id, here()))
    expect(await links.give('t', { kind: 'answer', answer: { kind: 'allow' } }, 'two')).toBe(true)
    expect(await two).toEqual({ kind: 'answer', answer: { kind: 'allow' } })
    links.settled('t', 'one')
    expect(await one).toBeNull()
    expect(await links.give('t', { kind: 'answer', answer: { kind: 'allow' } }, 'one')).toBe(false)
  })

  it('is not taken by an agent that quit, but by the next one in its terminal', async () => {
    const links = createAgentLinks()
    let runs = true
    const old = links.next('t', undefined, here(), () => runs)
    runs = false
    const given = links.give('t', { kind: 'prompt', text: 'go', sessionId: 's' })
    expect(await links.next('t', undefined, here())).toEqual({ kind: 'prompt', text: 'go', sessionId: 's' })
    expect(await old).toBe('over')
    expect(await given).toBe(true)
  })

  it('goes to who came last when two wait in one place, and tells the first', async () => {
    const links = createAgentLinks()
    const first = links.next('t', undefined, here()), second = links.next('t', undefined, here())
    expect(await first).toBe('over')
    await links.give('t', { kind: 'interrupt' })
    expect(await second).toEqual({ kind: 'interrupt' })
  })
})
