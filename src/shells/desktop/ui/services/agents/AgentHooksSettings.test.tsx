import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { setMachineResolver, setWorkspaceResolver } from '@kernel/rpc/client'
import type { ChannelEvent } from '@kernel/rpc/contract'
import { AGENTS } from '@services/agents/contract'
import { machineSettingsTable, type MachineSettings } from '@panels/settings'
import { fakeStream } from '@services/agents/client/testing'
import { AgentHookControl, useAgentHookSettings } from './AgentHooksSettings'

function HookHarness({ workspaceId }: { workspaceId: string }) {
  const controller = useAgentHookSettings('this', workspaceId)
  return <div><button onClick={() => { void controller.refresh() }}>Refresh detection</button>{controller.error && <p role="alert">{controller.error}</p>}{AGENTS.map((agent) => <AgentHookControl key={agent.id} agentId={agent.id} name={agent.displayName} controller={controller} />)}</div>
}

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

describe('agent activity controls', () => {
  let host: HTMLDivElement
  let root: Root
  let stop = () => {}
  let settingsStream: ReturnType<typeof fakeStream<ChannelEvent<MachineSettings, Partial<MachineSettings>>>>
  const inspectHooks = vi.fn()
  let rev = 1
  // Like the runtime: the change goes out before `set` answers.
  const set = vi.fn(async ({ key, value }: { key: string; value: unknown }) => {
    settingsStream.emit({ kind: 'change', rev: ++rev, change: { [key]: value } })
  })

  function install(agentHookInjection: MachineSettings['agentHookInjection'] = {}) {
    settingsStream = fakeStream()
    rev = 1
    const runtime = { agents: { inspectHooks } }
    const machine = { settings: { set, subscribe: () => settingsStream.sub } }
    const stops = [
      setWorkspaceResolver((id) => (id === 'ws' ? runtime as never : null)),
      setMachineResolver((key) => (key === 'this' ? machine as never : null)),
    ]
    stop = () => { for (const off of stops) off() }
    return () => settingsStream.emit({ kind: 'snapshot', rev: 1, snapshot: { ...machineSettingsTable.defaults, agentHookInjection } })
  }

  async function render(node: React.ReactNode, snapshot?: () => void) {
    await act(async () => {
      root.render(node)
      await Promise.resolve()
    })
    if (snapshot) await act(async () => { snapshot() })
  }

  beforeEach(() => {
    inspectHooks.mockReset()
    set.mockClear()
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
  })

  afterEach(() => {
    act(() => root.unmount())
    host.remove()
    stop()
  })

  it('shows hook approval separately from integration On and automatic tool approvals', async () => {
    inspectHooks.mockResolvedValue([{ agentId: 'codex', displayName: 'Codex', folderPresent: true, injected: true, hookTrust: 'approval-required', approvalDetection: { source: 'config', mode: 'automatic', detail: 'test' } }])
    await render(<HookHarness workspaceId="ws" />, install())
    const row = host.querySelector('[data-agent-hook-id="codex"]')!
    expect(row.textContent).toContain('Cate integration needs approval')
    expect(row.textContent).toContain('/hooks')
    expect(row.textContent).toContain('Automatic')
    expect(row.querySelector('[aria-label="Codex Cate integration status"] span')?.getAttribute('style')).toContain('--activity-orange')
    expect(row.querySelector('[aria-label="Codex Cate integration"]')?.getAttribute('aria-checked')).toBe('true')
    inspectHooks.mockResolvedValue([{ agentId: 'codex', displayName: 'Codex', folderPresent: true, injected: true, hookTrust: 'trusted' }])
    await act(async () => host.querySelector<HTMLButtonElement>('button')!.click())
    expect(row.textContent).not.toContain('Cate integration needs approval')
    expect(row.querySelector('[aria-label="Codex Cate integration status"] span')?.getAttribute('style')).toContain('--git-added')
  })

  it('shows when the hooks will be installed', async () => {
    inspectHooks.mockResolvedValue([{ agentId: 'claude-code', displayName: 'Claude Code', folderPresent: false, injected: false }])
    await render(<HookHarness workspaceId="ws" />, install())
    expect(host.querySelector('[data-agent-hook-id="claude-code"]')?.textContent).toContain('Installs when a terminal opens')
  })

  it('stores only what is off', async () => {
    inspectHooks.mockResolvedValue([])
    await render(<HookHarness workspaceId="ws" />, install({ codex: 'off' }))
    const toggle = (id: string) => host.querySelector<HTMLButtonElement>(`[data-agent-hook-id="${id}"] [role="switch"]`)!
    await act(async () => toggle('claude-code').click())
    expect(set).toHaveBeenLastCalledWith({ key: 'agentHookInjection', value: { codex: 'off', 'claude-code': 'off' } })
    expect(host.querySelector('[data-agent-hook-id="codex"]')!.textContent).toContain('Off for new terminals')
    await act(async () => toggle('codex').click())
    expect(set).toHaveBeenLastCalledWith({ key: 'agentHookInjection', value: { 'claude-code': 'off' } })
  })

  it('shows an error when inspection fails', async () => {
    inspectHooks.mockRejectedValue(new Error('boom'))
    await render(<HookHarness workspaceId="ws" />, install())
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('Could not check Cate integration')
  })

  it('renders compact activity controls without repeating agent names or logos', async () => {
    inspectHooks.mockResolvedValue([])
    await render(<HookHarness workspaceId="ws" />, install())
    expect(host.querySelectorAll('[role="switch"]')).toHaveLength(4)
    expect(host.querySelectorAll('img')).toHaveLength(0)
    expect(host.querySelector('[data-agent-hook-id="opencode"]')?.textContent).not.toContain('OpenCode')
  })

  it('reports a failed change and shows the confirmed choice again', async () => {
    inspectHooks.mockResolvedValue([])
    await render(<HookHarness workspaceId="ws" />, install({ codex: 'off' }))
    set.mockRejectedValueOnce(new Error('refused'))
    await act(async () => host.querySelector<HTMLButtonElement>('[aria-label="Codex Cate integration"]')!.click())
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('Could not update Cate integration')
    expect(host.querySelector('[aria-label="Codex Cate integration"]')?.getAttribute('aria-checked')).toBe('false')
  })

  it.each([
    ['automatic', 'Automatic'], ['manual', 'Manual'], ['unknown', 'Unknown'],
  ])('shows a short read-only approval label for %s', async (mode, label) => {
    inspectHooks.mockResolvedValue([{
      agentId: 'codex', displayName: 'Codex', folderPresent: true, injected: true,
      approvalDetection: { source: 'config', mode, detail: '/home/test/.codex/config.toml' },
    }])
    await render(<HookHarness workspaceId="ws" />, install())
    expect(host.textContent).toContain(`Approvals${label}`)
    expect(host.textContent).not.toContain('/home/test/.codex/config.toml')
    expect(host.querySelector('[title="/home/test/.codex/config.toml"]')).not.toBeNull()
    expect(host.querySelector('[aria-label="Codex approval mode"]')).toBeNull()
    expect(host.querySelector('[aria-label="Codex Cate integration"]')).not.toBeNull()
    expect(set).not.toHaveBeenCalled()
    expect(host.textContent).not.toContain('human permission-prompt notification')
  })

  it('refreshes detected configuration', async () => {
    inspectHooks.mockResolvedValue([])
    await render(<HookHarness workspaceId="ws" />, install())
    expect(host.textContent).toContain('ApprovalsUnknown')
    inspectHooks.mockResolvedValue([{
      agentId: 'codex', displayName: 'Codex', folderPresent: true, injected: true,
      approvalDetection: { source: 'config', mode: 'manual', detail: 'Codex default: approvals_reviewer = user' },
    }])
    await act(async () => { [...host.querySelectorAll('button')].find((b) => b.textContent === 'Refresh detection')!.click() })
    expect(inspectHooks).toHaveBeenCalledTimes(2)
    expect(host.textContent).toContain('ApprovalsManual')
    expect(set).not.toHaveBeenCalled()
  })
})
