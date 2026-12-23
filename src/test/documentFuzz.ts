// Seeded random document changes for property tests (the op convergence test,
// undo round trips). Most changes are valid against the document they are
// made for; some name ids that never existed, and applied to a different
// document (another client's view) many turn stale. Not part of the contract
// entry; tests import it directly.

import { rect, type Rect } from '@workspace/canvas/contract'
import {
  allStacks,
  AREA_PORTS,
  panelEnd,
  PANEL_TYPES,
  visitDock,
  type DocChange,
  type PanelRecord,
  type PanelType,
  type PlaceTarget,
  type RelationEnd,
  type SplitSide,
  type WorkspaceDocument,
} from '@workspace/document/contract'

export interface Rng {
  next(): number
  int(n: number): number
  pick<T>(items: readonly T[]): T
  chance(p: number): boolean
}

/** mulberry32 */
export function createRng(seed: number): Rng {
  let a = seed >>> 0
  const next = () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
  return {
    next,
    int: (n) => Math.floor(next() * n),
    pick: (items) => items[Math.floor(next() * items.length)],
    chance: (p) => next() < p,
  }
}

const SIDES: SplitSide[] = ['left', 'right', 'top', 'bottom']

function randomRect(rng: Rng): Rect {
  return rect(rng.int(40) * 20 - 400, rng.int(40) * 20 - 400, 200 + rng.int(20) * 20, 150 + rng.int(20) * 20)
}

function randomTarget(doc: WorkspaceDocument, rng: Rng, newId: () => string, canvasPanel: boolean): PlaceTarget {
  const stacks = canvasPanel ? [] : allStacks(doc)
  const canvases = Object.keys(doc.canvases)
  const roll = rng.int(10)
  if (roll < 4 && stacks.length) {
    const { dock, stack } = rng.pick(stacks)
    const after = rng.chance(0.2) ? null : rng.chance(0.3) ? 'no-such-panel' : rng.chance(0.5) ? rng.pick(stack.panels) : undefined
    return { to: 'stack', dock, stackId: stack.id, after }
  }
  if (roll < 6 && stacks.length) {
    const { dock } = rng.pick(stacks)
    const ids: string[] = []
    visitDock(doc.canvases[dock.canvasId].nodes[dock.nodeId].dock, (n) => { ids.push(n.id) })
    return { to: 'split', dock, beside: rng.pick(ids), side: rng.pick(SIDES), stackId: newId(), splitId: newId() }
  }
  if (roll < 8 && canvases.length && !canvasPanel) {
    return { to: 'canvas', canvasId: rng.pick(canvases), nodeId: newId(), stackId: newId(), rect: randomRect(rng) }
  }
  const windows = Object.keys(doc.windows)
  return { to: 'window', windowId: rng.chance(0.6) ? rng.pick(windows) : newId() }
}

function randomRecord(rng: Rng, newId: () => string, type: PanelType): PanelRecord {
  const record: PanelRecord = { id: newId(), type, title: `${type} ${rng.int(100)}`, fields: {} }
  if (type === 'canvas') record.canvasId = newId()
  if (rng.chance(0.3)) record.fields = { n: rng.int(10) }
  return record
}

/** One random change for `doc`. */
export function randomChange(doc: WorkspaceDocument, rng: Rng, newId: () => string): DocChange {
  const panels = Object.values(doc.panels)
  const panelIds = panels.map((p) => p.id)
  const someId = () => (panelIds.length && !rng.chance(0.05) ? rng.pick(panelIds) : 'no-such-panel')
  const splits: string[] = []
  for (const c of Object.values(doc.canvases)) {
    for (const n of Object.values(c.nodes)) visitDock(n.dock, (d) => { if (d.kind === 'split') splits.push(d.id) })
  }
  const detached = Object.values(doc.windows).filter((w) => w.kind === 'detached')
  const canvases = Object.values(doc.canvases).filter((c) => Object.keys(c.nodes).length > 0)
  const relations = Object.values(doc.relations)
  const worktrees = Object.values(doc.worktrees)

  const roll = rng.int(100)
  if (roll < 22 || panelIds.length < 2) {
    const type = rng.chance(0.12) ? 'canvas' : rng.pick(PANEL_TYPES.filter((t) => t !== 'canvas'))
    const record = randomRecord(rng, newId, type)
    return { kind: 'addPanel', record, at: randomTarget(doc, rng, newId, type === 'canvas') }
  }
  if (roll < 45) {
    const id = someId()
    return { kind: 'placePanel', id, at: randomTarget(doc, rng, newId, doc.panels[id]?.type === 'canvas') }
  }
  if (roll < 52) {
    const ids = [someId()]
    if (rng.chance(0.3)) ids.push(someId())
    return { kind: 'removePanels', ids: [...new Set(ids)] }
  }
  if (roll < 60) {
    const id = someId()
    const patch = rng.pick([
      { title: `t${rng.int(100)}` },
      { worktreeId: worktrees.length && rng.chance(0.7) ? rng.pick(worktrees).id : null },
      { fields: { n: rng.chance(0.3) ? null : rng.int(10), m: rng.int(3) } },
    ])
    return { kind: 'updatePanel', id, patch }
  }
  if (roll < 63) {
    const id = someId()
    const old = doc.panels[id]
    const type = rng.chance(0.2) ? 'canvas' : rng.pick(PANEL_TYPES.filter((t) => t !== 'canvas'))
    const record = randomRecord(rng, newId, type)
    return { kind: 'replacePanel', record: { ...record, id: old ? id : record.id } }
  }
  if (roll < 70 && splits.length) {
    return { kind: 'setSplitRatio', splitId: rng.pick(splits), ratios: [1 + rng.int(4), 1 + rng.int(4)] }
  }
  if (roll < 81 && canvases.length) {
    const canvas = rng.pick(canvases)
    const nodes = Object.keys(canvas.nodes)
    return { kind: 'setNodeRects', canvasId: canvas.id, rects: [{ nodeId: rng.pick(nodes), rect: randomRect(rng) }] }
  }
  if (roll < 83 && detached.length) {
    return { kind: 'closeWindow', windowId: rng.pick(detached).id }
  }
  const allCanvases = Object.values(doc.canvases)
  if (roll < 86 && allCanvases.length) {
    const canvas = rng.pick(allCanvases)
    const areas = Object.keys(canvas.areas)
    const notes = Object.keys(canvas.notes)
    const skills = Object.keys(canvas.skills)
    const pick = rng.int(9)
    if (pick === 0) return { kind: 'addArea', canvasId: canvas.id, area: { id: newId(), rect: randomRect(rng), title: `a${rng.int(9)}`, ...(worktrees.length && rng.chance(0.5) ? { worktreeId: rng.pick(worktrees).id } : {}) } }
    if (pick === 1) return { kind: 'addNote', canvasId: canvas.id, note: { id: newId(), rect: randomRect(rng), text: `n${rng.int(9)}`, ...(rng.chance(0.5) ? { author: 'x' } : {}) } }
    if (pick === 2 && areas.length) return { kind: 'updateArea', canvasId: canvas.id, id: rng.pick(areas), patch: rng.pick([{ rect: randomRect(rng) }, { title: `t${rng.int(9)}` }, { color: rng.chance(0.5) ? null : 'blue' }, { worktreeId: null }]) }
    if (pick === 3 && notes.length) return { kind: 'updateNote', canvasId: canvas.id, id: rng.pick(notes), patch: rng.pick([{ rect: randomRect(rng) }, { text: `t${rng.int(9)}` }, { color: rng.chance(0.5) ? null : 'blue' }]) }
    if (pick === 5) return { kind: 'addSkill', canvasId: canvas.id, skill: { id: newId(), rect: randomRect(rng), names: [`s${rng.int(3)}`] } }
    if (pick === 6 && skills.length) return { kind: 'updateSkill', canvasId: canvas.id, id: rng.pick(skills), patch: rng.pick([{ rect: randomRect(rng) }, { names: [`s${rng.int(3)}`, 'more'] }, { color: rng.chance(0.5) ? null : 'blue' }]) }
    if (pick === 7) return { kind: 'removeSkill', canvasId: canvas.id, id: skills.length ? rng.pick(skills) : 'no-such-skill' }
    if (pick === 4) return { kind: 'removeArea', canvasId: canvas.id, id: areas.length ? rng.pick(areas) : 'no-such-area' }
    return { kind: 'removeNote', canvasId: canvas.id, id: notes.length ? rng.pick(notes) : 'no-such-note' }
  }
  if (roll < 88) {
    const canvas = canvases.length ? rng.pick(canvases) : undefined
    const end = (): RelationEnd => {
      const areas = Object.keys(canvas?.areas ?? {})
      const notes = Object.keys(canvas?.notes ?? {})
      const skills = Object.keys(canvas?.skills ?? {})
      const pick = rng.int(4)
      if (pick === 0 && areas.length) return { kind: 'area', id: rng.pick(areas), port: rng.pick([...AREA_PORTS]) }
      if (pick === 1 && notes.length) return { kind: 'note', id: rng.pick(notes) }
      if (pick === 2 && skills.length) return { kind: 'skill', id: rng.pick(skills) }
      return panelEnd(someId())
    }
    return { kind: 'addRelation', relation: { id: newId(), from: end(), to: end() } }
  }
  if (roll < 91 && relations.length) {
    return { kind: 'updateRelation', id: rng.pick(relations).id, patch: rng.chance(0.5) ? { waypoint: null } : { waypoint: { x: rng.int(99), y: 1 } } }
  }
  if (roll < 93 && relations.length) return { kind: 'removeRelation', id: rng.pick(relations).id }
  if (roll < 97) {
    const old = worktrees.length && rng.chance(0.5) ? rng.pick(worktrees) : null
    return {
      kind: 'setWorktree',
      worktree: {
        id: old?.id ?? newId(),
        path: old?.path ?? `/repo/.cate/worktrees/${rng.int(1000)}`,
        color: rng.pick(['#f00', '#0f0', '#00f']),
        status: rng.pick(['creating', 'ready', 'removing'] as const),
      },
    }
  }
  return { kind: 'removeWorktree', id: worktrees.length ? rng.pick(worktrees).id : 'no-such-worktree' }
}
