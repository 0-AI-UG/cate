import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { documentStoreFor } from '@client/document'
import { MAIN_WINDOW, createDocument, panelEnd, type PanelRecord } from '@workspace/document/contract'
import { usePanelConnections, type PanelConnectionsState } from './usePanelConnections'
import { installRelationUiPort } from './port'
import { openTestDocument, testRelationHost } from '../../client/layout/canvas/testing'
import { PANEL_DEFINITIONS } from '@panels/definitions'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const source: PanelRecord = { id: 'source', type: 'terminal', title: 'Terminal', fields: {} }
const docs: PanelRecord = { id: 'docs', type: 'browser', title: 'Docs', fields: {} }
const review: PanelRecord = { id: 'review', type: 'review', title: 'Review', fields: {} }
const worker: PanelRecord = { id: 'worker', type: 'terminal', title: 'Worker', fields: {} }
const cv: PanelRecord = { id: 'cv', type: 'canvas', title: 'Canvas', canvasId: 'c', fields: {} }
const PORT = { kind: 'area' as const, id: 'ar', port: 'in' as const }
const R = { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } }

describe('usePanelConnections', () => {
  let host: HTMLDivElement
  let root: Root
  let detach: () => void
  let supported: boolean
  let pending: boolean
  let sentAt: number | undefined
  let settings: ReturnType<typeof testRelationHost>
  let state: PanelConnectionsState
  const pasteReference = vi.fn()
  const openTextPreview = vi.fn(async () => 'preview-panel')

  function Probe({ panel }: { panel: PanelRecord }) {
    state = usePanelConnections('ws', panel)
    return null
  }
  const render = (panel: PanelRecord = source) => act(async () => root.render(<Probe panel={panel} />))

  beforeEach(() => {
    supported = true
    pending = true
    sentAt = undefined
    settings = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
    pasteReference.mockClear()
    openTextPreview.mockClear()
    installRelationUiPort({
      pasteReference,
      openTextPreview,
      useContextTransport: () => (supported ? { sentAt, pending } : null),
      previewContext: async () => 'what the runtime would send',
    })
    detach = openTestDocument('ws', {
      ...createDocument(),
      panels: { source, docs, review, worker, cv },
      canvases: { c: { id: 'c', nodes: {}, areas: { ar: { id: 'ar', title: '', rect: R } }, skills: {}, notes: { n: { id: 'n', text: 'Use pnpm\nnot npm', rect: R } } } },
      windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', panels: ['source', 'docs', 'review', 'worker', 'cv'] } },
      relations: {
        relation: { id: 'relation', from: panelEnd('docs'), to: panelEnd('source') },
        note: { id: 'note', from: { kind: 'note', id: 'n' }, to: PORT },
        review: { id: 'review', from: panelEnd('review'), to: PORT },
        through: { id: 'through', from: PORT, to: panelEnd('source') },
        onward: { id: 'onward', from: panelEnd('source'), to: panelEnd('worker') },
      },
    })
    host = document.createElement('div')
    root = createRoot(host)
  })

  afterEach(() => {
    act(() => root.unmount())
    detach()
    installRelationUiPort(null)
    settings.uninstall()
  })

  it('lists what flows to the panel and where it flows, and pastes either even without a running agent', async () => {
    supported = false
    await render()
    expect(state.transport).toBeNull()
    expect(state.connected.map((source) => [source.key, source.direct])).toEqual([['panel:docs', true], ['note:n', false], ['panel:review', false]])
    expect(state.receivers.map((panel) => panel.title)).toEqual(['Worker'])
    state.insert(state.connected[2].content)
    expect(pasteReference).toHaveBeenLastCalledWith('ws', 'source', '"Review" (review, panel review) ')
    state.insert(state.connected[1].content)
    expect(pasteReference).toHaveBeenLastCalledWith('ws', 'source', 'Use pnpm not npm ')
  })

  it('lists a skill reached twice once, by its own line, and pastes a reference to it', async () => {
    const store = documentStoreFor('ws')!
    for (const id of ['s1', 's2']) store.propose({ kind: 'addSkill', canvasId: 'c', skill: { id, names: ['pdf'], rect: R } })
    store.propose({ kind: 'addRelation', relation: { id: 'r1', from: { kind: 'skill', id: 's1' }, to: PORT } })
    store.propose({ kind: 'addRelation', relation: { id: 'r2', from: { kind: 'skill', id: 's2' }, to: panelEnd('source') } })
    await render()
    const skills = state.connected.filter(({ content }) => 'skill' in content)
    expect(skills).toMatchObject([{ key: 'skill:s2:pdf', direct: true }])
    state.insert(skills[0].content)
    expect(pasteReference).toHaveBeenLastCalledWith('ws', 'source', 'the skill "pdf" (.cate/skills/pdf/SKILL.md) ')
  })

  it('disconnects a direct source', async () => {
    await render()
    act(() => state.disconnect(state.connected[0]))
    expect(documentStoreFor('ws')!.getSnapshot().relations.relation).toBeUndefined()
  })

  it('has nothing while connections are disabled', async () => {
    settings.setEnabled(false)
    await render()
    expect(state.connected).toEqual([])
    expect(state.receivers).toEqual([])
  })

  it('is armed while context goes with the next prompt, and not once it was delivered', async () => {
    await render()
    expect(state.armed).toBe(true)
    pending = false
    await render({ ...source })
    expect(state.armed).toBe(false)
  })

  it('says for a moment that context was sent', async () => {
    vi.useFakeTimers()
    try {
      sentAt = 1
      await render()
      expect(state.justSent).toBe(false)
      sentAt = 2
      await render({ ...source })
      expect(state.justSent).toBe(true)
      await act(async () => { vi.advanceTimersByTime(4000) })
      expect(state.justSent).toBe(false)
    } finally {
      vi.useRealTimers()
    }
  })

  it('records the chosen mode', async () => {
    await render()
    expect(state.mode).toBe('auto')
    act(() => state.setMode('off'))
    expect(documentStoreFor('ws')!.getSnapshot().panels.source.fields.relationContextMode).toBe('off')
    await render()
    expect(state.mode).toBe('off')
    expect(state.armed).toBe(false)
  })

  it('opens the runtime\'s preview of the sent context in an unsaved text panel', async () => {
    await render()
    await act(async () => { await state.preview() })
    expect(openTextPreview).toHaveBeenCalledWith({
      workspaceId: 'ws',
      sourcePanelId: 'source',
      title: 'Context.md',
      content: 'what the runtime would send',
    })
  })
})
