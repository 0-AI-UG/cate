import React from 'react'
import { Spinner } from '../../kernel/interaction'

export function ReviewToolbar({ busy, scope, center, actions }: {
  busy: boolean
  scope: React.ReactNode
  center: React.ReactNode
  actions: React.ReactNode
}) {
  return (
    <div className="w-full min-w-0 shrink-0" style={{ containerType: 'inline-size', containerName: 'review-toolbar' }}>
      <div role="toolbar" aria-label="Review actions" className="review-toolbar grid min-w-0 grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)_minmax(5rem,auto)] h-[var(--bar-h)] items-center gap-1.5 border-b border-subtle px-[var(--bar-pad)]"
        style={{ backgroundColor: 'var(--node-chrome-bg, var(--surface-1))' }}>
        <div className="flex min-w-0 items-center gap-1">
          {scope}
        </div>
        <div className="flex min-w-0 items-center justify-center">
          {busy && !center ? <Spinner size={14} label="Loading changes" /> : center}
        </div>
        <div className="review-toolbar-actions flex min-w-0 items-center justify-end gap-1">{actions}</div>
      </div>
    </div>
  )
}
