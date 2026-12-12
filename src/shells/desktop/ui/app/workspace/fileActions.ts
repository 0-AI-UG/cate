// Opening workspace files and terminals from file views, the palette and
// drops: a panel already showing the file is revealed, else a new one opens
// beside the focused leaf (`newPanelNear`), or on the active canvas.

import type { PanelPlacementOptions } from '@panels/framework/contract'
import { createPanel, createPanelFrom, newPanelNear, openLink, panelTypeOpening, type OpenedLink } from '@client/host'
import { activeCanvasId, createPanelOnCanvas } from '../../client/layout/canvas'
import type { FileLineLocation } from '@workspace/files/contract'
import type { FileViewsHost } from '../../workspace/files'

type FilePlacement = PanelPlacementOptions & { canvas?: boolean }

/** Opens one file through `openLink`, reusing a panel already working on
 *  `path`; a new one goes beside the focused leaf, at `placement`, or on the
 *  active canvas. With `at`, the file opens at that line. */
export function openFile(
  workspaceId: string,
  path: string,
  placement: FilePlacement = {},
  at?: { line: number; column?: number },
): Promise<OpenedLink> {
  const { canvas, ...rest } = placement
  return openLink(workspaceId, { kind: 'file', path, ...at }, {
    place(type, options) {
      const canvasId = canvas ? activeCanvasId(workspaceId) : null
      if (canvasId) return createPanelOnCanvas(workspaceId, canvasId, type, options)
      return createPanel(workspaceId, type, { near: newPanelNear(workspaceId), ...rest, ...options })
    },
  })
}

/** Opens dropped files; a dropped search match (`location`) opens at its line. */
export function openDroppedFiles(
  workspaceId: string,
  paths: string[],
  placement: PanelPlacementOptions,
  location?: FileLineLocation | null,
): void {
  for (const path of paths) {
    const at = location && location.path === path ? { line: location.line, column: location.column } : undefined
    void openFile(workspaceId, path, placement, at)
  }
}

/** Opens a terminal in `cwd`; one a panel asked for goes through that
 *  panel's placement flow. */
export function openTerminal(workspaceId: string, cwd: string, fromPanelId?: string): void {
  const type = panelTypeOpening('directory')
  if (!type) return
  if (fromPanelId) void createPanelFrom(workspaceId, fromPanelId, type, { cwd })
  else createPanel(workspaceId, type, { cwd, near: newPanelNear(workspaceId) })
}

export const fileViewsHost: FileViewsHost = {
  openFiles(workspaceId, paths, mode = 'dock') {
    for (const path of paths) void openFile(workspaceId, path, { canvas: mode === 'canvas' })
  },
  openFileFrom: async (workspaceId, path, panelId) => (await openLink(workspaceId, { kind: 'file', path }, panelId ? { from: panelId } : {})) !== null,
  openMatch(workspaceId, path, line, column) {
    void openFile(workspaceId, path, {}, { line, column })
  },
  openTerminal,
}
