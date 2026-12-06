import { useId, useRef, useState, type ReactNode } from 'react'
import { ChevronDown, ChevronLeft, Search } from 'lucide-react'
import { MenuList } from './Menu'
import { PopoverSurface, useDismissableLayer, useViewportPopoverPosition } from './Popover'
import { useEscapeLayer } from './dialogLayers'
import { Tooltip } from './Tooltip'

export interface DropdownSelectOption { value: string; label: string }

/** A button showing the chosen value that opens a list of the options
 *  (`MenuList`, so its keys are every menu's). */
export function DropdownSelect({ options: allOptions, value, onChange, label, labelledBy, searchable = false,
  searchPlaceholder = 'Search…', emptyLabel = 'No matches.', icon, disabled = false, tooltip, side = false, matchTriggerWidth = false, quiet = false, chevron = true,
  className = 'inline-flex h-8 min-w-0 max-w-full items-center gap-2 rounded-md border border-subtle bg-surface-2 px-2 text-xs text-primary',
}: {
  options: readonly DropdownSelectOption[]
  value: string
  onChange: (value: string) => void
  label?: string
  labelledBy?: string
  searchable?: boolean
  searchPlaceholder?: string
  emptyLabel?: string
  icon?: ReactNode
  disabled?: boolean
  /** Shown on hover while closed. */
  tooltip?: string
  side?: boolean
  matchTriggerWidth?: boolean
  quiet?: boolean
  /** Shows the open/close arrow (default). */
  chevron?: boolean
  className?: string
}) {
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const trigger = useRef<HTMLButtonElement>(null)
  const popover = useRef<HTMLDivElement>(null)
  const search = useRef<HTMLInputElement>(null)
  const listId = useId()
  const options = allOptions.filter((option) => option.label.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()))
  const current = allOptions.find((option) => option.value === value)?.label ?? value
  const contentWidth = searchable ? 248 : Math.min(300, Math.max(160, ...allOptions.map((option) => option.label.length * 7 + 48)))
  const menuWidth = matchTriggerWidth ? Math.min(trigger.current?.getBoundingClientRect().width || contentWidth, window.innerWidth - 16) : contentWidth
  const { pos, portalTarget } = useViewportPopoverPosition(trigger, open,
    (rect) => {
      const parentLeft = trigger.current?.closest('[data-menu-surface]')?.getBoundingClientRect().left ?? rect.left
      return { left: side && parentLeft > menuWidth + 16 ? parentLeft - menuWidth - 2 : Math.max(8, Math.min(rect.left, window.innerWidth - menuWidth - 8)), gap: 4, height: 220 }
    }, popover)
  const menuPos = pos && side && trigger.current ? { ...pos, top: Math.min(trigger.current.getBoundingClientRect().top, window.innerHeight - Math.min(244, allOptions.length * 28 + 12) - 8), placement: 'below' as const } : pos
  useDismissableLayer({ open, contentRef: popover, triggerRefs: [trigger], onDismiss: () => setOpen(false), closeOnEscape: false })
  useEscapeLayer(() => { setOpen(false); trigger.current?.focus() }, open)
  const show = () => { setQuery(''); setOpen(true) }
  const choose = (id: string) => { onChange(id); setOpen(false); trigger.current?.focus() }

  return <>
    <Tooltip label={tooltip} suppressed={open || !tooltip}>
    <button ref={trigger} id={`${listId}-trigger`} type="button" aria-label={label} aria-labelledby={labelledBy} aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? listId : undefined} disabled={disabled}
      className={`${className} ${open && !quiet ? 'bg-hover text-primary ring-1 ring-inset ring-[var(--border-strong)]' : ''} cursor-pointer disabled:opacity-40 disabled:cursor-default`}
      onClick={() => open ? setOpen(false) : show()}
      onKeyDown={(event) => { if (event.key === 'ArrowDown') { event.preventDefault(); show() } }}>
      {icon}<span className="min-w-0 flex-1 truncate">{current}</span>{!chevron ? null : side ? <ChevronLeft size={12} className="shrink-0" /> : <ChevronDown size={12} className="shrink-0" />}
    </button>
    </Tooltip>
    {open && <PopoverSurface popoverRef={popover} pos={menuPos} portalTarget={portalTarget} ownerId={`${listId}-trigger`} width={menuWidth} className="p-1">
      <div onKeyDown={(event) => { if (event.key === 'Tab') setOpen(false) }}>
        <MenuList
          id={listId}
          role="listbox"
          label={label}
          labelledBy={labelledBy}
          initialId={allOptions.some((option) => option.value === value) ? value : allOptions[0]?.value}
          entries={options.map((option) => ({ id: option.value, label: option.label, icon, checked: option.value === value }))}
          onPick={choose}
          rowsClassName="max-h-60 overflow-y-auto"
          typeInto={searchable ? search : undefined}
          header={searchable && <div className="flex items-center gap-2 px-2 pb-1.5 pt-1 text-muted">
            <Search size={13} />
            <input ref={search} role="combobox" aria-label={searchPlaceholder} aria-expanded="true" aria-controls={listId} data-list-field=""
              value={query} placeholder={searchPlaceholder} onChange={(event) => setQuery(event.target.value)}
              className="w-full min-w-0 bg-transparent text-xs text-primary outline-none placeholder:text-muted" />
          </div>}
          empty={<p className="px-2 py-3 text-xs text-muted">{emptyLabel}</p>}
        />
      </div>
    </PopoverSurface>}
  </>
}
