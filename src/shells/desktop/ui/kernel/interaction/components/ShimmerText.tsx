import { useEffect, type HTMLAttributes, type ReactNode } from 'react'

/** Time between the starts of two sweeps. */
export const SWEEP_PERIOD_MS = 2500
/** A sweep moves in steps. A CSS animation makes the window draw every display
 *  frame (about a quarter of a CPU core); a step draws one frame, and between
 *  steps and sweeps nothing is drawn. */
export const SWEEP_STEP_MS = 80
const SWEEP_STEPS = 16

let users = 0
let period: ReturnType<typeof setInterval> | undefined
let steps: ReturnType<typeof setInterval> | undefined

/** Moves every sweeping element to `progress` (0 to 1). Set on the elements,
 *  not the root: an inherited property there would restyle the whole page. */
function moveTo(progress: number): void {
  const eased = progress * progress * (3 - 2 * progress)
  for (const element of document.querySelectorAll<HTMLElement>('.cate-shimmer-band, .cate-sweep-pulse')) {
    element.style.setProperty('--sweep', eased.toFixed(3))
  }
}

function sweep(): void {
  clearInterval(steps)
  let step = 0
  steps = setInterval(() => {
    moveTo(++step / SWEEP_STEPS)
    if (step === SWEEP_STEPS) clearInterval(steps)
  }, SWEEP_STEP_MS)
}

/** Keeps the shared sweep clock running while `active`. The clock skips sweeps
 *  while the window is not focused. Elements opt in with `cate-shimmer` (via
 *  ShimmerText) or `cate-sweep-pulse`; one that mounts mid-sweep joins it. */
export function useSweep(active: boolean): void {
  useEffect(() => {
    if (!active) return
    if (users++ === 0) {
      sweep()
      period = setInterval(() => { if (document.hasFocus()) sweep() }, SWEEP_PERIOD_MS)
    }
    return () => {
      if (--users > 0) return
      clearInterval(period)
      clearInterval(steps)
      moveTo(1)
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
 * `SWEEP_PERIOD_MS` (see `useSweep`). A bright copy of the text sits in
 * a masked band that slides across while the copy slides the other way by the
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
