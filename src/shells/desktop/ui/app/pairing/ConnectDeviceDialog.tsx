// "Connect a Device": a compact list dialog about one machine. How devices
// can reach it (its network access), a one-time code (QR for an iPhone and
// typed for another computer, shown under its row), and the devices that have
// connected. Picking wider access, or the code, is the person's consent;
// narrower access asks first, since it cuts devices off (`changeNetwork`).
// Keys from `useListNavigation`.

import { useState } from 'react'
import { Check } from 'lucide-react'
import { Button, ListDialog, COMPACT_DIALOG_WIDTH, useDialogHints, useListNavigation } from '../../kernel/interaction'
import { clientUi, errorMessage } from '@kernel/interaction'
import { useMachineSetting } from '../../kernel/settings'
import type { RuntimeNetwork } from '@runtime/daemon/contract'
import { sameNetworkProblemMessage } from '@runtime/pairing/contract'
import type { SameNetworkProblem } from '@runtime/transports/contract'
import { THIS_MACHINE } from '@client/machines'
import { changeNetwork, NETWORK_ACCESS } from '../../runtime/daemon'
import { clientApp } from '../app'
import { WhileConnected } from '../settings/ComputerSettings'
import { useUIStore } from '../state/uiStore'
import { DeviceList, PairingCode } from './DevicesPage'

// The rows, in order: the access options, then the code.
const CODE_ROW = NETWORK_ACCESS.length

export function ConnectDeviceDialog(): JSX.Element | null {
  const machine = useUIStore((s) => s.connectDevice)
  if (!machine) return null
  const name = machine === THIS_MACHINE ? undefined : clientApp().machines.machine(machine)?.name
  return (
    <ListDialog
      key={machine}
      onClose={() => useUIStore.getState().openConnectDevice(null)}
      ariaLabel="Connect a device"
      width={COMPACT_DIALOG_WIDTH}
      title="Connect a device"
      subtitle={name && `to ${name}`}
      wrapTitle
    >
      <WhileConnected machine={machine}><ConnectDevicePanel machine={machine} /></WhileConnected>
    </ListDialog>
  )
}

const ROW_CLASS = 'flex min-h-7 w-full items-center gap-2.5 rounded-md px-2 py-1 text-left text-[13px] text-primary transition-colors'
const SECTION_CLASS = 'px-2 pb-0.5 pt-1.5 text-[11px] text-muted'

export function ConnectDevicePanel({ machine }: { machine: string }): JSX.Element {
  const network = useMachineSetting(machine, 'runtimeNetwork')
  const [code, setCode] = useState(false)
  // From the shown code: devices could not reach the machine on its network.
  const [problem, setProblem] = useState<SameNetworkProblem | null>(null)

  const choose = (value: RuntimeNetwork) => {
    if (value === network) return
    changeNetwork(machine, network, value).catch((err: unknown) => clientUi().showError(errorMessage(err, 'Could not change the network access.')))
  }
  const run = (index: number) => {
    if (index === CODE_ROW) setCode((shown) => !shown)
    else choose(NETWORK_ACCESS[index].value)
  }
  const nav = useListNavigation({
    count: NETWORK_ACCESS.length + 1,
    onPick: run,
    initial: NETWORK_ACCESS.findIndex((option) => option.value === network),
  })
  useDialogHints(nav.hints)

  const rowState = (index: number, on: boolean) => `${index === nav.active || on ? 'bg-row-selected' : ''} hover:bg-row-selected`

  return (
    <div tabIndex={-1} data-autofocus onKeyDown={nav.onKeyDown} className="flex min-h-0 flex-col gap-px overflow-y-auto outline-none">
      <span className={SECTION_CLASS} id="network-access">Network access</span>
      <div className="flex flex-col gap-px" role="radiogroup" aria-labelledby="network-access">
        {NETWORK_ACCESS.map((option, index) => {
          const on = network === option.value
          return (
            <button
              key={option.value}
              type="button"
              {...nav.rowProps(index)}
              role="radio"
              aria-checked={on}
              className={`${ROW_CLASS} ${rowState(index, false)}`}
            >
              <span className="min-w-0 flex-1 truncate">{option.label}</span>
              {option.detail && <span className="shrink-0 text-[12px] text-muted">{option.detail}</span>}
              <span className="flex w-3.5 shrink-0 justify-center text-muted">{on && <Check size={13} />}</span>
            </button>
          )
        })}
      </div>
      {problem && network === 'sameNetwork' && (
        <div role="alert" className="flex items-center justify-between gap-3 px-2 py-1">
          <span className="text-xs text-warning">{sameNetworkProblemMessage(problem)}</span>
          <Button size="sm" variant="primary" onClick={() => choose('cateConnect')}>Use Anywhere</Button>
        </div>
      )}

      <button
        type="button"
        {...nav.rowProps(CODE_ROW)}
        role={undefined}
        aria-expanded={code}
        className={`${ROW_CLASS} mt-1 ${rowState(CODE_ROW, code)}`}
      >
        <span className="min-w-0 flex-1 truncate">Show a code</span>
      </button>
      {code && (
        <PairingCode
          machine={machine}
          onSameNetworkProblem={setProblem}
          onStale={() => setCode(false)}
        />
      )}
      <span className="px-2 pb-1 pt-1 text-[11px] text-muted">A connected device can open every workspace on {machine === THIS_MACHINE ? 'this' : 'that'} computer and use it as you.</span>

      <DeviceList machine={machine} />
    </div>
  )
}
