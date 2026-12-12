import React from 'react'
import type { PanelViewProps } from '../../client/host/views'
import { pickSurface, surfaceChoices } from '@client/host'
import { useDocument } from '../../client/document'
import { SurfaceChoiceList } from '../../client/layout/dock'
import type { PanelType } from '@workspace/document/contract'

export default function SurfaceView({ workspaceId, panelId, record }: PanelViewProps) {
  const choices = useDocument(workspaceId, (doc) => surfaceChoices(doc, panelId),
    (a, b) => a.length === b.length && a.every((item, index) => item === b[index]))
  return <div className="flex h-full min-h-0 flex-col overflow-y-auto bg-surface-0 p-4">
    <div className="m-auto w-full max-w-xs py-4">
      <SurfaceChoiceList choices={choices} onPick={(type) => { pickSurface(workspaceId, record.id, type as PanelType) }} />
    </div>
  </div>
}
