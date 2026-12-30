import { useEffect, useState, type ReactNode } from 'react'
import { LoaderCircle as CircleNotch } from 'lucide-react'

interface SpinnerProps {
  size?: number
  className?: string
  label?: string
}

/** The single indeterminate activity indicator used throughout the renderer.
 *  The span spins, not the icon: an animation on an <svg> element restyles on
 *  the main thread every frame, one on an HTML element runs on the compositor. */
export function Spinner({ size = 16, className = '', label }: SpinnerProps) {
  return (
    <span
      className={`inline-flex shrink-0 animate-spin motion-reduce:animate-none ${className}`}
      role={label ? 'status' : undefined}
      aria-label={label}
    >
      <CircleNotch size={size} aria-hidden="true" />
    </span>
  )
}

interface LoadingStateProps {
  label?: ReactNode
  size?: number
  className?: string
  /** Shows the spinner and label only after this long: a wait that ends
   *  sooner shows just the empty surface instead of a flash. */
  delayMs?: number
}

/** Centered, labelled loading feedback for panels and other content surfaces. */
export function LoadingState({ label = 'Loading', size = 18, className = '', delayMs = 0 }: LoadingStateProps) {
  const [shown, setShown] = useState(delayMs <= 0)
  useEffect(() => {
    if (shown) return
    const timer = setTimeout(() => setShown(true), delayMs)
    return () => clearTimeout(timer)
  }, [shown, delayMs])
  if (!shown) return <div className={className} aria-busy="true" />
  return (
    <div
      className={`flex items-center justify-center gap-2 text-muted ${className}`}
      role="status"
      aria-live="polite"
      aria-busy="true"
    >
      <Spinner size={size} />
      {label != null && <span>{label}</span>}
    </div>
  )
}

/** Covers the place of content that is on its way, inside a panel whose own
 *  bars already show: a spinner in its middle, over the panel's background. */
export function ContentLoading({ label, className = '' }: { label: string; className?: string }) {
  return (
    <div className={`soft-fade-in flex items-center justify-center text-muted ${className}`} aria-busy="true">
      <Spinner size={18} label={label} />
    </div>
  )
}
