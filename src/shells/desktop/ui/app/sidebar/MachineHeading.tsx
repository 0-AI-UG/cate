// A machine in the sidebar, shown once this device knows several: its name,
// its connection state in a word or two, and its menu.

import { useState, useSyncExternalStore } from 'react'
import type { ClientMachine } from '@client/machines'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { clientUi, errorMessage } from '@kernel/interaction'
import { MoreButton, showContextMenu, Spinner, Tooltip } from '../../kernel/interaction'
import { useConnectionState } from '../../client/connections'
import { clientApp } from '../app'
import { useUIStore } from '../state/uiStore'
import { connectionActions, useMachineStatus } from './connectionStatus'
import { SidebarGroupHeader } from './SidebarGroupHeader'

async function forgetMachine(machine: ClientMachine): Promise<void> {
  const again = machine.kind === 'paired' ? ' Connecting to it again needs a new code from it.' : ''
  if (!await clientUi().confirm(`Forget ${machine.name}? Its workspaces stay on it.${again}`)) return
  try {
    await clientApp().machines.forgetMachine(machine.key)
  } catch (err) {
    clientUi().showError(errorMessage(err, `Could not forget ${machine.name}`))
  }
}

/** The connection to a machine, if this client has one. */
export function useMachineConnection(machine: string) {
  const { connections } = clientApp()
  return useSyncExternalStore(connections.subscribe, () => connections.machine(machine))
}

export function MachineHeading({ machine, sectionId, collapsed }: { machine: ClientMachine; sectionId: string; collapsed: boolean }): JSX.Element {
  const connection = useMachineConnection(machine.key)
  const state = useConnectionState(connection)
  const status = useMachineStatus(connection)
  const [menuOpen, setMenuOpen] = useState(false)

  const openMenu = async (anchor?: MenuAnchor) => {
    const ui = useUIStore.getState()
    const { machines } = clientApp()
    const connected = state.kind === 'connected'
    const remedies = connectionActions(connection, state).filter((action) => action.label !== 'Try again')
    setMenuOpen(true)
    const id = await showContextMenu([
      ...remedies.map((action) => ({ id: action.label, label: action.label })),
      { id: 'connectDevice', label: 'Connect a Device…', enabled: connected },
      { id: 'settings', label: 'Settings…' },
      { id: 'reconnect', label: 'Reconnect', enabled: !connected && state.kind !== 'connecting' },
      ...(machine.kind === 'this' ? [] : [{ type: 'separator' as const }, { id: 'forget', label: 'Forget…' }]),
    ], { anchor })
    setMenuOpen(false)
    if (id === 'connectDevice') ui.openConnectDevice(machine.key)
    else if (id === 'settings') ui.openSettings('availability', machine.key)
    else if (id === 'reconnect') machines.connect(machine.key)
    else if (id === 'forget') await forgetMachine(machine)
    else remedies.find((action) => action.label === id)?.run()
  }

  return (
    <div
      data-machine={machine.key}
      className="group flex items-center gap-1.5 pl-3 pr-3 pt-4 pb-1 text-xs text-muted"
      onContextMenu={(e) => { e.preventDefault(); e.stopPropagation(); void openMenu() }}
    >
      <SidebarGroupHeader id={sectionId} collapsed={collapsed} className="min-w-0 flex-1 gap-1.5 text-xs text-muted">
        <span className="truncate">{machine.name}</span>
      </SidebarGroupHeader>
      {status && (
        <Tooltip label={status.detail ?? status.label}>
          <span role="status" data-machine-status className="flex shrink-0 items-center gap-1.5">
            {status.busy && <Spinner size={11} />}
            {status.label}
          </span>
        </Tooltip>
      )}
      <MoreButton
        label={`Actions for ${machine.name}`}
        open={menuOpen}
        onOpen={(anchor) => void openMenu(anchor)}
        className={`flex h-5 w-5 flex-shrink-0 items-center justify-center text-secondary transition-opacity hover:text-primary focus:outline-none focus-visible:opacity-100 hover:!opacity-100 ${menuOpen ? 'opacity-100' : 'opacity-0 group-hover:opacity-80'}`}
      />
    </div>
  )
}
