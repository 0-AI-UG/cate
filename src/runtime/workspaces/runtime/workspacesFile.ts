// workspaces.json: the workspaces people added on this machine.

import { createJsonStateFile, type JsonStateFile } from '@kernel/state/node'
import { isWorkspaceId } from '../../data/contract'

export interface ListedWorkspace {
  id: string
  /** Canonical root folder. */
  root: string
  name: string
  lastOpenedAt: number
}

export interface WorkspacesFile {
  workspaces: ListedWorkspace[]
}

function normalize(parsed: unknown): WorkspacesFile {
  const workspaces = (parsed as { workspaces?: unknown } | null)?.workspaces
  if (!Array.isArray(workspaces)) return { workspaces: [] }
  return {
    workspaces: workspaces.filter((w): w is ListedWorkspace =>
      !!w && isWorkspaceId(w.id) && typeof w.root === 'string' && typeof w.name === 'string' && typeof w.lastOpenedAt === 'number'),
  }
}

export function openWorkspacesFile(file: string): JsonStateFile<WorkspacesFile> {
  return createJsonStateFile<WorkspacesFile>({ file, defaults: { workspaces: [] }, normalize })
}
