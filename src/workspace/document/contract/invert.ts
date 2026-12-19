// Undo (section 13.6). The inverse of an op is computed against the document
// the op applied to. It names the old ids again (a removed stack comes back
// under its own id) so a later undo of the undo still lines up. When the
// inverse is sent later, `applicable` drops the parts that no longer apply:
// what is gone, and what someone changed since the op set it.

import { jsonEqual } from '@kernel/state/contract'
import { applyOp } from './apply'
import { removalSet } from './apply'
import {
  dockStacks,
  findDockNode,
  findSplit,
  findStack,
  parentOf,
  splitNeedsNode,
  visitDock,
  type DockNode,
  type DockNodeId,
  type SplitSide,
} from './dock'
import { addItemChange, canvasItems, itemsOf } from './items'
import { opChanges, type DocBatch, type DocChange, type DocOp, type PanelPatch, type PlaceTarget, type RelationPatch } from './ops'
import { docIndex, dockOf, placementOf } from './placement'
import { documentOrder } from './selectors'
import type { CanvasItemKind, CanvasModel, PanelId, WorkspaceDocument } from './schema'

type Doc = WorkspaceDocument

/** The changes that undo `op`, computed against `before`, the document it
 *  applied to. Empty when the op fails on `before`. `newId` is called only
 *  when an old id cannot be reused. */
export function invertOp(before: Doc, op: DocOp | DocChange | DocBatch, newId: () => string): DocChange[] {
  const parts: DocChange[][] = []
  let doc = before
  for (const change of opChanges(op)) {
    const result = applyOp(doc, change)
    if (result.error) return []
    const inverse = invertChange(doc, result.doc, change, newId)
    parts.push([...inverse, ...restoreRatios(doc, applyOp(result.doc, { kind: 'batch', changes: inverse }).doc)])
    doc = result.doc
  }
  return parts.reverse().flat()
}

/** The changes that still apply to `doc`, in order, each tried on the result
 *  of the ones kept before it. With `after`, the document the inverted op
 *  left, a value the op set that `doc` no longer holds (someone changed it
 *  since) is left as it is: that field, rect or ratio is dropped, and a
 *  replaced record that changed since is not put back. */
export function applicable(doc: Doc, changes: readonly DocChange[], after?: Doc): DocChange[] {
  const kept: DocChange[] = []
  const now = doc
  for (const original of changes) {
    const change = withLiveNodes(doc, after ? unchangedPart(now, after, original) : original)
    if (!change) continue
    const result = applyOp(doc, change)
    if (result.error) continue
    kept.push(change)
    doc = result.doc
  }
  return kept
}

/** `change` without the rects of nodes `doc` no longer has, so one closed
 *  panel does not keep the others of a move from going back. */
function withLiveNodes(doc: Doc, change: DocChange | null): DocChange | null {
  if (change?.kind !== 'setNodeRects') return change
  const nodes = doc.canvases[change.canvasId]?.nodes
  const rects = change.rects.filter(({ nodeId }) => nodes?.[nodeId])
  return rects.length ? { ...change, rects } : null
}

/** The part of `change` (an inverse) whose target `now` still holds as the
 *  op left it in `after`, or null when nothing is left. */
function unchangedPart(now: Doc, after: Doc, change: DocChange): DocChange | null {
  switch (change.kind) {
    case 'replacePanel':
      return jsonEqual(now.panels[change.record.id], after.panels[change.record.id]) ? change : null
    case 'updatePanel': {
      const a = after.panels[change.id]
      const n = now.panels[change.id]
      if (!a || !n) return change
      const patch: PanelPatch = {}
      if (change.patch.title !== undefined && n.title === a.title) patch.title = change.patch.title
      if (change.patch.worktreeId !== undefined && (n.worktreeId ?? null) === (a.worktreeId ?? null)) patch.worktreeId = change.patch.worktreeId
      if (change.patch.fields) {
        const fields = Object.entries(change.patch.fields).filter(([key]) => jsonEqual(n.fields[key] ?? null, a.fields[key] ?? null))
        if (fields.length) patch.fields = Object.fromEntries(fields)
      }
      return Object.keys(patch).length ? { ...change, patch } : null
    }
    case 'updateRelation': {
      const a = after.relations[change.id]
      const n = now.relations[change.id]
      if (!a || !n) return change
      const patch = Object.fromEntries(Object.entries(change.patch).filter(([key]) =>
        jsonEqual(n[key as keyof RelationPatch] ?? null, a[key as keyof RelationPatch] ?? null)))
      return Object.keys(patch).length ? { ...change, patch } : null
    }
    case 'setNodeRects': {
      const a = after.canvases[change.canvasId]?.nodes
      const n = now.canvases[change.canvasId]?.nodes
      if (!a || !n) return change
      const rects = change.rects.filter(({ nodeId }) => !a[nodeId] || !n[nodeId] || jsonEqual(n[nodeId].rect, a[nodeId].rect))
      return rects.length ? { ...change, rects } : null
    }
    case 'setSplitRatio': {
      const a = splitRatios(after, change.splitId)
      const n = splitRatios(now, change.splitId)
      return !a || !n || jsonEqual(n, a) ? change : null
    }
    case 'setWorktree':
    case 'removeWorktree': {
      const id = change.kind === 'setWorktree' ? change.worktree.id : change.id
      return jsonEqual(now.worktrees[id], after.worktrees[id]) ? change : null
    }
    case 'updateArea':
      return unchangedItemPart(now, after, 'area', change)
    case 'updateNote':
      return unchangedItemPart(now, after, 'note', change)
    case 'updateSkill':
      return unchangedItemPart(now, after, 'skill', change)
    case 'addPanel':
    case 'removePanels':
    case 'placePanel':
    case 'closeWindow':
    case 'addRelation':
    case 'removeRelation':
    case 'addArea':
    case 'removeArea':
    case 'addNote':
    case 'removeNote':
    case 'addSkill':
    case 'removeSkill':
      return change
  }
}

function unchangedItemPart(now: Doc, after: Doc, kind: CanvasItemKind, change: Extract<DocChange, { kind: 'updateArea' | 'updateNote' | 'updateSkill' }>): DocChange | null {
  const fieldsIn = (doc: Doc) => {
    const canvas = doc.canvases[change.canvasId]
    return canvas && itemsOf(canvas, kind)[change.id] as unknown as Record<string, unknown> | undefined
  }
  const a = fieldsIn(after)
  const n = fieldsIn(now)
  if (!a || !n) return change
  const patch = Object.fromEntries(Object.entries(change.patch).filter(([field]) => jsonEqual(n[field] ?? null, a[field] ?? null)))
  return Object.keys(patch).length ? { ...change, patch } as DocChange : null
}

function splitRatios(doc: Doc, splitId: string): number[] | undefined {
  const ref = docIndex(doc).splits.get(splitId)
  return ref && findSplit(dockOf(doc, ref), splitId)?.ratios
}

function invertChange(before: Doc, after: Doc, change: DocChange, newId: () => string): DocChange[] {
  switch (change.kind) {
    case 'addPanel':
      return [{ kind: 'removePanels', ids: [change.record.id] }]
    case 'replacePanel':
      return [{ kind: 'replacePanel', record: before.panels[change.record.id] }]
    case 'updatePanel': {
      const old = before.panels[change.id]
      const patch: PanelPatch = {}
      if (change.patch.title !== undefined) patch.title = old.title
      if (change.patch.worktreeId !== undefined) patch.worktreeId = old.worktreeId ?? null
      if (change.patch.fields) {
        patch.fields = Object.fromEntries(Object.keys(change.patch.fields).map((key) => [key, old.fields[key] ?? null]))
      }
      return [{ kind: 'updatePanel', id: change.id, patch }]
    }
    case 'removePanels':
      return restore(before, after, removalSet(before, change.ids), 'add', newId)
    case 'closeWindow':
      return restore(before, after, removalSet(before, before.windows[change.windowId].panels), 'add', newId)
    case 'placePanel':
      return restore(before, after, new Set([change.id]), 'move', newId)
    case 'setSplitRatio': {
      const ref = docIndex(before).splits.get(change.splitId)!
      const split = findSplit(dockOf(before, ref), change.splitId)!
      return [{ kind: 'setSplitRatio', splitId: change.splitId, ratios: split.ratios }]
    }
    case 'setNodeRects': {
      const nodes = before.canvases[change.canvasId].nodes
      return [{ kind: 'setNodeRects', canvasId: change.canvasId, rects: change.rects.map(({ nodeId }) => ({ nodeId, rect: nodes[nodeId].rect })) }]
    }
    case 'addRelation':
      return [{ kind: 'removeRelation', id: change.relation.id }]
    case 'updateRelation': {
      const old = before.relations[change.id]
      const patch: RelationPatch = {}
      for (const key of Object.keys(change.patch) as (keyof RelationPatch)[]) {
        if (change.patch[key] !== undefined) (patch as Record<string, unknown>)[key] = old[key] ?? null
      }
      return [{ kind: 'updateRelation', id: change.id, patch }]
    }
    case 'removeRelation':
      return [{ kind: 'addRelation', relation: before.relations[change.id] }]
    case 'addArea':
      return [{ kind: 'removeArea', canvasId: change.canvasId, id: change.area.id }]
    case 'removeArea':
      return [{ kind: 'addArea', canvasId: change.canvasId, area: before.canvases[change.canvasId].areas[change.id] }, ...removedRelations(before, after)]
    case 'updateArea':
      return [{ kind: 'updateArea', canvasId: change.canvasId, id: change.id, patch: oldValues(before.canvases[change.canvasId], 'area', change.id, change.patch) }]
    case 'addNote':
      return [{ kind: 'removeNote', canvasId: change.canvasId, id: change.note.id }]
    case 'removeNote':
      return [{ kind: 'addNote', canvasId: change.canvasId, note: before.canvases[change.canvasId].notes[change.id] }, ...removedRelations(before, after)]
    case 'updateNote':
      return [{ kind: 'updateNote', canvasId: change.canvasId, id: change.id, patch: oldValues(before.canvases[change.canvasId], 'note', change.id, change.patch) }]
    case 'addSkill':
      return [{ kind: 'removeSkill', canvasId: change.canvasId, id: change.skill.id }]
    case 'removeSkill':
      return [{ kind: 'addSkill', canvasId: change.canvasId, skill: before.canvases[change.canvasId].skills[change.id] }, ...removedRelations(before, after)]
    case 'updateSkill':
      return [{ kind: 'updateSkill', canvasId: change.canvasId, id: change.id, patch: oldValues(before.canvases[change.canvasId], 'skill', change.id, change.patch) }]
    case 'setWorktree': {
      const old = before.worktrees[change.worktree.id]
      return [old ? { kind: 'setWorktree', worktree: old } : { kind: 'removeWorktree', id: change.worktree.id }]
    }
    case 'removeWorktree':
      return [{ kind: 'setWorktree', worktree: before.worktrees[change.id] }]
  }
}

/** The values `patch` overwrote in an item, null for fields it lacked. */
function oldValues(canvas: CanvasModel, kind: CanvasItemKind, id: string, patch: object): Record<string, never> {
  const old = itemsOf(canvas, kind)[id] as unknown as Record<string, unknown>
  return Object.fromEntries(Object.entries(patch).filter(([, value]) => value !== undefined)
    .map(([field]) => [field, old[field] ?? null])) as Record<string, never>
}

/** The relations that went with something removed, back. */
function removedRelations(before: Doc, after: Doc): DocChange[] {
  return Object.values(before.relations).flatMap((relation) =>
    after.relations[relation.id] ? [] : [{ kind: 'addRelation' as const, relation }])
}

/** Put `panels` back where they were in `before`: re-add them (`add`) or move
 *  them (`move`), in document order so each one's neighbours are back first,
 *  then restore their relations. */
function restore(before: Doc, after: Doc, panels: Set<PanelId>, mode: 'add' | 'move', newId: () => string): DocChange[] {
  const changes: DocChange[] = []
  let sim = after
  const push = (change: DocChange) => {
    const result = applyOp(sim, change)
    if (result.error) return
    sim = result.doc
    changes.push(change)
  }

  for (const id of documentOrder(before)) {
    if (!panels.has(id)) continue
    const at = targetLike(before, sim, id, newId)
    if (!at) continue
    push(mode === 'add' ? { kind: 'addPanel', record: before.panels[id], at } : { kind: 'placePanel', id, at })
  }
  if (mode === 'add') {
    // A canvas panel brought back gets its items back.
    for (const id of panels) {
      const canvas = before.panels[id].canvasId !== undefined ? before.canvases[before.panels[id].canvasId!] : undefined
      if (!canvas) continue
      for (const item of canvasItems(canvas)) push(addItemChange(canvas.id, item))
    }
    for (const change of removedRelations(before, after)) push(change)
  }
  return changes
}

/** Split ratios that differ from `before` in splits both documents have,
 *  set back. Inserting and removing a child equalises or rescales them. */
function restoreRatios(before: Doc, doc: Doc): DocChange[] {
  const changes: DocChange[] = []
  const trees = Object.values(before.canvases).flatMap((c) => Object.values(c.nodes).map((n) => n.dock))
  for (const tree of trees) {
    visitDock(tree, (node) => {
      if (node.kind !== 'split') return
      const ref = docIndex(doc).splits.get(node.id)
      const now = ref && findSplit(dockOf(doc, ref), node.id)
      if (!now || now.children.length !== node.ratios.length) return
      if (now.ratios.every((r, i) => Math.abs(r - node.ratios[i]) < 1e-9)) return
      changes.push({ kind: 'setSplitRatio', splitId: node.id, ratios: node.ratios })
    })
  }
  return changes
}

/** A target that puts `panelId` into `sim` where it was in `before`. */
function targetLike(before: Doc, sim: Doc, panelId: PanelId, newId: () => string): PlaceTarget | null {
  const placement = placementOf(before, panelId)
  if (!placement) return null
  if (placement.kind === 'window') {
    const list = before.windows[placement.windowId].panels
    const now = sim.windows[placement.windowId]?.panels ?? []
    return { to: 'window', windowId: placement.windowId, after: previousIn(list, placement.index, panelId, now) }
  }
  const dock = placement.dock
  const beforeTree = dockOf(before, dock)!
  const stack = findStack(beforeTree, placement.stackId)!
  const free = (id: string) => docIndex(sim).stacks.has(id) || docIndex(sim).splits.has(id) ? newId() : id
  const simTree = dockOf(sim, dock)

  if (!simTree) {
    if (!sim.canvases[dock.canvasId]) return null
    const node = before.canvases[dock.canvasId].nodes[dock.nodeId]
    const nodeId = docIndex(sim).nodes.has(node.id) ? newId() : node.id
    return { to: 'canvas', canvasId: dock.canvasId, nodeId, stackId: free(stack.id), rect: node.rect }
  }

  const simStack = findStack(simTree, stack.id)
  if (simStack) return { to: 'stack', dock, stackId: stack.id, after: previousIn(stack.panels, placement.index, panelId, simStack.panels) }

  // The stack is gone: recreate it beside its nearest surviving neighbour,
  // climbing the old tree until one side still exists.
  let node: DockNode = stack
  for (;;) {
    const parent = parentOf(beforeTree, node.id)
    if (!parent) break
    const { parent: split, index } = parent
    const horizontal = split.direction === 'horizontal'
    const beside = (rep: DockNodeId, side: SplitSide): PlaceTarget => ({
      to: 'split',
      dock,
      beside: rep,
      side,
      stackId: free(stack.id),
      splitId: splitNeedsNode(simTree, rep, side) && (docIndex(sim).splits.has(split.id) || docIndex(sim).stacks.has(split.id))
        ? newId()
        : split.id,
    })
    for (let j = index - 1; j >= 0; j--) {
      const rep = survivor(simTree, split.children[j], true)
      if (rep) return beside(rep, horizontal ? 'right' : 'bottom')
    }
    for (let j = index + 1; j < split.children.length; j++) {
      const rep = survivor(simTree, split.children[j], false)
      if (rep) return beside(rep, horizontal ? 'left' : 'top')
    }
    node = split
  }
  return { to: 'stack', dock, stackId: dockStacks(simTree)[0].id }
}

/** The nearest panel before `index` in the old list that `now` still has:
 *  what a panel goes back after; null for first. */
function previousIn(list: readonly PanelId[], index: number, panelId: PanelId, now: readonly PanelId[]): PanelId | null {
  for (let i = index - 1; i >= 0; i--) {
    if (list[i] !== panelId && now.includes(list[i])) return list[i]
  }
  return null
}

/** The node standing in `tree` for an old node: itself, or for a split that
 *  collapsed, its surviving child nearest the side we come from. */
function survivor(tree: DockNode, old: DockNode, fromEnd: boolean): DockNodeId | null {
  if (findDockNode(tree, old.id)) return old.id
  if (old.kind === 'stack') return null
  const children = fromEnd ? [...old.children].reverse() : old.children
  for (const child of children) {
    const rep = survivor(tree, child, fromEnd)
    if (rep) return rep
  }
  return null
}
