// "Connect to a Computer": every way to reach another machine, in one place.
// A code or link from its "Connect a Device" pairs with it; one this device
// runs commands on (SSH, WSL) gets Cate installed the first time. A machine
// is remembered once it answered.

import { useEffect, useRef, useState, type RefObject } from 'react'
import { pairErrorMessage, pairMachine } from '@client/machines'
import { errorMessage } from '@kernel/interaction'
import { machineKey, machineLabel, parseSshCommand, type Machine, type MachineSetup, type SshConfigHost } from '@runtime/daemon/contract'
import { COMPACT_DIALOG_WIDTH, ListDialog, ListRow, ListSection, useDialogHints, useListNavigation } from '../../kernel/interaction'
import { useMachineList } from '../../client/machines'
import { clientApp } from '../app'
import { useUIStore, type ConnectComputerRequest } from '../state/uiStore'
import { useInstallProgress } from '../workspace/installProgress'
import { InlinePickerInput } from './InlinePickerInput'
import { MachineSetupView } from './MachineSetupView'

/** The row whose field is open. */
type Field = 'code' | 'ssh' | null

export function ConnectComputerDialog(): JSX.Element | null {
  const request = useUIStore((s) => s.connectComputer)
  return request && <ConnectDialog key={request.code} request={request} />
}

function ConnectDialog({ request }: { request: ConnectComputerRequest }): JSX.Element {
  const { pair, setup } = clientApp()
  const [machine, setMachine] = useState<Machine | null>(null)
  const [field, setField] = useState<Field>(pair && (request.code || request.computer) ? 'code' : null)
  const list = useRef<HTMLDivElement>(null)
  const close = () => useUIStore.getState().closeConnectComputer()
  const leaveField = () => {
    setField(null)
    list.current?.focus()
  }
  return (
    <ListDialog
      onClose={close}
      onEscape={() => { if (machine) setMachine(null); else if (field) leaveField(); else close() }}
      escapeLabel={machine || field ? 'Back' : 'Close'}
      ariaLabel="Connect to a computer"
      width={COMPACT_DIALOG_WIDTH}
      title="Connect to a computer"
      wrapTitle
    >
      {machine && setup
        ? <SetUpMachine key={machineKey(machine)} machine={machine} setup={setup} />
        : <WaysToConnect listRef={list} request={request} field={field} onField={setField} onLeaveField={leaveField} onMachine={setMachine} />}
    </ListDialog>
  )
}

/** What this device can run commands on, besides the machines it knows. */
function useCommandMachines(setup: MachineSetup | undefined): { machine: Machine; label: string; detail: string }[] {
  const { machines } = useMachineList(clientApp().machines)
  const [hosts, setHosts] = useState<SshConfigHost[]>([])
  const [distros, setDistros] = useState<string[]>([])
  useEffect(() => {
    let live = true
    setup?.sshHosts().then((list) => { if (live) setHosts(list) }, () => {})
    setup?.wslDistros().then((list) => { if (live) setDistros(list) }, () => {})
    return () => { live = false }
  }, [setup])
  const known = new Set(machines.map((machine) => machine.key))
  return [
    ...hosts.map(({ alias }) => ({ machine: { kind: 'ssh' as const, target: { destination: alias } }, label: alias, detail: 'SSH config' })),
    ...distros.map((distro) => ({ machine: { kind: 'wsl' as const, distro }, label: distro, detail: 'WSL' })),
  ].filter(({ machine }) => !known.has(machineKey(machine)))
}

function WaysToConnect({ listRef, request, field, onField, onLeaveField, onMachine }: {
  listRef: RefObject<HTMLDivElement>
  request: ConnectComputerRequest
  field: Field
  onField(field: Field): void
  onLeaveField(): void
  onMachine(machine: Machine): void
}): JSX.Element {
  const { pair, setup } = clientApp()
  const found = useCommandMachines(setup)
  const rows = [
    ...(pair ? [{ key: 'code', label: 'Code or link…', detail: 'from Connect a Device on that computer', run: () => onField('code') }] : []),
    ...(setup ? [{ key: 'ssh', label: 'SSH…', detail: 'a computer you can sign in to', run: () => onField('ssh') }] : []),
    ...found.map(({ machine, label, detail }) => ({ key: machineKey(machine), label, detail, run: () => onMachine(machine) })),
  ]
  const nav = useListNavigation({ count: rows.length, isEnabled: (index) => rows[index].key !== field, onPick: (index) => rows[index].run(), pickLabel: 'Connect' })
  useDialogHints(nav.hints)

  return (
    <div ref={listRef} role="listbox" aria-label="Connect to a computer" tabIndex={0} autoFocus onKeyDown={nav.onKeyDown} className="flex max-h-[54vh] min-h-0 flex-col gap-px overflow-y-auto outline-none">
      {rows.map((row, index) => (
        <div key={row.key}>
          {index > 0 && row === rows[rows.length - found.length] && <ListSection>Found on this device</ListSection>}
          {field !== row.key ? <ListRow label={row.label} detail={row.detail} {...nav.rowProps(index)} />
            : field === 'code' ? <CodeField request={request} onCancel={onLeaveField} />
              : <SshField onMachine={onMachine} onCancel={onLeaveField} />}
        </div>
      ))}
    </div>
  )
}

function CodeField({ request, onCancel }: { request: ConnectComputerRequest; onCancel(): void }): JSX.Element {
  const [code, setCode] = useState(request.code ?? '')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const connect = async () => {
    const { machines, pair } = clientApp()
    if (!pair) return
    setBusy(true)
    setError(null)
    try {
      await pairMachine(code, { pair, machines })
      const ui = useUIStore.getState()
      ui.closeConnectComputer()
      // Its workspaces are there now.
      ui.setSidebarHidden(false)
    } catch (err) {
      setError(pairErrorMessage(err))
      setBusy(false)
    }
  }
  return (
    <InlinePickerInput
      label="Pairing code"
      placeholder="Pairing code or link"
      value={code}
      onChange={(next) => { setCode(next); setError(null) }}
      onSubmit={() => void connect()}
      onCancel={onCancel}
      actionLabel="Connect"
      busyLabel="Connecting"
      busy={busy}
      error={error}
      hint={request.computer && `Code from ${request.computer}`}
    />
  )
}

function SshField({ onMachine, onCancel }: { onMachine(machine: Machine): void; onCancel(): void }): JSX.Element {
  const [command, setCommand] = useState('')
  const [error, setError] = useState<string | null>(null)
  const connect = () => {
    const parsed = parseSshCommand(command)
    if (parsed.ok) onMachine({ kind: 'ssh', target: parsed.target })
    else setError(parsed.error)
  }
  return (
    <InlinePickerInput
      label="SSH command"
      placeholder="ssh user@example.com -p 22"
      value={command}
      onChange={(next) => { setCommand(next); setError(null) }}
      onSubmit={connect}
      onCancel={onCancel}
      actionLabel="Connect"
      error={error}
    />
  )
}

/** Reaches the machine and installs Cate there when it is missing; then its
 *  folders show. */
function SetUpMachine({ machine, setup }: { machine: Machine; setup: MachineSetup }): JSX.Element {
  const [error, setError] = useState<string | null>(null)
  const [attempt, setAttempt] = useState(0)
  const install = useInstallProgress(machineKey(machine))

  // Each run owns its check: its cleanup drops what it reports and stops what
  // still runs on the machine (an install can take minutes), so a run
  // cancelled by StrictMode or a close never reaches the dialog.
  useEffect(() => {
    let ignore = false
    setError(null)
    void (async () => {
      try {
        await setup.ensureRuntime(machine)
        if (ignore) return
        const key = await clientApp().machines.addMachine(machine)
        const ui = useUIStore.getState()
        ui.closeConnectComputer()
        ui.openFolderDialog(key)
      } catch (err) {
        if (!ignore) setError(errorMessage(err, 'Could not set up the computer.'))
      }
    })()
    return () => {
      ignore = true
      void setup.cancel(machine).catch(() => {})
    }
  }, [machine, setup, attempt])

  const nav = useListNavigation({ count: error ? 1 : 0, onPick: () => setAttempt((n) => n + 1), numbered: false, pickLabel: 'Try again' })
  useDialogHints(nav.hints)
  return (
    <div onKeyDown={nav.onKeyDown}>
      <MachineSetupView where={machineLabel(machine)} install={install} error={error} actions={['Try again']} rowProps={nav.rowProps} />
    </div>
  )
}
