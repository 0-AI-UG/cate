// What the file views ask of the layers above them: opening panels and what
// the client can do. The client provides it; without a provider views do
// nothing and take no OS files.

import { createContext, useContext } from 'react'

export interface FileViewsHost {
  /** Opens files as panels: a dock tab by default, a canvas node for 'canvas'. */
  openFiles(workspaceId: string, paths: string[], mode?: 'dock' | 'canvas'): void
  /** Opens a file the way a clicked file link does: in the panel already
   *  showing it, else in a new one placed from `panelId` (without one, the
   *  first docked canvas or the main dock). False when cancelled. */
  openFileFrom(workspaceId: string, path: string, panelId?: string): Promise<boolean>
  /** Opens a file at a line and 1-based column. */
  openMatch(workspaceId: string, path: string, line: number, column: number): void
  /** Opens a terminal in `cwd`; with `panelId`, placed through that
   *  panel's placement flow. */
  openTerminal(workspaceId: string, cwd: string, panelId?: string): void
}

const NO_HOST: FileViewsHost = {
  openFiles: () => {},
  openFileFrom: async () => false,
  openMatch: () => {},
  openTerminal: () => {},
}

export const FileViewsContext = createContext<FileViewsHost>(NO_HOST)

export function useFileViewsHost(): FileViewsHost {
  return useContext(FileViewsContext)
}
