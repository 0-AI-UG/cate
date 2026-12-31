import type { WorkspaceProxy } from '@kernel/rpc/contract'
import { createRepositoryReadCache, type RepositoryReadCache } from '@workspace/repository/client'

const caches = new WeakMap<WorkspaceProxy, RepositoryReadCache>()

export function repositoryReadCacheFor(runtime: WorkspaceProxy): RepositoryReadCache {
  let cache = caches.get(runtime)
  if (!cache) { cache = createRepositoryReadCache(runtime.vcs); caches.set(runtime, cache) }
  return cache
}
