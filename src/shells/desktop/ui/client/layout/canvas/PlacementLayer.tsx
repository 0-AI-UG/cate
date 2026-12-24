// One canvas overlay for every placement of a panel, a note or an area:
// recommended new positions with what Cate would connect them to, free placement, eligible existing panels, or any combination.

import React, { useEffect, useMemo, useRef } from 'react'
import { createPortal } from 'react-dom'
import { grownRegions, panelConnectionPath } from '@workspace/canvas/contract'
import { dockPanels, itemsOf, relationEndKey, type RelationEnd } from '@workspace/document/contract'
import { useDocument } from '../../document'
import { PanelTitle, usePanelTitles } from '../../host'
import { focusedNodeId as focusedNodeIdOf } from './selection'
import { useCanvasView, useCanvasViewStore } from './context'
import { EMPHASIS_Z } from './emphasis'
import { accent } from '../../../kernel/interaction'

let stylesInjected = false
function injectStyles() {
  if (stylesInjected || typeof document === 'undefined') return
  stylesInjected = true
  const style = document.createElement('style')
  style.textContent = `
    @keyframes ghostIn { from { opacity: 0; transform: scale(0.94); } to { opacity: 1; transform: scale(1); } }
    @keyframes ghostHintIn { from { opacity: 0; transform: translate(-50%, -8px); } to { opacity: 1; transform: translate(-50%, 0); } }
  `
  document.head.appendChild(style)
}

const PlacementLayer: React.FC<{ canvasRef?: React.RefObject<HTMLDivElement | null> }> = ({ canvasRef }) => {
  const workspaceId = useCanvasView((state) => state.workspaceId)
  const panels = useDocument(workspaceId, (document) => document.panels)
  const titles = usePanelTitles(workspaceId)
  const pending = useCanvasView((state) => state.pendingPlacement)
  const nodes = useCanvasView((state) => state.nodes)
  const focusedId = useCanvasView((state) => focusedNodeIdOf(state))
  const api = useCanvasViewStore()

  const choices = useMemo(() => pending
    ? [
        ...pending.candidates.map((_, index) => ({ kind: 'new' as const, index })),
        ...pending.existing.map((candidate) => ({ kind: 'existing' as const, panelId: candidate.panelId })),
      ]
    : [], [pending])

  useEffect(injectStyles, [])

  const lastFocus = useRef<string | null>(null)
  const wasPending = useRef(false)
  useEffect(() => {
    if (!pending) {
      wasPending.current = false
      return
    }
    if (!wasPending.current) {
      wasPending.current = true
      lastFocus.current = focusedId
      return
    }
    if (focusedId !== lastFocus.current) {
      lastFocus.current = focusedId
      if (focusedId !== null) api.getState().refreshPlacement({ retarget: true })
    }
  }, [pending, focusedId, api])

  useEffect(() => {
    if (!pending) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        event.stopPropagation()
        api.getState().cancelPlacement()
        return
      }
      if (event.key === 'Enter') {
        event.preventDefault()
        event.stopPropagation()
        const first = choices[0]
        if (first?.kind === 'new') api.getState().pickPlacementSpot(first.index)
        else if (first) api.getState().pickExistingPanel(first.panelId)
        return
      }
      if ((event.key === 'f' || event.key === 'F') && pending.availability !== 'existing') {
        event.preventDefault()
        event.stopPropagation()
        const current = api.getState().pendingPlacement
        if (current) api.getState().setFreeArmed(!current.freeArmed)
        return
      }
      const suggested = api.getState().pendingPlacement?.suggested
      const what = event.key.toLowerCase() === 'c' && suggested?.links.length ? 'links' : event.key.toLowerCase() === 'a' && suggested?.area ? 'area' : null
      if (what && !event.metaKey && !event.ctrlKey && !event.altKey) {
        event.preventDefault()
        event.stopPropagation()
        api.getState().toggleSuggestion(what)
        return
      }
      const number = Number(event.key)
      if (!Number.isInteger(number) || number < 1 || number > Math.min(choices.length, 9)) return
      event.preventDefault()
      event.stopPropagation()
      const choice = choices[number - 1]
      if (choice.kind === 'new') api.getState().pickPlacementSpot(choice.index)
      else api.getState().pickExistingPanel(choice.panelId)
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [pending, choices, api])

  const moveRaf = useRef(0)
  const lastClient = useRef<{ x: number; y: number; el: HTMLElement } | null>(null)
  useEffect(() => () => {
    if (moveRaf.current) cancelAnimationFrame(moveRaf.current)
  }, [])

  // The offered existing panels are outlined by the nodes themselves.
  const eligibleKey = [...new Set(pending?.existing.map((candidate) => candidate.nodeId) ?? [])].join('\n')
  useEffect(() => {
    api.getState().setEmphasis('placement', 'eligible', eligibleKey ? eligibleKey.split('\n') : [])
  }, [api, eligibleKey])
  useEffect(() => () => api.getState().setEmphasis('placement', 'eligible', []), [api])

  if (!pending) return null

  const armed = pending.freeArmed
  const toCanvas = (clientX: number, clientY: number, element: HTMLElement) => {
    const container = canvasRef?.current
      ?? element.closest('[data-canvas-container]') as HTMLElement | null
    if (!container) return null
    const rect = container.getBoundingClientRect()
    return api.getState().viewToCanvas({ x: clientX - rect.left, y: clientY - rect.top })
  }
  const flushMove = () => {
    moveRaf.current = 0
    const latest = lastClient.current
    if (!latest || !api.getState().pendingPlacement?.freeArmed) return
    const point = toCanvas(latest.x, latest.y, latest.el)
    if (point) api.getState().updatePlacementCursor(point)
  }
  const onSurfaceMove = (event: React.MouseEvent<HTMLDivElement>) => {
    if (!armed) return
    lastClient.current = { x: event.clientX, y: event.clientY, el: event.currentTarget }
    if (!moveRaf.current) moveRaf.current = requestAnimationFrame(flushMove)
  }
  const onSurfaceClick = (event: React.MouseEvent<HTMLDivElement>) => {
    event.stopPropagation()
    const point = toCanvas(event.clientX, event.clientY, event.currentTarget)
    if (point) api.getState().commitFreePlacement(point)
  }

  const free = armed && pending.hoveredIndex == null ? pending.freeGhost : null
  const byNode = new Map<string, typeof pending.existing>()
  for (const candidate of pending.existing) {
    byNode.set(candidate.nodeId, [...(byNode.get(candidate.nodeId) ?? []), candidate])
  }

  return (
    <>
      {armed && (
        <div
          data-placement-surface
          onMouseMove={onSurfaceMove}
          onClick={onSurfaceClick}
          style={{
            position: 'absolute',
            left: -100000,
            top: -100000,
            width: 200000,
            height: 200000,
            zIndex: 40000,
            cursor: 'crosshair',
            pointerEvents: 'auto',
          }}
        />
      )}

      {free && (
        <div style={{
          position: 'absolute',
          left: free.point.x,
          top: free.point.y,
          width: free.size.width,
          height: free.size.height,
          border: `1.5px dashed ${accent(70)}`,
          borderRadius: 8,
          background: accent(8),
          zIndex: 49000,
          pointerEvents: 'none',
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
        }}>
          <div style={{
            padding: '3px 10px',
            borderRadius: 6,
            background: 'rgba(0,0,0,0.6)',
            color: '#fff',
            fontSize: 11,
            fontWeight: 500,
            fontFamily: 'var(--font-sans)',
            whiteSpace: 'nowrap',
            userSelect: 'none',
          }}>
            Place here
          </div>
        </div>
      )}

      <SuggestionGhosts />

      {/* How far a full area, and those around it, grow for a spot in it. */}
      {!armed && pending.candidates.flatMap(({ grows }, index) => (grows ? grownRegions(grows) : []).map((grown, depth) => (
        <div
          key={`grows-${index}-${depth}`}
          data-placement-growth={index}
          style={{
            position: 'absolute',
            left: grown.to.origin.x,
            top: grown.to.origin.y,
            width: grown.to.size.width,
            height: grown.to.size.height,
            border: `1.5px dashed ${accent(pending.hoveredIndex === index ? 80 : 35)}`,
            borderRadius: 12,
            pointerEvents: 'none',
            zIndex: 49500,
          }}
        />
      )))}

      {pending.candidates.map((candidate, index) => {
        const hovered = pending.hoveredIndex === index
        const isBest = index === 0
        return (
          <button
            key={`new-${index}`}
            type="button"
            data-placement-choice
            data-ghost-candidate={index}
            aria-label={`Create new ${pending.subject.kind === 'panel' ? pending.subject.type : pending.subject.kind} at position ${index + 1}`}
            onClick={(event) => {
              event.stopPropagation()
              api.getState().pickPlacementSpot(index)
            }}
            onMouseEnter={() => api.getState().setPlacementHover(index)}
            onMouseLeave={() => api.getState().setPlacementHover(null)}
            style={{
              position: 'absolute',
              left: candidate.point.x,
              top: candidate.point.y,
              width: candidate.size.width,
              height: candidate.size.height,
              border: `${isBest ? 2.5 : 1.5}px ${pending.existing.length > 0 ? 'dashed' : 'solid'} ${accent(hovered || isBest ? 95 : 60)}`,
              borderRadius: 8,
              background: accent(hovered ? 20 : isBest ? 13 : 8),
              boxShadow: hovered
                ? `0 12px 32px rgba(0,0,0,0.4), 0 0 0 4px ${accent(18)}`
                : isBest ? '0 8px 24px rgba(0,0,0,0.32)' : undefined,
              color: '#fff',
              cursor: 'pointer',
              // Placing freely, the whole canvas takes the click.
              pointerEvents: armed ? 'none' : 'auto',
              opacity: armed ? 0.35 : undefined,
              zIndex: 50000 + (hovered ? 500 : index),
              animation: `ghostIn 160ms ease ${index * 35}ms backwards`,
              transition: 'background 120ms ease, border-color 120ms ease, box-shadow 120ms ease',
            }}
          >
            <span style={{
              display: 'inline-flex',
              flexDirection: 'column',
              alignItems: 'center',
              gap: 5,
              padding: '7px 12px',
              borderRadius: 8,
              background: 'rgba(0,0,0,0.66)',
              fontFamily: 'var(--font-sans)',
              whiteSpace: 'nowrap',
            }}>
              <strong style={{ fontSize: 16 }}>{index + 1}</strong>
              <span style={{ fontSize: 11 }}>
                {candidate.grows ? 'Extend area' : pending.existing.length > 0
                  ? isBest ? 'New · Recommended' : 'New panel'
                  : isBest ? 'Best' : `New ${pending.subject.kind}`}
              </span>
            </span>
          </button>
        )
      })}

      {[...byNode.entries()].map(([nodeId, candidates]) => {
        const node = nodes[nodeId]
        if (!node) return null
        return (
          <div
            key={`existing-${nodeId}`}
            data-placement-choice
            style={{
              position: 'absolute',
              left: node.origin.x,
              top: node.origin.y,
              width: node.size.width,
              height: node.size.height,
              zIndex: EMPHASIS_Z + 1,
              pointerEvents: 'none',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <div style={{
              display: 'flex',
              flexDirection: 'column',
              gap: 5,
              padding: 7,
              borderRadius: 9,
              background: 'rgba(0,0,0,0.72)',
              pointerEvents: 'auto',
              fontFamily: 'var(--font-sans)',
            }}>
              {candidates.map((candidate) => {
                const existingIndex = pending.existing.findIndex(
                  (item) => item.panelId === candidate.panelId,
                )
                return (
                  <button
                    key={candidate.panelId}
                    type="button"
                    data-placement-choice
                    onClick={(event) => {
                      event.stopPropagation()
                      api.getState().pickExistingPanel(candidate.panelId)
                    }}
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      gap: 7,
                      maxWidth: 280,
                      padding: '5px 9px',
                      border: 'none',
                      borderRadius: 6,
                      background: accent(92),
                      color: '#fff',
                      cursor: 'pointer',
                      fontSize: 11,
                      whiteSpace: 'nowrap',
                    }}
                  >
                    <strong>{pending.candidates.length + existingIndex + 1}</strong>
                    <span className="flex min-w-0 items-center gap-1.5">
                      Use {panels[candidate.panelId] ? <PanelTitle {...titles.props(panels[candidate.panelId])} /> : <PanelTitle record={{ type: pending.subject.kind === 'panel' ? pending.subject.type : '', title: candidate.title }} />}
                    </span>
                  </button>
                )
              })}
            </div>
          </div>
        )
      })}
    </>
  )
}

/** What Cate would connect the new thing to and the area it would put around it,
 *  at the spot pointed at: faint until the person takes it. */
function SuggestionGhosts(): React.ReactElement | null {
  const workspaceId = useCanvasView((state) => state.workspaceId)
  const canvasId = useCanvasView((state) => state.canvasId)
  const pending = useCanvasView((state) => state.pendingPlacement)
  const nodes = useCanvasView((state) => state.nodes)
  const canvas = useDocument(workspaceId, (document) => document.canvases[canvasId])
  if (!pending || !canvas) return null
  const { suggested: { links, area }, accepted } = pending
  const best = pending.candidates[pending.hoveredIndex ?? 0]
  const at = pending.freeArmed ? pending.freeGhost : best && { point: best.point, size: best.size }
  if (!at) return null
  const spot = { origin: at.point, size: at.size }
  const rectOf = (end: RelationEnd) => end.kind === 'panel'
    ? Object.values(nodes).find((node) => dockPanels(node.dock).includes(end.id))?.rect
    : itemsOf(canvas, end.kind)[end.id]?.rect
  return (
    <>
      {area && (
        <div
          data-placement-area={accepted.area}
          style={{
            position: 'absolute', left: area.origin.x, top: area.origin.y, width: area.size.width, height: area.size.height,
            border: `1.5px ${accepted.area ? 'solid' : 'dashed'} ${accent(accepted.area ? 80 : 30)}`, borderRadius: 12, pointerEvents: 'none', zIndex: 49400,
          }}
        />
      )}
      <svg aria-hidden width="1" height="1" style={{ position: 'absolute', left: 0, top: 0, overflow: 'visible', pointerEvents: 'none', zIndex: 49450 }}>
        {links.map((end) => {
          const rect = rectOf(end)
          const path = rect && panelConnectionPath(rect, spot)
          return path && (
            <path key={relationEndKey(end)} data-placement-link={accepted.links} d={path} fill="none" stroke={accent(accepted.links ? 95 : 45)} strokeWidth={accepted.links ? 2.5 : 1.75} strokeDasharray={accepted.links ? undefined : '6 6'} />
          )
        })}
      </svg>
    </>
  )
}

// A small instruction pill for the picker, centred over the visible canvas
// just above the toolbar. Body-portalled so it floats above app chrome; it
// blocks nothing, so the app stays interactive.
const Kbd: React.FC<{ children: React.ReactNode }> = ({ children }) => (
  <kbd style={{
    display: 'inline-block', minWidth: 18, padding: '1px 5px', margin: '0 1px',
    borderRadius: 5, background: 'var(--surface-4)', color: 'var(--text-primary)',
    border: '1px solid var(--border-strong)', borderBottomWidth: 2,
    fontSize: 11, fontWeight: 600, textAlign: 'center', lineHeight: '16px',
    fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace',
  }}>{children}</kbd>
)

const Dot: React.FC = () => (
  <span style={{ margin: '0 6px', color: 'var(--text-muted)' }}>·</span>
)

export function PlacementHint({ canvasRef }: { canvasRef: React.RefObject<HTMLDivElement | null> }) {
  const pending = useCanvasView((s) => s.pendingPlacement)
  if (!pending) return null
  const r = canvasRef.current?.getBoundingClientRect()
  if (!r) return null
  const count = pending.candidates.length + pending.existing.length
  const armed = pending.freeArmed

  return createPortal(
    <div style={{
      position: 'fixed', left: (r.left + r.right) / 2, top: r.bottom - 100,
      transform: 'translate(-50%, -100%)', zIndex: 2147483000,
      display: 'flex', alignItems: 'center',
      padding: '5px 12px', borderRadius: 999,
      background: 'color-mix(in srgb, var(--surface-0) 94%, transparent)',
      border: 'var(--hairline) solid var(--border-subtle)',
      color: 'var(--text-secondary)',
      fontSize: 12, fontWeight: 500, fontFamily: 'var(--font-sans)',
      animation: 'ghostHintIn 200ms ease both', userSelect: 'none', whiteSpace: 'nowrap',
    }}>
      <span>
        {armed ? (
          <>Click anywhere to place<Dot /><Kbd>F</Kbd> to go back<Dot /><Kbd>Esc</Kbd> to cancel</>
        ) : pending.availability !== 'new' ? (
          <>Choose {pending.availability === 'both' ? 'a new or existing' : 'an existing'} {pending.subject.kind === 'panel' ? pending.subject.type : ''} panel<Dot /><Kbd>1</Kbd>{count > 1 ? <>–<Kbd>{Math.min(count, 9)}</Kbd></> : null}{pending.availability === 'both' ? <><Dot /><Kbd>F</Kbd> anywhere</> : null}<Dot /><Kbd>Esc</Kbd> to cancel</>
        ) : (
          <>Pick a spot<Dot /><Kbd>1</Kbd>{count > 1 ? <>–<Kbd>{Math.min(count, 9)}</Kbd></> : null} or click a ghost<Dot /><Kbd>F</Kbd> anywhere<Dot /><Kbd>Esc</Kbd> to cancel</>
        )}
        {pending.suggested.links.length > 0 && <><Dot /><Kbd>C</Kbd> {pending.accepted.links ? 'connects it ✓' : 'to connect it'}</>}
        {pending.suggested.area && <><Dot /><Kbd>A</Kbd> {pending.accepted.area ? 'area around it ✓' : 'for an area around it'}</>}
      </span>
    </div>,
    document.body,
  )
}

export default React.memo(PlacementLayer)
