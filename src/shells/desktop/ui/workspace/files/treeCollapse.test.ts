// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from 'vitest'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { UI_STATE_DOCUMENT, createUiStateStore, installUiState } from '../../kernel/state'
import { canvasKey, toggleCollapsed, useTreeCollapseStore } from './treeCollapse'

describe('treeCollapse', () => {
  let device: ReturnType<typeof createMemoryDeviceStore>

  beforeEach(async () => {
    device = createMemoryDeviceStore()
    const store = createUiStateStore(device)
    await store.load()
    installUiState(store)
  })

  afterEach(() => installUiState(null))

  it('keys are workspace-scoped', () => {
    expect(canvasKey('w1', 'c1')).not.toBe(canvasKey('w2', 'c1'))
    expect(canvasKey('w1', 'c1')).toBe('w1:canvas:c1')
  })

  it('defaults to expanded and toggles both ways', () => {
    const key = canvasKey('w1', 'c1')
    expect(useTreeCollapseStore.getState().collapsed.has(key)).toBe(false)
    toggleCollapsed(key)
    expect(useTreeCollapseStore.getState().collapsed.has(key)).toBe(true)
    toggleCollapsed(key)
    expect(useTreeCollapseStore.getState().collapsed.has(key)).toBe(false)
  })

  it('writes collapsed keys to the device ui-state so they survive a restart', async () => {
    toggleCollapsed(canvasKey('w1', 'c1'))
    await Promise.resolve()
    expect(await device.get(UI_STATE_DOCUMENT)).toMatchObject({ sidebarTreeCollapsed: ['w1:canvas:c1'] })
    toggleCollapsed(canvasKey('w1', 'c1'))
    await Promise.resolve()
    expect(await device.get(UI_STATE_DOCUMENT)).toMatchObject({ sidebarTreeCollapsed: [] })
  })

  it('follows an external edit of ui-state', () => {
    device.change(UI_STATE_DOCUMENT, { sidebarTreeCollapsed: ['w1:canvas:c1'] })
    expect(useTreeCollapseStore.getState().collapsed.has('w1:canvas:c1')).toBe(true)
  })
})
