// @vitest-environment jsdom
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import { HeldCover, previewSize } from './HeldCover'

vi.mock('../../services/agents', () => ({
  useAgentPanelState: () => ({ agentName: 'Claude Code', present: true, status: 'running' }),
}))

it('says who has the terminal and what its agent does, and takes it on request', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  const element = document.createElement('div')
  const root = createRoot(element)
  const use = vi.fn()
  try {
    await act(async () => root.render(<HeldCover workspaceId="ws" panelId="p" holder={{ name: "Anton's iPhone", kind: 'phone' }} natural={null} background="#000" onSlot={() => {}} onUse={use} />))
    await vi.waitFor(async () => { await act(async () => {}); expect(element.textContent).toContain("In use on Anton's iPhone") })
    expect(element.textContent).toContain('Claude Code is working')
    await act(async () => { element.querySelector('button')!.click() })
    expect(use).toHaveBeenCalledOnce()
  } finally {
    await act(async () => root.unmount())
    vi.unstubAllGlobals()
  }
})

it('keeps the small terminal readable, cutting off what does not fit the panel', () => {
  expect(previewSize({ width: 1000, height: 200 }, { width: 560, height: 600 }, 'computer')).toEqual({ width: 480, height: 140, beside: false })
  expect(previewSize({ width: 800, height: 400 }, { width: 560, height: 200 }, 'computer')).toBeNull()
})

it('keeps a phone’s shape, with the name beside it in a panel wider than tall', () => {
  expect(previewSize({ width: 400, height: 1200 }, { width: 560, height: 336 }, 'phone')).toEqual({ width: 118, height: 264, beside: true })
  expect(previewSize({ width: 400, height: 1200 }, { width: 500, height: 800 }, 'phone')).toEqual({ width: 280, height: 610, beside: false })
})
