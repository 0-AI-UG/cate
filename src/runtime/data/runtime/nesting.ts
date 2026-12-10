import path from 'node:path'
import { liveRuntimes } from '../node'

/** Whether `inner` lies strictly inside `outer`. */
function contains(outer: string, inner: string): boolean {
  const rel = path.relative(outer, inner)
  return rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel)
}

export interface OverlappingRuntime {
  root: string
  /** Its local socket. */
  endpoint: string
}

/**
 * The live runtime on this machine whose root contains `root` or lies inside
 * it. Workspaces never nest: both runtimes would write the same repo's agent
 * hook files and watch the same tree.
 */
export async function overlappingRuntime(root: string, home?: string): Promise<OverlappingRuntime | undefined> {
  const [overlapping] = await liveRuntimes({
    ...(home ? { home } : {}),
    skip: (info) => !contains(info.root, root) && !contains(root, info.root),
  })
  return overlapping ? { root: overlapping.root, endpoint: overlapping.endpoint } : undefined
}
