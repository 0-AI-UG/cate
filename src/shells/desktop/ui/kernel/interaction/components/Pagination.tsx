import { ChevronLeft, ChevronRight } from 'lucide-react'
import { IconButton } from './Button'

export function Pagination({ page, pageCount, onChange, label, disabled = false }: {
  page: number
  pageCount: number
  onChange(page: number): void
  label: string
  disabled?: boolean
}) {
  if (pageCount <= 1) return null
  return <nav aria-label={label} className="flex shrink-0 items-center justify-center gap-3 border-t border-subtle bg-surface-1 px-2 py-2 text-xs font-sans whitespace-normal">
    <IconButton
      label={`Previous ${label}`}
      size={22}
      tone="muted"
      disabled={disabled || page === 0}
      onClick={() => onChange(page - 1)}
    >
      <ChevronLeft size={14} />
    </IconButton>
    <span aria-live="polite">{page + 1} / {pageCount}</span>
    <IconButton
      label={`Next ${label}`}
      size={22}
      tone="muted"
      disabled={disabled || page >= pageCount - 1}
      onClick={() => onChange(page + 1)}
    >
      <ChevronRight size={14} />
    </IconButton>
  </nav>
}
