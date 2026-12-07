// The lines each panel's agent changed, kept for the panel states
// (`PanelAgentState.changedLines`). Totals are per checkout: a checkout is
// re-read when its recorded edits change (a hook saved one, a commit or revert
// was reconciled) and on start for the checkouts open panels work in.

import type { Logger } from '@kernel/log/contract'
import { changedLinesByPanel, type AgentChangeRecord, type ChangedLines } from '../../contract'

export interface ChangedLineTotalsDeps {
  /** A checkout's recorded edits, resolved to the panels that showed them. */
  read(checkout: string): Promise<readonly AgentChangeRecord[]>
  /** These panels' totals changed. */
  onChange(panelIds: readonly string[]): void
  log?: Logger
  /** Batches edits without postponing a refresh as more arrive. */
  refreshMs?: number
}

export interface ChangedLineTotals {
  /** The panel's total, or undefined while it changed nothing. */
  of(panelId: string): ChangedLines | undefined
  /** Schedules a checkout refresh. */
  reload(checkout: string): void
  dispose(): void
}

const same = (a: ChangedLines | undefined, b: ChangedLines | undefined): boolean =>
  a?.additions === b?.additions && a?.deletions === b?.deletions

export function createChangedLineTotals(deps: ChangedLineTotalsDeps): ChangedLineTotals {
  const byCheckout = new Map<string, Record<string, ChangedLines>>()
  const refreshes = new Map<string, { timer: ReturnType<typeof setTimeout>; requested: boolean }>()
  let disposed = false

  const of = (panelId: string): ChangedLines | undefined => {
    let total: ChangedLines | undefined
    for (const totals of byCheckout.values()) {
      const lines = totals[panelId]
      if (!lines) continue
      total = total ? { additions: total.additions + lines.additions, deletions: total.deletions + lines.deletions } : lines
    }
    return total
  }

  const read = async (checkout: string): Promise<void> => {
    let next: Record<string, ChangedLines>
    try {
      next = changedLinesByPanel(await deps.read(checkout))
    } catch (error) {
      deps.log?.warn('could not total the agent changes of %s', checkout, error)
      return
    }
    if (disposed) return
    const previous = byCheckout.get(checkout) ?? {}
    const touched = new Set([...Object.keys(previous), ...Object.keys(next)])
    const before = new Map([...touched].map((panelId) => [panelId, of(panelId)]))
    byCheckout.set(checkout, next)
    const changed = [...touched].filter((panelId) => !same(before.get(panelId), of(panelId)))
    if (changed.length > 0) deps.onChange(changed)
  }

  const reload = (checkout: string): void => {
    if (disposed) return
    const pending = refreshes.get(checkout)
    if (pending) {
      pending.requested = true
      return
    }
    const refresh = {
      requested: false,
      timer: setTimeout(() => {
        refresh.requested = false
        void read(checkout).finally(() => {
          refreshes.delete(checkout)
          if (refresh.requested) reload(checkout)
        })
      }, deps.refreshMs ?? 300),
    }
    refreshes.set(checkout, refresh)
  }

  return {
    of,
    reload,
    dispose() {
      disposed = true
      for (const refresh of refreshes.values()) clearTimeout(refresh.timer)
      refreshes.clear()
    },
  }
}
