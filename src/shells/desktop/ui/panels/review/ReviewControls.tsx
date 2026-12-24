import React, { useRef } from 'react'
import { Terminal, X } from 'lucide-react'
import { ESCAPE_KEY, SearchField, Spinner, useDismissableLayer, IconButton } from '../../kernel/interaction'
import type { AgentId } from '@services/agents/contract'
import type { ReviewAgentChoice } from '@panels/review/contract'
import { AgentFlyout } from '../../services/agents'

export function ReviewSearch({ value, autoFocus, onChange, onClose }: {
  value: string
  autoFocus: boolean
  onChange(value: string): void
  onClose(): void
}) {
  return <div className="flex min-w-0 max-w-64 flex-1 items-center gap-1">
    <SearchField autoFocus={autoFocus} value={value} onValueChange={onChange} placeholder="Search files and terminals"
      clearOnEscape={false} containerClassName="!h-[var(--ctl-h)] min-w-0 flex-1 !gap-1.5 !px-2 [&_input]:!text-xs"
      onKeyDown={(event) => { if (event.key === 'Escape') { event.stopPropagation(); onClose() } }} />
    <IconButton label="Close review search" keys={ESCAPE_KEY} size={20} tone="muted" onClick={onClose}><X size={12} aria-hidden="true" /></IconButton>
  </div>
}

/** A pick starts a review in a terminal. */
export function ReviewAgentButton({ label, disabled = false, busy, open, choices, onOpenChange, onPick }: {
  label: string
  disabled?: boolean
  busy: boolean
  open: boolean
  choices: ReviewAgentChoice[] | null
  onOpenChange: (open: boolean) => void
  onPick: (agentId: AgentId) => void
}) {
  const box = useRef<HTMLDivElement>(null)
  useDismissableLayer({ open: open && !busy, contentRef: box, onDismiss: () => onOpenChange(false) })
  const ready = choices?.filter((choice) => choice.ready).map((choice) => choice.agentId) ?? []
  return (
    <div ref={box} className="relative">
      <IconButton
        label={label}
        bar
        tone="muted"
        active={open}
        disabled={disabled}
        onClick={() => onOpenChange(!open)}
      >
        {busy ? <Spinner size={14} label="Starting agent" /> : <Terminal size={14} />}
      </IconButton>
      {open && (
        <div className="absolute left-1/2 top-full z-50 pt-1.5 -translate-x-1/2">
          <AgentFlyout
            agents={ready}
            side="down"
            label="Choose terminal review CLI"
            itemLabel={(name) => `Review with ${name}`}
            disabled={busy}
            autoFocus
            onPick={onPick}
          >
            {choices === null || busy
              ? <span className="h-7 w-full flex items-center justify-center"><Spinner size={14} label={busy ? 'Starting agent' : 'Checking terminal CLIs'} /></span>
              : ready.length === 0
                ? <span className="px-3 py-2 whitespace-nowrap text-[10px] text-muted">No agent CLI has Cate integration on</span>
                : undefined}
          </AgentFlyout>
        </div>
      )}
    </div>
  )
}
