// A workspace whose runtime is not connected, for whatever reason, cannot be
// used: its content is inert until the connection is back. Reconnection keeps
// the canvas visible with a compact notice; decisions use a blocking card. The
// cover says what is wrong and offers the action that fixes it. It covers
// this workspace only: the sidebar and other workspaces stay usable. An
// incompatible runtime is resolved right here (RuntimeMismatchCard), which
// stays up through the restart of an update. Every other state shows the
// core's status (`connectionStatus`) and its actions, and while the
// connection waits for a runtime install (this device's, or the machine's),
// how far it is.
//
// A dip that recovers quickly (a reconnect) is not worth a flash, so
// connecting and offline cover only after a short grace; incompatible,
// refused and stopped cover at once. A dropped connection shows a compact
// "Reconnecting" line for as long as the workspace counts as in use
// (`RECONNECT_GRACE_MS`); after that, or when it never connected, it is not
// available and gets the full card with its remedies.
//
// It covers a workspace that was shown already; until then WorkspaceGate
// (opening/) shows the workspace's opening surface, with the same cards.

import { useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react'
import { AlertCircle, ArrowRight, ChevronRight, Copy } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import { BACKDROP, CARD_SURFACE, ListRow, ListSection, MUTED_TEXT, ModalCard, Spinner, useListNavigation } from '../../kernel/interaction'
import { connectionUsable, type ConnectionState, type WorkspaceConnection } from '@client/connections'
import { isReconnecting, placementChangesAt } from '@client/workspaces'
import { machineLabel } from '@runtime/daemon/contract'
import { useConnectionState } from '../../client/connections'
import { tryClientApp } from '../app'
import { connectionActions, statusOf, type ConnectionAction } from '../sidebar/connectionStatus'
import { RuntimeMismatchCard, useRequiredRuntimeUpdate, useRuntimeUpdate } from './RuntimeMismatch'
import { InstallProgressView, installTargetOf, useInstallProgress } from './installProgress'

const GRACE_MS = 400
const noop = () => () => {}

export function useWorkspaceConnection(workspaceId: string | null): WorkspaceConnection | undefined {
  const connections = tryClientApp()?.connections
  return useSyncExternalStore(
    connections?.subscribe ?? noop,
    () => (workspaceId ? connections?.get(workspaceId) : undefined),
  )
}

/** Whether the state blocks the workspace (closed: it is being closed). */
const blocks = (state: ConnectionState) => state.kind !== 'connected' && state.kind !== 'closed'

/** The connection of `workspaceId` and whether it blocks the workspace now. */
export function useWorkspaceBlock(workspaceId: string | null): { blocked: boolean; connection: WorkspaceConnection | undefined; state: ConnectionState; updating: boolean } {
  const connection = useWorkspaceConnection(workspaceId)
  const state = useConnectionState(connection)
  const updating = useRuntimeUpdate(connection) !== null
  const mismatch = useRequiredRuntimeUpdate(connection)
  const immediate = !!mismatch || updating || state.kind === 'incompatible' || state.kind === 'refused' || state.kind === 'stopped'
  const [graced, setGraced] = useState(false)
  useEffect(() => {
    if (!blocks(state) || immediate) { setGraced(false); return }
    const timer = setTimeout(() => setGraced(true), GRACE_MS)
    return () => clearTimeout(timer)
  }, [state, immediate])
  // Re-rendered when a dropped connection runs out of grace.
  const [, setTick] = useState(0)
  const changesAt = placementChangesAt(state)
  useEffect(() => {
    if (changesAt === null) return
    const timer = setTimeout(() => setTick((t) => t + 1), Math.max(0, changesAt - Date.now()) + 50)
    return () => clearTimeout(timer)
  }, [changesAt])
  return { blocked: !!connection && state.kind !== 'closed' && !connectionUsable(state, mismatch, updating) && (immediate || graced), connection, state, updating }
}

/** Covers `children` (the workspace's windows) while its connection blocks. */
export function ConnectionBlocker({ workspaceId, children }: { workspaceId: string | null; children: ReactNode }): JSX.Element {
  const { blocked, connection, state, updating } = useWorkspaceBlock(workspaceId)
  const mismatch = useRequiredRuntimeUpdate(connection)
  const content = useRef<HTMLDivElement>(null)
  const unavailable = !!connection && (blocks(state) || blocked)
  // Reconnecting after a drop: a quiet line; anything else is a card.
  const quiet = !updating && !mismatch && isReconnecting(state)

  // `inert` keeps focus, typing and shortcuts out of the covered panels.
  useEffect(() => {
    const el = content.current
    if (!el) return
    if (unavailable) el.setAttribute('inert', '')
    else el.removeAttribute('inert')
  }, [unavailable])

  return (
    <div className="relative h-full">
      <div ref={content} className="h-full">{children}</div>
      {blocked && (
        <div className={`absolute inset-0 z-[1000] flex items-center justify-center ${quiet ? 'bg-transparent pointer-events-auto p-3' : BACKDROP}`} data-connection-blocker>
          {(mismatch || updating) && connection
            ? <RuntimeMismatchCard connection={connection} />
            : <ConnectionStatusCard workspaceId={workspaceId} connection={connection} state={state} compact={quiet} />}
        </div>
      )}
    </div>
  )
}

/** The connection's status and remedies (`connectionStatus`), with how far
 *  a runtime install it waits for is. */
export function ConnectionStatusCard({ workspaceId, connection, state, compact = false }: { compact?: boolean; workspaceId: string | null; connection: WorkspaceConnection | undefined; state: ConnectionState }): JSX.Element {
  const status = statusOf(connection, state)
  const actions = connectionActions(connection, state)
  const entry = workspaceId ? tryClientApp()?.workspaces.get(workspaceId) : undefined
  const install = useInstallProgress(state.kind === 'connecting' ? installTargetOf(entry) : null)
  return (
    <StatusCard
      title={install ? 'Preparing workspace' : compact ? 'Reconnecting…' : state.kind === 'connecting' ? 'Opening workspace' : status?.title}
      message={install ? 'Setting up what this workspace needs to open.' : compact ? (state.kind === 'offline' ? status?.message : undefined) : status?.message}
      details={status?.details}
      busy={state.kind === 'connecting' || compact}
      actions={actions}
      compact={compact}
    >
      {install && <div className="px-2.5 pb-1.5"><InstallProgressView progress={install} where={entry?.kind === 'machine' ? machineLabel(entry.machine) : undefined} /></div>}
    </StatusCard>
  )
}

export function StatusCard({ title, message, details, busy = false, actions = [], children, compact = false }: {
  title?: string
  message?: string
  details?: string
  busy?: boolean
  actions?: ConnectionAction[]
  children?: ReactNode
  compact?: boolean
}): JSX.Element {
  const [copied, setCopied] = useState(false)
  const [copyFailed, setCopyFailed] = useState(false)
  const [expanded, setExpanded] = useState(false)
  const nav = useListNavigation({ count: actions.length, onPick: (index) => actions[index].run() })
  useEffect(() => { setCopied(false); setCopyFailed(false) }, [details])
  const copyDetails = async () => {
    try { await clientUi().writeClipboard?.(details ?? ''); setCopied(true); setCopyFailed(false) }
    catch { setCopyFailed(true) }
  }
  const icon = busy ? <Spinner size={14} /> : <AlertCircle size={16} />
  const status = <span role="status" aria-live="polite">{title}</span>
  const messageLine = message && <span data-status-message className="whitespace-normal break-words">{message}</span>
  const actionRows = actions.length > 0 && (
    <div role="listbox" aria-label={title} tabIndex={0} className="flex flex-col gap-px outline-none" onKeyDown={nav.onKeyDown}>
      {actions.map((action, i) => (
        <ListRow key={action.label} {...nav.rowProps(i)} icon={<ArrowRight size={14} />} label={action.label} />
      ))}
    </div>
  )

  const firstLine = details?.split('\n').find((line) => line.trim()) ?? ''
  const copyRow = details && clientUi().writeClipboard && (
    <ListRow
      role="button"
      icon={<Copy size={14} />}
      label={copyFailed ? 'Try copying again' : copied ? 'Copied' : 'Copy diagnostic'}
      detail={firstLine}
      detailClassName={`font-mono ${MUTED_TEXT}`}
      onClick={() => void copyDetails()}
    />
  )
  const fullText = expanded && details && <pre className="mx-2.5 mb-1 mt-1 max-h-40 overflow-y-auto whitespace-pre-wrap break-words rounded-md bg-[color-mix(in_srgb,var(--text-primary)_4%,transparent)] p-2.5 font-mono text-[11px] leading-relaxed text-secondary select-text">{details}</pre>

  // Reconnecting: one quiet line over the canvas (its details behind a
  // disclosure), and what to do if anything.
  if (compact) {
    return (
      <section aria-label={title} aria-busy={busy} className={`w-[400px] max-w-full min-w-0 px-1.5 py-1.5 text-left ${CARD_SURFACE}`}>
        <div className="flex min-h-8 min-w-0 items-center gap-2.5 px-2.5">
          <span className="flex shrink-0 text-muted">{icon}</span>
          <span className="shrink-0 text-[13px] text-primary">{status}</span>
          {message && <span className={`min-w-0 flex-1 truncate text-[12px] ${MUTED_TEXT}`} title={message}>{messageLine}</span>}
          {details && (
            <button type="button" aria-expanded={expanded} aria-label="Technical details" onClick={() => setExpanded((open) => !open)} className="ml-auto flex shrink-0 rounded p-0.5 text-muted hover:text-primary">
              <ChevronRight size={14} className={`transition-transform ${expanded ? 'rotate-90' : ''}`} />
            </button>
          )}
        </div>
        {children}
        {expanded && copyRow}
        {fullText}
        {actionRows}
      </section>
    )
  }

  return (
    <section aria-label={title} aria-busy={busy} className="w-[400px] max-w-full min-w-0 text-left">
      <ModalCard icon={icon} title={status} subtitle={messageLine} showClose={false} hints={nav.hints} bodyClassName="min-h-0 px-1.5 pb-1.5 pt-1">
        {children}
        {actionRows}
        {details && (
          <>
            <ListSection>Technical details</ListSection>
            {copyRow}
            <ListRow
              role="button"
              aria-expanded={expanded}
              icon={<ChevronRight size={14} className={`transition-transform ${expanded ? 'rotate-90' : ''}`} />}
              label={expanded ? 'Hide full text' : 'Show full text'}
              onClick={() => setExpanded((open) => !open)}
            />
            {fullText}
          </>
        )}
      </ModalCard>
    </section>
  )
}
