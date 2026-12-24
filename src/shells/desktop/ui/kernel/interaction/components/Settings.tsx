// Settings form primitives shared by every slice owner's settings page.
// The settings window provides SettingsSearchContext; outside it
// every row shows.

import { createContext, useContext, useId } from 'react'
import type { ButtonHTMLAttributes, ReactNode } from 'react'
import { Button } from './Button'
import { DropdownSelect } from './DropdownSelect'
import { FieldLabelContext } from './Field'
import { SwitchTrack } from './Switch'

export interface SettingsSearchState {
  /** Lowercased, trimmed search query. Empty string = no active search. */
  query: string
  /** True when the active query matches the enclosing section's title. */
  sectionMatched: boolean
}

export const SettingsSearchContext = createContext<SettingsSearchState>({
  query: '',
  sectionMatched: false,
})

export function useSettingsSearch(): SettingsSearchState {
  return useContext(SettingsSearchContext)
}

/** True when `query` is empty or `text` contains it (case-insensitive). */
export function matchesQuery(text: string | undefined, query: string): boolean {
  if (query === '') return true
  return (text ?? '').toLowerCase().includes(query)
}

// -----------------------------------------------------------------------------
// SettingRow — label + control layout
// -----------------------------------------------------------------------------

interface SettingRowProps {
  label: string
  description?: string
  /** Additional searchable values, such as select option labels. */
  keywords?: string
  /** Optional node rendered below the description, still above the row border. */
  hint?: ReactNode
  children: ReactNode
}

export function SettingRow({ label, description, keywords, hint, children }: SettingRowProps) {
  const { query, sectionMatched } = useSettingsSearch()
  const labelId = useId()
  // Hide when there's an active query the section title didn't match and
  // neither the label nor description contains it.
  if (query !== '' && !sectionMatched && !matchesQuery(label, query) && !matchesQuery(description, query) && !matchesQuery(keywords, query)) {
    return null
  }
  return (
    <FieldLabelContext.Provider value={labelId}>
    <div data-srow className="-mx-3 flex min-h-14 items-center justify-between border-b border-subtle px-3 py-2 last:border-b-0">
      <div className="flex flex-col min-w-0">
        <span id={labelId} className="text-[13px] font-medium text-primary">{label}</span>
        {description && <span className="text-xs text-muted mt-0.5">{description}</span>}
        {hint && <div className="mt-1">{hint}</div>}
      </div>
      <div className="flex-shrink-0 ml-4">{children}</div>
    </div>
    </FieldLabelContext.Provider>
  )
}

// -----------------------------------------------------------------------------
// SearchableBlock — wraps custom (non-SettingRow) content so it participates
// in settings search. Hidden when an active query matches neither the section
// title nor the block's keywords.
// -----------------------------------------------------------------------------

interface SearchableBlockProps {
  /** Space-separated terms describing this block, matched against the query. */
  keywords?: string
  children: ReactNode
}

export function SearchableBlock({ keywords, children }: SearchableBlockProps) {
  const { query, sectionMatched } = useSettingsSearch()
  if (query !== '' && !sectionMatched && !matchesQuery(keywords, query)) {
    return null
  }
  return <div data-srow>{children}</div>
}

// -----------------------------------------------------------------------------
// SecondaryButton — small bordered surface button used across settings sections
// (Add / Save / Import / Restore defaults). Disabled state dims and freezes the
// hover styles so it reads as inert.
// -----------------------------------------------------------------------------

interface SecondaryButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  loading?: boolean
  loadingLabel?: string
}

export function SecondaryButton({ className = '', children, ...props }: SecondaryButtonProps) {
  return (
    <Button size="sm" variant="secondary" className={`bg-surface-2 ${className}`} {...props}>
      {children}
    </Button>
  )
}

// -----------------------------------------------------------------------------
// Toggle switch
// -----------------------------------------------------------------------------

interface ToggleProps {
  checked: boolean
  onChange: (value: boolean) => void
  disabled?: boolean
  label?: string
  /** Sized for a panel's small text. */
  small?: boolean
}

export function Toggle({ checked, onChange, disabled, label, small }: ToggleProps) {
  const labelledBy = useContext(FieldLabelContext)
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      aria-labelledby={label ? undefined : labelledBy}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className="inline-flex shrink-0 rounded-full disabled:opacity-40 disabled:cursor-default"
    >
      <SwitchTrack on={checked} small={small} />
    </button>
  )
}

// -----------------------------------------------------------------------------
// Select dropdown
// -----------------------------------------------------------------------------

interface SelectOption {
  value: string
  label: string
}

interface SelectProps {
  value: string
  onChange: (value: string) => void
  options: SelectOption[]
}

/** A setting's choice: the shared DropdownSelect, labelled by its row. */
export function Select({ value, onChange, options }: SelectProps) {
  const labelledBy = useContext(FieldLabelContext)
  return (
    <DropdownSelect
      value={value}
      onChange={onChange}
      options={options}
      labelledBy={labelledBy}
      className="inline-flex h-7 min-w-[120px] max-w-[260px] items-center gap-2 rounded-md border border-subtle bg-surface-5 px-2 text-left text-[13px] text-primary hover:border-strong focus-visible:border-focus-blue focus-visible:outline-none"
    />
  )
}

// -----------------------------------------------------------------------------
// Slider
// -----------------------------------------------------------------------------

interface SliderProps {
  value: number
  onChange: (value: number) => void
  min: number
  max: number
  step: number
  /** What the value reads as beside the track (default: the number). */
  format?: (value: number) => string
}

const THUMB = 16

/** The track and knob of a `SwitchTrack`, with the value beside it. */
export function Slider({ value, onChange, min, max, step, format = String }: SliderProps) {
  const labelledBy = useContext(FieldLabelContext)
  const share = max > min ? (value - min) / (max - min) : 0
  // The knob's centre stays half a knob inside each end of the track.
  const filled = `calc(${THUMB / 2}px + ${share} * (100% - ${THUMB}px))`
  return (
    <div className="flex items-center gap-3">
      <span aria-hidden="true" className="min-w-14 text-right text-xs tabular-nums text-secondary">{format(value)}</span>
      <input
        type="range"
        value={value}
        onChange={(e) => onChange(Number(e.target.value))}
        min={min}
        max={max}
        step={step}
        aria-labelledby={labelledBy}
        aria-valuetext={format(value)}
        className="h-1.5 w-36 cursor-pointer appearance-none rounded-full [&::-webkit-slider-thumb]:h-4 [&::-webkit-slider-thumb]:w-4 [&::-webkit-slider-thumb]:appearance-none [&::-webkit-slider-thumb]:rounded-full [&::-webkit-slider-thumb]:bg-white [&::-webkit-slider-thumb]:shadow-[0_1px_3px_rgba(0,0,0,0.35)]"
        style={{ background: `linear-gradient(to right, var(--focus-blue) ${filled}, var(--surface-6) ${filled})` }}
      />
    </div>
  )
}
