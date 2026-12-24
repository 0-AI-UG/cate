// "Where is panel X, and bring it on screen": select the tabs that hide it
// (for a panel on a canvas also the canvas panel's tab), show its window and
// its workspace.
//
// A reveal also focuses the panel; on a canvas it selects the node and leaves
// an intent the canvas view takes to centre it. A peek (a pointer resting on
// something that names the panel) shows it the same way for the moment, without
// focus: the canvas reads `peekedPanelId` to glide to the node, and back when
// the peek ends. Ending a peek puts the tabs and the workspace back; a reveal
// while peeking keeps them.

import { canvasPanelOf, placementOf, windowOf, type PanelId, type StackId } from '@workspace/document/contract'
import { clientStateFor, documentStoreFor, windowLayoutsFor } from '@client/document'

/** Intent kind pushed on a canvas panel: `data` is `{ nodeId, panelId }`. */
export const CANVAS_REVEAL_INTENT = 'canvas.reveal'

export interface RevealHooks {
  /** The workspace this window shows. */
  shownWorkspace?(): string | null
  /** Makes the workspace the one this window shows. */
  selectWorkspace?(workspaceId: string): void | Promise<void>
  /** Brings a document window on screen (raises a detached window, or
   *  switches to it on a client that shows every window in one). */
  showWindow?(workspaceId: string, windowId: string): void
}

let hooks: RevealHooks = {}

export function installRevealHooks(next: RevealHooks): () => void {
  const previous = hooks
  hooks = { ...hooks, ...next }
  return () => { hooks = previous }
}

type ShowMode = 'reveal' | 'peek'

/** Brings the panel on screen; returns what puts its tabs back, or null when
 *  the panel is unknown. */
function show(workspaceId: string, panelId: PanelId, mode: ShowMode): (() => void) | null {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const state = clientStateFor(workspaceId)
  if (!doc || !state) return null
  const placement = placementOf(doc, panelId)
  if (!placement) return null
  const layouts = windowLayoutsFor(workspaceId)
  const tabs = state.getSnapshot().activeTabs
  const changed: Array<[StackId, PanelId | undefined]> = []
  const selectTab = (id: PanelId): void => {
    // No stack here: the panel is in a window this client does not draw.
    const stackId = layouts?.stackOf(id)
    if (!stackId || tabs[stackId] === id) return
    changed.push([stackId, tabs[stackId]])
    state.setActiveTab(stackId, id)
  }
  selectTab(panelId)
  if (placement.kind === 'node') {
    const { canvasId, nodeId } = placement.dock
    const host = canvasPanelOf(doc, canvasId)
    if (host) selectTab(host.id)
    if (mode === 'reveal') {
      state.setSelection(canvasId, { nodes: [nodeId], items: [], active: nodeId })
      if (host) state.pushIntent({ panelId: host.id, kind: CANVAS_REVEAL_INTENT, data: { nodeId, panelId } })
    }
  }
  if (mode === 'peek') state.peek(panelId)
  const windowId = windowOf(doc, panelId)
  if (windowId) hooks.showWindow?.(workspaceId, windowId)
  if (mode === 'reveal') state.focus(panelId)
  return () => { for (const [stackId, id] of changed.reverse()) if (id) state.setActiveTab(stackId, id) }
}

/** The peek in progress: one per client, as there is one pointer. */
let peek: {
  workspaceId: string
  panelId: PanelId
  /** The workspace shown before the first peek, shown again when it ends. */
  returnTo: string | null
  undoTabs: (() => void) | null
} | null = null
/** Bumped by every peek, end and reveal, so a peek that waited for its
 *  workspace does not show after it was replaced. */
let peekToken = 0

/** Ends the peek in progress without undoing anything. Returns what clears
 *  its panel's peek flag (once, and only while the flag still names it). */
function takePeek(): () => void {
  const taken = peek
  peek = null
  peekToken++
  let pending = !!taken
  return () => {
    if (!pending || !taken) return
    pending = false
    const state = clientStateFor(taken.workspaceId)
    if (state?.getSnapshot().peekedPanelId === taken.panelId) state.peek(null)
  }
}

/** Shows a panel for the moment, without focusing it; replaces any peek in
 *  progress. `endPeek` puts everything back, `revealPanel` keeps it. */
export function peekPanel(workspaceId: string, panelId: PanelId): void {
  const previous = peek
  const token = ++peekToken
  const returnTo = previous ? previous.returnTo : hooks.shownWorkspace?.() ?? null
  peek = { workspaceId, panelId, returnTo, undoTabs: null }
  const onScreen = (hooks.shownWorkspace?.() ?? workspaceId) === workspaceId
  // On screen, the previous peek's tabs go back in the same step the new ones
  // show, so a canvas both of them need stays mounted, and its flag is
  // replaced, not cleared, so the view glides straight to the next node. In
  // another workspace the previous peek ends before that workspace opens: this
  // peek may be replaced or end while it waits.
  previous?.undoTabs?.()
  if (previous && (!onScreen || previous.workspaceId !== workspaceId)) clientStateFor(previous.workspaceId)?.peek(null)
  const showNow = (): void => {
    if (peek) peek.undoTabs = show(workspaceId, panelId, 'peek')
  }
  if (onScreen) { showNow(); return }
  void Promise.resolve(hooks.selectWorkspace?.(workspaceId)).then(() => {
    if (peekToken === token) showNow()
  })
}

/** Ends the peek: its tabs, its glide and the workspace go back. */
export function endPeek(): void {
  const ended = peek
  if (!ended) return
  takePeek()()
  ended.undoTabs?.()
  if (ended.returnTo && ended.returnTo !== ended.workspaceId) void hooks.selectWorkspace?.(ended.returnTo)
}

/** Brings a panel on screen and focuses it. With `retry`, waits briefly for
 *  a panel that is not in the document yet (just created elsewhere). It takes
 *  over a peek in progress: what the peek showed stays. */
export async function revealPanel(workspaceId: string, panelId: PanelId, options?: { retry?: boolean }): Promise<boolean> {
  const clearPeek = takePeek()
  // The peek flag goes in the same step the reveal lands, so the canvas never
  // starts back towards where the peek began.
  const once = (): boolean => {
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    if (!doc || !placementOf(doc, panelId)) return false
    clearPeek()
    return show(workspaceId, panelId, 'reveal') !== null
  }
  try {
    await hooks.selectWorkspace?.(workspaceId)
    if (!options?.retry) return once()
    for (let attempt = 0; attempt < 10; attempt++) {
      if (attempt > 0) await new Promise<void>((resolve) => setTimeout(resolve, 50))
      if (once()) return true
    }
    return false
  } finally {
    clearPeek()
  }
}
