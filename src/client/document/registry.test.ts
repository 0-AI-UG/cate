import { afterEach, describe, expect, it, vi } from 'vitest'
import { RpcError } from '@kernel/rpc/contract'
import { RpcServer, type CapabilityImpl } from '@kernel/rpc/runtime'
import {
  MAIN_WINDOW,
  createDocument,
  createSequencer,
  documentCapability,
  presenceCapability,
  type PresenceReport,
} from '@workspace/document/contract'
import { Connections, createClientIdentity } from '@client/connections'
import { attachDocuments, clientStateFor, documentStoreFor, windowLayoutsFor } from './registry'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import { FakeMachine } from '../../test/fakeMachine'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { loadWorkspaceViews } from './workspaceViews'
import { createLifecycleBus } from '@kernel/lifecycle/contract'

const cleanup: (() => void)[] = []
afterEach(() => { for (const fn of cleanup.splice(0)) fn() })

describe('attachDocuments', () => {
  it('gives each open connection a document mirror, client state, window layout and presence', async () => {
    const sequencer = createSequencer({ doc: createDocument() })
    const reports: PresenceReport[] = []
    const server = new RpcServer({ lifecycle: createLifecycleBus(), version: 'test' })
    const documentImpl: CapabilityImpl<typeof documentCapability> = {
      apply: ({ op }) => {
        const result = sequencer.submit(op)
        if (result.status === 'failed') throw new RpcError(result.error.code, result.error.message)
        return result
      },
      subscribe: (_params, sink) => { sink.emit({ kind: 'doc', seq: sequencer.seq, epoch: sequencer.epoch, startSeq: 0, doc: sequencer.doc }) },
    }
    server.register(documentCapability, documentImpl)
    server.register(presenceCapability, {
      report: (report) => { reports.push(report) },
      subscribe: () => {},
    })
    const machine = new FakeMachine()
    machine.workspaces.set('w1', server)
    const connections = new Connections({
      capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
      identity: createClientIdentity({ device: { name: 'd', publicKey: 'FP' }, features: [] }),
      version: 'test',
      transports: { dialLocal: machine.dial },
    })
    const device = createMemoryDeviceStore({ 'workspace-views': { ws: { c1: { x: -50, y: 70, zoom: 0.8 } } } })
    const views = await loadWorkspaceViews(device)
    cleanup.push(() => views.dispose())
    const detach = attachDocuments(connections, views, MAIN_WINDOW)
    cleanup.push(detach, () => connections.dispose())

    const open = () => connections.open('ws', connections.connect('m', { kind: 'this' }), 'w1')
    open()
    const store = documentStoreFor('ws')!
    const state = clientStateFor('ws')!
    expect(state.getSnapshot().viewports.c1).toEqual({ x: -50, y: 70, zoom: 0.8 })
    await store.ready
    store.propose({
      kind: 'addPanel',
      record: { id: 'p1', type: 'terminal', title: 't', fields: {} },
      at: { to: 'window', windowId: MAIN_WINDOW },
    })
    await vi.waitFor(() => expect(sequencer.seq).toBe(1))
    state.focus('p1')
    await vi.waitFor(() => expect(reports.at(-1)).toEqual({ viewing: [], focused: 'p1', attentive: true }))

    // The window's layout is there without a view drawing it.
    const layouts = windowLayoutsFor('ws')!
    layouts.place(MAIN_WINDOW, 'p2', { to: 'split', beside: layouts.stackOf('p1')!, side: 'right' })
    store.propose({
      kind: 'addPanel',
      record: { id: 'p2', type: 'terminal', title: 't', fields: {} },
      at: { to: 'window', windowId: MAIN_WINDOW },
    })
    await vi.waitFor(() => expect(sequencer.seq).toBe(2))
    const split = layouts.layoutOf(MAIN_WINDOW)
    expect(split).toMatchObject({ kind: 'split', children: [{ panels: ['p1'] }, { panels: ['p2'] }] })

    state.setViewport('c1', { x: 123, y: -456, zoom: 1.2 })
    connections.close('ws')
    expect(documentStoreFor('ws')).toBeNull()
    expect(clientStateFor('ws')).toBeNull()
    open()
    expect(clientStateFor('ws')!.getSnapshot().viewports.c1).toEqual({ x: 123, y: -456, zoom: 1.2 })
    expect(await device.get('workspace-views')).toEqual({ ws: { c1: { x: 123, y: -456, zoom: 1.2 } } })
    await documentStoreFor('ws')!.ready
    expect(windowLayoutsFor('ws')!.layoutOf(MAIN_WINDOW)).toEqual(split)
    expect(await device.get('window-layouts')).toEqual({ ws: { [MAIN_WINDOW]: split } })
  })
})
