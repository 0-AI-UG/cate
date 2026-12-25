// =============================================================================
// Modal — the shared dialog primitive for Cate.
//
// One quiet chrome for every modal, the same as the list dialogs: a lightly
// translucent surface-1 card with a faint white hairline and a deep shadow over
// a dimmed backdrop. A compact title row (no bar, no divider) carries
// the title, optional actions, and close.
//
// Three entry points:
//   • <Modal>       — portaled over the window, with backdrop. The default.
//   • <PlaceDialog> — the same dialog in the place it is about (a workspace, a
//                     page), inside a <DialogPlace>; the rest of the window
//                     stays usable.
//   • <ModalCard>   — the bare card (header + body), for search palettes and
//                     tours that bring their own positioning.
//
// Shared class tokens (BACKDROP, CARD_SURFACE, btn, inputCls, SEGMENT) are
// exported so even hand-rolled overlays match without a component per element.
// =============================================================================

import { createContext, forwardRef, useContext, useEffect, useId, useLayoutEffect, useRef, useState, type ButtonHTMLAttributes, type CSSProperties, type InputHTMLAttributes, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { X } from 'lucide-react'
import { isTopDialogLayer, useEscapeLayer } from './dialogLayers'
import { IconButton, buttonClassName } from './Button'
import { ESCAPE_KEY, Kbd } from './Keys'

/** The line under a dialog's title (where, which file, which version). */
const SUBTITLE = 'truncate text-[11.5px] text-[color-mix(in_srgb,var(--text-muted)_85%,transparent)]'

/** Dimmed backdrop shared by every full-screen modal. No blur: a backdrop blur
 *  redraws the whole window whenever something under it repaints. */
export const BACKDROP = 'bg-black/65'

/** The card surface every modal/overlay shares (Settings-window chrome). */
export const CARD_SURFACE =
  'rounded-[10px] border border-white/[0.08] bg-surface-1 shadow-[0_16px_48px_-16px_rgb(0_0_0/0.8)]'

/** Where every dialog sits: the top of the card at the same height on screen. */
export const DIALOG_TOP = 'pt-[12vh]'

/** The body of a dialog whose content is a list of rows. */
const LIST_BODY = 'flex min-h-0 flex-1 flex-col overflow-auto px-1.5 pb-1.5 pt-0.5'

/** Width of compact confirmations, pickers and workspace status cards. */
export const COMPACT_DIALOG_WIDTH = 380

// Controls mirror the Settings form components (SettingsComponents.tsx): solid
// surface-5 wells, rounded-md, hairline border, focus-blue ring. Kept here as
// class tokens so modal forms match Settings without importing fixed-width
// settings widgets.

/** Button variants used across modal footers and overlay action rows. */
export const btn = {
  primary: buttonClassName('primary'),
  secondary: buttonClassName('secondary'),
  ghost: buttonClassName('ghost'),
  danger: buttonClassName('danger'),
}

/** Form-control surface — the same well Settings inputs use. */
export const inputCls =
  'w-full bg-surface-5 border border-subtle rounded-md px-2.5 py-1.5 text-[13px] text-primary outline-none placeholder:text-muted focus:border-focus-blue transition-colors'

/** Segmented-control container + per-segment classes (active / idle). */
export const SEGMENT = {
  group: 'inline-flex p-0.5 gap-0.5 rounded-md bg-surface-0 border border-subtle',
  seg: (active: boolean): string =>
    `px-3 h-7 rounded text-[12px] font-medium transition-colors ${
      active ? 'bg-surface-5 text-primary shadow-sm' : 'text-muted hover:text-secondary'
    }`,
}

/** Return keyboard focus to wherever it was before this dialog opened. The
 *  active element is captured on the first render — before the dialog's own
 *  autoFocus moves focus — and restored on unmount, but only when focus fell
 *  back to <body> (i.e. the dialog closed without the user deliberately focusing
 *  something else). Without this, closing a dialog/palette leaves focus on
 *  <body> and keyboard shortcuts stop reaching the panel until the user clicks. */
function useRestoreFocusOnUnmount(): void {
  const [previous] = useState<Element | null>(() =>
    typeof document === 'undefined' ? null : document.activeElement,
  )
  useEffect(() => {
    return () => {
      const active = document.activeElement
      if (
        previous instanceof HTMLElement &&
        previous.isConnected &&
        (active === null || active === document.body)
      ) {
        previous.focus({ preventScroll: true })
      }
    }
  }, [previous])
}

// Rows a list moves through with the arrows (tabIndex -1) are not Tab stops.
const FOCUSABLE = [
  'button:not([disabled])',
  'iframe',
  '[href]',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]',
].map((selector) => `${selector}:not([tabindex="-1"])`).join(',')

function useDialogFocus(ref: RefObject<HTMLElement | null>, order?: number): void {
  useEffect(() => {
    const dialog = ref.current
    if (!dialog || order !== undefined && !isTopDialogLayer(order)) return
    if (!dialog.contains(document.activeElement)) {
      const initial = dialog.querySelector<HTMLElement>('[autofocus], [data-autofocus]')
        ?? dialog.querySelector<HTMLElement>(FOCUSABLE)
        ?? dialog
      initial.focus({ preventScroll: true })
    }
  }, [ref, order])
}

export function trapDialogFocus(event: ReactKeyboardEvent<HTMLElement>): void {
  if (event.key !== 'Tab') return
  const focusable = Array.from(event.currentTarget.querySelectorAll<HTMLElement>(FOCUSABLE))
    .filter((element) => !element.closest('[inert]') && element.getClientRects().length > 0)
  if (focusable.length === 0) {
    event.preventDefault()
    event.currentTarget.focus()
    return
  }
  const first = focusable[0]
  const last = focusable[focusable.length - 1]
  if (event.shiftKey && document.activeElement === first) {
    event.preventDefault()
    last.focus()
  } else if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault()
    first.focus()
  }
}

interface ModalCardProps {
  /** Header title. Omit (with no icon/actions) to render a headerless card. */
  title?: ReactNode
  /** Smaller line under the title. */
  subtitle?: ReactNode
  /** Wrap a long title over several lines. */
  wrapTitle?: boolean
  /** Optional leading icon in the header. */
  icon?: ReactNode
  /** Optional controls rendered just left of the close button. */
  headerActions?: ReactNode
  /** Show the header close (X). Defaults to true when a header is present. */
  showClose?: boolean
  onClose?: () => void
  /** Extra classes on the card root (sizing, etc.). */
  className?: string
  /** Classes on the body wrapper. Defaults to a scrollable region. */
  bodyClassName?: string
  children: ReactNode
  /** Internal id used to associate a surrounding dialog with its title. */
  titleId?: string
  /** Keyboard hints for the footer, after those a list inside publishes
   *  (`useDialogHints`) and before Escape's. */
  hints?: readonly DialogHint[]
  /** Shown at the right end of the footer. */
  footer?: ReactNode
  /** Escape runs this while the card is the topmost layer (a card drawn in
   *  place, not in a `Modal`). */
  onEscape?: () => void
  /** What Escape does, for its hint. Default "Close". */
  escapeLabel?: string
  /** Internal: the hint of the surrounding `Modal`'s Escape (null: none). */
  escapeHint?: string | null
}

/** Where a list drawn inside a dialog publishes its keyboard hints. */
const DialogHintsSlot = createContext<((hints: readonly DialogHint[]) => void) | null>(null)

/** Shows `hints` in the footer of the dialog this is drawn in (a list
 *  component that does not render the dialog itself). */
export function useDialogHints(hints: readonly DialogHint[]): void {
  const publish = useContext(DialogHintsSlot)
  const key = JSON.stringify(hints)
  useLayoutEffect(() => {
    publish?.(JSON.parse(key) as DialogHint[])
  }, [publish, key])
  useLayoutEffect(() => () => publish?.([]), [publish])
}

/** The footer's hints: the published ones, the dialog's own, then Escape's. */
function useFooterHints(hints: readonly DialogHint[], escape: string | null | undefined): [readonly DialogHint[], (hints: readonly DialogHint[]) => void] {
  const [published, setPublished] = useState<readonly DialogHint[]>([])
  return [[...published, ...hints, ...(escape ? [{ keys: ['Esc'], label: escape }] : [])], setPublished]
}

/** Bare card: shared surface + optional header + body. No portal or backdrop —
 *  the caller positions it. */
export function ModalCard({
  title,
  subtitle,
  wrapTitle = false,
  icon,
  headerActions,
  showClose,
  onClose,
  className = '',
  bodyClassName = 'min-h-0 flex-1 overflow-auto',
  titleId,
  hints = [],
  footer,
  onEscape,
  escapeLabel = 'Close',
  escapeHint,
  children,
}: ModalCardProps) {
  useEscapeLayer(() => onEscape?.(), !!onEscape)
  const [footerHints, publish] = useFooterHints(hints, escapeHint !== undefined ? escapeHint : onEscape ? escapeLabel : null)
  const hasHeader = title != null || icon != null || headerActions != null
  const close = showClose ?? hasHeader
  return (
    <div className={`flex flex-col overflow-hidden ${CARD_SURFACE} ${className}`}>
      {hasHeader && (
        <div className={`flex shrink-0 ${wrapTitle ? 'items-start' : 'items-center'} gap-2 px-4 pb-1 pt-3`}>
          {icon && <span className="shrink-0 text-muted">{icon}</span>}
          <div className="min-w-0 flex-1">
            <div id={titleId} className={`${wrapTitle ? 'whitespace-pre-wrap break-words leading-[1.4]' : 'truncate'} text-[13.5px] font-medium text-primary`}>{title}</div>
            {subtitle && <div className={SUBTITLE}>{subtitle}</div>}
          </div>
          {headerActions}
          {close && onClose && (
            <IconButton label="Close" keys={ESCAPE_KEY} size={20} tone="muted" onClick={onClose} className="-mr-1"><X size={13} /></IconButton>
          )}
        </div>
      )}
      <div className={bodyClassName}><DialogHintsSlot.Provider value={publish}>{children}</DialogHintsSlot.Provider></div>
      <DialogFooter hints={footerHints} footer={footer} />
    </div>
  )
}

/** The region a dialog drawn in place covers: its card sits where every
 *  dialog sits, over the shared backdrop (`cover`) or alone in an empty place. */
export function DialogPlace({ cover = true, className = '', children, ...rest }: { cover?: boolean; className?: string; children: ReactNode } & Record<`data-${string}`, string | boolean | undefined>): JSX.Element {
  return <div {...rest} className={`flex items-start justify-center overflow-y-auto ${DIALOG_TOP} ${cover ? `absolute inset-0 ${BACKDROP}` : 'min-h-full w-full'} ${className}`}>{children}</div>
}

/** A dialog in the place it is about. It is no layer of the window: Escape
 *  (`onEscape`) and the list's keys work while focus is in it, never from
 *  elsewhere. */
export function PlaceDialog({ label, role = 'group', busy, width = COMPACT_DIALOG_WIDTH, onEscape, escapeLabel = 'Close', onKeyDown, ...card }: Omit<ModalCardProps, 'className' | 'showClose' | 'onClose' | 'escapeHint' | 'titleId'> & {
  /** Accessible name. */
  label: string | undefined
  role?: 'group' | 'alertdialog'
  busy?: boolean
  width?: number
  onKeyDown?: (event: ReactKeyboardEvent<HTMLElement>) => void
}): JSX.Element {
  return (
    <section
      role={role}
      aria-label={label}
      aria-busy={busy}
      data-place-dialog
      className="flex min-w-0 max-w-[92%] flex-col text-left"
      style={{ width }}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && onEscape) {
          event.preventDefault()
          event.stopPropagation()
          onEscape()
          return
        }
        onKeyDown?.(event)
      }}
    >
      <ModalCard wrapTitle bodyClassName={LIST_BODY} {...card} showClose={false} escapeHint={onEscape ? escapeLabel : null} />
    </section>
  )
}

interface ModalProps extends Omit<ModalCardProps, 'onClose' | 'className' | 'onEscape' | 'escapeLabel' | 'escapeHint'> {
  onClose: () => void
  /** Card width (px number or CSS string). */
  width?: number | string
  /** Optional fixed card height (px number or CSS string). */
  height?: number | string
  /** Allow a backdrop click to dismiss. Defaults to true. */
  dismissable?: boolean
  /** Close on Escape. Defaults to `dismissable`. Set false when the caller owns
   *  Escape (e.g. to clear a search before closing). */
  closeOnEscape?: boolean
  /** Accessible name; default: the title. */
  ariaLabel?: string
  /** Runs on Escape instead of closing (a search to clear first). */
  onEscape?: () => void
  /** What Escape does, for its footer hint; null shows none. Default "Close". */
  escapeLabel?: string | null
  /** No action runs from the keyboard or the menu bar while it is open.
   *  Default true; false for the application overlays (settings, the palette). */
  blocksShortcuts?: boolean
  /** Called for keys pressed in the dialog (not in a popover it portals). */
  onKeyDown?: (event: ReactKeyboardEvent<HTMLDivElement>) => void
  /** `data-` attributes on the dialog (an onboarding target). */
  dataAttributes?: Record<`data-${string}`, string>
}

/** Portaled, centered modal: dimmed backdrop + entrance + the shared
 *  card. Closes on Escape and backdrop click unless `dismissable={false}`. */
export function Modal({
  onClose,
  width = 360,
  height,
  dismissable = true,
  closeOnEscape,
  bodyClassName,
  ariaLabel,
  onEscape,
  escapeLabel = 'Close',
  blocksShortcuts = true,
  onKeyDown,
  dataAttributes,
  ...card
}: ModalProps) {
  useRestoreFocusOnUnmount()
  const dialogRef = useRef<HTMLDivElement>(null)
  const titleId = useId()
  const escapeCloses = closeOnEscape ?? dismissable
  const order = useEscapeLayer(() => {
    if (onEscape) onEscape()
    else if (escapeCloses) onClose()
  }, true, { modal: blocksShortcuts })

  useDialogFocus(dialogRef, order)

  const size: CSSProperties = { width, ...(height != null ? { height } : null) }

  return createPortal(
    <div
      className={`modal-backdrop-in fixed inset-0 flex items-start justify-center ${DIALOG_TOP} ${BACKDROP}`}
      style={{ zIndex: order }}
      onClick={dismissable ? onClose : undefined}
    >
      <div
        {...dataAttributes}
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={ariaLabel === undefined && card.title != null ? titleId : undefined}
        aria-label={ariaLabel ?? (card.title == null ? 'Dialog' : undefined)}
        tabIndex={-1}
        className="modal-card-in flex flex-col max-w-[92vw] max-h-[76vh]"
        style={size}
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(event) => {
          // Keys from a popover portaled out of the dialog still bubble here through React.
          if (!event.currentTarget.contains(event.target as Node)) return
          trapDialogFocus(event)
          onKeyDown?.(event)
        }}
      >
        <ModalCard {...card} titleId={titleId} onClose={onClose} bodyClassName={bodyClassName} escapeHint={onEscape || escapeCloses ? escapeLabel : null} className="flex-1 min-h-0" />
      </div>
    </div>,
    document.body,
  )
}

/** One keyboard hint in a dialog footer: its keys and what they do. */
export interface DialogHint { keys: readonly string[]; label: string }

/** The footer every dialog shares: key hints on the left, an optional note on the right. */
export function DialogFooter({ hints = [], footer }: { hints?: readonly DialogHint[]; footer?: ReactNode }) {
  if (hints.length === 0 && !footer) return null
  return (
    <div
      // A mouse wheel scrolls the hints sideways when they overflow.
      onWheel={(event) => { if (event.deltaX === 0 && event.deltaY !== 0) event.currentTarget.scrollLeft += event.deltaY }}
      className="no-scrollbar flex shrink-0 flex-nowrap items-center gap-x-3 overflow-x-auto whitespace-nowrap border-t border-white/[0.07] bg-white/[0.025] px-4 py-1.5 text-[11.5px] font-medium text-muted">
      {hints.map((hint) => (
        <span key={`${hint.keys.join(' ')} ${hint.label}`} className="inline-flex shrink-0 items-center gap-1.5">
          <span className="inline-flex items-center gap-1">{hint.keys.map((key) => <Kbd key={key}>{key}</Kbd>)}</span>
          {hint.label}
        </span>
      ))}
      {footer && <span className="ml-auto shrink-0">{footer}</span>}
    </div>
  )
}

type ListDialogProps = Pick<ModalProps, 'onClose' | 'icon' | 'subtitle' | 'wrapTitle' | 'hints' | 'height' | 'footer' | 'onKeyDown' | 'onEscape' | 'escapeLabel' | 'children'> & {
  ariaLabel: string
  title: ReactNode
  /** Card width in px. Default 520. */
  width?: number
}

/** The list dialog: a `Modal` with a title row, no close button, a list
 *  as its body and a footer of shortcuts. */
export function ListDialog({ width = 520, children, ...props }: ListDialogProps) {
  return (
    <Modal {...props} width={width} showClose={false} bodyClassName={LIST_BODY}>
      {children}
    </Modal>
  )
}

/** Muted text for a row's detail and a dialog's one line of explanation. */
export const MUTED_TEXT = 'text-[color-mix(in_srgb,var(--text-muted)_85%,transparent)]'

/** One row of a list dialog: an answer, a place or an action. Spread a
 *  list's `rowProps(index)` on it (`useListNavigation`): it is active while
 *  `aria-selected`, unless `active` says otherwise. */
export const ListRow = forwardRef<HTMLButtonElement, {
  icon?: ReactNode
  label: ReactNode
  /** What picking it does, in a few words. */
  detail?: ReactNode
  /** Replaces the detail's muted colour (a warning, mono). */
  detailClassName?: string
  /** Shown at the row's end (a key, a check). */
  trailing?: ReactNode
  active?: boolean
  danger?: boolean
} & Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'children'> & Record<`data-${string}`, string | boolean | undefined>>(function ListRow({ icon, label, detail, detailClassName, trailing, active: activeProp, danger = false, className = '', ...button }, ref) {
  const active = activeProp ?? button['aria-selected'] === true
  return (
    <button
      ref={ref}
      type="button"
      role="option"
      tabIndex={-1}
      aria-selected={active}
      data-active={active}
      className={`flex min-h-8 w-full shrink-0 items-center gap-2.5 rounded-md px-2.5 py-1.5 text-left text-[13px] outline-none disabled:opacity-40 ${danger ? 'text-danger' : 'text-primary'} ${active ? 'bg-row-selected' : ''} ${className}`}
      {...button}
    >
      {icon && <span className={`flex shrink-0 ${danger ? '' : 'text-muted'}`}>{icon}</span>}
      <span className="truncate">{label}</span>
      {detail && <span className={`min-w-0 truncate text-[12px] ${detailClassName ?? MUTED_TEXT}`}>{detail}</span>}
      {trailing && <span className="ml-auto flex shrink-0 items-center text-muted">{trailing}</span>}
    </button>
  )
})

/** A group header inside a list dialog. */
export function ListSection({ children, className = '' }: { children: ReactNode; className?: string }): JSX.Element {
  return <div className={`flex min-w-0 items-center gap-1 px-2.5 pb-1 pt-3 text-[12px] font-medium text-muted ${className}`}>{children}</div>
}

/** A text field drawn as a row of a list dialog: row height, a tinted fill
 *  and a focus ring (or the ring `active` asks for). */
export const ListField = forwardRef<HTMLInputElement, {
  icon?: ReactNode
  mono?: boolean
  /** Rings the row whatever has focus (false: never); default: while focused. */
  active?: boolean
  /** Shown at the row's end. */
  trailing?: ReactNode
} & InputHTMLAttributes<HTMLInputElement>>(function ListField({ icon, mono = false, active, trailing, className = '', ...input }, ref) {
  const ring = active === undefined ? 'focus-within:ring-1 focus-within:ring-focus-blue' : active ? 'ring-1 ring-focus-blue' : ''
  return (
    <div className={`flex min-h-8 w-full shrink-0 items-center gap-2.5 rounded-md bg-[color-mix(in_srgb,var(--text-primary)_6%,transparent)] px-2.5 ring-inset ${ring} ${className}`}>
      {icon && <span className="flex shrink-0 text-muted">{icon}</span>}
      <input ref={ref} spellCheck={false} autoComplete="off" className={`min-w-0 flex-1 bg-transparent py-1.5 text-[13px] text-primary outline-none placeholder:text-muted ${mono ? 'font-mono' : ''}`} {...input} />
      {trailing}
    </div>
  )
})
