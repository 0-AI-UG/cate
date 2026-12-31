import { afterEach, describe, expect, it, vi } from 'vitest'
import { readFile, rm } from 'node:fs/promises'
import path from 'node:path'
import { AGENT_SETUP_ADAPTERS, setupAuthentication } from './adapters'
import { createAgentSetup } from './service'
import { createAgentSetupOperations } from './operations'
import { createSetupFixture } from './setupFixture'
import { AGENTS, AGENT_DEFS, type AgentId, type AgentAvailability } from '../../contract'

const directories: string[] = []
const disposals: Array<() => void> = []
afterEach(async () => { disposals.splice(0).forEach((dispose) => dispose()); await Promise.all(directories.splice(0).map((dir) => rm(dir, { recursive: true, force: true, maxRetries: 10 }))) })
async function fixture() {
  const f = await createSetupFixture()
  directories.push(f.root)
  disposals.push(() => { f.setup.dispose() })
  return f
}

describe('agent setup', () => {
  it.each([['pi', '0.76.0', '1.4.0'], ['claude-code', '2.1.332 (Claude Code)', '2.1.333']])('says which version of %s to update to', async (agentId, found, needed) => {
    const { setup, probe } = await fixture()
    probe.mockResolvedValue({ code: 0, stdout: found })
    const info = (await setup.inspect()).agents.find((agent) => agent.agentId === agentId)!
    expect(info.installation).toMatchObject({ status: 'error', detail: expect.stringContaining(needed) })
    expect(info.canInstall).toBe(true)
  })
  const loginCommands: Record<AgentId, string[]> = {
    'claude-code': ['auth', 'login'], codex: ['login', '--device-auth'],
    pi: [], opencode: ['auth', 'login'],
  }
  it('asks the CLIs once for all workspaces, and tells each what holds in its own folder', async () => {
    const { deps, probe, setup } = await fixture()
    probe.mockImplementation(async (_command, args) => ({ code: 0, stdout: args[0] === '--version' ? '9.0.0' : '{"loggedIn":true}' }))
    const second = createAgentSetup({ ...deps, workspaceId: 'second', agentsDir: path.join(deps.root, 'second'), hooksReady: async () => true })
    disposals.push(() => second.dispose())
    const codex = (snapshot: Awaited<ReturnType<typeof setup.inspect>>) => snapshot.agents.find((agent) => agent.agentId === 'codex')!
    const first = codex(await setup.inspect())
    const asked = probe.mock.calls.length
    const other = codex(await second.inspect())
    expect(probe).toHaveBeenCalledTimes(asked)
    expect([first.hooksReady, other.hooksReady]).toEqual([false, true])
    expect(other.installation).toEqual(first.installation)
  })
  it('rejects untrusted setup work before probing, fetching or opening terminals', async () => {
    const { setup, deps, probe } = await fixture()
    deps.trust.requireTrusted = () => { throw new Error('untrusted') }
    for (const call of [
      () => setup.inspect(),
      () => setup.begin({ agentId: 'codex', action: 'login' }),
    ]) await expect(call()).rejects.toThrow('untrusted')
    expect(probe).not.toHaveBeenCalled()
    expect(deps.start.terminals.create).not.toHaveBeenCalled()
  })
  it.each(AGENTS)('$id launches its native login, deduplicates it, and refreshes status after exit', async ({ id }) => {
    const { setup, setups, deps, launch, exits, probe } = await fixture()
    const op = await setup.begin({ agentId: id, action: 'login' })
    expect(await launch.get('agents.setup')!({ operationId: op.id }, { cwd: deps.root, panelId: op.panelId! })).toEqual({ command: { executable: AGENT_DEFS[id].command, args: id === 'pi' ? ['--extension', expect.stringMatching(/setup[/\\].+\.js$/)] : loginCommands[id] } })
    expect((await setup.begin({ agentId: id, action: 'login' })).id).toBe(op.id)
    expect(deps.start.terminals.create).toHaveBeenCalledTimes(1)
    probe.mockImplementation(async (_command, args) => ({ code: 0, stdout: args[0] === '--version' ? '9.0.0' : '{"loggedIn":true,"email":"signed-in@example.test"}' }))
    for (const exit of exits) exit('pty', 0)
    expect(setups.get(op.id)?.status).toBe('completed')
    const info = (await setup.inspect()).agents.find((a) => a.agentId === id)!
    expect(info.authentication.status).toBe(id === 'pi' ? 'unknown' : 'signed-in')
  })
  it.each(AGENTS)('$id handles failed login, retry, cancellation and late exit', async ({ id }) => {
    const { setup, setups, deps, exits, launch } = await fixture()
    deps.terminal.kill = vi.fn()
    const failed = await setup.begin({ agentId: id, action: 'login' })
    for (const exit of exits) exit('pty', 1)
    expect(setups.get(failed.id)?.status).toBe('failed')
    const retry = await setup.begin({ agentId: id, action: 'login' })
    expect(retry.id).not.toBe(failed.id)
    setups.cancel(retry.id)
    expect(deps.terminal.kill).toHaveBeenCalledWith('pty')
    for (const exit of exits) exit('pty', 0)
    expect(setups.get(retry.id)?.status).toBe('cancelled')
    await expect(launch.get('agents.setup')!({ operationId: retry.id }, { cwd: deps.root, panelId: null })).rejects.toThrow('no longer active')
  })
  it.each(AGENTS)('$id refuses native login when missing and reports terminal startup failures safely', async ({ id }) => {
    const { setup, deps, probe } = await fixture()
    probe.mockImplementation(async () => ({ code: 127, stdout: '', missing: true }))
    await expect(setup.begin({ agentId: id, action: 'login' })).rejects.toThrow('Install the CLI')
    expect(deps.start.terminals.create).not.toHaveBeenCalled()
    probe.mockImplementation(async () => ({ code: 0, stdout: '9.0.0' }))
    vi.mocked(deps.start.terminals.create).mockRejectedValueOnce(new Error('private setup error'))
    const failed = await setup.begin({ agentId: id, action: 'login' })
    expect(failed.status).toBe('failed')
    expect(JSON.stringify(failed)).not.toContain('private setup error')
    expect((await setup.begin({ agentId: id, action: 'login' })).status).toBe('running')
  })
  it.each(AGENTS)('$id fails a login the closing workspace interrupted and allows retry', async ({ id }) => {
    const { setup, setups, deps } = await fixture()
    const op = await setup.begin({ agentId: id, action: 'login' })
    // begin persists the operation before creating its terminal.
    setup.dispose()
    const restored = createAgentSetup(deps); disposals.push(() => restored.dispose())
    expect(setups.get(op.id)).toMatchObject({ status: 'failed', message: expect.stringContaining('closed before this finished') })
    expect((await restored.begin({ agentId: id, action: 'login' })).id).not.toBe(op.id)
  })
  it('sets a CLI up once at a time for the whole computer, and cancels it whichever workspace runs it', async () => {
    const { setup, setups, deps } = await fixture()
    deps.terminal.kill = vi.fn()
    const second = createAgentSetup({ ...deps, workspaceId: 'second', agentsDir: path.join(deps.root, 'second'), terminal: { ...deps.terminal, kill: vi.fn() } })
    disposals.push(() => second.dispose())
    const [one, other] = await Promise.all([setup, second].map((service) => service.begin({ agentId: 'codex', action: 'install' })))
    expect(other.id).toBe(one.id)
    expect(deps.start.terminals.create).toHaveBeenCalledTimes(1)
    expect(setups.list()).toMatchObject([{ workspaceId: 'first', panelId: 'setup-panel', status: 'running' }])
    setups.cancel(one.id)
    expect(deps.terminal.kill).toHaveBeenCalledWith('pty')
    expect(setups.get(one.id)?.status).toBe('cancelled')
    expect((await second.begin({ agentId: 'codex', action: 'install' })).workspaceId).toBe('second')
  })
  it('fails what still ran when Cate was cut off', async () => {
    const { setup, root } = await fixture()
    const op = await setup.begin({ agentId: 'codex', action: 'login' })
    const restarted = createAgentSetupOperations({ file: path.join(root, 'setup.json'), onFinished() {} })
    disposals.push(() => restarted.dispose())
    expect(restarted.get(op.id)).toMatchObject({ status: 'failed', message: expect.stringContaining('stopped before this finished') })
  })
  it('declares native login/install/download for every harness for every supported CLI', () => {
    expect(Object.keys(AGENT_SETUP_ADAPTERS)).toHaveLength(4)
    for (const adapter of Object.values(AGENT_SETUP_ADAPTERS)) { expect(adapter.downloadUrl).toMatch(/^https:/); expect(adapter.login.length > 0 || adapter.loginHint).toBeTruthy(); expect(adapter.installer.unix).toBeDefined() }
  })
  it('only returns safe public authentication fields, including signed-out Codex', () => {
    expect(setupAuthentication('claude-code', JSON.stringify({ loggedIn: true, email: 'me@example.test', accessToken: 'secret', authMethod: 'oauth' }), 0)).toEqual({ status: 'signed-in', email: 'me@example.test', method: 'oauth' })
    expect(setupAuthentication('codex', 'Not logged in', 0).status).toBe('signed-out')
  })
  it('explicit setup enables the selected workspace integration and reports fresh hooks readiness', async () => {
    const { setup, deps } = await fixture()
    let enabled = false
    deps.enable = vi.fn(async () => { enabled = true })
    deps.hooksReady = async () => enabled
    expect((await setup.inspect()).agents.find((a) => a.agentId === 'codex')?.hooksReady).toBe(false)
    await setup.begin({ agentId: 'codex', action: 'login' })
    const info = (await setup.inspect()).agents.find((a) => a.agentId === 'codex')!
    expect(deps.enable).toHaveBeenCalledWith('codex')
    expect(info.hooksReady).toBe(true)
    expect(info.authentication.status).toBe('signed-out')
  })
  it('runs native setup in a terminal and keeps its outcome when the workspace opens again', async () => {
    const { setup, setups, exits, deps } = await fixture()
    const op = await setup.begin({ agentId: 'codex', action: 'login' })
    expect(op.panelId).toBe('setup-panel'); expect(op.status).toBe('running')
    for (const exit of exits) exit('pty', 0)
    expect(setups.get(op.id)?.status).toBe('completed')
    setup.dispose(); const restored = createAgentSetup(deps); disposals.push(() => restored.dispose())
    expect(setups.get(op.id)?.status).toBe('completed')
  })
})


describe('authoritative agent availability', () => {
  it('shares concurrent inspections and publishes refreshed state to every subscriber', async () => {
    const f = await fixture()
    let ready = true
    f.deps.hooksReady = async () => ready
    const first: AgentAvailability[] = []
    const second: AgentAvailability[] = []
    const offFirst = f.setup.watch((state) => first.push(state))
    const offSecond = f.setup.watch((state) => second.push(state))
    try {
      const one = f.setup.inspect()
      expect(f.setup.inspect()).toBe(one)
      const snapshot = await one
      expect(first.at(-1)?.snapshot).toBe(snapshot)
      expect(second.at(-1)?.snapshot).toBe(snapshot)
      expect(await f.setup.types()).toBe(first.at(-1)?.types)
      const probes = f.probe.mock.calls.length
      await f.setup.inspect()
      expect(f.probe.mock.calls.length).toBe(probes)
      ready = false
      await f.setup.inspect(true)
      expect(first.at(-1)).toBe(second.at(-1))
      expect(first.at(-1)?.types.every((type) => !type.ready)).toBe(true)
      const late: AgentAvailability[] = []
      const offLate = f.setup.watch((state) => late.push(state))
      expect(late[0]).toBe(first.at(-1))
      offLate()
    } finally { offFirst(); offSecond() }
  })

  it('offers a CLI in every workspace once a setup in one of them ended, without client polling', async () => {
    const f = await fixture()
    const second = createAgentSetup({ ...f.deps, workspaceId: 'second', agentsDir: path.join(f.root, 'second'), hooksReady: async () => true })
    disposals.push(() => second.dispose())
    let latest: AgentAvailability | undefined
    const off = second.watch((state) => { latest = state })
    const codex = () => latest?.types.find((type) => type.agentId === 'codex')?.ready
    try {
      await vi.waitFor(() => expect(codex()).toBe(false))
      await f.setup.begin({ agentId: 'codex', action: 'login' })
      f.probe.mockImplementation(async (_command, args) => ({ code: 0, stdout: args[0] === '--version' ? '9.0.0' : 'Logged in using ChatGPT' }))
      for (const exit of f.exits) exit('pty', 0)
      await vi.waitFor(() => expect(codex()).toBe(true))
    } finally { off() }
  })
})

it('rechecks invalidated inspections before returning types to another client', async () => {
  const f = await fixture()
  let ready = true
  let release!: () => void
  const gate = new Promise<void>((resolve) => { release = resolve })
  let started!: () => void
  const probing = new Promise<void>((resolve) => { started = resolve })
  f.deps.hooksReady = async () => {
    const value = ready
    started()
    await gate
    return value
  }
  const seen: AgentAvailability[] = []
  const off = f.setup.watch((state) => seen.push(state))
  try {
    const types = f.setup.types()
    await probing
    ready = false
    f.setup.invalidate()
    release()
    expect((await types).every((type) => !type.ready)).toBe(true)
    expect(seen.filter((state) => state.snapshot).every((state) => state.snapshot!.agents.every((agent) => !agent.hooksReady))).toBe(true)
  } finally { release(); off() }
})
