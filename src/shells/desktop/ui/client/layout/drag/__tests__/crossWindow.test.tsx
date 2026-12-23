// A drag relayed from another window of this client: this window mirrors it
// through its own runtime and, on release, claims the drop through the shell
// before it sends the placement op.

import { afterEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import type { Point } from '@workspace/canvas/contract'
import { MAIN_WINDOW, placementOf } from '@workspace/document/contract'
import { add, buildDocument } from '../../../../../../../test/clientWorkspace'
import { setupCrossWindowDrops, shouldIgnoreDragEnd } from '../crossWindow'
import type { CrossWindowDrag, CrossWindowPort } from '../ports'
import { domDropEnvironment } from '../resolve'
import { WS, renderScene, type Scene } from './harness'

const main = { windowId: MAIN_WINDOW }

function relay(claim = true) {
  let pointer: ((drag: CrossWindowDrag, screen: Point) => void) | null = null
  let end: ((dragId: string) => void) | null = null
  const port: CrossWindowPort = {
    begin: vi.fn(),
    cancel: vi.fn(),
    release: vi.fn(),
    onPointer: (listener) => { pointer = listener; return () => { pointer = null } },
    onEnd: (listener) => { end = listener; return () => { end = null } },
    claim: vi.fn().mockResolvedValue(claim),
  }
  return {
    port,
    move: (drag: CrossWindowDrag, p: Point) => act(() => pointer?.(drag, p)),
    end: (dragId: string) => act(() => end?.(dragId)),
  }
}

// The panel lives in a detached window rendered by another client window.
function fixture() {
  return buildDocument([
    add('p1', { to: 'window', ...main }),
    add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' }),
    add('far', { to: 'window', windowId: 'W1' }),
  ])
}

const drag = (dragId = 'd1'): CrossWindowDrag => ({
  dragId, workspaceId: WS, panelId: 'far', panelType: 'terminal', title: 'far', size: { width: 300, height: 200 }, grab: { x: 12, y: 12 },
})

let scene: Scene | null = null
let stop: (() => void) | null = null
afterEach(() => {
  stop?.()
  stop = null
  scene?.unmount()
  scene = null
})

function setup(claim = true) {
  scene = renderScene({
    doc: fixture(),
    stacks: { s1: { x: 0, y: 0, w: 400, h: 600 } },
    layouts: { [MAIN_WINDOW]: {
      kind: 'split', id: 'sp', direction: 'horizontal', ratios: [0.5, 0.5],
      children: [{ kind: 'stack', id: 's1', panels: ['p1'] }, { kind: 'stack', id: 's2', panels: ['cv'] }],
    } },
    canvases: [{ canvasId: 'C', rect: { x: 500, y: 0, w: 500, h: 600 } }],
  })
  const r = relay(claim)
  stop = setupCrossWindowDrops(r.port, () => domDropEnvironment(() => false))
  return r
}

describe('a relayed drag', () => {
  it('starts only once the cursor enters, and mirrors its target', () => {
    const r = setup()
    r.move(drag(), { x: -50, y: 10 })
    expect(scene!.drag().isDragging).toBe(false)
    r.move(drag(), { x: 120, y: 15 })
    expect(scene!.drag().source?.origin).toMatchObject({ kind: 'remote' })
    expect(scene!.drag().target).toMatchObject({ kind: 'dock-tab', stackId: 's1' })
  })

  it('an accepted claim on a dock sends the placement from this window', async () => {
    const r = setup()
    r.move(drag(), { x: 120, y: 15 })
    r.end('d1')
    await vi.waitFor(() => expect(placementOf(scene!.doc(), 'far')).toMatchObject({ kind: 'window', windowId: MAIN_WINDOW }))
    // Where it landed is this window's own layout.
    expect(scene!.workspace.layouts.stackOf('far')).toBe('s1')
    expect(r.port.claim).toHaveBeenCalledWith('d1')
    expect(scene!.doc().windows.W1).toBeUndefined()
  })

  it('an accepted claim on a canvas adds a node', async () => {
    const r = setup()
    r.move(drag(), { x: 700, y: 300 })
    expect(scene!.drag().target?.kind).toBe('canvas-add')
    r.end('d1')
    await vi.waitFor(() => expect(placementOf(scene!.doc(), 'far')).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } }))
  })

  it('a refused claim sends nothing', async () => {
    const r = setup(false)
    const seq = scene!.workspace.document.seq
    r.move(drag(), { x: 120, y: 15 })
    r.end('d1')
    await vi.waitFor(() => expect(r.port.claim).toHaveBeenCalled())
    await Promise.resolve()
    expect(scene!.workspace.document.seq).toBe(seq)
    expect(scene!.doc().windows.W1.panels).toEqual(['far'])
  })

  it('no target: no claim, state cleared', () => {
    const r = setup()
    r.move(drag(), { x: 450, y: 300 })
    r.end('d1')
    expect(r.port.claim).not.toHaveBeenCalled()
    expect(scene!.drag().isDragging).toBe(false)
  })

  it('an end for another drag is ignored', () => {
    const r = setup()
    r.move(drag('d1'), { x: 120, y: 15 })
    r.end('other')
    expect(scene!.drag().isDragging).toBe(true)
    r.end('d1')
    expect(scene!.drag().isDragging).toBe(false)
  })

  it('cleanup mid-drag cancels it', () => {
    const r = setup()
    r.move(drag(), { x: 120, y: 15 })
    act(() => { stop?.(); stop = null })
    expect(scene!.drag().isDragging).toBe(false)
  })
})

describe('shouldIgnoreDragEnd', () => {
  it('ignores an end for a different drag', () => {
    expect(shouldIgnoreDragEnd('a', 'b')).toBe(true)
    expect(shouldIgnoreDragEnd('a', 'a')).toBe(false)
  })
})
