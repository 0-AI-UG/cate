import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { setMachineResolver } from '@kernel/rpc/client'
import type { ChannelEvent } from '@kernel/rpc/contract'
import { AGENTS } from '@services/agents/contract'
import { machineSettingsTable, type MachineSettings } from '@panels/settings'
import { fakeStream } from '@services/agents/client/testing'
import { AgentHookControl, useAgentHookSettings } from './AgentHooksSettings'

function HookHarness() {
  const controller = useAgentHookSettings('this')
  return <div>{controller.error && <p role="alert">{controller.error}</p>}{AGENTS.map((agent) => <AgentHookControl key={agent.id} agentId={agent.id} name={agent.displayName} controller={controller} />)}</div>
}

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

describe('agent activity controls', () => {
  let host: HTMLDivElement
  let root: Root
  let stop = () => {}
  let settingsStream: ReturnType<typeof fakeStream<ChannelEvent<MachineSettings, Partial<MachineSettings>>>>
  let rev = 1
  // Like the runtime: the change goes out before `set` answers.
  const set = vi.fn(async ({ key, value }: { key: string; value: unknown }) => {
    settingsStream.emit({ kind: 'change', rev: ++rev, change: { [key]: value } })
  })

  function install(agentHookInjection: MachineSettings['agentHookInjection'] = {}) {
    settingsStream = fakeStream()
    rev = 1
    const machine = { settings: { set, subscribe: () => settingsStream.sub } }
    stop = setMachineResolver((key) => (key === 'this' ? machine as never : null))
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

  it('stores only what is off', async () => {
    await render(<HookHarness />, install({ codex: 'off' }))
    const toggle = (id: string) => host.querySelector<HTMLButtonElement>(`[data-agent-hook-id="${id}"] [role="switch"]`)!
    await act(async () => toggle('claude-code').click())
    expect(set).toHaveBeenLastCalledWith({ key: 'agentHookInjection', value: { codex: 'off', 'claude-code': 'off' } })
    expect(host.querySelector('[data-agent-hook-id="codex"]')!.textContent).toContain('Off for new terminals')
    expect(host.querySelector('[data-agent-hook-id="pi"]')!.textContent).toContain('On for new terminals')
    expect(host.querySelector('[aria-label="Pi Cate integration status"] span')?.getAttribute('style')).toContain('--git-added')
    await act(async () => toggle('codex').click())
    expect(set).toHaveBeenLastCalledWith({ key: 'agentHookInjection', value: { 'claude-code': 'off' } })
  })

  it('renders compact activity controls without repeating agent names or logos', async () => {
    await render(<HookHarness />, install())
    expect(host.querySelectorAll('[role="switch"]')).toHaveLength(4)
    expect(host.querySelectorAll('img')).toHaveLength(0)
    expect(host.querySelector('[data-agent-hook-id="opencode"]')?.textContent).not.toContain('OpenCode')
  })

  it('reports a failed change and shows the confirmed choice again', async () => {
    await render(<HookHarness />, install({ codex: 'off' }))
    set.mockRejectedValueOnce(new Error('refused'))
    await act(async () => host.querySelector<HTMLButtonElement>('[aria-label="Codex Cate integration"]')!.click())
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('Could not update Cate integration')
    expect(host.querySelector('[aria-label="Codex Cate integration"]')?.getAttribute('aria-checked')).toBe('false')
  })
})
