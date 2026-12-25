// What needs a machine to answer: the part of a settings page that belongs to
// it, under its name once this device knows several, and other content about
// one machine. Until this client is connected to it, its state and what can be
// done about it show instead.

import type { ReactNode } from 'react'
import { SecondaryButton, Spinner } from '../../kernel/interaction'
import { useMachineSettingsKnown } from '../../kernel/settings'
import { useMachineList } from '../../client/machines'
import { useConnectionState } from '../../client/connections'
import { clientApp } from '../app'
import { machineActions, useMachineStatus } from '../sidebar/connectionStatus'
import { useMachineConnection } from '../sidebar/MachineHeading'

/** A machine's state in a line with the actions its menu offers; nothing while
 *  it is connected. */
export function MachineStatusLine({ machine }: { machine: string }): JSX.Element | null {
  const name = useMachineList(clientApp().machines).machines.find((known) => known.key === machine)?.name ?? 'The computer'
  const connection = useMachineConnection(machine)
  const state = useConnectionState(connection)
  const status = useMachineStatus(connection)
  if (state.kind === 'connected') return null
  return (
    <div className="flex items-center justify-between gap-4 px-1.5 py-2">
      <p role="status" className="text-xs text-muted">{status?.busy ? 'Connecting' : `${name} is not connected.${status?.detail ? ` ${status.detail}` : ''}`}</p>
      {!status?.busy && (
        <div className="flex shrink-0 gap-2">
          {machineActions(machine, connection, state).map(({ label, run }) => <SecondaryButton key={label} onClick={run}>{label}</SecondaryButton>)}
        </div>
      )}
    </div>
  )
}

/** Shows `children` once the machine is connected and said its settings, so
 *  no default is ever taken for its value. */
export function WhileConnected({ machine, children }: { machine: string; children: ReactNode }): JSX.Element {
  const connected = useConnectionState(useMachineConnection(machine)).kind === 'connected'
  const known = useMachineSettingsKnown(machine)
  if (!connected) return <MachineStatusLine machine={machine} />
  return known ? <>{children}</> : <div className="px-1.5 py-2"><Spinner size={12} label="Loading" /></div>
}

export function ComputerSettings({ machine, children }: { machine: string; children: ReactNode }): JSX.Element {
  const { machines } = useMachineList(clientApp().machines)
  const connected = useConnectionState(useMachineConnection(machine)).kind === 'connected'
  const name = machines.find((known) => known.key === machine)?.name ?? 'The computer'
  return (
    <div data-computer={machine} className="group/computer flex flex-col gap-1">
      {machines.length > 1 && (
        <h3 className={`mt-2 px-1.5 text-xs text-muted ${connected ? 'hidden group-has-[[data-srow]]/computer:block' : ''}`}>On {name}</h3>
      )}
      <WhileConnected machine={machine}>{children}</WhileConnected>
    </div>
  )
}
