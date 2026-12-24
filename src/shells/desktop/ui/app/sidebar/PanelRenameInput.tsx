// The field that renames a panel in its sidebar row or thread card, drawn in
// its title's place (`PanelTitle`'s children).

import { InlineEditInput } from '../../kernel/interaction'
import { useEffect, useRef, useState } from 'react'
import { panelRowLabel, renamePanel } from '@client/host'
import type { PanelRecord } from '@workspace/document/contract'

export function PanelRenameInput({ workspaceId, record, className, onDone }: {
  workspaceId: string
  record: PanelRecord
  /** The text size of the title it replaces. */
  className: string
  /** The rename was committed or cancelled. */
  onDone: () => void
}): JSX.Element {
  const [value, setValue] = useState(() => panelRowLabel(record))
  const inputRef = useRef<HTMLInputElement>(null)
  useEffect(() => { inputRef.current?.focus(); inputRef.current?.select() }, [])
  return (
    <InlineEditInput
      ref={inputRef}
      stopKeyPropagation
      className={`flex-1 min-w-0 bg-surface-3 border border-subtle rounded px-1 py-0 outline-none text-primary ${className}`}
      value={value}
      onChange={setValue}
      onSubmit={() => { renamePanel(workspaceId, record.id, value); onDone() }}
      onCancel={onDone}
    />
  )
}
