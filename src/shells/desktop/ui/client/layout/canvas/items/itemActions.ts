// What only an area or a note does: reviewing its changes, sending its text.

import { clientUi } from '@kernel/interaction'
import { documentStoreFor } from '@client/document'
import { notePanels, sendNoteToAgent } from '@client/host'
import { openAreaChanges } from '@panels/review/client'
import { agentPanelTitle, peekAgentPanels } from '@services/agents/client'

export function reviewArea(workspaceId: string, areaId: string): void {
  if (!openAreaChanges(workspaceId, areaId)) clientUi().showError('Could not open the changes in this area')
}

/** The agents a note can be sent to: those of its area, else of its canvas. */
export function noteAgents(workspaceId: string, canvasId: string, noteId: string): Array<{ id: string; label: string }> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const states = peekAgentPanels(workspaceId)
  return notePanels(workspaceId, canvasId, noteId)
    .filter((id) => states[id]?.present)
    .map((id) => ({ id, label: agentPanelTitle(doc?.panels[id]?.title ?? id, states[id]) }))
}

export async function sendNote(workspaceId: string, canvasId: string, noteId: string, panelId: string): Promise<void> {
  if (!(await sendNoteToAgent(workspaceId, canvasId, noteId, panelId))) clientUi().showError('Could not send the note to the agent')
}
