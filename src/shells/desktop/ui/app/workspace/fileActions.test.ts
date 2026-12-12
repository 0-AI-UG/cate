import { beforeEach, describe, expect, it, vi } from 'vitest'

const openLink = vi.fn(async () => 'panel')
vi.mock('../../client/layout/canvas', () => ({ activeCanvasId: () => null, createPanelOnCanvas: vi.fn() }))
vi.mock('@client/host', () => ({
  createPanel: vi.fn(),
  newPanelNear: () => null,
  openLink,
  panelTypeOpening: () => 'editor',
}))

const { openDroppedFiles } = await import('./fileActions')

describe('openDroppedFiles', () => {
  beforeEach(() => openLink.mockClear())

  it('opens a dropped search match at its line', () => {
    openDroppedFiles('ws', ['/r/a.ts'], {}, { path: '/r/a.ts', line: 12, column: 3 })
    expect(openLink).toHaveBeenCalledWith('ws', { kind: 'file', path: '/r/a.ts', line: 12, column: 3 }, { place: expect.any(Function) })
  })

  it('opens plain dropped files without moving them', () => {
    openDroppedFiles('ws', ['/r/a.ts', '/r/b.ts'], {}, null)
    expect(openLink.mock.calls.map((call) => (call as unknown[])[1])).toEqual([{ kind: 'file', path: '/r/a.ts' }, { kind: 'file', path: '/r/b.ts' }])
  })
})
