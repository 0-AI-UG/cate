import { useEffect, type HTMLAttributes, type ReactNode } from 'react'

/** Time between two sweeps. A looping animation keeps the window drawing every
 *  frame (about a quarter of a CPU core) even while it holds still, so the
 *  sweep runs once per period and nothing animates in between. */
export const SWEEP_PERIOD_MS = 8000
const SWEEP_CLASSES = ['cate-sweep-a', 'cate-sweep-b'] as const

let users = 0
let timer: ReturnType<typeof setInterval> | undefined
let phase = 0

/** Restarts every sweep at once: the root alternates between two classes whose
 *  animations are the same under different names, which restarts them. */
function sweep(): void {
  const root = document.documentElement
  root.classList.remove(SWEEP_CLASSES[phase])
  phase = 1 - phase
  root.classList.add(SWEEP_CLASSES[phase])
}

/** Keeps the shared sweep clock running while `active`. The clock skips sweeps
 *  while the window is not focused. Elements opt in with `cate-shimmer` (via
 *  ShimmerText) or `cate-sweep-pulse`; one that mounts mid-period sweeps once
 *  on mount. */
export function useSweep(active: boolean): void {
  useEffect(() => {
    if (!active) return
    if (users++ === 0) {
      sweep()
      timer = setInterval(() => { if (document.hasFocus()) sweep() }, SWEEP_PERIOD_MS)
    }
    return () => {
      if (--users > 0) return
      clearInterval(timer)
      timer = undefined
      document.documentElement.classList.remove(...SWEEP_CLASSES)
    }
  }, [active])
}

interface ShimmerTextProps extends HTMLAttributes<HTMLSpanElement> {
  children: ReactNode
  /** Sweep a highlight over the text (work in progress). */
  active: boolean
  /** An optional text color. The highlight uses the same base color. */
  color?: string
}

/**
 * Text with a highlight sweeping over it while `active`, once per
 * `SWEEP_PERIOD_MS` (see `useSweep`). The sweep moves only transforms, so the
 * compositor runs it without repainting: a bright copy of the text sits in a
 * masked band that slides across while the copy slides the other way by the
 * same amount and stays over the text.
 */
export function ShimmerText({ children, active, color, className = '', style, ...props }: ShimmerTextProps) {
  useSweep(active)
  return (
    <span
      {...props}
      className={`${active ? 'cate-shimmer' : ''} ${className}`}
      style={{ color, ...style }}
    >
      {children}
      {active && (
        <span aria-hidden className="cate-shimmer-band">
          <span className="cate-shimmer-copy">{children}</span>
        </span>
      )}
    </span>
  )
}
