import { expect, it } from 'vitest'
import { rect } from '@workspace/canvas/contract'
import { applyOp } from '@workspace/document/contract'
import { thingsInWindow } from './selection'
import { canvasDocument } from './testing.canvas'

it('a selection window takes the panels, notes and skills it touches, and only the areas it holds whole', () => {
  let doc = canvasDocument([{ nodeId: 'in', panelId: 'p', rect: rect(100, 100, 200, 200) }, { nodeId: 'out', panelId: 'q', rect: rect(2000, 0, 200, 200) }])
  for (const change of [
    { kind: 'addArea', canvasId: 'c1', area: { id: 'around', rect: rect(0, 0, 1000, 1000), title: '' } },
    { kind: 'addArea', canvasId: 'c1', area: { id: 'inner', rect: rect(350, 100, 100, 100), title: '' } },
    { kind: 'addNote', canvasId: 'c1', note: { id: 'n', rect: rect(400, 250, 200, 200), text: '' } },
    { kind: 'addSkill', canvasId: 'c1', skill: { id: 's', rect: rect(100, 280, 240, 40), names: ['pdf'] } },
    { kind: 'addNote', canvasId: 'c1', note: { id: 'far', rect: rect(700, 700, 200, 200), text: '' } },
  ] as const) doc = applyOp(doc, change as never).doc
  const canvas = doc.canvases.c1
  expect(thingsInWindow(rect(150, 50, 350, 250), Object.values(canvas.nodes), canvas)).toEqual({
    nodes: ['in'],
    items: [{ kind: 'area', id: 'inner' }, { kind: 'note', id: 'n' }, { kind: 'skill', id: 's' }],
  })
})
