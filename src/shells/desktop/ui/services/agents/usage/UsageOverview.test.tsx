import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { setMachineResolver, setWorkspaceResolver } from '@kernel/rpc/client'
import type { MachineProxy, WorkspaceProxy } from '@kernel/rpc/contract'
import type { UsageLimitsReport, UsageSummary, UsageSummaryInput } from '@services/agents/contract'
import { createUiStateStore, installUiState } from '../../../kernel/state'
import { UsageOverview } from './UsageOverview'

const summary = (input: UsageSummaryInput): UsageSummary => ({
  readAt: '2026-01-02T12:00:00Z', timeZone: input.timeZone, sinceDay: input.sinceDay, untilDay: input.untilDay,
  costUsd: 12, uncachedInputTokens: 2_200_000, cachedInputTokens: 500_000, cacheCreationTokens: 0, outputTokens: 300_000,
  totalTokens: 3_000_000, records: 2, sessions: 2, cacheSavingsUsd: 1,
  agents: [
    { agent: 'claude-code', costUsd: 8, totalTokens: 1_000_000, records: 1, sessions: 1, costShare: 2 / 3, tokenShare: 1 / 3 },
    { agent: 'codex', costUsd: 4, totalTokens: 2_000_000, records: 1, sessions: 1, costShare: 1 / 3, tokenShare: 2 / 3 },
  ],
  models: [
    { model: 'costly-model', agent: 'claude-code', costUsd: 8, totalTokens: 1_000_000, records: 1, costShare: 2 / 3 },
    { model: 'chatty-model', agent: 'codex', costUsd: 4, totalTokens: 2_000_000, records: 1, costShare: 1 / 3 },
  ],
  daily: [
    { day: '2026-01-01', costUsd: 8, totalTokens: 1_000_000, byAgent: { 'claude-code': { costUsd: 8, totalTokens: 1_000_000 } } },
    { day: '2026-01-02', costUsd: 4, totalTokens: 2_000_000, byAgent: { codex: { costUsd: 4, totalTokens: 2_000_000 } } },
  ],
  hourly: [], stores: [], notes: [],
  pricing: { status: 'fresh', source: 'test', fetchedAt: null, knownModels: 2 }, scanDurationMs: 1,
})

const limits: UsageLimitsReport = {
  checkedAt: '2026-01-02T12:00:00Z',
  accounts: [{
    agent: 'claude-code', checkedAt: '2026-01-02T12:00:00Z', plan: 'Max',
    windows: [{ id: 'five', kind: 'session', label: 'Five hours', usedPercent: 25, remainingPercent: 75, pace: null }],
  }],
  notices: [{ agent: 'codex', message: 'not signed in' }],
}

let host: HTMLDivElement
let root: Root
let uninstall: () => void

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  const ui = createUiStateStore({ get: async () => undefined, set: async () => {}, subscribe: () => () => {} } as never)
  await ui.load()
  installUiState(ui)
  const runtime = { agents: { usage: async (input: UsageSummaryInput) => summary(input) } } as unknown as WorkspaceProxy
  const machine = { agentClis: { usageLimits: async () => limits } } as unknown as MachineProxy
  const stops = [setWorkspaceResolver(() => runtime), setMachineResolver(() => machine)]
  uninstall = () => { for (const stop of stops) stop() }
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => root.render(<UsageOverview workspace={{ id: 'w1', label: 'Project' }} header={(toolbar) => <header>{toolbar}</header>} />))
})

afterEach(async () => {
  await act(async () => root.unmount())
  host.remove()
  uninstall()
  installUiState(null)
  vi.unstubAllGlobals()
})

const press = (name: string) => act(async () => {
  [...host.querySelectorAll('button')].find((button) => button.textContent?.trim() === name)!.click()
})
const rows = () => [...host.querySelectorAll('tbody tr')].map((row) => [...row.querySelectorAll('td')].map((cell) => cell.textContent))

describe('the usage overview', () => {
  it('lists the models by cost, and by tokens under Tokens', async () => {
    expect(rows()).toEqual([['costly-model', '$8.00', '66.7%', '1M'], ['chatty-model', '$4.00', '33.3%', '2M']])
    await press('Tokens')
    expect(rows().map(([model]) => model)).toEqual(['chatty-model', 'costly-model'])
    expect(host.textContent).toContain('3M')
  })

  it('breaks the window down by day, newest first, with a column per agent', async () => {
    await press('Day')
    expect([...host.querySelectorAll('th')].map((th) => th.textContent)).toEqual(['Day', 'Codex', 'Claude Code', 'Total', 'Tokens'])
    expect(rows()).toEqual([['Jan 2', '$4.00', '$0.00', '$4.00', '2M'], ['Jan 1', '$0.00', '$8.00', '$8.00', '1M']])
  })

  it('shows what is left of each subscription window, and which agent could not say', async () => {
    await press('Limits')
    expect(host.querySelector('[aria-label="Claude Code: 75% left"]')).not.toBeNull()
    expect(host.textContent).toContain('Five hours')
    expect(host.textContent).toContain('Codex: not signed in')
    // The period does not apply to limits.
    expect([...host.querySelectorAll<HTMLButtonElement>('[aria-label="Usage period"] button')].every((button) => button.disabled)).toBe(true)
  })
})
