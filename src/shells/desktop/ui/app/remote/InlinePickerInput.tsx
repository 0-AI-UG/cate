// The input row for the expandable rows of "Connect to a computer".

import { useId } from 'react'
import { ArrowRight, X } from 'lucide-react'
import { IconButton, ListField } from '../../kernel/interaction'

export function InlinePickerInput({ label, placeholder, value, onChange, onSubmit, onCancel, actionLabel, busyLabel, busy = false, error, hint }: {
  label: string
  placeholder: string
  value: string
  onChange(value: string): void
  onSubmit(): void
  onCancel(): void
  actionLabel: string
  busyLabel?: string
  busy?: boolean
  error?: string | null
  hint?: string
}): JSX.Element {
  const errorId = useId()
  return (
    <form
      aria-label={actionLabel}
      onSubmit={(e) => { e.preventDefault(); if (!busy && value.trim()) onSubmit() }}
    >
      <ListField
        autoFocus
        mono
        aria-label={label}
        aria-invalid={!!error}
        aria-describedby={error ? errorId : undefined}
        title={error ?? hint}
        value={value}
        disabled={busy}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        trailing={(
          <span className="flex shrink-0 items-center gap-1">
            <IconButton size={24} label={busy ? busyLabel ?? actionLabel : actionLabel} type="submit" loading={busy} disabled={!value.trim()}><ArrowRight size={14} /></IconButton>
            <IconButton size={20} label="Cancel" disabled={busy} onClick={onCancel}><X size={13} /></IconButton>
          </span>
        )}
      />
      {error && <p id={errorId} role="alert" className="break-words px-2.5 py-1 text-[12px] text-danger">{error}</p>}
    </form>
  )
}
