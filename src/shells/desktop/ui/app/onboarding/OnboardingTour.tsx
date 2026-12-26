// The first-run tour: a few cards, some centered, some anchored to a piece of
// the UI (canvas, toolbar, palette) with the rest of the screen dimmed around
// it. Shows once, after the welcome notice and as soon as a canvas is on
// screen, so what it points at is there; "Show Tutorial" replays it.

import { useCallback, useEffect, useLayoutEffect, useState } from 'react'
import { X } from 'lucide-react'
import { track } from '../desktop'
import { TELEMETRY_NOTICE_VERSION, setUiState, useUiState } from '../../kernel/state'
import { actionSpec } from '@kernel/interaction'
import { BACKDROP, COMPACT_DIALOG_WIDTH, DIALOG_TOP, ListRow, ModalCard, isMacKeyboard, trapDialogFocus, useActionKeyLabel, useEscapeLayer, IconButton } from '../../kernel/interaction'
import { useCanvasUi } from '../../client/layout/canvas'
import { CommandPalettePreview } from '../palette/CommandPalette'
import { ONBOARDING_STEPS, type OnboardingStep } from './steps'
import doneHeader from '../assets/done-header.jpg'

interface Rect { x: number; y: number; width: number; height: number }

const SPOTLIGHT_PAD = 8 // px of breathing room around the highlighted element
const HERO_WIDTH = 420 // wider card for the image-topped hero step (the finale)
const DIALOG_TOP_SHARE = 0.12 // of the window's height, as `DIALOG_TOP`
const CARD_GAP = 16 // gap between the spotlight and the card

function sidebarRect(side: 'left' | 'right'): DOMRect | null {
  const el = document.querySelector(`[data-app-sidebar="${side}"]`) as HTMLElement | null
  const r = el?.getBoundingClientRect()
  return r && r.width > 0 ? r : null
}

/** Shrink a rect to the canvas area that's actually visible, the canvas
 *  element spans edge-to-edge *under* the translucent sidebars, so its raw box
 *  would spotlight the region hidden behind them. Inset by the sidebar widths
 *  (mirrors the visible-canvas math used by the placement hint in Canvas.tsx). */
function clipToVisibleCanvas(rect: Rect): Rect {
  const left = sidebarRect('left')
  const right = sidebarRect('right')
  const visLeft = left ? Math.max(rect.x, left.right) : rect.x
  const visRight = right ? Math.min(rect.x + rect.width, right.left) : rect.x + rect.width
  return { x: visLeft, y: rect.y, width: Math.max(0, visRight - visLeft), height: rect.height }
}

function measure(step: OnboardingStep | undefined): Rect | null {
  const selector = step?.target
  if (!selector) return null
  // Comma-separated selectors are tried in preference order, the first that
  // exists and has a non-zero box wins. Lets a step prefer a first-run element
  // (e.g. the welcome launcher) and fall back to another (the toolbar).
  for (const sel of selector.split(',').map((s) => s.trim()).filter(Boolean)) {
    const el = document.querySelector(sel) as HTMLElement | null
    if (!el) continue
    const r = el.getBoundingClientRect()
    if (r.width === 0 && r.height === 0) continue
    const rect = { x: r.x, y: r.y, width: r.width, height: r.height }
    return step?.clipToVisibleCanvas ? clipToVisibleCanvas(rect) : rect
  }
  return null
}

/** Place the card relative to the spotlight, preferring the side with the most
 *  room and clamping to the viewport. Returns fixed-position coordinates; the
 *  bottom-corner case anchors by `bottom` (independent of the card's height) so
 *  it sits flush with the canvas bottom. */
function cardPosition(rect: Rect | null, pad: number, cardWidth: number): { left: number; top?: number; bottom?: number } {
  const vw = window.innerWidth
  const vh = window.innerHeight
  if (!rect) {
    return { left: (vw - cardWidth) / 2, top: vh * DIALOG_TOP_SHARE }
  }
  const spot = {
    left: rect.x - pad,
    top: rect.y - pad,
    right: rect.x + rect.width + pad,
    bottom: rect.y + rect.height + pad,
  }
  const roomRight = vw - spot.right
  const roomLeft = spot.left
  const roomBelow = vh - spot.bottom

  const spotWidth = spot.right - spot.left
  const spotHeight = spot.bottom - spot.top

  if (roomRight >= cardWidth + CARD_GAP) {
    return { left: clampX(spot.right + CARD_GAP, vw, cardWidth), top: clampY(spot.top, vh) }
  }
  if (roomLeft >= cardWidth + CARD_GAP) {
    return { left: clampX(spot.left - CARD_GAP - cardWidth, vw, cardWidth), top: clampY(spot.top, vh) }
  }
  if (roomBelow >= 240 + CARD_GAP) {
    return { left: clampX(spot.left + (spotWidth - cardWidth) / 2, vw, cardWidth), top: spot.bottom + CARD_GAP }
  }
  if (spotWidth >= cardWidth + 48 && spotHeight >= 280) {
    // The spotlight is large (e.g. the whole visible canvas), there's no room
    // around it, so tuck the card into the bottom-right corner, anchored to the
    // canvas bottom so it sits flush regardless of how tall the card is.
    const margin = 24
    return {
      left: clampX(spot.right - cardWidth - margin, vw, cardWidth),
      bottom: Math.max(12, vh - spot.bottom + margin),
    }
  }
  // Above the spotlight as the last resort.
  return { left: clampX(spot.left, vw, cardWidth), top: clampY(spot.top - CARD_GAP - 220, vh) }
}

const clampX = (x: number, vw: number, cardWidth: number): number => Math.max(12, Math.min(x, vw - cardWidth - 12))
const clampY = (y: number, vh: number): number => Math.max(12, Math.min(y, vh - 240))

/** Render a step body with minimal **bold** support, segments wrapped in
 *  double asterisks become <strong>, everything else stays plain text. */
/** A step's text with `{mod}` and `{action}` filled in for this keyboard (an
 *  unbound action reads as its title). */
function withKeys(body: string, keyLabel: (action: string) => string | null): string {
  return body.replace(/\{([\w.]+)\}/g, (_, name: string) =>
    name === 'mod' ? (isMacKeyboard() ? '⌘' : 'Ctrl') : keyLabel(name) ?? actionSpec(name)?.title ?? name)
}

function renderBody(body: string) {
  return body.split(/\*\*(.+?)\*\*/g).map((seg, i) =>
    i % 2 === 1 ? <strong key={i} className="font-semibold text-primary">{seg}</strong> : seg,
  )
}

const EDGE_MARGIN = 4 // keep the outline a few px inside the window so it's visible

/** The padded spotlight box, clamped into the viewport so all four outline edges
 *  stay on screen even when the target sits flush against a window edge. */
function clampBox(rect: Rect, pad: number): { left: number; top: number; width: number; height: number } {
  const vw = window.innerWidth
  const vh = window.innerHeight
  const left = Math.max(EDGE_MARGIN, rect.x - pad)
  const top = Math.max(EDGE_MARGIN, rect.y - pad)
  const right = Math.min(vw - EDGE_MARGIN, rect.x + rect.width + pad)
  const bottom = Math.min(vh - EDGE_MARGIN, rect.y + rect.height + pad)
  return { left, top, width: Math.max(0, right - left), height: Math.max(0, bottom - top) }
}

export function OnboardingTour(): JSX.Element | null {
  const { loaded, telemetryNoticeAcknowledgedVersion: noticeAcknowledgedVersion, onboardingCompleted: completed } = useUiState()
  const [step, setStep] = useState(0)
  const [rect, setRect] = useState<Rect | null>(null)

  const canvasShown = useCanvasUi((s) => s.shown > 0)

  // Show only after settings load AND the telemetry notice was acknowledged
  // (so the notice goes first), over a canvas, and only until the tour is
  // completed/skipped.
  const active = loaded && canvasShown && noticeAcknowledgedVersion >= TELEMETRY_NOTICE_VERSION && !completed

  const current = ONBOARDING_STEPS[step]
  const keyLabel = useActionKeyLabel()

  // Re-measure the target on step change, scroll, and resize so the spotlight
  // tracks the live layout.
  useLayoutEffect(() => {
    if (!active) return
    const update = () => setRect(measure(current))
    update()
    // A couple of follow-up frames catch late layout (fonts, sidebar width vars)
    // and elements that mount on this step (e.g. the command palette opening).
    const r1 = requestAnimationFrame(update)
    const t1 = setTimeout(update, 120)
    const t2 = setTimeout(update, 260)
    window.addEventListener('resize', update)
    window.addEventListener('scroll', update, true)
    return () => {
      cancelAnimationFrame(r1)
      clearTimeout(t1)
      clearTimeout(t2)
      window.removeEventListener('resize', update)
      window.removeEventListener('scroll', update, true)
    }
  }, [active, current, step])

  // Fire a one-time "started" signal when the tour first becomes active.
  useEffect(() => {
    if (active) track('onboarding_started')
  }, [active])

  const finish = useCallback((reason: 'completed' | 'skipped') => {
    setUiState('onboardingCompleted', true)
    track(reason === 'completed' ? 'onboarding_completed' : 'onboarding_skipped', { steps_seen: step + 1 })
  }, [step])

  const next = useCallback(() => {
    if (step >= ONBOARDING_STEPS.length - 1) finish('completed')
    else setStep((s) => s + 1)
  }, [step, finish])

  const back = useCallback(() => setStep((s) => Math.max(0, s - 1)), [])

  const layer = useEscapeLayer(() => finish('skipped'), active, { modal: true })

  if (!active || !current) return null

  // An anchored step whose target isn't on screen falls back to a centered card.
  const spotlight = current.target ? rect : null
  // Large container targets (canvas, sidebar) hug their edges exactly, no
  // outward pad, outline inset inward, so the highlight never overshoots the
  // real boundary; smaller targets keep breathing room around them.
  const pad = current.tight ? 0 : SPOTLIGHT_PAD
  const outlineOffset = current.tight ? -2 : 0
  // Clamp the padded box into the viewport so the full outline is always
  // visible, without this, a target flush against the window edges (e.g. the
  // sidebar) shows only its inner edge as a stray line.
  const box = spotlight ? clampBox(spotlight, pad) : null
  const hero = !!current.hero
  const cardWidth = Math.min(hero ? HERO_WIDTH : COMPACT_DIALOG_WIDTH, window.innerWidth - 24)
  const { left, top, bottom } = cardPosition(spotlight, pad, cardWidth)
  const isLast = step === ONBOARDING_STEPS.length - 1

  return (
    <div
      className="fixed inset-0"
      style={{ zIndex: layer }}
      aria-label="Cate tutorial"
      aria-modal="true"
      role="dialog"
      onKeyDown={(event) => {
        trapDialogFocus(event)
        if (event.key === 'ArrowRight') { event.preventDefault(); next() }
        else if (event.key === 'ArrowLeft') { event.preventDefault(); back() }
      }}
    >
      {current.previewCommandPalette && (
        <div className={`pointer-events-none absolute inset-0 flex items-start justify-center px-6 ${DIALOG_TOP}`}>
          <CommandPalettePreview />
        </div>
      )}
      {/* Backdrop, either a full dim (centered steps) or a spotlight cutout. */}
      {box ? (
        <div
          className="absolute rounded-md pointer-events-none transition-all duration-200"
          style={{
            left: box.left,
            top: box.top,
            width: box.width,
            height: box.height,
            boxShadow: '0 0 0 9999px rgba(0,0,0,0.6)',
            outline: '2px solid var(--focus-blue)',
            outlineOffset,
          }}
        />
      ) : (
        <div className={`absolute inset-0 ${BACKDROP}`} />
      )}

      <div className="absolute" style={{ left, top, bottom, width: cardWidth }}>
        <ModalCard
          className="modal-card-in"
          title={!hero ? current.title : undefined}
          wrapTitle
          showClose={false}
          headerActions={!hero && (
            <IconButton label="Skip tour" size={20} tone="muted" onClick={() => finish('skipped')}><X size={13} /></IconButton>
          )}
          bodyClassName="relative min-h-0 px-1.5 pb-1.5 pt-0.5"
          hints={[{ keys: ['←', '→'], label: 'Navigate' }, { keys: ['Esc'], label: 'Skip' }]}
          footer={`${step + 1} of ${ONBOARDING_STEPS.length}`}
        >
          {hero && (
            <div className="relative -mx-1.5 -mt-0.5 h-[145px]">
              <img
                src={doneHeader}
                alt=""
                className="absolute inset-0 h-full w-full object-cover [mask-image:linear-gradient(black,transparent)]"
              />
              <button type="button" onClick={() => finish('skipped')} className="absolute right-3 top-3 flex h-6 w-6 items-center justify-center rounded-md bg-black/30 text-white/80 hover:bg-black/50" aria-label="Skip tour">
                <X size={13} />
              </button>
            </div>
          )}
          <div className={`relative px-2.5 pb-2 text-[12px] leading-relaxed text-secondary ${hero ? '-mt-9' : 'pt-1'}`}>
            {hero && <h2 className="mb-1 text-[18px] font-semibold text-primary">{current.title}</h2>}
            <p>{renderBody(withKeys(current.body, keyLabel))}</p>
          </div>
          {step > 0 && <ListRow role="button" tabIndex={0} aria-selected={undefined} label="Previous" onClick={back} />}
          <ListRow
            role="button"
            tabIndex={0}
            aria-selected={undefined}
            active
            autoFocus
            label={isLast ? 'Get started' : 'Next'}
            onClick={next}
          />
        </ModalCard>
      </div>
    </div>
  )
}
