// "Is work running?" Modules contribute a predicate per kind of work (agents
// in a turn, commands in terminals); lifetime, power and stopping ask it.
// A source may also say what runs, for the list a client shows before the
// work would end (`runtime.whenLeft`).

import type { RunningWork, WorkKind } from '../contract'

export type { WorkKind }

export interface BusyRegistry {
  /** Adds a source; returns its removal. `describe` lists what runs. */
  contribute(kind: WorkKind, source: () => boolean, describe?: () => RunningWork[]): () => void
  /** Any work of `kinds` (default: every kind) runs. */
  busy(kinds?: readonly WorkKind[]): boolean
  /** What runs now, of `kinds` (default: every kind). */
  list(kinds?: readonly WorkKind[]): RunningWork[]
}

export function createBusyRegistry(): BusyRegistry {
  const sources = new Set<{ kind: WorkKind; source: () => boolean; describe?: () => RunningWork[] }>()
  return {
    contribute(kind, source, describe) {
      const entry = { kind, source, ...(describe ? { describe } : {}) }
      sources.add(entry)
      return () => { sources.delete(entry) }
    },
    busy(kinds) {
      for (const { kind, source } of sources) {
        if (kinds && !kinds.includes(kind)) continue
        try { if (source()) return true } catch { /* a broken source counts as idle */ }
      }
      return false
    },
    list(kinds) {
      const work: RunningWork[] = []
      for (const { kind, describe } of sources) {
        if (!describe || (kinds && !kinds.includes(kind))) continue
        try { work.push(...describe()) } catch { /* a broken source lists nothing */ }
      }
      return work
    },
  }
}
