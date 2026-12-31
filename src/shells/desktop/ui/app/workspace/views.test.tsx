import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installClientUi } from '@kernel/interaction'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import type { ChannelEvent } from '@kernel/rpc/contract'
import { registerPanelDefinitions } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import type { AgentAvailability } from '@services/agents/contract'
import { fakeStream } from '@services/agents/client/testing'
import { spawnFlyoutFor } from '../../client/layout/canvas/toolbarItems'
import { openTestDocument } from '../../client/layout/canvas/testing'
import { canvasDocument } from '../../client/layout/canvas/testing.canvas'
import { registerWorkspaceViews } from './views'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
const stops: (() => void)[] = []
const start = vi.fn()
const showError = vi.fn()

beforeEach(() => {
  registerPanelDefinitions([...PANEL_DEFINITIONS])
  installClientUi({ showError } as never)
  const stream = fakeStream<ChannelEvent<AgentAvailability, AgentAvailability>>()
  stops.push(setWorkspaceResolver((id) => id === 'ws' ? { agents: { availability: () => stream.sub, start } } as never : null))
  stops.push(openTestDocument('ws', canvasDocument([])))
  stops.push(registerWorkspaceViews())
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  const Flyout = spawnFlyoutFor('terminal')!.Component
  act(() => root.render(<Flyout workspaceId="ws" canvasId="c1" side="up" onClose={() => {}} onShown={() => {}} />))
  act(() => stream.emit({ kind: 'snapshot', snapshot: { types: [{ agentId: 'codex', ready: true }], snapshot: { agents: [] } } } as never))
})
afterEach(() => {
  act(() => root.unmount())
  host.remove()
  for (const stop of stops.splice(0).reverse()) stop()
  vi.clearAllMocks()
})

const pick = () => act(async () => { host.querySelector<HTMLElement>('[aria-label="New Codex"]')!.click() })

it('an agent picked over the new-terminal button starts on this canvas', async () => {
  start.mockResolvedValue({ panelId: 'p1', agentId: 'codex' })
  await pick()
  expect(start).toHaveBeenCalledExactlyOnceWith({ agentId: 'codex', at: expect.objectContaining({ to: 'canvas', canvasId: 'c1' }) })
  expect(showError).not.toHaveBeenCalled()
})

it('says why an agent could not start', async () => {
  start.mockRejectedValue(new Error('agent-hooks-not-ready'))
  await pick()
  await vi.waitFor(() => expect(showError).toHaveBeenCalledExactlyOnceWith(expect.stringContaining('agent-hooks-not-ready')))
})
