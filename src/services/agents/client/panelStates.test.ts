import { afterEach, describe, expect, it, vi } from 'vitest'
import { notifyProxiesChanged, setWorkspaceResolver } from '@kernel/rpc/client'
import type { ChannelEvent } from '@kernel/rpc/contract'
import type { AgentPanelStates, AgentPanelStatesChange, PanelAgentState } from '../contract'
import { acquireAgentPanels, peekAgentPanels } from './panelStates'
import { fakeStream } from './testing'

type PanelsEvent = ChannelEvent<AgentPanelStates, AgentPanelStatesChange>

const state = (patch: Partial<PanelAgentState> = {}): PanelAgentState => ({
  panelId: 'p1', agentId: 'codex', agentName: 'Codex', label: 'Codex', status: 'running',
  present: true, canReceivePrompt: false, session: null, ...patch,
})

function fakeRuntime() {
  const streams: ReturnType<typeof fakeStream<PanelsEvent>>[] = []
  const runtime = {
    agents: {
      panels: vi.fn(() => {
        const stream = fakeStream<PanelsEvent>()
        streams.push(stream)
        return stream.sub
      }),
    },
  }
  return { runtime, streams }
}

let stop = () => {}
afterEach(() => stop())

describe('agent panel states', () => {
  it('goes on once the runtime takes it again after refusing it: threads must not stay as they were', async () => {
    const { runtime, streams } = fakeRuntime()
    let end = () => {}
    const first = fakeStream<PanelsEvent>()
    runtime.agents.panels
      .mockReturnValueOnce({ ...first.sub, done: new Promise<unknown>((resolve) => { end = () => resolve(undefined) }) })
      .mockImplementationOnce(() => ({ ...fakeStream<PanelsEvent>().sub, done: Promise.reject(new Error('not open yet')) }))
    stop = setWorkspaceResolver((id) => (id === 'ws' ? (runtime as never) : null))
    const handle = acquireAgentPanels('ws')
    first.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state() } })
    end()
    await vi.waitFor(() => expect(runtime.agents.panels).toHaveBeenCalledTimes(2))
    await new Promise((resolve) => setTimeout(resolve, 0))
    notifyProxiesChanged()
    expect(runtime.agents.panels).toHaveBeenCalledTimes(3)
    streams[0].emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state({ status: 'waitingForInput' }) } })
    expect(handle.getSnapshot().p1?.status).toBe('waitingForInput')
    handle.release()
  })

  it('shares one subscription per workspace and closes it on the last release', () => {
    const { runtime, streams } = fakeRuntime()
    stop = setWorkspaceResolver((id) => (id === 'ws' ? (runtime as never) : null))
    const a = acquireAgentPanels('ws')
    const b = acquireAgentPanels('ws')
    expect(runtime.agents.panels).toHaveBeenCalledTimes(1)
    expect(runtime.agents.panels).toHaveBeenCalledWith(undefined, { resume: true })

    const seen = vi.fn()
    b.subscribe(seen)
    streams[0].emit({ kind: 'snapshot', rev: 1, snapshot: { p1: state() } })
    streams[0].emit({ kind: 'change', rev: 2, change: { p2: state({ panelId: 'p2' }), p1: null } })
    expect(Object.keys(a.getSnapshot())).toEqual(['p2'])
    expect(peekAgentPanels('ws')).toBe(a.getSnapshot())
    expect(seen).toHaveBeenCalledTimes(2)

    a.release()
    a.release()
    expect(streams[0].sub.cancel).not.toHaveBeenCalled()
    b.release()
    expect(streams[0].sub.cancel).toHaveBeenCalled()
    expect(peekAgentPanels('ws')).toEqual({})
  })

  it('waits for the runtime and reopens when it changes', () => {
    const first = fakeRuntime()
    let current: unknown = null
    stop = setWorkspaceResolver(() => current as never)
    const handle = acquireAgentPanels('ws')
    expect(handle.getSnapshot()).toEqual({})

    current = first.runtime
    notifyProxiesChanged()
    first.streams[0].emit({ kind: 'snapshot', rev: 1, snapshot: { p1: state() } })
    expect(Object.keys(handle.getSnapshot())).toEqual(['p1'])

    const second = fakeRuntime()
    current = second.runtime
    notifyProxiesChanged()
    expect(first.streams[0].sub.cancel).toHaveBeenCalled()
    expect(handle.getSnapshot()).toEqual({})
    expect(second.runtime.agents.panels).toHaveBeenCalledTimes(1)
    handle.release()
  })
})

