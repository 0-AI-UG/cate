// What a client window shows, from the workspace list and the window's own
// state: one rule every shell renders and keeps its state to. A window shows
// a workspace only while it is in the list; otherwise it shows the welcome
// screen (no workspace at all, or none of the listed ones selected: never
// chosen, closed, or removed from the list, here or in another window).
// `reconcileSelection` brings the selection back to what the rule can show
// whenever the list changes; views render `windowContent`.

import type { MachineListSnapshot, WorkspaceEntry } from './machineList'

export type WindowContent =
  | { kind: 'workspace'; workspaceId: string }
  | { kind: 'welcome' }

export function windowContent(selectedId: string | null, entries: readonly WorkspaceEntry[]): WindowContent {
  return selectedId && entries.some((e) => e.id === selectedId) ? { kind: 'workspace', workspaceId: selectedId } : { kind: 'welcome' }
}

/** What a window shows after `removedId` left it (closed or removed): the
 *  next workspace still open in this client, or nothing. */
export function selectionAfter(removedId: string, open: readonly string[], entries: readonly WorkspaceEntry[]): string | null {
  return open.find((id) => id !== removedId && entries.some((e) => e.id === id)) ?? null
}

/** The workspace a window keeps selected: the same while it is listed, else
 *  the next open one (or none). */
export function reconcileSelection(selected: string | null, list: Pick<MachineListSnapshot, 'entries' | 'open'>): string | null {
  if (selected === null || list.entries.some((e) => e.id === selected)) return selected
  return selectionAfter(selected, list.open, list.entries)
}
