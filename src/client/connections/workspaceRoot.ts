import type { WorkspaceProxy } from '@kernel/rpc/contract'

interface RootRead {
  root?: string
  result: Promise<string>
}

const roots = new WeakMap<WorkspaceProxy, RootRead>()

export function cachedWorkspaceRoot(runtime: WorkspaceProxy | null): string {
  return (runtime && roots.get(runtime)?.root) || ''
}

/** The runtime's canonical root, shared by all consumers of its connection. */
export function readWorkspaceRoot(runtime: WorkspaceProxy): Promise<string> {
  const pending = roots.get(runtime)
  if (pending) return pending.result
  const entry: RootRead = {
    result: Promise.resolve().then(() => runtime.workspace.info()).then(({ root }) => {
      entry.root = root
      return root
    }, (error: unknown) => {
      roots.delete(runtime)
      throw error
    }),
  }
  roots.set(runtime, entry)
  return entry.result
}
