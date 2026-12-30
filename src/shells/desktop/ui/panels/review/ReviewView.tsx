import React, { useCallback, useMemo } from 'react'
import type { PanelRecord } from '@workspace/document/contract'
import type { PanelViewProps } from '../../client/host/views'
import { defaultReviewState, reviewRepoPath, type ReviewOp, type ReviewSnapshot } from '@panels/review/contract'
import AgentChangesView from './AgentChangesView'

/** Before the session's first snapshot: the review's own bar, and the wait
 *  where its changes go. */
const waitingFor = (fields: PanelRecord['fields']): ReviewSnapshot => ({
  review: defaultReviewState(reviewRepoPath(fields)),
  recorded: { loading: true, error: null, files: [], panels: [] },
  loading: false,
  agentBusy: false,
  error: null,
  reveal: null,
})

export default function ReviewView({ workspaceId, panelId, record, snapshot, send }: PanelViewProps<ReviewSnapshot, ReviewOp>) {
  const sendOp = useCallback((op: ReviewOp) => send(op), [send])
  const waiting = useMemo(() => waitingFor(record.fields), [record.fields])
  return <AgentChangesView workspaceId={workspaceId} panelId={panelId} snapshot={snapshot ?? waiting} send={sendOp} />
}
