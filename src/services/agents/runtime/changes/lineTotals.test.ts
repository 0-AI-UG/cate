import { afterEach, describe, expect, it, vi } from 'vitest'
import type { AgentChangeRecord } from '../../contract'
import { changedLinesByPanel } from '../../contract'
import { createChangedLineTotals } from './lineTotals'

const record = (id: string, panelIds: string[], lines: Array<[number, number]>): AgentChangeRecord => ({
  id, agentId: 'codex', sessionId: 's', turnId: 't', panelIds, cwd: '/repo', createdAt: '2026-11-26T00:00:00Z',
  files: lines.map(([additions, deletions], index) => ({ path: `f${index}`, hunks: [], additions, deletions, coverage: 'patch' })),
})

describe('changedLinesByPanel', () => {
  it('sums every recorded file per panel that showed it', () => {
    expect(changedLinesByPanel([
      record('a', ['p1'], [[3, 1], [2, 0]]),
      record('b', ['p1', 'p2'], [[1, 4]]),
      record('c', ['p3'], [[0, 0]]),
    ])).toEqual({ p1: { additions: 6, deletions: 5 }, p2: { additions: 1, deletions: 4 } })
  })
})

describe('createChangedLineTotals', () => {
  afterEach(() => { vi.useRealTimers() })

  it('re-reads a checkout once its edits settle and reports the panels whose totals moved', async () => {
    vi.useFakeTimers()
    let records = [record('a', ['p1'], [[3, 1]])]
    const read = vi.fn(async () => records)
    const onChange = vi.fn()
    const totals = createChangedLineTotals({ read, onChange, settleMs: 100 })

    totals.reload('/repo')
    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(100)
    expect(read).toHaveBeenCalledTimes(1)
    expect(onChange).toHaveBeenLastCalledWith(['p1'])
    expect(totals.of('p1')).toEqual({ additions: 3, deletions: 1 })

    records = [record('a', ['p1'], [[3, 1]]), record('b', ['p2'], [[2, 2]])]
    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(100)
    expect(onChange).toHaveBeenLastCalledWith(['p2'])

    records = []
    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(100)
    expect(onChange).toHaveBeenLastCalledWith(['p1', 'p2'])
    expect(totals.of('p1')).toBeUndefined()
    totals.dispose()
  })

  it('keeps the last totals when a read fails', async () => {
    vi.useFakeTimers()
    const read = vi.fn()
      .mockResolvedValueOnce([record('a', ['p1'], [[1, 0]])])
      .mockRejectedValueOnce(new Error('git failed'))
    const totals = createChangedLineTotals({ read, onChange: () => {}, settleMs: 0 })
    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(0)
    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(0)
    expect(totals.of('p1')).toEqual({ additions: 1, deletions: 0 })
    totals.dispose()
  })
})
