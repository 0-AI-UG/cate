import { beforeEach, describe, expect, it, vi } from 'vitest'
import {
  AgentCliHookError,
  evaluateAgentCliHooks,
  inspectAgentCliHooks,
  resolveDriverAgent,
} from './readiness'
import { AGENTS, type AgentHookConfig } from '../../contract'

/** Every agent in 'auto' (the default is 'on'). */
const ALL_AUTO: AgentHookConfig = Object.fromEntries(AGENTS.map((agent) => [agent.id, 'auto']))

const inspect = vi.fn()

beforeEach(() => {
  inspect.mockReset()
})

describe('agent CLI hook readiness', () => {
  it('exposes the Auto-without-folder state for settings consumers', async () => {
    inspect.mockResolvedValue([])
    const [state] = await inspectAgentCliHooks(inspect, '/repo')

    expect(evaluateAgentCliHooks(state, ALL_AUTO)).toEqual({
      mode: 'auto',
      ready: false,
      autoSkipped: true,
    })
    expect(evaluateAgentCliHooks(state, { 'claude-code': 'on' })).toEqual({
      mode: 'on',
      ready: true,
      autoSkipped: false,
    })
  })

  it('turns hooks on for an agent the workspace sets no mode for', async () => {
    inspect.mockResolvedValue([])
    const [state] = await inspectAgentCliHooks(inspect, '/repo')
    expect(evaluateAgentCliHooks(state)).toEqual({ mode: 'on', ready: true, autoSkipped: false })
  })

  it('picks an agent the checkout uses when every agent is on by default', async () => {
    inspect.mockImplementation(async (cwd: string) =>
      cwd === '/repo'
        ? [{ agentId: 'codex', displayName: 'Codex', folderPresent: true, injected: true }]
        : [],
    )
    await expect(resolveDriverAgent(inspect, '/repo', '')).resolves.toMatchObject({ id: 'codex' })
    await expect(resolveDriverAgent(inspect, '/repo/worktree', '', { fallbackCwd: '/repo' })).resolves.toMatchObject({ id: 'codex' })
    await expect(resolveDriverAgent(inspect, '/elsewhere', '')).resolves.toMatchObject({ id: 'claude-code' })
  })

  it('uses registry order instead of inspection response order', async () => {
    inspect.mockResolvedValue([
      { agentId: 'codex', displayName: 'Codex', folderPresent: true, injected: true },
      { agentId: 'claude-code', displayName: 'Claude Code', folderPresent: true, injected: true },
    ])

    const states = await inspectAgentCliHooks(inspect, '/repo')
    expect(states.filter((state) => state.folderPresent).map((state) => state.agent.id)).toEqual([
      'claude-code',
      'codex',
    ])
    await expect(resolveDriverAgent(inspect, '/repo', '')).resolves.toMatchObject({
      id: 'claude-code',
      command: 'claude',
    })
  })

  it('does not fall back when the configured CLI lacks hooks', async () => {
    inspect.mockResolvedValue([
      { agentId: 'claude-code', displayName: 'Claude Code', folderPresent: true, injected: true },
      { agentId: 'codex', displayName: 'Codex', folderPresent: false, injected: false },
    ])

    await expect(resolveDriverAgent(inspect, '/repo', 'codex', { hookConfig: ALL_AUTO })).rejects.toMatchObject({
      name: 'AgentCliHookError',
      code: 'preferred-not-ready',
    } satisfies Partial<AgentCliHookError>)
  })

  it('fails automatic selection when no CLI is hook-ready', async () => {
    inspect.mockResolvedValue([])
    await expect(resolveDriverAgent(inspect, '/repo', '', { hookConfig: ALL_AUTO })).rejects.toMatchObject({
      code: 'none-ready',
    })
  })

  it('treats an On override as ready before the first worktree terminal is created', async () => {
    inspect.mockResolvedValue([])
    await expect(resolveDriverAgent(inspect, '/repo/worktree', 'codex', {
      hookConfig: { codex: 'on' },
    })).resolves.toMatchObject({ id: 'codex', command: 'codex' })
  })

  it('uses the base checkout as the Auto signal for a fresh worktree', async () => {
    inspect.mockImplementation(async (cwd: string) =>
      cwd === '/repo'
        ? [{ agentId: 'codex', displayName: 'Codex', folderPresent: true, injected: true }]
        : [],
    )
    await expect(resolveDriverAgent(inspect, '/repo/worktree', '', {
      fallbackCwd: '/repo',
      hookConfig: ALL_AUTO,
    })).resolves.toMatchObject({ id: 'codex', command: 'codex' })
  })
})
