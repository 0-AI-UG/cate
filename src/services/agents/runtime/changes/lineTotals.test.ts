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

  it('batches edits and reports the panels whose totals moved', async () => {
    vi.useFakeTimers()
    let records = [record('a', ['p1'], [[3, 1]])]
    const read = vi.fn(async () => records)
    const onChange = vi.fn()
    const totals = createChangedLineTotals({ read, onChange, refreshMs: 100 })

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
    const totals = createChangedLineTotals({ read, onChange: () => {}, refreshMs: 0 })
    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(0)
    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(0)
    expect(totals.of('p1')).toEqual({ additions: 1, deletions: 0 })
    totals.dispose()
  })

  it('publishes while edits keep arriving within the refresh interval', async () => {
    vi.useFakeTimers()
    const records: AgentChangeRecord[] = []
    const read = vi.fn(async () => records)
    const totals = createChangedLineTotals({ read, onChange: () => {}, refreshMs: 100 })

    for (let edit = 1; edit <= 4; edit++) {
      records.push(record(String(edit), ['p1'], [[1, 0]]))
      totals.reload('/repo')
      await vi.advanceTimersByTimeAsync(60)
      if (edit === 2) expect(totals.of('p1')).toEqual({ additions: 2, deletions: 0 })
    }

    expect(read).toHaveBeenCalledTimes(2)
    expect(totals.of('p1')).toEqual({ additions: 4, deletions: 0 })
    totals.dispose()
  })

  it('queues one refresh for edits received during a slow read', async () => {
    vi.useFakeTimers()
    let finish!: (records: AgentChangeRecord[]) => void
    const first = record('a', ['p1'], [[1, 0]])
    const second = record('b', ['p2'], [[2, 0]])
    const read = vi.fn()
      .mockImplementationOnce(() => new Promise<AgentChangeRecord[]>((resolve) => { finish = resolve }))
      .mockResolvedValue([first, second])
    const totals = createChangedLineTotals({ read, onChange: () => {}, refreshMs: 100 })

    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(100)
    totals.reload('/repo')
    totals.reload('/repo')
    await vi.advanceTimersByTimeAsync(100)
    expect(read).toHaveBeenCalledTimes(1)

    finish([first])
    await vi.advanceTimersByTimeAsync(0)
    expect(totals.of('p1')).toEqual({ additions: 1, deletions: 0 })
    await vi.advanceTimersByTimeAsync(100)
    expect(read).toHaveBeenCalledTimes(2)
    expect(totals.of('p2')).toEqual({ additions: 2, deletions: 0 })
    totals.dispose()
  })
})
