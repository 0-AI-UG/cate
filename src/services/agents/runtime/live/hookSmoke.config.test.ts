import { readFileSync } from 'node:fs'
import { describe, expect, test } from 'vitest'
import { AGENTS } from '../../contract'
import matrix from '../../../../../scripts/agent-cli-matrix.json'
import { NO_LIVE_FIXTURE, redactHookSmokeOutput, selectHookSmokeAgents } from './hookSmoke.config'

describe('live hook CI coverage', () => {
  test('every supported CLI with a live fixture is installed and tested by the matrix', () => {
    const ids = AGENTS.map((agent) => agent.id).filter((id) => !NO_LIVE_FIXTURE.includes(id)).sort()
    expect([...matrix].sort()).toEqual(ids)
    const installer = readFileSync('scripts/install-agent-cli.sh', 'utf8')
    for (const id of ids) expect(installer).toContain(`  ${id})`)
    expect(selectHookSmokeAgents().sort()).toEqual(ids)
  })

  test('selection fails closed for empty or unknown agents', () => {
    expect(selectHookSmokeAgents('codex, cursor,codex')).toEqual(['codex', 'cursor'])
    for (const selection of ['', 'codxe', 'codex,']) expect(() => selectHookSmokeAgents(selection)).toThrow('Unknown hook smoke agent')
    expect(() => selectHookSmokeAgents('antigravity')).toThrow('No live fixture')
  })

  test('failure diagnostics redact provider and hook credentials', () => {
    expect(redactHookSmokeOutput('token abcdefgh and secret 12345678', {
      CURSOR_API_KEY: 'abcdefgh', CATE_HOOK_TOKEN: '12345678', PATH: '/usr/bin',
    })).toBe('token [REDACTED] and secret [REDACTED]')
  })
})
