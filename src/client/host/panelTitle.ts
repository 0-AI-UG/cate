// How a panel reads in lists and tabs, the same everywhere, and the one
// inline rename every surface (a tab, a sidebar row) commits through.

import { renamePanelChange, type PanelId } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { panelLabel } from './definitions'

/** The record's title, else its type's label. What an inline rename starts
 *  from. */
export function panelRowLabel(record: { type: string; title: string }): string {
  return record.title || panelLabel(record.type)
}

/** Commits an inline rename. The value is trimmed; an empty value or the
 *  label the editor started from (`panelRowLabel`, which may be derived)
 *  writes nothing. True when the title changed. */
export function renamePanel(workspaceId: string, panelId: PanelId, value: string): boolean {
  const store = documentStoreFor(workspaceId)
  const record = store?.getSnapshot().panels[panelId]
  const title = value.trim()
  if (!store || !record || !title || title === panelRowLabel(record)) return false
  return store.propose(renamePanelChange(panelId, title)).ok
}
