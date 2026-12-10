// The one resize handle: a focusable separator that resizes what is next to
// it by pointer drag or arrow keys. The caller positions it (its className)
// over the boundary it moves; the handle draws a line at its centre (the
// resting divider when `divider` is set) that turns to the accent while it is
// hovered, focused or dragged, and grabs a few pixels on either side.

import { useEffect, useRef, useState, type CSSProperties } from 'react'

export interface SplitterProps {
  /** `vertical`: an upright bar that resizes left and right. `horizontal`: up and down. */
  orientation: 'vertical' | 'horizontal'
  label: string
  /** Screen pixels moved since the gesture started; positive is right or down. */
  onResize: (offset: number) => void
  onResizeStart?: () => void
  /** The gesture ended: pointer up, window blur, or the handle unmounting mid-drag. */
  onResizeEnd?: () => void
  /** The size this handle controls, for assistive technology. */
  value?: { now: number; min: number; max: number }
  /** Pixels one arrow key press moves. */
  keyStep?: number
  /** Draw the resting divider line; off where the boundary has its own border. */
  divider?: boolean
  /** Placement: position (absolute or relative), size and stacking. */
  className?: string
  style?: CSSProperties
}

const KEY_DIRECTION: Record<SplitterProps['orientation'], Record<string, number>> = {
  vertical: { ArrowLeft: -1, ArrowRight: 1 },
  horizontal: { ArrowUp: -1, ArrowDown: 1 },
}

export function Splitter({ orientation, label, onResize, onResizeStart, onResizeEnd, value, keyStep = 16, divider = false, className = '', style }: SplitterProps) {
  const [dragging, setDragging] = useState(false)
  const callbacks = useRef({ onResize, onResizeStart, onResizeEnd })
  callbacks.current = { onResize, onResizeStart, onResizeEnd }
  const endRef = useRef<(() => void) | null>(null)
  useEffect(() => () => endRef.current?.(), [])

  const vertical = orientation === 'vertical'
  const cursor = vertical ? 'col-resize' : 'row-resize'

  const onPointerDown = (event: React.PointerEvent) => {
    if (event.button !== 0) return
    event.preventDefault()
    event.stopPropagation()
    endRef.current?.()
    const start = vertical ? event.clientX : event.clientY
    const controller = new AbortController()
    const end = () => {
      if (endRef.current !== end) return
      endRef.current = null
      controller.abort()
      document.body.style.cursor = ''
      document.body.style.userSelect = ''
      setDragging(false)
      callbacks.current.onResizeEnd?.()
    }
    endRef.current = end
    const { signal } = controller
    document.addEventListener('pointermove', (move) => callbacks.current.onResize((vertical ? move.clientX : move.clientY) - start), { signal })
    document.addEventListener('pointerup', end, { signal })
    document.addEventListener('pointercancel', end, { signal })
    window.addEventListener('blur', end, { signal })
    document.body.style.cursor = cursor
    document.body.style.userSelect = 'none'
    setDragging(true)
    callbacks.current.onResizeStart?.()
  }

  const onKeyDown = (event: React.KeyboardEvent) => {
    const direction = KEY_DIRECTION[orientation][event.key]
    if (!direction) return
    event.preventDefault()
    event.stopPropagation()
    onResizeStart?.()
    onResize(direction * keyStep)
    onResizeEnd?.()
  }

  return (
    <div
      role="separator"
      aria-label={label}
      aria-orientation={orientation}
      aria-valuenow={value && Math.round(value.now)}
      aria-valuemin={value?.min}
      aria-valuemax={value?.max}
      tabIndex={0}
      data-active={dragging || undefined}
      className={`group touch-none select-none outline-none ${className}`}
      style={{ cursor, WebkitAppRegion: 'no-drag', ...style } as CSSProperties}
      onPointerDown={onPointerDown}
      onKeyDown={onKeyDown}
    >
      <div className={`absolute ${vertical ? 'inset-y-0 -inset-x-1.5' : 'inset-x-0 -inset-y-1.5'}`} />
      {divider && (
        <div
          className={`absolute bg-[var(--border-subtle)] ${vertical ? 'inset-y-0 left-1/2 -translate-x-1/2' : 'inset-x-0 top-1/2 -translate-y-1/2'}`}
          style={{ [vertical ? 'width' : 'height']: 'var(--hairline)' }}
        />
      )}
      <div
        className={`absolute bg-accent opacity-0 transition-opacity duration-150 group-hover:opacity-100 group-hover:delay-150 group-focus-visible:opacity-100 group-data-[active]:opacity-100 group-data-[active]:delay-0 ${
          vertical ? 'inset-y-0 left-1/2 w-0.5 -translate-x-1/2' : 'inset-x-0 top-1/2 h-0.5 -translate-y-1/2'
        }`}
      />
    </div>
  )
}
