// Sharing a computer: a compact list dialog about one machine. How devices
// can reach it (its network access), a one-time code (QR for an iPhone and
// typed for another computer, shown under its row), and the devices that have
// connected. Picking wider access, or the code, is the person's consent;
// narrower access asks first, since it cuts devices off (`changeNetwork`).
// Keys from `useListNavigation`.

import { useState } from 'react'
import { Check } from 'lucide-react'
import { Button, ListDialog, ListRow, ListSection, MUTED_TEXT, COMPACT_DIALOG_WIDTH, useDialogHints, useListNavigation } from '../../kernel/interaction'
import { clientUi, errorMessage } from '@kernel/interaction'
import { useMachineSetting } from '../../kernel/settings'
import type { RuntimeNetwork } from '@runtime/daemon/contract'
import { sameNetworkProblemMessage } from '@runtime/pairing/contract'
import type { SameNetworkProblem } from '@runtime/transports/contract'
import { THIS_MACHINE } from '@client/machines'
import { changeNetwork, NETWORK_ACCESS } from '../../runtime/daemon'
import { clientApp } from '../app'
import { WhileConnected } from '../settings/WhileConnected'
import { useUIStore } from '../state/uiStore'
import { DeviceList, PairingCode } from './devices'

// The rows, in order: the access options, then the code.
const CODE_ROW = NETWORK_ACCESS.length

export function ShareComputerDialog(): JSX.Element | null {
  const machine = useUIStore((s) => s.shareComputer)
  if (!machine) return null
  const title = `Share ${machine === THIS_MACHINE ? 'this computer' : clientApp().machines.machine(machine)?.name ?? 'the computer'}`
  return (
    <ListDialog
      key={machine}
      onClose={() => useUIStore.getState().openShareComputer(null)}
      ariaLabel={title}
      width={COMPACT_DIALOG_WIDTH}
      title={title}
      wrapTitle
    >
      <WhileConnected machine={machine}><ShareComputerPanel machine={machine} /></WhileConnected>
    </ListDialog>
  )
}

export function ShareComputerPanel({ machine }: { machine: string }): JSX.Element {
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

  return (
    <div tabIndex={-1} data-autofocus onKeyDown={nav.onKeyDown} className="flex min-h-0 flex-col gap-px overflow-y-auto outline-none">
      <ListSection>Who can connect</ListSection>
      <div className="flex flex-col gap-px" role="radiogroup" aria-label="Who can connect">
        {NETWORK_ACCESS.map((option, index) => {
          const on = network === option.value
          return (
            <ListRow
              key={option.value}
              {...nav.rowProps(index)}
              role="radio"
              aria-checked={on}
              label={option.label}
              detail={option.detail}
              trailing={on && <Check size={13} />}
            />
          )
        })}
      </div>
      {problem && network === 'sameNetwork' && (
        <div role="alert" className="flex items-center justify-between gap-3 px-2 py-1">
          <span className="text-xs text-warning">{sameNetworkProblemMessage(problem)}</span>
          <Button size="sm" variant="primary" onClick={() => choose('cateConnect')}>Use Anywhere</Button>
        </div>
      )}

      <ListSection>Devices</ListSection>
      <ListRow {...nav.rowProps(CODE_ROW)} role="button" aria-expanded={code} label="Pair a device" />
      {code && (
        <PairingCode
          machine={machine}
          onSameNetworkProblem={setProblem}
          onStale={() => setCode(false)}
        />
      )}
      <span className={`px-2.5 pb-1 pt-1 text-[12px] ${MUTED_TEXT}`}>A connected device can open every workspace on {machine === THIS_MACHINE ? 'this' : 'that'} computer and use it as you.</span>

      <DeviceList machine={machine} />
    </div>
  )
}
