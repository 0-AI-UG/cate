// The slot the changes pill opens through. Showing changes means review
// panels and document ops, which sit above this layer: the review panel's
// view registers the opener.

import { clientUi, errorMessage } from '@kernel/interaction'

const CHANGES_FAILED = 'Could not open agent changes'

export interface AgentChangesRequest {
  workspaceId: string
  /** The terminal panel whose changes to show. */
  panelId: string
}

export type AgentChangesOpener = (request: AgentChangesRequest) => boolean | Promise<boolean>

let opener: AgentChangesOpener | null = null

/** Installs the opener. Returns a function that removes it again. */
export function setAgentChangesOpener(next: AgentChangesOpener): () => void {
  opener = next
  return () => { if (opener === next) opener = null }
}

/** Opens the changes review of a panel's agent; a failure is shown to the
 *  user. */
export async function showAgentChanges(request: AgentChangesRequest): Promise<void> {
  if (!opener) return
  try {
    if (!(await opener(request))) clientUi().showError(CHANGES_FAILED)
  } catch (cause) { clientUi().showError(errorMessage(cause, CHANGES_FAILED)) }
}
