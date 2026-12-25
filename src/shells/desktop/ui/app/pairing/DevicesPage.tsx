// The devices connected to a machine: the "Devices" settings page and the
// list with remove the "Connect a Device" dialog shows too, and the one-time
// pairing code (QR and typed, with its expiry) that dialog offers.

import { useEffect, useRef, useState } from 'react'
import QRCode from 'qrcode'
import { Check, Copy, Trash2 } from 'lucide-react'
import { useMachine } from '../../kernel/rpc'
import { SecondaryButton, SearchableBlock, SettingRow, Spinner, IconButton, Button } from '../../kernel/interaction'
import { clientUi, errorMessage } from '@kernel/interaction'
import { machineSettingsFor, setMachineSetting, useMachineSetting } from '../../kernel/settings'
import type { CreatedSecret, PairingMode, MachineDevice } from '@runtime/pairing/contract'
import type { SameNetworkProblem } from '@runtime/transports/contract'
import { clientIdentity, relativeTime } from '@client/connections'
import type { SettingsPageProps } from '../settings/registry'
import { useUIStore } from '../state/uiStore'

export function DevicesPage({ machine }: SettingsPageProps): JSX.Element {
  return (
    <div className="flex flex-col gap-1">
      <SettingRow
        label="Connect a device"
        description="Choose how devices can reach the computer and show a one-time code."
        keywords="add device pair pairing qr code phone network"
      >
        <SecondaryButton onClick={() => useUIStore.getState().openConnectDevice(machine)}>Connect a Device…</SecondaryButton>
      </SettingRow>
      <DeviceList machine={machine} />
    </div>
  )
}

/** Seconds left until `expiresAt`, ticking. */
function useSecondsLeft(expiresAt: number | null, now: () => number = Date.now): number {
  const [left, setLeft] = useState(() => (expiresAt ? Math.max(0, Math.ceil((expiresAt - now()) / 1000)) : 0))
  useEffect(() => {
    if (!expiresAt) return
    const tick = () => setLeft(Math.max(0, Math.ceil((expiresAt - now()) / 1000)))
    tick()
    const timer = setInterval(tick, 1000)
    return () => clearInterval(timer)
  }, [expiresAt, now])
  return left
}

/** A one-time code, one for every device: the QR for an iPhone, the typed
 *  code for another computer. Made at once: showing the code, under the
 *  dialog's line about what a connected device can do, is the person's
 *  consent (the machine refuses a code without it). Network access off: it turns on
 *  access from anywhere first, which reaches a device on any network. The
 *  code carries the access it was made for: changing the access afterwards
 *  drops it (`onStale`). */
export function PairingCode({ machine, onSameNetworkProblem, onStale }: {
  machine: string
  /** Why devices could not reach this machine with the shown code, if so. */
  onSameNetworkProblem?: (problem: SameNetworkProblem | null) => void
  /** The access changed after the code was made. */
  onStale?: () => void
}): JSX.Element {
  const api = useMachine(machine)
  const network = useMachineSetting(machine, 'runtimeNetwork')
  const [secret, setSecret] = useState<(CreatedSecret & { mode: PairingMode }) | null>(null)
  const [qrSvg, setQrSvg] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  // The access matched the code once: a later change drops it.
  const [live, setLive] = useState(false)
  const started = useRef(false)
  const expired = useSecondsLeft(secret?.expiresAt ?? null) === 0 && secret !== null

  useEffect(() => {
    if (!secret) { setQrSvg(null); return }
    let cancelled = false
    QRCode.toString(secret.uri, { type: 'svg', margin: 1, errorCorrectionLevel: 'M' })
      .then((svg) => { if (!cancelled) setQrSvg(svg) }, () => { if (!cancelled) setQrSvg(null) })
    return () => { cancelled = true }
  }, [secret])

  useEffect(() => {
    if (!copied) return
    const timer = setTimeout(() => setCopied(false), 2000)
    return () => clearTimeout(timer)
  }, [copied])

  const copyCode = async () => {
    const ui = clientUi()
    if (!secret || expired || !ui.writeClipboard) return
    try {
      await ui.writeClipboard(secret.code.toUpperCase())
      setCopied(true)
    } catch (err) {
      setError(errorMessage(err, 'Could not copy the code.'))
    }
  }

  const create = async () => {
    setCopied(false)
    if (!api) return
    setBusy(true)
    setError(null)
    setLive(false)
    try {
      // The access as the machine has it, not the defaults shown before it answered.
      const settings = machineSettingsFor(machine)
      await settings?.ready
      const current = settings?.get('runtimeNetwork') ?? network
      const mode: PairingMode = current === 'off' ? 'cateConnect' : current
      if (current === 'off') await setMachineSetting(machine, 'runtimeNetwork', mode)
      setSecret({ ...(await api.pairing.createSecret({ mode, acknowledged: true })), mode })
    } catch (err) {
      setError(errorMessage(err, 'Could not create a pairing code.'))
    } finally {
      setBusy(false)
    }
  }

  useEffect(() => {
    if (started.current || !api) return
    started.current = true
    void create()
    // Made once, when the code opens; New code makes the next.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api])

  useEffect(() => {
    if (!secret) return
    if (network === secret.mode) setLive(true)
    else if (live) onStale?.()
  }, [secret, network, live, onStale])

  const problem = secret?.sameNetworkProblem ?? null
  useEffect(() => { onSameNetworkProblem?.(problem) }, [problem, onSameNetworkProblem])

  // A fresh code takes over when this one runs out, while it is shown.
  useEffect(() => {
    if (!secret) return
    const left = secret.expiresAt - Date.now()
    if (left <= 0) return
    const timer = setTimeout(() => void create(), left)
    return () => clearTimeout(timer)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [secret])

  return (
    // Part of the list: under its row, aligned with the rows, no card of its own.
    <div className="mb-1 flex items-stretch gap-3 px-2 py-1.5" aria-label="Pairing code">
      {qrSvg ? (
        <div
          className={`h-[76px] w-[76px] shrink-0 rounded-[5px] bg-white p-[3px] ${expired ? 'opacity-20' : ''}`}
          data-testid="pairing-qr"
          // The SVG is generated locally by qrcode from the machine's link.
          dangerouslySetInnerHTML={{ __html: qrSvg }}
        />
      ) : (
        <div className="flex h-[76px] w-[76px] shrink-0 items-center justify-center rounded-[5px] border border-subtle">
          {busy && <Spinner size={12} />}
        </div>
      )}
      <div className="flex min-w-0 flex-1 flex-col justify-center gap-1.5">
        {expired ? (
          <Button variant="link" className="self-start text-[12px]" onClick={() => void create()} disabled={!api || busy}>New code</Button>
        ) : (
          <span className="text-[12px] text-secondary">Scan with your iPhone camera, or type the code in Connect to a Computer on another computer</span>
        )}
        {secret && (
          <div className="flex min-w-0 items-start gap-1">
            <code className={`min-w-0 break-all font-mono text-[12px] leading-snug select-all ${expired ? 'text-muted line-through' : 'text-primary'}`}>
              {secret.code.toUpperCase()}
            </code>
            <IconButton
              label={copied ? 'Copied' : 'Copy pairing code'}
              size={20}
              tone="muted"
              disabled={expired || !clientUi().writeClipboard}
              onClick={() => void copyCode()}
            >
              {copied ? <Check size={12} /> : <Copy size={12} />}
            </IconButton>
            <span role="status" className="sr-only">{copied ? 'Pairing code copied' : ''}</span>
          </div>
        )}
        {error && <span role="alert" className="text-[11px] text-danger">{error}</span>}
      </div>
    </div>
  )
}

/** How often the list asks who is connected. */
const ONLINE_POLL_MS = 5_000

/** Every device that has connected to the machine, live, with remove. */
export function DeviceList({ machine }: { machine: string }): JSX.Element {
  const api = useMachine(machine)
  const [devices, setDevices] = useState<MachineDevice[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [online, setOnline] = useState<ReadonlySet<string>>(new Set())
  const ownKey = clientIdentity().device.publicKey

  // The clients connected to the machine, in a workspace or not. It tells of
  // no one leaving, so it is asked again while the list shows.
  useEffect(() => {
    if (!api) return
    let cancelled = false
    const ask = () => {
      api.runtime.info().then(({ clients }) => {
        if (!cancelled) setOnline(new Set(clients.map((client) => client.device.publicKey)))
      }, () => {})
    }
    ask()
    const timer = setInterval(ask, ONLINE_POLL_MS)
    return () => { cancelled = true; clearInterval(timer) }
  }, [api, devices])

  // Live: a device paired, connected or removed from another client shows
  // here too.
  useEffect(() => {
    if (!api) return
    const watch = api.pairing.watch(undefined, { resume: true })
    watch.onEvent((event) => {
      setDevices(event.kind === 'snapshot' ? event.snapshot : event.change)
      setError(null)
    })
    watch.done.catch((err: unknown) => setError(errorMessage(err, 'Could not list the devices.')))
    return () => watch.cancel()
  }, [api])

  const revoke = async (device: MachineDevice) => {
    if (!api) return
    const consequence = device.admittedBy === 'pairing'
      ? 'It can no longer connect until it pairs again with a new code.'
      : 'It is disconnected, and comes back when it connects again as a user of the computer.'
    if (!(await clientUi().confirm(`Remove "${device.name}"? ${consequence}`))) return
    try {
      await api.pairing.revoke({ deviceKey: device.publicKey })
    } catch (err) {
      clientUi().showError(errorMessage(err, 'Could not remove the device.'))
    }
  }

  return (
    <SearchableBlock keywords="devices paired revoke remove phone">
      <div className="flex flex-col gap-px">
        <span className="px-2 pb-0.5 pt-1.5 text-[11px] text-muted">
          Connected devices{devices && devices.length > 0 && <span className="ml-1.5">{devices.length}</span>}
        </span>
        {error && <span className="px-2 text-xs text-danger">{error}</span>}
        {devices === null ? (
          !error && <span className="px-2"><Spinner size={12} /></span>
        ) : devices.length === 0 ? (
          <span className="px-2 py-1 text-xs text-muted">No device has connected yet.</span>
        ) : (
          <ul className="flex flex-col gap-px" aria-label="Devices">
            {devices.map((device) => {
              const connected = online.has(device.publicKey)
              const how = device.admittedBy === 'pairing' ? 'Paired' : "Connected as this computer's user"
              return (
                <li
                  key={device.publicKey}
                  data-device-key={device.publicKey}
                  title={`${how} · fingerprint ${device.fingerprint}`}
                  className="group/device flex min-h-7 items-center gap-2.5 rounded-md px-2 py-0.5 hover:bg-row-selected"
                >
                  <span className="min-w-0 flex-1 break-words text-[13px] text-primary">
                    {device.name}
                    {device.publicKey === ownKey && <span className="text-muted"> (this device)</span>}
                    {device.admittedBy !== 'pairing' && <span className="text-muted"> · as this computer&apos;s user</span>}
                  </span>
                  <span className="shrink-0 text-[12px] text-muted">{connected ? 'here now' : relativeTime(device.lastSeen)}</span>
                  <IconButton
                    label={`Remove ${device.name}`}
                    size={24}
                    tone="danger"
                    onClick={() => void revoke(device)}
                    className="-mr-1 opacity-0 focus:opacity-100 group-hover/device:opacity-100"
                  >
                    <Trash2 size={12} />
                  </IconButton>
                </li>
              )
            })}
          </ul>
        )}
      </div>
    </SearchableBlock>
  )
}
