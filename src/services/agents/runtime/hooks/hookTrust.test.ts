import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { codexHookTrust, readCodexHookTrust } from './hookTrust'
import { readCodexInspection } from './codexInspection'

vi.mock('./codexInspection', () => ({ readCodexInspection: vi.fn() }))
const cwd = path.resolve('/workspace')
const hook = { sourcePath: path.join(cwd, '.codex', 'hooks.json'), handlerType: 'command', command: '/data/cate-hook-bridge-codex', enabled: true, trustStatus: 'trusted' }
const result = (...hooks: unknown[]) => ({ data: [{ cwd, hooks, errors: [] }] })

describe('Codex hook trust', () => {
  it.each(['untrusted', 'modified'])('reports %s Cate hooks as needing approval', (trustStatus) => {
    expect(codexHookTrust(result(hook, { ...hook, trustStatus }), cwd)).toBe('approval-required')
  })
  it('requires enabled trusted or managed hooks and ignores unrelated hooks', () => {
    expect(codexHookTrust(result(hook, { ...hook, trustStatus: 'managed' }, { ...hook, command: 'my-hook', trustStatus: 'untrusted' }), cwd)).toBe('trusted')
    expect(codexHookTrust(result({ ...hook, enabled: false }), cwd)).toBe('unknown')
    expect(codexHookTrust(result({ ...hook, sourcePath: path.resolve('/other/.codex/hooks.json') }), cwd)).toBe('unknown')
  })
  it("accepts the main checkout's hooks, which Codex runs in a linked worktree", () => {
    const main = path.resolve('/main')
    const inherited = { ...hook, sourcePath: path.join(main, '.codex', 'hooks.json') }
    expect(codexHookTrust(result(inherited), cwd, main)).toBe('trusted')
    expect(codexHookTrust(result({ ...inherited, trustStatus: 'untrusted' }), cwd, main)).toBe('approval-required')
    expect(codexHookTrust(result(inherited), cwd)).toBe('unknown')
  })
  it.each([null, {}, { data: [] }, result(), { data: [{ cwd, hooks: [hook], errors: [{}] }] }])('does not manufacture readiness from incomplete results', (response) => {
    expect(codexHookTrust(response, cwd)).toBe('unknown')
  })
  it('only lists hooks without trusting them or creating a session', async () => {
    vi.mocked(readCodexInspection).mockResolvedValue(result({ ...hook, trustStatus: 'untrusted' }))
    const env = { CODEX_HOME: path.resolve('/custom-codex') }
    expect(await readCodexHookTrust(cwd, env)).toBe('approval-required')
    expect(readCodexInspection).toHaveBeenCalledWith(cwd, 'hooks/list', { cwds: [cwd] }, { env })
  })
})
