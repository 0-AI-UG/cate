// Test fakes for the repository views: a scriptable runtime in the runtime
// slot, a host for RepositoryUiProvider, and a React root to render into.

import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { vi } from 'vitest'
import { setMachineResolver, setWorkspaceResolver } from '@kernel/rpc/client'
import type { MachineProxy, WorkspaceProxy } from '@kernel/rpc/contract'
import { EMPTY_REPO_STATUS, type RepoStatus } from '@workspace/repository/contract'
import type { RepositoryHost } from '@workspace/repository/client'
import { RepositoryUiProvider } from './context'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

type Fn = ReturnType<typeof vi.fn>

/** A fake `vcs` whose `status` channel sends `statusFor(cwd)` as its snapshot. */
export function fakeVcs(statusFor: (cwd: string) => Partial<RepoStatus> | null | Promise<Partial<RepoStatus> | null> = () => null) {
  const status = vi.fn(({ cwd }: { cwd?: string }) => {
    const listeners = new Set<(event: { kind: 'snapshot'; rev: number; snapshot: RepoStatus }) => void>()
    const snapshot = statusFor(cwd ?? '')
    return {
      onEvent(l: (event: { kind: 'snapshot'; rev: number; snapshot: RepoStatus }) => void) {
        listeners.add(l)
        void Promise.resolve(snapshot).then((value) => l({ kind: 'snapshot', rev: 0, snapshot: { ...EMPTY_REPO_STATUS, isRepo: value !== null, ...value } }))
        return () => listeners.delete(l)
      },
      done: new Promise(() => {}),
      cancel: vi.fn(),
    }
  })
  const resolved = (value: unknown) => vi.fn().mockResolvedValue(value)
  return {
    status,
    lsFiles: resolved([]),
    compare: resolved({ spec: { kind: 'uncommitted' }, files: [], additions: 0, deletions: 0, resolvedBase: null, resolvedTarget: null, currentBranch: 'main' }),
    applyCommand: resolved('git apply'),
    fileContent: resolved({ exists: false, size: 0 }),
    fileDiff: resolved({ path: '', binary: false, tooLarge: false, byteLength: 0, hunks: [] }),
    log: resolved([]),
    branchList: resolved({ current: 'main', branches: [] }),
    branchCreate: resolved(undefined),
    branchDelete: resolved(undefined),
    checkout: resolved(undefined),
    stage: resolved(undefined),
    unstage: resolved(undefined),
    discardFile: resolved(undefined),
    commit: resolved(undefined),
    push: resolved(undefined),
    pull: resolved({ summary: { changes: 0, insertions: 0, deletions: 0 } }),
    fetch: resolved(undefined),
    stash: resolved(undefined),
    stashPop: resolved(undefined),
    init: resolved(undefined),
    prList: resolved([]),
    findRepos: resolved([]),
    remotes: resolved([]),
    fileWebUrl: resolved(null),
    worktreeCreate: vi.fn(),
    worktreeRemove: resolved({}),
    worktreePrune: resolved({ output: '', removed: [] }),
    worktreeStatus: resolved(null),
    worktreeList: resolved([{ path: '/repo', branch: 'main', isBare: false, isCurrent: true }]),
    worktreeUpdateFrom: resolved({ ok: true, result: null }),
    worktreeMergeTo: resolved({ ok: true, result: null }),
    createPr: resolved({ ok: true, created: true, url: 'https://github.com/o/r/pull/1' }),
    prStatus: resolved(null),
    prContext: resolved(null),
  } satisfies Record<string, Fn>
}

/** The fake machine's GitHub account. */
export function fakeGithub() {
  const resolved = (value: unknown) => vi.fn().mockResolvedValue(value)
  return {
    connection: resolved({ status: 'connected', account: 'alice' }),
    login: resolved({ status: 'idle' }),
    pullRequests: resolved({ status: 'ready', account: 'alice', items: [], truncated: false }),
  } satisfies Record<string, Fn>
}

export type FakeVcs = ReturnType<typeof fakeVcs>

/** Installs a runtime for every workspace id and a machine for every key;
 *  returns them and the uninstall. */
export function installFakeRuntime(vcs: FakeVcs = fakeVcs(), file: Record<string, Fn> = { stat: vi.fn().mockResolvedValue({}) }) {
  const runtime = { vcs, file } as unknown as WorkspaceProxy
  const github = fakeGithub()
  const machine = { github } as unknown as MachineProxy
  const stops = [setWorkspaceResolver(() => runtime), setMachineResolver(() => machine)]
  return { runtime, vcs, file, github, uninstall: () => { for (const stop of stops) stop() } }
}

export function fakeHost(patch: Partial<RepositoryHost> = {}): RepositoryHost {
  return {
    workspaceId: 'ws',
    root: '/repo',
    worktrees: [],
    panels: [],
    launchTypes: [{ type: 'terminal', label: 'Terminal', icon: 'terminal', onPullRequest: true }],
    setWorktree: vi.fn(),
    launchInWorktree: vi.fn().mockResolvedValue(true),
    worktreeLosses: vi.fn(async () => ({ count: 0, lost: null, discard: [] })),
    switchPanelWorktree: vi.fn().mockResolvedValue(undefined),
    openReview: vi.fn().mockResolvedValue(undefined),
    focusedWorktreeId: null,
    focusWorktree: vi.fn(),
    setHoveredWorktree: vi.fn(),
    ...patch,
  }
}

export interface Mounted {
  host: HTMLDivElement
  render(node: ReactNode, repoHost?: RepositoryHost): Promise<void>
  unmount(): void
  button(text: string): HTMLButtonElement
}

export function mount(): Mounted {
  const host = document.createElement('div')
  document.body.append(host)
  const root: Root = createRoot(host)
  let lastHost: RepositoryHost | undefined
  return {
    host,
    async render(node, repoHost) {
      lastHost = repoHost ?? lastHost
      await act(async () => {
        root.render(lastHost ? <RepositoryUiProvider host={lastHost}>{node}</RepositoryUiProvider> : node)
      })
      await act(async () => { await Promise.resolve() })
    },
    unmount() {
      act(() => root.unmount())
      host.remove()
    },
    button(text) {
      const found = [...host.querySelectorAll('button')].find((b) => b.textContent === text)
      if (!found) throw new Error(`No button "${text}"`)
      return found
    },
  }
}
