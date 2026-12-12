import { describe, expect, it } from 'vitest'
import { AGENTS } from './registry'
import { agentLaunchCommand } from './launch'

describe('agentLaunchCommand', () => {
  it('opens each canonical agent\'s interactive session without a shell', () => {
    expect(AGENTS.map((agent) => ({ id: agent.id, command: agentLaunchCommand(agent.id) }))).toEqual([
      { id: 'claude-code', command: { executable: 'claude', args: [] } },
      { id: 'codex', command: { executable: 'codex', args: [] } },
      { id: 'opencode', command: { executable: 'opencode', args: [] } },
      { id: 'pi', command: { executable: 'pi', args: [] } },
    ])
  })
})
