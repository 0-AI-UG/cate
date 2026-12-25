import { beforeEach, describe, expect, it, vi } from 'vitest'
import {
  AgentCliHookError,
  agentReady,
  inspectAgentCliHooks,
  resolveDriverAgent,
} from './readiness'

const inspect = vi.fn()

beforeEach(() => {
  inspect.mockReset()
})

describe('agent CLI hook readiness', () => {
  it('offers an agent that is on and in use: configured there or on the computer', async () => {
    const ready = async (folderPresent: boolean, installed: boolean, config = {}) => {
      inspect.mockResolvedValue([{ agentId: 'claude-code', folderPresent, installed }])
      const [state] = await inspectAgentCliHooks(inspect, '/repo')
      return agentReady(state, config)
    }
    expect(await ready(false, false)).toBe(false)
    expect(await ready(true, false)).toBe(true)
    expect(await ready(false, true)).toBe(true)
    expect(await ready(true, true, { 'claude-code': 'off' })).toBe(false)
  })

  it('uses registry order instead of inspection response order', async () => {
    inspect.mockResolvedValue([
      { agentId: 'codex', folderPresent: true, installed: false },
      { agentId: 'claude-code', folderPresent: true, installed: false },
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

  it('takes a named CLI wherever it is, and never another when that one is off', async () => {
    inspect.mockResolvedValue([{ agentId: 'claude-code', folderPresent: true, installed: true }])
    await expect(resolveDriverAgent(inspect, '/repo/worktree', 'codex')).resolves.toMatchObject({ id: 'codex', command: 'codex' })
    await expect(resolveDriverAgent(inspect, '/repo', 'codex', { hookConfig: { codex: 'off' } })).rejects.toMatchObject({
      name: 'AgentCliHookError',
      code: 'preferred-not-ready',
    } satisfies Partial<AgentCliHookError>)
  })

  it('prefers the CLI the project configures to one that is only installed', async () => {
    inspect.mockResolvedValue([
      { agentId: 'claude-code', folderPresent: false, installed: true },
      { agentId: 'codex', folderPresent: true, installed: true },
    ])
    await expect(resolveDriverAgent(inspect, '/repo', '')).resolves.toMatchObject({ id: 'codex' })
    await expect(resolveDriverAgent(inspect, '/repo', '', { hookConfig: { codex: 'off' } })).resolves.toMatchObject({ id: 'claude-code' })
  })

  it('fails automatic selection when no CLI is there', async () => {
    inspect.mockResolvedValue([])
    await expect(resolveDriverAgent(inspect, '/repo', '')).rejects.toMatchObject({ code: 'none-ready' })
  })

  it('uses the base checkout for a fresh worktree', async () => {
    inspect.mockImplementation(async (cwd: string) =>
      cwd === '/repo'
        ? [{ agentId: 'codex', folderPresent: true, installed: false }]
        : [],
    )
    await expect(resolveDriverAgent(inspect, '/repo/worktree', '', {
      fallbackCwd: '/repo',
    })).resolves.toMatchObject({ id: 'codex', command: 'codex' })
  })
})
