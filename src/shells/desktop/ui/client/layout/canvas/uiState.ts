// Canvas UI state of this client that is not tied to one canvas: the active
// tool, worktree hover and focus lens, and the minimap pill.

import { create } from 'zustand'
import type { CanvasCorner } from './parts/corners'

export type CanvasTool = 'select' | 'hand'

interface CanvasUiState {
  activeTool: CanvasTool
  /** Worktree under the pointer in a worktree menu or chip. */
  hoveredWorktreeId: string | null
  /** A worktree previewed on one panel while its picker menu is open. */
  previewWorktree: { panelId: string; worktreeId: string } | null
  /** The focus lens: nodes of other worktrees recede. */
  focusedWorktreeId: string | null
  minimapOpen: Record<string, boolean>
  minimapCorner: CanvasCorner
  setActiveTool(tool: CanvasTool): void
  setHoveredWorktree(id: string | null): void
  setPreviewWorktree(preview: { panelId: string; worktreeId: string } | null): void
  setFocusedWorktree(id: string | null): void
  clearWorktreeLens(): void
  toggleMinimap(canvasId: string): void
  setMinimapCorner(corner: CanvasCorner): void
}

export const useCanvasUi = create<CanvasUiState>((set) => ({
  activeTool: 'select',
  hoveredWorktreeId: null,
  previewWorktree: null,
  focusedWorktreeId: null,
  minimapOpen: {},
  minimapCorner: 'bottom-right',
  setActiveTool: (activeTool) => set({ activeTool }),
  setHoveredWorktree: (hoveredWorktreeId) => set({ hoveredWorktreeId }),
  setPreviewWorktree: (previewWorktree) => set({ previewWorktree }),
  setFocusedWorktree: (focusedWorktreeId) => set({ focusedWorktreeId }),
  clearWorktreeLens: () => set({ focusedWorktreeId: null }),
  toggleMinimap: (canvasId) => set((s) => ({ minimapOpen: { ...s.minimapOpen, [canvasId]: !s.minimapOpen[canvasId] } })),
  setMinimapCorner: (minimapCorner) => set({ minimapCorner }),
}))

/** Under the hand tool a left press pans, so nodes and canvas items let it
 *  bubble. */
export function handToolPanShouldWin(e: { button: number }): boolean {
  return e.button === 0 && useCanvasUi.getState().activeTool === 'hand'
}
