// The new-tab button: opens an "Open a surface" tab, the chooser of panel types.

import React from 'react'
import { Plus } from 'lucide-react'
import { IconButton } from '../../../kernel/interaction'

export function NewTabButton({ compact, onNewTab }: { compact?: boolean; onNewTab: () => void }) {
  return (
    <IconButton
      label="New Tab"
      bar
      tone="muted"
      style={{ WebkitAppRegion: 'no-drag' } as React.CSSProperties}
      onMouseDown={(event) => event.stopPropagation()}
      onClick={onNewTab}
      className="self-center bg-[color-mix(in_srgb,var(--surface-2)_45%,transparent)]"
    >
      <Plus size={compact ? 12 : 13} />
    </IconButton>
  )
}
