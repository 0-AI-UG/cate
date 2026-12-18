import { useCallback, useSyncExternalStore } from 'react'
import { subscribeWorkspaceSkills, workspaceSkills } from '@workspace/skills/client'
import type { WorkspaceSkills } from '@workspace/skills/contract'

/** The workspace's skills, live; null until they are known. */
export function useWorkspaceSkills(workspaceId: string): WorkspaceSkills | null {
  return useSyncExternalStore(
    useCallback((listener) => subscribeWorkspaceSkills(workspaceId, listener), [workspaceId]),
    () => workspaceSkills(workspaceId),
  )
}
