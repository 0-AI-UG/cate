// The part of a settings page that belongs to a machine: its rows, under the
// machine's name once this device knows several. A machine this client is not
// connected to has none to show.

import type { ReactNode } from 'react'
import { SecondaryButton } from '../../kernel/interaction'
import { useMachineList } from '../../client/machines'
import { useConnectionState } from '../../client/connections'
import { clientApp } from '../app'
import { useMachineStatus } from '../sidebar/connectionStatus'
import { useMachineConnection } from '../sidebar/MachineHeading'

export function ComputerSettings({ machine, children }: { machine: string; children: ReactNode }): JSX.Element {
  const list = clientApp().machines
  const { machines } = useMachineList(list)
  const connection = useMachineConnection(machine)
  const connected = useConnectionState(connection).kind === 'connected'
  const status = useMachineStatus(connection)
  const name = machines.find((known) => known.key === machine)?.name ?? 'The computer'
  return (
    <div data-computer={machine} className="group/computer flex flex-col gap-1">
      {machines.length > 1 && (
        <h3 className={`mt-2 px-1.5 text-xs text-muted ${connected ? 'hidden group-has-[[data-srow]]/computer:block' : ''}`}>On {name}</h3>
      )}
      {connected ? children : (
        <div className="flex items-center justify-between gap-4 px-1.5 py-2">
          <p role="status" className="text-xs text-muted">{status?.busy ? `Connecting to ${name}` : `${name} is not connected.${status?.detail ? ` ${status.detail}` : ''}`}</p>
          {!status?.busy && <SecondaryButton onClick={() => { list.connect(machine) }}>Connect</SecondaryButton>}
        </div>
      )}
    </div>
  )
}
