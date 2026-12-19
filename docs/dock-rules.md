# Dock behavior and test matrix

This document defines the supported dock transitions. A window in the
workspace document holds a list of panels (architecture 9.1); how they are
arranged into stacks and splits is each client's own window layout, device
state (architecture 12.6). A canvas node holds a mini dock tree in the
document. So there are two kinds of drop:

- A **document op** when the drop changes where a panel is: which window
  holds it, which canvas node, or a node's mini dock arrangement
  (`placePanel`, `setNodeRects`, or a batch). Every client sees it, and it is
  undoable.
- A **layout edit** when the panel stays in the same window and only moves
  inside it (another stack, a split, a new order, a divider ratio). Only this
  client's layout changes; it sends nothing and is not undoable.

A drop into another window is both: one `placePanel { to: 'window' }` for the
membership, plus the spot this client asked for. The client records the spot
in its layout store right before it proposes the op; the reconcile that
follows the op puts the panel there. Other clients show the panel after the
one before it in the window's list. Which tab of a stack is active is client state.

Maximize is client state, so it changes only what this client draws: a
maximized window stack is drawn alone in its window. The document, and every
other client's layout, stay as they are. Canvas nodes have no maximize; a
node's tab moves into the dock instead (a document op plus a layout spot,
below).

## Drag and placement rules

Drop resolution is `src/shells/desktop/ui/client/layout/drag/resolve.ts`;
what each drop does is `drag/commit.ts` there (`dropChanges` returns the
document changes, if any, and the layout spot, if any). The window layout
store and its pure reconcile are `src/client/document/windowLayout.ts`.

| Source | Drop target | Result | Kind | Automated coverage |
|---|---|---|---|---|
| Dock tab | Same stack tab bar | Reorder tabs; a lone tab dropped on its own tab bar is a no-op | Layout edit | `drag/commit.test.ts`, `drag/resolve.test.ts`, `drag/__tests__/scenarios.test.tsx` |
| Dock tab | Another stack tab bar, same window | Move into that stack as a tab | Layout edit | `drag/commit.test.ts`, `drag/__tests__/scenarios.test.tsx` |
| Dock tab | Left/right stack edge, same window | Horizontal split, before/after the target | Layout edit | `drag/commit.test.ts`, `drag/__tests__/scenarios.test.tsx` |
| Dock tab | Top/bottom stack edge, same window | Vertical split, before/after the target | Layout edit | `drag/commit.test.ts` |
| Dock tab | Window edge strip, same window | Split the whole window layout on that side | Layout edit | `drag/commit.test.ts` |
| Dock divider | Drag | New ratios for the split | Layout edit | `dock/DockView.test.tsx` |
| Dock tab | Empty canvas | Create a canvas node containing the panel | Document op | `drag/commit.test.ts`, `drag/__tests__/scenarios.test.tsx` |
| Dock tab | Canvas-node tab bar | Add the panel as a tab of the node | Document op | `drag/commit.test.ts`, `drag/__tests__/scenarios.test.tsx` |
| Dock tab | Canvas-node edge | Add the panel as a split pane of the node | Document op | `drag/commit.test.ts` |
| Canvas node | Empty area of the same canvas | Reposition the node (one `setNodeRects`, size kept); a selected group moves together | Document op | `drag/commit.test.ts`, `drag/__tests__/scenarios.test.tsx` |
| Canvas node/pane | Another canvas-node tab bar | Merge into the target as tabs; the emptied source node is removed | Document op | `drag/commit.test.ts` |
| Canvas node/pane | Another canvas | Move there; the emptied source node is removed | Document op | `drag/__tests__/scenarios.test.tsx` |
| Canvas node divider | Drag | `setSplitRatio` on the node's mini dock | Document op | None |
| Canvas node/pane | Main-dock tab bar or edge | `placePanel { to: 'window' }`, landing as a tab or split where dropped on this client | Document op + layout spot | `drag/commit.test.ts` |
| A new panel or skill (toolbar, worktrees and skills menus) | A canvas | Made there; anywhere else, the toolbar included, nothing | Document op | `drag/__tests__/scenarios.test.tsx` |
| Any panel | Outside the application window | `placePanel` into a new detached window at the drop point (only on clients with the `windows` feature; a selected group never leaves the window) | Document op | `drag/commit.test.ts`, `drag/__tests__/scenarios.test.tsx` |
| Any panel | Another window of the same workspace | That window claims the drop and sends the `placePanel { to: 'window' }` once, recording the spot in its own layout | Document op + layout spot | `drag/__tests__/crossWindow.test.tsx`, `drag/__tests__/crossWindowFlow.test.tsx` |
| Canvas panel | A canvas or a canvas-node mini dock | Refused: canvases never nest | None | `drag/commit.test.ts`, `drag/resolve.test.ts`, `drag/__tests__/scenarios.test.tsx` |
| Any panel | Another workspace | Never a target | None | `drag/resolve.test.ts` |

For every split edge, placement order is fixed: left/top inserts before the
target and right/bottom inserts after it. Same-direction splits gain an equal
sibling instead of creating an unnecessary nested split. Nodes and detached
windows emptied by an op, and stacks and splits of a node's mini dock, are
removed by the runtime as part of that op. Stacks and splits of a window
layout emptied by a layout edit or by a reconcile collapse in the client's
layout store.

## Window layouts

Each client keeps one layout per window it draws, keyed by workspace and
window, saved in the shared device document `window-layouts`. It reconciles
the layout with the window's panel list whenever the document changes:

| Change | Result in this client's layout |
|---|---|
| A panel joins the window | Goes where this client's own drop asked (a pending spot for that panel), else back where it was if it left this layout before (below), else right after the panel before it in the window's list. A new panel is listed after the one it was opened from, whether a person or an agent opened it |
| A panel leaves the window | Removed; an emptied stack or split collapses |
| No saved layout | One stack with the window's panels in list order |
| The window is removed | Its layout is dropped |

A pending spot is consumed by the reconcile right after the op it was
recorded for; one whose op was refused is dropped on the next document
change. Clients that do not draw a window (iOS, or another desktop window)
neither reconcile nor save its layout.

A panel that left a layout and comes back (an undo, an op the runtime
refused, a runtime that restarted without it) returns to where it was. The
client remembers, in memory only, the layout the panel left. If nothing else
changed since, that layout is drawn again, ratios included; else the panel
goes back into its stack after the tab it followed, or splits beside its
nearest neighbour that is still there.

A client arranges its window as soon as it has the workspace's document,
before anything is drawn, so a reveal finds the panel's stack. Each window
writes its own layout back once when another window's save put back an older
one. Layouts of windows that went while the app was
not running are dropped once the document is there.

## Maximize and restore

Coverage: `src/client/document/clientState.test.ts` (the state),
`src/shells/desktop/ui/client/layout/dock/DockView.test.tsx` (window stacks)
and `src/shells/desktop/ui/client/layout/canvas/CanvasView.test.tsx` (canvas
nodes have none; their Move into Dock).

| Starting state | Action | Defined result |
|---|---|---|
| Window layout with a split tree | Maximize a stack | Only that stack is drawn, filling the window; the other stacks stay mounted, hidden |
| Window layout with a single stack | Maximize | Nothing to maximize; no button |
| Canvas node | Maximize | Not offered; no button. Move into Dock (its tab bar, tab menu, the `moveIntoDock` action) sends one `placePanel { to: 'window' }` into the canvas panel's window and records a spot right after the canvas panel in this client's layout: the shown tab lands in the canvas panel's stack, shown and focused; an emptied node goes |
| Maximized stack | Restore | The window layout is drawn whole again |
| Maximized stack | Any document change, from any client | Applies; the maximize stays while its stack exists in this client's layout |
| Maximized stack | Its stack is removed | The layout is drawn as it is; nothing to restore |

One stack per window can be maximized. Maximize is
not undoable: it never was a document change.
