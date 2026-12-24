// The field that renames or names something where its title is drawn (a file,
// a tab, a worktree, an area). Enter and leaving the field commit, Escape
// cancels, and clicks stay in the field. The caller keeps the value and says
// how the field looks in that place.

import { forwardRef, type InputHTMLAttributes } from 'react'

export interface InlineEditInputProps extends Omit<InputHTMLAttributes<HTMLInputElement>, 'value' | 'onChange' | 'onSubmit' | 'onBlur' | 'onKeyDown'> {
  value: string
  onChange: (value: string) => void
  /** Commit (Enter / blur). */
  onSubmit: () => void
  /** Cancel (Escape). */
  onCancel: () => void
  /** Runs on Enter instead of `onSubmit` (moves focus on, which commits). */
  onEnter?: (field: HTMLInputElement) => void
  /** When true, keydown events are stopped from bubbling (file tree rows rely on
   *  this so typing doesn't trip the tree's keyboard navigation; the workspace
   *  tab does NOT). */
  stopKeyPropagation?: boolean
}

export const InlineEditInput = forwardRef<HTMLInputElement, InlineEditInputProps>(
  ({ onChange, onSubmit, onCancel, onEnter, stopKeyPropagation, ...props }, ref) => (
    <input
      {...props}
      ref={ref}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onSubmit}
      onKeyDown={(e) => {
        if (e.key === 'Enter') { if (onEnter) onEnter(e.currentTarget); else onSubmit() }
        if (e.key === 'Escape') onCancel()
        if (stopKeyPropagation) e.stopPropagation()
      }}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
    />
  ),
)

InlineEditInput.displayName = 'InlineEditInput'
