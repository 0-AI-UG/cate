// Canvas UI state of this client that is not tied to one canvas: the active
// tool, worktree hover and focus lens, the minimap pill, and how many canvases
// this window shows.

import { create } from 'zustand'
import type { CanvasCorner } from './parts/corners'

export type CanvasTool = 'select' | 'hand'

interface CanvasUiState {
  activeTool: CanvasTool
  /** Worktree under the pointer in a worktree menu or chip. */
  hoveredWorktreeId: string | null
  /** The focus lens: nodes of other worktrees recede. */
  focusedWorktreeId: string | null
  minimapOpen: Record<string, boolean>
  minimapCorner: CanvasCorner
  /** Canvases on screen in this window. */
  shown: number
  setActiveTool(tool: CanvasTool): void
  setHoveredWorktree(id: string | null): void
  setFocusedWorktree(id: string | null): void
  clearWorktreeLens(): void
  toggleMinimap(canvasId: string): void
  setMinimapCorner(corner: CanvasCorner): void
  /** Counts a canvas while it is on screen; returns the end of that. */
  show(): () => void
}

export const useCanvasUi = create<CanvasUiState>((set) => ({
  activeTool: 'select',
  hoveredWorktreeId: null,
  focusedWorktreeId: null,
  minimapOpen: {},
  minimapCorner: 'bottom-right',
  shown: 0,
  setActiveTool: (activeTool) => set({ activeTool }),
  setHoveredWorktree: (hoveredWorktreeId) => set({ hoveredWorktreeId }),
  setFocusedWorktree: (focusedWorktreeId) => set({ focusedWorktreeId }),
  clearWorktreeLens: () => set({ focusedWorktreeId: null }),
  toggleMinimap: (canvasId) => set((s) => ({ minimapOpen: { ...s.minimapOpen, [canvasId]: !s.minimapOpen[canvasId] } })),
  setMinimapCorner: (minimapCorner) => set({ minimapCorner }),
  show: () => {
    set((s) => ({ shown: s.shown + 1 }))
    return () => set((s) => ({ shown: s.shown - 1 }))
  },
}))

/** Under the hand tool a left press pans, so nodes and canvas items let it
 *  bubble. */
export function handToolPanShouldWin(e: { button: number }): boolean {
  return e.button === 0 && useCanvasUi.getState().activeTool === 'hand'
}
