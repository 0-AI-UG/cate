// Over a terminal that another screen holds at its own size: a solid cover
// with who has it, what its agent is doing, and taking it here. The terminal
// keeps running and its screen shows smaller, cut off where it does not fit.

import { Laptop, Smartphone } from 'lucide-react'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { agentPhase, type AgentPhase } from '@services/agents/contract'
import type { TerminalHolder } from '@services/terminal/contract'
import { useAgentPanelState } from '../../services/agents'

/** Long enough that a panel both screens are resizing never flashes its text. */
const APPEARS_AFTER_MS = 300
/** How big the small terminal is beside its size here: still readable. */
export const PREVIEW_SCALE = 0.7
/** Below this it is not worth drawing. */
const MIN_PREVIEW_HEIGHT = 48
/** What the cover needs around the small terminal, the name and button under
 *  it or beside it. */
const UNDER = { width: 80, height: 190 }
const BESIDE = { width: 270, height: 72 }
/** The padding of the card around the small terminal. */
const CARD = { width: 32, height: 36 }
/** A phone's card is this wide for its height. */
const PHONE_SHAPE = 0.5

const DOING: Record<AgentPhase, string> = {
  running: 'is working',
  blocked: 'is waiting for your answer',
  attention: 'finished its turn',
  finished: 'finished',
  unknown: 'is running',
}

type Size = { width: number; height: number }
/** Where the small terminal goes, from the cover's top left. */
export type PreviewSlot = Size & { left: number; top: number }

/** How much of a terminal of `natural` size shows, small, in a cover of
 *  `cover`. What does not fit is cut off, never shrunk further. A phone's keeps
 *  a phone's shape, and takes the name beside it in a cover wider than tall. */
export function previewSize(natural: Size, cover: Size, kind: TerminalHolder['kind']): Size & { beside: boolean } | null {
  const beside = kind === 'phone' && cover.width > cover.height
  const around = beside ? BESIDE : UNDER
  const height = Math.min(natural.height * PREVIEW_SCALE, cover.height - around.height)
  const shape = kind === 'phone' ? (height + CARD.height) * PHONE_SHAPE - CARD.width : Infinity
  const width = Math.min(natural.width * PREVIEW_SCALE, cover.width - around.width, shape)
  return width > 0 && height >= MIN_PREVIEW_HEIGHT ? { width, height, beside } : null
}

export function HeldCover({ workspaceId, panelId, holder, natural, background, onSlot, onUse }: {
  workspaceId: string
  panelId: string
  holder: TerminalHolder
  /** The terminal's size here at full scale, once measured. */
  natural: Size | null
  /** The terminal's own background, around the small screen. */
  background: string
  onSlot(slot: PreviewSlot | null): void
  onUse(): void
}) {
  const agent = useAgentPanelState(workspaceId, panelId)
  const phase = agentPhase(agent)
  const [shown, setShown] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setShown(true), APPEARS_AFTER_MS)
    return () => clearTimeout(timer)
  }, [])

  const coverRef = useRef<HTMLDivElement>(null)
  const slotRef = useRef<HTMLDivElement>(null)
  const [cover, setCover] = useState<Size>({ width: 0, height: 0 })
  useLayoutEffect(() => {
    const element = coverRef.current!
    const measure = () => setCover((previous) => {
      const next = { width: element.clientWidth, height: element.clientHeight }
      return previous.width === next.width && previous.height === next.height ? previous : next
    })
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [])

  const preview = shown && natural ? previewSize(natural, cover, holder.kind) : null
  // Layout offsets, which a canvas zoom does not change.
  useLayoutEffect(() => {
    const slot = slotRef.current
    onSlot(slot && preview ? { left: slot.offsetLeft, top: slot.offsetTop, width: preview.width, height: preview.height } : null)
    // `preview` is read through its size.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [onSlot, preview?.width, preview?.height, cover])
  useLayoutEffect(() => () => onSlot(null), [onSlot])

  const Device = holder.kind === 'phone' ? Smartphone : Laptop
  return (
    <div
      ref={coverRef}
      data-terminal-held=""
      className={`absolute inset-0 z-40 flex items-center justify-center overflow-hidden bg-surface-1 px-4 ${preview?.beside ? 'gap-8' : 'flex-col gap-5'}`}
      onMouseDown={(e) => e.stopPropagation()}
    >
      {preview && (
        <div data-terminal-held-screen="" aria-hidden="true" className={`soft-fade-in shrink-0 border border-subtle px-4 py-[18px] shadow-2xl ${holder.kind === 'phone' ? 'rounded-[28px]' : 'rounded-[20px]'}`} style={{ backgroundColor: background }}>
          <div ref={slotRef} style={{ width: preview.width, height: preview.height }} />
        </div>
      )}
      {shown && (
        <div role="status" className="soft-fade-in flex flex-col items-center gap-3.5 text-center">
          <div>
            <div className="flex items-center justify-center gap-1.5 text-[15px] font-semibold text-primary">
              <Device size={15} aria-hidden="true" className="shrink-0" />
              In use on {holder.name}
            </div>
            {agent?.present && phase && <div className="mt-1 text-[12px] text-secondary">{agent.agentName ?? 'The agent'} {DOING[phase]}</div>}
          </div>
          <button
            type="button"
            className="h-8 shrink-0 rounded-full bg-primary px-4 text-[13px] font-semibold transition-opacity hover:opacity-90"
            style={{ color: 'var(--surface-0)' }}
            onClick={onUse}
          >
            Use here
          </button>
        </div>
      )}
    </div>
  )
}
