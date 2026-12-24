// Keeps the runtime's machine awake for a while or until turned off, over
// the runtime `power` capability. The label counts down the request's time.
// A click toggles it (unlimited or off); resting on it shows the durations and
// switches that keep the screen on too and keep it running with its lid closed,
// when it is this machine and it can.

import React, { useEffect, useRef, useState } from 'react'
import { Coffee } from 'lucide-react'
import { clientUi, errorMessage } from '@kernel/interaction'
import { mirrorChannel } from '@kernel/rpc/client'
import { useRuntime } from '../../../kernel/rpc'
import { ActionBarFlyout, MenuList, useActionBarFlyout, type MenuEntry } from '../../../kernel/interaction'
import { setWorkspaceSetting, useWorkspaceSetting } from '../../../kernel/settings'
import { tryClientApp } from '../../../app/app'
import type { KeepAwakeDuration, PowerState } from '@runtime/power/contract/capability'
import { CanvasToolbarButton } from './CanvasToolbarButton'

const durations = [
  { label: '30m', minutes: 30 },
  { label: '1h', minutes: 60 },
  { label: '5h', minutes: 300 },
] as const

const OFF: PowerState = { requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: false, lid: null }
/** The rows of the switches. */
const SCREEN = 'screen'
const LID = 'lid'

function remainingLabel(endsAt: number | null, now: number): string {
  if (endsAt === null) return '∞'
  const minutes = Math.max(1, Math.ceil((endsAt - now) / 60_000))
  return minutes >= 60 ? `${Math.floor(minutes / 60)}h${minutes % 60 ? ` ${minutes % 60}m` : ''}` : `${minutes}m`
}

export function KeepAwakeButton({ workspaceId, tooltipPlacement = 'top' }: { workspaceId: string; tooltipPlacement?: 'top' | 'right' }) {
  const power = useRuntime(workspaceId)?.power ?? null
  const screenOn = useWorkspaceSetting(workspaceId, 'keepScreenOn')
  const [state, setState] = useState<PowerState>(OFF)
  const [pending, setPending] = useState(true)
  const [error, setError] = useState(false)
  const flyout = useActionBarFlyout()
  const { open, close } = flyout
  const [now, setNow] = useState(Date.now())
  const iconRef = useRef<HTMLSpanElement>(null)
  useEffect(() => {
    if (!power) {
      setPending(true)
      return
    }
    // The channel starts with a snapshot, so no separate `get` is needed.
    const mirror = mirrorChannel<PowerState>(() => power.subscribe())
    const stop = mirror.subscribe((channel) => {
      if (!channel) return
      setState(channel.snapshot)
      setNow(Date.now())
      setPending(false)
    })
    return () => { stop(); mirror.dispose() }
  }, [power])

  useEffect(() => {
    if (!state.requested || state.endsAt === null) return
    const interval = setInterval(() => setNow(Date.now()), 15_000)
    return () => clearInterval(interval)
  }, [state.requested, state.endsAt])

  const select = async (duration: KeepAwakeDuration) => {
    if (!power) return
    if (!window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
      iconRef.current?.getAnimations().forEach((animation) => animation.cancel())
      iconRef.current?.animate([
        { transform: 'translateY(0)' },
        { transform: 'translateY(-3px)', offset: 0.4 },
        { transform: 'translateY(0)' },
      ], { duration: 320, easing: 'ease-in-out' })
    }
    setPending(true)
    setError(false)
    try {
      setState(await power.set({ duration }))
      setNow(Date.now())
      close()
    } catch {
      setError(true)
    } finally {
      setPending(false)
    }
  }

  const flipScreen = () => {
    setError(false)
    setWorkspaceSetting(workspaceId, 'keepScreenOn', !screenOn).catch(() => setError(true))
  }

  const flipLid = (next: boolean) => {
    power?.setLid({ on: next }).then(setState, (err) => clientUi().showError(errorMessage(err, 'Could not change what closing the lid does.')))
  }

  const on = state.requested
  // Another machine's screen and lid are nobody's here.
  const runtimeIsHere = tryClientApp()?.connections.get(workspaceId)?.reachesClientNetwork ?? true
  const hasScreen = state.canKeepScreenOn && runtimeIsHere
  const lid = runtimeIsHere ? state.lid ?? null : null
  const options = [
    ...durations.map(({ label, minutes }) => ({ id: label, duration: minutes as KeepAwakeDuration, tip: `Keep awake for ${label}`, text: label })),
    { id: 'unlimited', duration: null as KeepAwakeDuration, tip: 'Keep awake unlimited', text: 'Unlimited' },
    ...(on ? [{ id: 'off', duration: false as KeepAwakeDuration, tip: 'Turn off', text: 'Turn off' }] : []),
  ]
  const entries: MenuEntry[] = [
    ...options.map((item) => ({ id: item.id, label: item.text, ariaLabel: item.tip, enabled: !pending })),
    ...(hasScreen || lid ? [{ type: 'separator' as const }] : []),
    ...(hasScreen ? [{ id: SCREEN, label: 'Keep screen on', switched: screenOn }] : []),
    ...(lid ? [
      { id: LID, label: 'Run with lid closed', switched: lid !== 'off' },
      { type: 'custom' as const, key: 'lid-note', node: <p className="px-2 pb-1 text-[11px] text-muted">{lid === 'left' ? 'Still on from before a restart. Turn it off to let this computer sleep.' : 'Uses battery and can get hot in a bag.'}</p> },
    ] : []),
  ]
  const status = !on ? lid === 'left' ? 'off, but closing the lid does not sleep this computer' : 'off' : `${state.endsAt === null ? 'unlimited' : `${remainingLabel(state.endsAt, now)} remaining`}${hasScreen && screenOn ? ', screen on' : ''}${lid === 'on' ? ', runs with lid closed' : ''}`
  return (
    <div {...flyout.trigger} className="flex shrink-0">
      <CanvasToolbarButton
        action="toggleKeepAwake"
        label={error ? 'Keep awake failed, retry' : `Keep awake: ${status}`}
        active={on || open}
        aria-expanded={open}
        aria-haspopup="menu"
        disabled={pending}
        onClick={() => { close(); void select(on ? false : null) }}
        tooltipPlacement={tooltipPlacement}
        tooltipSuppressed={open}
        className="relative"
      >
        <span ref={iconRef} className="flex" aria-hidden="true">
          <Coffee size={16} fill={on ? 'currentColor' : 'none'} />
        </span>
        {(on || lid === 'left') && <span className="absolute -top-1 -left-2 rounded-md border border-subtle bg-surface-3 px-1 text-[9px] font-semibold leading-4 text-primary whitespace-nowrap pointer-events-none" aria-hidden="true">{on ? remainingLabel(state.endsAt, now) : '!'}</span>}
      </CanvasToolbarButton>
      <ActionBarFlyout flyout={flyout} width={hasScreen || lid ? 212 : 148}>
        {/* Takes focus when it opens, like every menu, and gives it back on close. */}
        <MenuList
          label="Keep awake duration"
          className="w-full p-1"
          entries={entries}
          onPick={(id) => { if (id === SCREEN) { flipScreen(); return } if (id === LID) { flipLid(lid === 'off'); return } const item = options.find((option) => option.id === id); if (item) void select(item.duration) }}
        />
      </ActionBarFlyout>
    </div>
  )
}
