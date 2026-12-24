// A few choices side by side, one of them on.

export function Segmented<T extends string>({ label, value, options, disabled = false, onChange }: {
  label: string
  value: T
  options: ReadonlyArray<{ value: T; label: string }>
  disabled?: boolean
  onChange: (value: T) => void
}) {
  return (
    <div
      role="group"
      aria-label={label}
      className={`inline-flex gap-px rounded-lg border p-0.5 ${disabled ? 'opacity-50' : ''}`}
      style={{ background: 'color-mix(in srgb, var(--text-primary) 5%, var(--canvas-bg))', borderColor: 'color-mix(in srgb, var(--text-primary) 4%, transparent)' }}
    >
      {options.map((option) => {
        const pressed = option.value === value
        return (
          <button
            key={option.value}
            type="button"
            aria-pressed={pressed}
            disabled={disabled}
            onClick={() => onChange(option.value)}
            className={`h-6 rounded-md px-[9px] text-[12px] font-medium leading-4 transition-[background,color,box-shadow] duration-150 ${pressed ? 'text-primary' : 'text-muted enabled:hover:text-primary enabled:hover:bg-[color-mix(in_srgb,var(--text-primary)_5%,transparent)]'}`}
            style={pressed ? {
              background: 'color-mix(in srgb, var(--text-primary) 10%, var(--canvas-bg))',
              boxShadow: '0 1px 3px #00000018, inset 0 1px color-mix(in srgb, var(--text-primary) 5%, transparent)',
            } : undefined}
          >
            {option.label}
          </button>
        )
      })}
    </div>
  )
}
