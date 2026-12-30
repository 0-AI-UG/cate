import { vi } from 'vitest'
import { mkdtemp, rm } from 'node:fs/promises'
import path from 'node:path'
import os from 'node:os'
import { createAgentSetup, type AgentSetupDeps } from './service'
import { createAgentClis, type AgentClisDeps } from './clis'
import { createAgentSetupOperations } from './operations'
import type { LaunchResolver, EnvContributor, ExitObserver } from '@services/terminal/runtime'

export async function createSetupFixture(overrides: Partial<AgentClisDeps> = {}) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'cate-setup-'))
  const launch = new Map<string, LaunchResolver>()
  const contributors = new Set<EnvContributor>()
  const exits = new Set<ExitObserver>()
  const probe = vi.fn(async (_command: string, args: readonly string[]) => ({ code: 0, stdout: args[0] === '--version' ? '1.4.0' : '{"loggedIn":false}' }))
  const clis = createAgentClis({ homeDir: root, env: () => ({}), probe, ...overrides })
  const setups = createAgentSetupOperations({ file: path.join(root, 'setup.json'), onFinished: () => clis.invalidate() })
  const deps: AgentSetupDeps = {
    workspaceId: 'first', setups, root, agentsDir: path.join(root, 'agents'), clis, trust: { requireTrusted() {}, isTrusted: () => true },
    start: { terminals: { create: vi.fn(async (p) => { const resolver = launch.get(p.launch.kind)!; await resolver(p.launch.params, { cwd: root, panelId: 'setup-panel' }); for (const contribute of contributors) await contribute({ terminalId: 'pty', panelId: 'setup-panel', cwd: root, launch: p.launch, executable: 'tool', args: [], env: {} }); return 'setup-panel' }), relaunch: vi.fn(), state: () => null, areaWorktree: () => undefined, refresh: async () => {} }, worktrees: { create: vi.fn(), remove: vi.fn() } },
    terminal: { registerLaunchIntent: (kind, resolver) => { launch.set(kind, resolver); return () => { launch.delete(kind) } }, registerEnvContributor: (c) => { contributors.add(c); return () => { contributors.delete(c) } }, onExit: (cb) => { exits.add(cb); return () => { exits.delete(cb) } }, onInput: () => () => {}, onOutput: () => () => {}, onActivity: () => () => {}, onProgramStatus: () => () => {}, write: vi.fn(), cwd: vi.fn(), read: vi.fn(), statuses: vi.fn() },
  }
  const setup = createAgentSetup(deps)
  return { root, clis, setups, deps, setup, exits, probe, launch, contributors, close: async () => { setup.dispose(); setups.dispose(); clis.dispose(); await rm(root, { recursive: true, force: true, maxRetries: 10 }) } }
}

