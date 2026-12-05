// The terminal's agent overlay, drawn by the terminal view inside its panel:
// a pill floating over the output with what the panel's agent produced and
// what it is connected to (warnings, changed lines, connected panels and when
// their context goes). A click opens the details card; dragging moves the
// pill to another corner of the view (one corner for every terminal on this
// device). While the user types it fades and lets clicks through.

import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type ReactNode } from 'react'
import { AlertTriangle, AtSign, ChevronRight, FileText, GitCompareArrows, LocateFixed, Waypoints, X } from 'lucide-react'
import { clientUi, errorMessage } from '@kernel/interaction'
import { revealPanel } from '@client/host'
import type { PanelRecord } from '@workspace/document/contract'
import type { RelationContextMode } from '@workspace/relations/contract'
import { Spinner, Tooltip } from '../../kernel/interaction'
import { CONTEXT_MODE_LABELS, usePanelConnections, type PanelConnectionsState } from '../../workspace/relations'
import { agentChangesOpener, useAgentPanelState } from '../../services/agents'
import { PanelTitle, usePanelTitles } from '../../client/host'
import { setUiState, useUiState, type ScreenCorner } from '../../kernel/state'

const MODES: readonly RelationContextMode[] = ['auto', 'once', 'always', 'off']
const DRAG_THRESHOLD = 4
const TYPING_QUIET_MS = 1200
const CHANGES_FAILED = 'Could not open agent changes'

const CORNER_STYLE: Record<ScreenCorner, React.CSSProperties> = {
  'top-right': { top: 8, right: 14, alignItems: 'flex-end', flexDirection: 'column' },
  'top-left': { top: 8, left: 8, alignItems: 'flex-start', flexDirection: 'column' },
  'bottom-right': { bottom: 8, right: 14, alignItems: 'flex-end', flexDirection: 'column-reverse' },
  'bottom-left': { bottom: 8, left: 8, alignItems: 'flex-start', flexDirection: 'column-reverse' },
}

const WARNING_TEXT = 'color-mix(in srgb, var(--activity-orange) 70%, var(--text-primary))'

export function AgentOverlay({ workspaceId, panel }: { workspaceId: string; panel: PanelRecord }) {
  const agent = useAgentPanelState(workspaceId, panel.id)
  const connections = usePanelConnections(workspaceId, panel)
  const { agentOverlayCorner: corner } = useUiState()
  const rootRef = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  const [drag, setDrag] = useState<{ x: number; y: number } | null>(null)

  const name = agent?.agentName ?? 'This agent'
  const hooks = agent?.hooksMissing
    ? { label: 'Hooks off', detail: 'status may lag', title: `${name} runs without Cate hooks, so its status and connected panels do not reach Cate.` }
    : agent?.hooksNeedApproval
      ? { label: 'Hooks need approval', detail: 'approve them in the agent', title: `${name} has not approved Cate's hooks yet.` }
      : null
  const count = connections.connected.length
  const blocked = count > 0 ? connections.transport?.blocked : undefined
  const lines = agent?.changedLines
  const shown = !!hooks || !!lines || count > 0
  const typing = useTyping(rootRef, shown)

  // A card left open closes on a press elsewhere or Escape.
  useEffect(() => {
    if (!open) return
    const onDown = (event: PointerEvent) => { if (!rootRef.current?.contains(event.target as Node)) setOpen(false) }
    const onKey = (event: KeyboardEvent) => { if (event.key === 'Escape') setOpen(false) }
    window.addEventListener('pointerdown', onDown, true)
    window.addEventListener('keydown', onKey, true)
    return () => {
      window.removeEventListener('pointerdown', onDown, true)
      window.removeEventListener('keydown', onKey, true)
    }
  }, [open])

  // A press on the pill: a click toggles the card, a drag follows the pointer
  // and lands in the nearest corner. Fractions of the view's box, so a zoomed
  // canvas node drags the same as a docked panel.
  const onPillPointerDown = (event: ReactPointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) return
    event.stopPropagation()
    const view = rootRef.current?.parentElement
    if (!view) return
    const start = { x: event.clientX, y: event.clientY }
    let moved = false
    const fraction = (x: number, y: number) => {
      const rect = view.getBoundingClientRect()
      return {
        x: Math.min(1, Math.max(0, (x - rect.left) / Math.max(1, rect.width))),
        y: Math.min(1, Math.max(0, (y - rect.top) / Math.max(1, rect.height))),
      }
    }
    const onMove = (move: PointerEvent) => {
      if (!moved && Math.hypot(move.clientX - start.x, move.clientY - start.y) < DRAG_THRESHOLD) return
      moved = true
      setDrag(fraction(move.clientX, move.clientY))
    }
    const onUp = (up: PointerEvent) => {
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', onUp)
      window.removeEventListener('pointercancel', onUp)
      if (!moved) { setOpen((value) => !value); return }
      const at = fraction(up.clientX, up.clientY)
      setDrag(null)
      setUiState('agentOverlayCorner', `${at.y < 0.5 ? 'top' : 'bottom'}-${at.x < 0.5 ? 'left' : 'right'}` as ScreenCorner)
    }
    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', onUp)
    window.addEventListener('pointercancel', onUp)
  }

  if (!shown) return null

  const contextState = contextStateLabel(connections, blocked)
  const summary = [
    hooks?.label,
    lines && `${lines.additions} added, ${lines.deletions} removed`,
    count > 0 && `${count} connected panel${count === 1 ? '' : 's'}${contextState ? `, ${contextState}` : ''}`,
  ].filter(Boolean).join(', ')
  const pillContext = connections.justSent ? 'Sent' : connections.armed ? 'Next' : connections.transport && connections.mode === 'off' ? 'Off' : ''
  const expanded = open && !drag && !typing

  return (
    <div
      ref={rootRef}
      data-agent-overlay={panel.id}
      className="absolute z-20 flex gap-1.5 transition-opacity duration-150"
      style={{
        ...(drag ? { left: `${drag.x * 100}%`, top: `${drag.y * 100}%`, transform: 'translate(-50%, -50%)' } : CORNER_STYLE[corner]),
        opacity: typing ? 0.3 : 1,
        pointerEvents: typing ? 'none' : undefined,
      }}
      onMouseDown={(event) => event.stopPropagation()}
    >
      <button
        type="button"
        aria-label={`Agent overlay: ${summary}`}
        aria-expanded={expanded}
        aria-haspopup="dialog"
        title={expanded ? undefined : 'Click for details, drag to move'}
        className={`flex h-6 select-none items-center gap-1.5 rounded-[9px] border border-[rgba(255,255,255,0.12)] px-2 text-[10.5px] text-secondary shadow-[0_8px_22px_rgba(0,0,0,0.45)] transition-colors ${drag ? 'cursor-grabbing' : 'cursor-pointer'} ${expanded ? 'bg-surface-4 text-primary' : 'bg-[color-mix(in_srgb,var(--surface-2)_94%,transparent)] hover:bg-surface-3'}`}
        onPointerDown={onPillPointerDown}
        // Enter or Space (a click without a pointer press) toggles too.
        onClick={(event) => { if (event.detail === 0) setOpen((value) => !value) }}
      >
        {(hooks || blocked) && <AlertTriangle size={11} className="shrink-0 text-[var(--activity-orange)]" />}
        {lines && <>
          <GitCompareArrows size={11} className="shrink-0 text-muted" />
          <ChangedLines additions={lines.additions} deletions={lines.deletions} />
        </>}
        {lines && count > 0 && <span className="h-[11px] w-px bg-[var(--surface-6)]" />}
        {count > 0 && <>
          <Waypoints size={11} className={`shrink-0 ${connections.justSent ? 'text-[var(--git-added)]' : 'text-focus-blue'}`} />
          <span className="tabular-nums">{count}</span>
          {pillContext && <span data-relation-context-label className={connections.justSent ? 'text-[var(--git-added)]' : connections.armed ? 'text-focus-blue' : 'text-muted'}>{pillContext}</span>}
        </>}
      </button>

      {expanded && (
        <div
          role="dialog"
          aria-label="Agent details"
          className="flex w-[280px] shrink-0 flex-col gap-0.5 rounded-[10px] border border-[rgba(255,255,255,0.12)] bg-surface-2 p-[5px] text-[11.5px] text-secondary shadow-[0_16px_40px_rgba(0,0,0,0.6)]"
        >
          {hooks && (
            <button type="button" title={hooks.title}
              className="flex h-[30px] items-center gap-2 rounded-[7px] bg-[color-mix(in_srgb,var(--activity-orange)_11%,transparent)] px-2 text-left hover:bg-[color-mix(in_srgb,var(--activity-orange)_16%,transparent)]"
              style={{ color: WARNING_TEXT }}
              onClick={() => clientUi().openSettings('agents')}>
              <AlertTriangle size={12} className="shrink-0" />
              <span className="min-w-0 flex-1 truncate">{hooks.label}<span className="opacity-70">, {hooks.detail}</span></span>
              <span className="underline underline-offset-2">Fix</span>
            </button>
          )}
          {lines && <ChangesRow workspaceId={workspaceId} panelId={panel.id} additions={lines.additions} deletions={lines.deletions} />}
          {count > 0 && <>
            {(hooks || lines) && <div className="mx-1 my-1 h-px bg-[var(--border-subtle)]" />}
            <ConnectedPanels workspaceId={workspaceId} connections={connections} />
            {connections.transport && <ContextControls connections={connections} blocked={blocked} agentName={name} />}
          </>}
        </div>
      )}
    </div>
  )
}

function ChangedLines({ additions, deletions }: { additions: number; deletions: number }) {
  return (
    <span data-changed-lines className="font-mono text-[10px] tabular-nums">
      <span className="text-[var(--git-added)]">+{additions}</span>{' '}
      <span className="text-[var(--git-deleted)]">−{deletions}</span>
    </span>
  )
}

/** Opens the agent changes review scoped to this panel. */
function ChangesRow({ workspaceId, panelId, additions, deletions }: { workspaceId: string; panelId: string; additions: number; deletions: number }) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const openChanges = async () => {
    const opener = agentChangesOpener()
    if (busy || !opener) return
    setBusy(true); setError('')
    try {
      if (!(await opener({ workspaceId, panelId }))) setError(CHANGES_FAILED)
    } catch (cause) { setError(errorMessage(cause, CHANGES_FAILED)) }
    finally { setBusy(false) }
  }
  return <>
    <button type="button" aria-label="Open agent changes" disabled={busy}
      title={`${additions} added, ${deletions} removed. Review changes from this panel`}
      className="group flex h-[30px] items-center gap-2 rounded-[7px] px-2 text-left hover:bg-hover hover:text-primary disabled:opacity-60"
      onClick={() => { void openChanges() }}>
      {busy ? <Spinner size={12} label="Opening agent changes" /> : <GitCompareArrows size={12} className="shrink-0 text-muted group-hover:text-secondary" />}
      <span className="flex-1 whitespace-nowrap">Review changes</span>
      <ChangedLines additions={additions} deletions={deletions} />
      <ChevronRight size={12} className="shrink-0 text-muted" />
    </button>
    {error && <div role="alert" className="px-2 pb-1 text-[11px] text-red-400">{error}</div>}
  </>
}

/** Each connected panel as every panel label renders it; a click inserts its
 *  reference at the prompt. */
function ConnectedPanels({ workspaceId, connections }: { workspaceId: string; connections: PanelConnectionsState }) {
  const titles = usePanelTitles(workspaceId)
  return (
    <div data-panel-references className="flex max-h-[168px] flex-col gap-px overflow-y-auto">
      {connections.connected.map((target) => (
        <div key={target.id} className="group flex h-7 items-center rounded-[6px] pr-1 hover:bg-hover">
          <button type="button" aria-label={`Insert reference to ${target.title}`}
            title={`Insert a reference to ${target.title} at the prompt`}
            className="flex h-full min-w-0 flex-1 items-center pl-2 text-left text-secondary group-hover:text-primary"
            onClick={() => connections.insert(target)}>
            <PanelTitle {...titles.props(target)} iconSize={12} className="min-w-0" textClassName="text-[11.5px]" iconClassName="text-muted" />
          </button>
          <RowAction label={`Reveal ${target.title}`} onClick={() => { void revealPanel(workspaceId, target.id) }} hidden><LocateFixed size={12} /></RowAction>
          <RowAction label={`Disconnect ${target.title}`} onClick={() => connections.disconnect(target)} hidden danger><X size={12} /></RowAction>
          <RowAction label={`Insert reference to ${target.title}`} onClick={() => connections.insert(target)} decorative><AtSign size={12} /></RowAction>
        </div>
      ))}
    </div>
  )
}

function RowAction({ label, onClick, hidden, danger, decorative, children }: { label: string; onClick(): void; hidden?: boolean; danger?: boolean; decorative?: boolean; children: ReactNode }) {
  const className = `grid h-5 w-5 shrink-0 place-items-center rounded-[5px] text-muted ${hidden ? 'opacity-0 group-hover:opacity-100 focus-visible:opacity-100' : ''} ${danger ? 'hover:text-[var(--git-deleted)]' : 'hover:text-primary'} hover:bg-[var(--surface-5)]`
  // The trailing @ repeats the row's own action: a hint, not a second stop.
  if (decorative) return <span aria-hidden className={`${className} pointer-events-none`}>{children}</span>
  return (
    <Tooltip label={label}>
      <button type="button" aria-label={label} className={className} onClick={(event) => { event.stopPropagation(); onClick() }}>{children}</button>
    </Tooltip>
  )
}

/** When connected context goes with a prompt, and what would go. */
function ContextControls({ connections, blocked, agentName }: { connections: PanelConnectionsState; blocked?: { label: string; reason: string }; agentName: string }) {
  if (blocked) {
    return (
      <div className="mt-1 flex items-start gap-2 rounded-[7px] px-2 py-1.5 text-[11px]" style={{ color: WARNING_TEXT }} title={blocked.reason}>
        <AlertTriangle size={12} className="mt-px shrink-0" />
        <span>{agentName} can’t receive connected context, so nothing is sent.</span>
      </div>
    )
  }
  const status = connections.justSent ? { text: 'Sent just now', className: 'text-[var(--git-added)]' }
    : connections.armed ? { text: 'Next message', className: 'text-focus-blue' }
      : connections.mode === 'off' ? { text: 'Not sent', className: 'text-muted' }
        : { text: 'Up to date', className: 'text-muted' }
  return <>
    <div className="mx-1 my-1 h-px bg-[var(--border-subtle)]" />
    <div className="flex items-center gap-2 px-1.5">
      <span className="text-[11px] text-muted">Send</span>
      <div role="radiogroup" aria-label="Send connected context" className="flex flex-1 rounded-[6px] bg-surface-1 p-[2px]">
        {MODES.map((mode) => (
          <button key={mode} type="button" role="radio" aria-checked={connections.mode === mode}
            className={`flex-1 rounded-[4px] py-[3px] text-[10.5px] transition-colors ${connections.mode === mode ? 'bg-surface-5 text-primary' : 'text-muted hover:text-primary'}`}
            onClick={() => connections.setMode(mode)}>
            {CONTEXT_MODE_LABELS[mode]}
          </button>
        ))}
      </div>
    </div>
    <button type="button" aria-label="Preview sent context"
      className="group mt-0.5 flex h-[30px] items-center gap-2 rounded-[7px] px-2 text-left hover:bg-hover hover:text-primary"
      onClick={() => { void connections.preview() }}>
      <FileText size={12} className="shrink-0 text-muted group-hover:text-secondary" />
      <span className="flex-1 whitespace-nowrap">Preview context</span>
      <span className={`whitespace-nowrap text-[11px] ${status.className}`}>{status.text}</span>
      <ChevronRight size={12} className="shrink-0 text-muted" />
    </button>
  </>
}

function contextStateLabel(connections: PanelConnectionsState, blocked: { label: string } | undefined): string {
  if (!connections.transport) return ''
  if (blocked) return `not sent: ${blocked.label}`
  if (connections.justSent) return 'sent'
  if (connections.mode === 'auto') return `auto · ${connections.armed ? 'next' : 'up to date'}`
  return connections.mode === 'once' ? 'next message' : connections.mode === 'always' ? 'every message' : 'off'
}

/** True while keys go to the view the overlay sits in, and a moment after. */
function useTyping(rootRef: React.RefObject<HTMLDivElement | null>, mounted: boolean): boolean {
  const [typing, setTyping] = useState(false)
  useEffect(() => {
    const view = rootRef.current?.parentElement
    if (!view) return
    let timer: number | null = null
    const onKey = (event: KeyboardEvent) => {
      if (rootRef.current?.contains(event.target as Node)) return
      setTyping(true)
      if (timer) window.clearTimeout(timer)
      timer = window.setTimeout(() => setTyping(false), TYPING_QUIET_MS)
    }
    view.addEventListener('keydown', onKey, true)
    return () => {
      view.removeEventListener('keydown', onKey, true)
      if (timer) window.clearTimeout(timer)
      setTyping(false)
    }
  }, [rootRef, mounted])
  return typing
}
