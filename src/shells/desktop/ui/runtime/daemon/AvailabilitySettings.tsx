// Availability settings page of a machine (runtime/daemon's slice): what
// happens to a workspace when the person closes it or Cate, as three choices
// over `keepRunningWhile` worded for the machine (one that sleeps, or a
// server), with a hint about paired devices; keeping the machine awake; and
// who can reach it over the network.

import { useEffect, useState } from 'react'
import type { KeepAwakeDuration } from '@runtime/power/contract/capability'
import { useMachine } from '../../kernel/rpc'
import { SecondaryButton, Select, SettingRow, Spinner, Toggle, Button } from '../../kernel/interaction'
import { setMachineSetting, useMachineSetting } from '../../kernel/settings'
import { closeChoiceOf, closeChoiceTriggers, type CloseChoice, type KeepRunningTrigger, type RuntimeNetwork, type RuntimeStatus } from '@runtime/daemon/contract'
import type { MachineDevice } from '@runtime/pairing/contract'
import { clientUi, errorMessage } from '@kernel/interaction'
import { usePower } from '../power'

/** Who can reach a machine over the network, narrowest first. */
export const NETWORK_ACCESS: readonly { value: RuntimeNetwork; label: string; detail: string }[] = [
  { value: 'off', label: 'Off', detail: 'no paired devices' },
  { value: 'sameNetwork', label: 'Nearby', detail: 'same network' },
  { value: 'cateConnect', label: 'Anywhere', detail: 'any network' },
]

const reach = (network: RuntimeNetwork) => NETWORK_ACCESS.findIndex((option) => option.value === network)

/** Sets network access, asking first when the change cuts devices off. */
export async function changeNetwork(machine: string, from: RuntimeNetwork, to: RuntimeNetwork): Promise<void> {
  if (reach(to) < reach(from)) {
    const who = to === 'off'
      ? 'Every paired device disconnects'
      : 'Paired devices that are not on the same network disconnect'
    const ok = await clientUi().confirm(`${who}, this one too if it reaches the computer that way. Only someone on that computer can turn network access back on. Continue?`)
    if (!ok) return
  }
  await setMachineSetting(machine, 'runtimeNetwork', to)
}

const showError = (fallback: string) => (err: unknown) => clientUi().showError(errorMessage(err, fallback))

/** "A", "A and B", or "3 paired devices". */
function deviceNames(devices: readonly MachineDevice[]): string {
  if (devices.length > 2) return `${devices.length} paired devices`
  return devices.map((d) => d.name).join(' and ')
}

/** Minutes to keep awake, as the picker's values. */
const KEEP_AWAKE: { value: string; label: string; duration: KeepAwakeDuration }[] = [
  { value: 'off', label: 'Off', duration: false },
  { value: '30', label: '30 minutes', duration: 30 },
  { value: '60', label: '1 hour', duration: 60 },
  { value: '300', label: '5 hours', duration: 300 },
  { value: 'on', label: 'Until turned off', duration: null },
]

export function AvailabilitySettings({ machine }: { machine: string }): JSX.Element | null {
  const api = useMachine(machine)
  const triggers = useMachineSetting(machine, 'keepRunningWhile')
  const network = useMachineSetting(machine, 'runtimeNetwork')
  const screenOn = useMachineSetting(machine, 'keepScreenOn')
  const { power, state: awake } = usePower(machine)
  const [info, setInfo] = useState<RuntimeStatus | null>(null)
  // A failed ask ends the wait: its message and a retry replace the spinner.
  const [infoError, setInfoError] = useState<string | null>(null)
  const [attempt, setAttempt] = useState(0)
  const [devices, setDevices] = useState<MachineDevice[] | null>(null)

  useEffect(() => {
    let cancelled = false
    setInfo(null)
    setInfoError(null)
    api?.runtime.info().then(
      (i) => { if (!cancelled) setInfo(i) },
      (err) => { if (!cancelled) setInfoError(errorMessage(err, 'The computer did not answer.')) },
    )
    return () => { cancelled = true }
  }, [api, attempt])

  // Live: a device paired or removed elsewhere changes the hint.
  useEffect(() => {
    if (!api) return
    const watch = api.pairing.watch(undefined, { resume: true })
    watch.onEvent((event) => setDevices(event.kind === 'snapshot' ? event.snapshot : event.change))
    watch.done.catch(() => setDevices(null))
    return () => watch.cancel()
  }, [api])

  if (!api) return null
  const name = info?.machineName ?? 'the computer'
  // Unknown (still asking, or an older runtime): worded for one that sleeps.
  const server = info?.machineSleeps === false
  const choice = closeChoiceOf(triggers)
  const commands = triggers.includes('commands')
  const paired = devices?.filter((d) => d.admittedBy === 'pairing') ?? []
  const set = (next: KeepRunningTrigger[]) => {
    void setMachineSetting(machine, 'keepRunningWhile', next).catch(showError('Could not change the setting.'))
  }

  const descriptions: Record<CloseChoice | 'custom', string> = {
    finish: server
      ? `Agents${commands ? ' and commands' : ''} keep going until they are done, then the workspace stops. Opening it starts it again.`
      : `Agents${commands ? ' and commands' : ''} keep going until they are done. ${name} stays awake until then, then sleeps as usual.`,
    always: server
      ? 'Workspaces keep running until someone stops them.'
      : `Workspaces keep running and keep ${name} awake, so your other devices can connect at any time. Uses more battery.`,
    stop: 'Closing a workspace or quitting Cate stops it, after asking when something is still running. It keeps running while another device uses it.',
    custom: 'Set by hand in the computer\'s settings.json. Picking another option replaces it.',
  }
  const always = { value: 'always', label: server ? 'Keep available (recommended)' : 'Keep available' }
  const options = [
    // A server is meant to stay available: that comes first.
    ...(server ? [always] : []),
    { value: 'stop', label: 'Stop it' },
    { value: 'finish', label: 'Finish running work' },
    ...(server ? [] : [always]),
    ...(choice === 'custom' ? [{ value: 'custom', label: 'Custom' }] : []),
  ]

  const hint = !server && paired.length > 0 && choice !== 'always' ? (
    <span className="block text-xs text-warning">
      {deviceNames(paired)} cannot connect while {name} sleeps.{' '}
      <Button variant="link" onClick={() => set(closeChoiceTriggers('always'))}>Stay available</Button>
    </span>
  ) : undefined

  const status = info
    ? `${info.clients.length} device${info.clients.length === 1 ? '' : 's'} connected · Cate ${info.version}`
    : infoError
  const awakeValue = !awake.requested ? 'off' : awake.endsAt === null ? 'on' : 'until'
  const awakeOptions = [
    ...KEEP_AWAKE,
    ...(awakeValue === 'until' ? [{ value: 'until', label: `Until ${new Date(awake.endsAt!).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}` }] : []),
  ]
  const keepAwake = (value: string) => {
    const option = KEEP_AWAKE.find((o) => o.value === value)
    if (option) power?.set({ duration: option.duration }).catch(showError('Could not change keep awake.'))
  }

  return (
    <div className="flex flex-col gap-1">
      <SettingRow
        label="After closing"
        description={descriptions[choice]}
        keywords="keep running awake sleep battery background close quit leave agents commands always available finish stop server"
        hint={hint}
      >
        <Select value={choice} onChange={(v) => { if (v !== 'custom') set(closeChoiceTriggers(v as CloseChoice)) }} options={options} />
      </SettingRow>
      {choice === 'finish' && (
        <SettingRow
          label="Include terminal commands"
          description={`Builds, dev servers and scripts keep it running too${server ? '' : ` and ${name} awake`}.`}
          keywords="keep running awake terminal command build dev server script"
        >
          <Toggle checked={commands} onChange={(on) => set(closeChoiceTriggers('finish', on))} />
        </SettingRow>
      )}
      {!server && (
        <SettingRow label="Keep awake" description={`Keeps ${name} from sleeping for a while, whatever runs.`} keywords="sleep caffeine battery">
          <Select value={awakeValue} onChange={keepAwake} options={awakeOptions} />
        </SettingRow>
      )}
      {awake.canKeepScreenOn && (
        <SettingRow label="Keep the screen on too" description="While Cate is asked to keep the computer awake." keywords="display sleep">
          <Toggle checked={screenOn} onChange={(on) => { void setMachineSetting(machine, 'keepScreenOn', on).catch(showError('Could not change the setting.')) }} />
        </SettingRow>
      )}
      <SettingRow
        label="Network access"
        description="Which paired devices can reach the computer: none, those on the same network, or from anywhere."
        keywords="remote phone pair device same network cate connect anywhere nearby"
      >
        <Select
          value={network}
          onChange={(to) => void changeNetwork(machine, network, to as RuntimeNetwork).catch(showError('Could not change the network access.'))}
          options={NETWORK_ACCESS.map(({ value, label }) => ({ value, label }))}
        />
      </SettingRow>
      <SettingRow
        label={info ? `Cate on ${name}${server ? ' (server)' : ''}` : 'Cate on the computer'}
        description={status ?? undefined}
        keywords="machine server connected devices version"
      >
        {!info && (infoError
          ? <SecondaryButton onClick={() => setAttempt((n) => n + 1)}>Retry</SecondaryButton>
          : <Spinner size={14} label="Asking the computer" className="text-muted" />)}
      </SettingRow>
    </div>
  )
}
