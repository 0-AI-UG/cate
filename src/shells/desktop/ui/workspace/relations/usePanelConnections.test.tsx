import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { documentStoreFor } from '@client/document'
import { MAIN_WINDOW, createDocument, type PanelRecord } from '@workspace/document/contract'
import { usePanelConnections, type PanelConnectionsState } from './usePanelConnections'
import { installRelationUiPort } from './port'
import { openTestDocument, testRelationHost } from '../../client/layout/canvas/testing'
import { PANEL_DEFINITIONS } from '@panels/definitions'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const source: PanelRecord = { id: 'source', type: 'terminal', title: 'Terminal', fields: {} }
const docs: PanelRecord = { id: 'docs', type: 'browser', title: 'Docs', fields: {} }
const review: PanelRecord = { id: 'review', type: 'review', title: 'Review', fields: {} }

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
      panels: { source, docs, review },
      windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', dock: { kind: 'stack', id: 'main', panels: ['source', 'docs', 'review'] } } },
      relations: {
        relation: { id: 'relation', fromPanelId: 'source', toPanelId: 'docs' },
        onward: { id: 'onward', fromPanelId: 'docs', toPanelId: 'review' },
        incoming: { id: 'incoming', fromPanelId: 'review', toPanelId: 'source' },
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

  it('lists the graph from the panel and pastes a reference even without a running agent', async () => {
    supported = false
    await render()
    expect(state.transport).toBeNull()
    expect(state.connected.map((panel) => panel.title)).toEqual(['Docs', 'Review'])
    expect([...state.direct]).toEqual(['docs'])
    state.insert(state.connected[1])
    expect(pasteReference).toHaveBeenCalledExactlyOnceWith('ws', 'source', '"Review" (review, panel review) ')
  })

  it('has nothing while connections are disabled or on a panel that cannot take a prompt', async () => {
    settings.setEnabled(false)
    await render()
    expect(state.connected).toEqual([])
    settings.setEnabled(true)
    await render(docs)
    expect(state.connected).toEqual([])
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
      title: 'Connected panel context.md',
      content: 'what the runtime would send',
    })
  })
})
