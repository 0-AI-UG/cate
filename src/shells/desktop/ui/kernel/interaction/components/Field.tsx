// The text and number fields of the desktop UI: one surface, border and focus
// colour everywhere (settings, forms, panels, menus). A search is a
// `SearchField`, a name edited in place an `InlineEditInput`.

import { createContext, forwardRef, useContext, useEffect, useState, type InputHTMLAttributes } from 'react'

/** The id of the text that labels the field: a `SettingRow` gives its own. */
export const FieldLabelContext = createContext<string | undefined>(undefined)

const FIELD = 'min-w-0 bg-surface-5 border border-subtle rounded-md text-primary placeholder:text-muted focus:border-focus-blue focus:outline-none disabled:opacity-40'
const SIZES = { sm: 'h-6 text-[11px]', md: 'py-1 text-sm' }

interface TextInputProps extends Omit<InputHTMLAttributes<HTMLInputElement>, 'value' | 'onChange' | 'type' | 'size'> {
  value: string
  onChange: (value: string) => void
  /** Defaults to 'text'. Use 'password' for secrets. */
  type?: 'text' | 'password' | 'url'
  /** `sm` for a panel or sidebar. */
  size?: keyof typeof SIZES
  /** Replaces the default width and horizontal padding (`w-48 px-2`). */
  layoutClassName?: string
}

export const TextInput = forwardRef<HTMLInputElement, TextInputProps>(function TextInput({
  onChange, type = 'text', size = 'md', layoutClassName = 'w-48 px-2', className = '', ...props
}, ref) {
  const labelledBy = useContext(FieldLabelContext)
  return (
    <input
      aria-labelledby={labelledBy}
      {...props}
      ref={ref}
      type={type}
      onChange={(event) => onChange(event.target.value)}
      className={`${layoutClassName} ${FIELD} ${SIZES[size]} ${className}`}
    />
  )
})

interface NumberInputProps {
  value: number
  onChange: (value: number) => void
  min?: number
  max?: number
  /** A whole step takes whole numbers only. */
  step?: number
  /** Names the field where no `SettingRow` or `<label>` does. */
  label?: string
  /** Replaces the default width (`w-20`). */
  widthClassName?: string
}

export function NumberInput({ value, onChange, min, max, step = 1, label, widthClassName = 'w-20' }: NumberInputProps) {
  const labelledBy = useContext(FieldLabelContext)
  // Keep a local draft string so the user can freely clear the field and type
  // intermediate values. We only parse + clamp on commit (blur / Enter), never
  // on every keystroke — otherwise empty input snaps to 0 and partial values
  // get clamped mid-type. Sync the draft from the prop whenever it changes
  // externally (and while not actively editing).
  const [draft, setDraft] = useState(String(value))
  const [editing, setEditing] = useState(false)

  useEffect(() => {
    if (!editing) setDraft(String(value))
  }, [value, editing])

  const commit = () => {
    setEditing(false)
    const v = Number(draft)
    if (draft.trim() === '' || isNaN(v)) {
      // Revert to the last valid value.
      setDraft(String(value))
      return
    }
    const clamped = Math.min(Math.max(Number.isInteger(step) ? Math.round(v) : v, min ?? -Infinity), max ?? Infinity)
    setDraft(String(clamped))
    if (clamped !== value) onChange(clamped)
  }

  return (
    <input
      type="number"
      value={draft}
      onFocus={() => setEditing(true)}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === 'Enter') e.currentTarget.blur()
      }}
      min={min}
      max={max}
      step={step}
      aria-label={label}
      aria-labelledby={label ? undefined : labelledBy}
      className={`${widthClassName} ${FIELD} ${SIZES.md} px-2 text-center [appearance:textfield] [&::-webkit-outer-spin-button]:appearance-none [&::-webkit-inner-spin-button]:appearance-none`}
    />
  )
}
