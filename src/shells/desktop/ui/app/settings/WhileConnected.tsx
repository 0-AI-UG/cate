// What needs a machine to answer. Until this client is connected to it, its
// state and what can be done about it show instead.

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

/** Whether the machine is connected, and whether it said its settings: until
 *  then no default is taken for its value. */
export function useMachineAnswers(machine: string): { connected: boolean; known: boolean } {
  const connected = useConnectionState(useMachineConnection(machine)).kind === 'connected'
  return { connected, known: useMachineSettingsKnown(machine) }
}

/** Shows `children` once the machine is connected and said its settings. */
export function WhileConnected({ machine, children }: { machine: string; children: ReactNode }): JSX.Element {
  const { connected, known } = useMachineAnswers(machine)
  if (!connected) return <MachineStatusLine machine={machine} />
  return known ? <>{children}</> : <div className="px-1.5 py-2"><Spinner size={12} label="Loading" /></div>
}
