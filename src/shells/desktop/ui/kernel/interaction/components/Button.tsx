import type { ActionId, StoredShortcut } from '@kernel/interaction/contract'
import { forwardRef, type ButtonHTMLAttributes, type ReactNode } from 'react'
import { Tooltip } from './Tooltip'
import { Spinner } from './Spinner'

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger' | 'link'
export type ButtonSize = 'sm' | 'md'

const base = 'inline-flex items-center justify-center gap-1.5 rounded-md transition-colors disabled:opacity-40 disabled:cursor-default'
const sizes: Record<ButtonSize, string> = {
  sm: 'h-7 px-2 text-[11px]',
  md: 'h-8 px-3 text-[13px]',
}
const variants: Record<ButtonVariant, string> = {
  primary: 'font-medium bg-focus-blue text-white hover:opacity-90 transition-opacity',
  secondary: 'font-medium border border-subtle text-secondary hover:text-primary hover:bg-hover',
  ghost: 'text-secondary hover:text-primary hover:bg-hover',
  danger: 'text-muted hover:text-danger hover:bg-danger-tint',
  link: '',
}
/** A link in running text: the text's own size, no box. */
const link = 'inline text-accent hover:underline disabled:opacity-40 disabled:no-underline disabled:cursor-default'

export function buttonClassName(variant: ButtonVariant = 'secondary', size: ButtonSize = 'md'): string {
  if (variant === 'link') return link
  return `${base} ${sizes[size]} ${variants[variant]}`
}

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant
  size?: ButtonSize
  loading?: boolean
  loadingLabel?: string
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button({
  variant = 'secondary',
  size = 'md',
  loading = false,
  loadingLabel,
  disabled,
  className = '',
  children,
  type = 'button',
  ...props
}, ref) {
  return (
    <button
      {...props}
      ref={ref}
      type={type}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      className={`${buttonClassName(variant, size)} ${className}`}
    >
      {loading && <Spinner size={size === 'sm' ? 11 : 14} />}
      {loading && loadingLabel ? loadingLabel : children}
    </button>
  )
})

export type IconButtonTone = 'default' | 'muted' | 'accent' | 'agent' | 'success' | 'danger'

const tones: Record<IconButtonTone, string> = {
  default: 'text-secondary hover:text-primary hover:bg-hover',
  muted: 'text-muted hover:text-primary hover:bg-hover',
  accent: 'text-focus-blue hover:bg-hover',
  agent: 'text-agent hover:bg-hover',
  success: 'text-success hover:bg-hover',
  danger: 'text-muted hover:text-danger hover:bg-danger-tint',
}

interface IconButtonLook {
  tone?: IconButtonTone
  /** On, or its popup is open. */
  active?: boolean
  /** In a panel's toolbar or tab bar: the bar's control height and corners. */
  bar?: boolean
}

/** How an `IconButton` looks, for a button that is another component (a
 *  `MenuButton`). `bar` sizes it; elsewhere the caller does. */
export function iconButtonClassName({ tone = 'default', active = false, bar = false }: IconButtonLook = {}): string {
  return `inline-flex shrink-0 items-center justify-center transition-colors disabled:opacity-40 disabled:cursor-default ${
    bar ? 'h-[var(--ctl-h)] w-[var(--ctl-h)] rounded-[var(--node-tab-radius,6px)]' : 'rounded-md'
  } ${active ? 'bg-hover-strong text-primary' : tones[tone]}`
}

/** Added to such a button while its popup is open: `active`, over its tone. */
export const ICON_BUTTON_OPEN = '!bg-hover-strong !text-primary'

interface IconButtonProps extends IconButtonLook, ButtonHTMLAttributes<HTMLButtonElement> {
  action?: ActionId
  /** A fixed key the button answers to, shown in its tooltip. */
  keys?: StoredShortcut
  /** Names the button, and its tooltip unless `tooltip` does. */
  label: string
  tooltip?: string
  tooltipSuppressed?: boolean
  tooltipPlacement?: 'top' | 'bottom' | 'left' | 'right'
  /** Default 28, or the bar's height with `bar`. */
  size?: number
  loading?: boolean
  children: ReactNode
}

/** The one button that is only an icon. `className` places it; its colours are
 *  `tone` and `active`. */
export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton({
  label,
  action,
  keys,
  tooltip = label,
  tooltipSuppressed,
  tooltipPlacement = 'bottom',
  size: sizeProp,
  tone,
  active,
  bar = false,
  loading = false,
  disabled,
  className = '',
  children,
  type = 'button',
  ...props
}, ref) {
  const size = sizeProp ?? (bar ? undefined : 28)
  const button = (
    <button
      {...props}
      ref={ref}
      type={type}
      aria-label={label}
      aria-busy={loading || undefined}
      disabled={disabled || loading}
      className={`${iconButtonClassName({ tone, active, bar })} ${className}`}
      style={{ width: size, height: size, ...props.style }}
    >
      {loading ? <Spinner size={Math.min(15, (size ?? 24) - 10)} /> : children}
    </button>
  )
  return <Tooltip action={action} keys={keys} label={tooltip} placement={tooltipPlacement} suppressed={tooltipSuppressed}>{button}</Tooltip>
})
