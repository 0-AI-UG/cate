// Terminal activity of each open workspace: the runtime's `process.statuses`
// channel, mirrored once someone asks.

import { mirrorChannel, subscribeRuntimes, tryRuntimeFor, type ChannelMirror } from '@kernel/rpc/client'
import type { RuntimeProxy } from '@kernel/rpc/contract'
import { applyStatusChange, type TerminalStatuses, type TerminalStatusChange } from '../contract'

const EMPTY: TerminalStatuses = {}

interface Entry {
  runtime: RuntimeProxy
  mirror: ChannelMirror<TerminalStatuses>
  snapshot: TerminalStatuses
}

const entries = new Map<string, Entry>()

function dispose(workspaceId: string): void {
  const entry = entries.get(workspaceId)
  if (!entry) return
  entries.delete(workspaceId)
  entry.mirror.dispose()
}

subscribeRuntimes(() => {
  for (const [workspaceId, entry] of [...entries]) {
    if (tryRuntimeFor(workspaceId) !== entry.runtime) dispose(workspaceId)
  }
})

function entryFor(workspaceId: string): Entry | null {
  const runtime = tryRuntimeFor(workspaceId)
  if (!runtime) return null
  const existing = entries.get(workspaceId)
  if (existing?.runtime === runtime) return existing
  if (existing) dispose(workspaceId)
  const mirror = mirrorChannel<TerminalStatuses, TerminalStatusChange>(() => runtime.process.statuses(), applyStatusChange)
  const entry: Entry = { runtime, mirror, snapshot: EMPTY }
  mirror.subscribe((state) => {
    entry.snapshot = state?.snapshot ?? EMPTY
  })
  entries.set(workspaceId, entry)
  return entry
}

/** The latest terminal statuses of a workspace, by terminal id; empty while
 *  it is not open. */
export function terminalStatuses(workspaceId: string): TerminalStatuses {
  return entryFor(workspaceId)?.snapshot ?? EMPTY
}

/** A working directory to copy for the workspace: the given panel's terminal,
 *  else any terminal's. */
export function terminalCwd(statuses: TerminalStatuses, panelId?: string | null): string | null {
  const all = Object.values(statuses)
  return all.find((t) => panelId && t.panelId === panelId && t.cwd)?.cwd ?? all.find((t) => t.cwd)?.cwd ?? null
}
