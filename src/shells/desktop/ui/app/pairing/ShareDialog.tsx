// "Share": a compact list dialog (the workspace actions' shell). Who can join
// (the workspace's network access), an invite (one one-time code, QR for an
// iPhone and typed for another computer, shown under its row), and the
// devices that have access. Picking wider access, or an invite, is the person's
// consent; narrower access asks first, since it cuts devices off
// (`changeNetwork`). Keys from `useListNavigation`.

import { useState } from 'react'
import { Check, UserPlus } from 'lucide-react'
import { Button, ListDialog, useDialogHints, useListNavigation } from '../../kernel/interaction'
import { clientUi, errorMessage } from '@kernel/interaction'
import { useWorkspaceSetting } from '../../kernel/settings'
import type { RuntimeNetwork } from '@runtime/daemon/contract'
import { sameNetworkProblemMessage } from '@runtime/pairing/contract'
import type { SameNetworkProblem } from '@runtime/transports/contract'
import { useOtherClients } from '../../client/document'
import { changeNetwork } from '../../runtime/daemon'
import { clientApp } from '../app'
import { useUIStore } from '../state/uiStore'
import { PairingCode, WorkspaceDevices } from './DevicesPage'

const ACCESS: { value: RuntimeNetwork; label: string; detail: string }[] = [
  { value: 'off', label: 'Host computer only', detail: 'nobody else' },
  { value: 'sameNetwork', label: 'Nearby', detail: 'same network' },
  { value: 'cateConnect', label: 'Anywhere', detail: 'any network' },
]

// The rows, in order: the access options, then the invite.
const INVITE_ROW = ACCESS.length

export function ShareDialog(): JSX.Element | null {
  const workspaceId = useUIStore((s) => s.shareWorkspaceId)
  if (!workspaceId) return null
  return <OpenShareDialog key={workspaceId} workspaceId={workspaceId} />
}

function OpenShareDialog({ workspaceId }: { workspaceId: string }): JSX.Element {
  const close = () => useUIStore.getState().openShare(null)
  const name = clientApp().workspaces.get(workspaceId)?.name ?? 'workspace'
  const others = useOtherClients(workspaceId)
  return (
    <ListDialog
      onClose={close}
      ariaLabel={`Share ${name}`}
      width={420}
      title={`Share "${name}"`}
      subtitle={others.length > 0 ? `${others.length} here now` : undefined}
    >
      <SharePanel workspaceId={workspaceId} />
    </ListDialog>
  )
}

const ROW_CLASS = 'flex min-h-7 w-full items-center gap-2.5 rounded-md px-2 py-1 text-left text-[13px] text-primary transition-colors'
const SECTION_CLASS = 'px-2 pb-0.5 pt-1.5 text-[11px] text-muted'

export function SharePanel({ workspaceId }: { workspaceId: string }): JSX.Element {
  const network = useWorkspaceSetting(workspaceId, 'runtimeNetwork')
  const [invite, setInvite] = useState(false)
  // From the shown code: devices could not reach this machine on its network.
  const [problem, setProblem] = useState<SameNetworkProblem | null>(null)

  const choose = (value: RuntimeNetwork) => {
    if (value === network) return
    changeNetwork(workspaceId, network, value).catch((err: unknown) => clientUi().showError(errorMessage(err, 'Could not change who can join.')))
  }
  const run = (index: number) => {
    if (index === INVITE_ROW) setInvite((shown) => !shown)
    else choose(ACCESS[index].value)
  }
  const nav = useListNavigation({
    count: ACCESS.length + 1,
    onPick: run,
    initial: ACCESS.findIndex((option) => option.value === network),
  })
  useDialogHints(nav.hints)

  const rowState = (index: number, on: boolean) => `${index === nav.active || on ? 'bg-row-selected' : ''} hover:bg-row-selected`

  return (
    <div tabIndex={-1} data-autofocus onKeyDown={nav.onKeyDown} className="flex min-h-0 flex-col gap-px overflow-y-auto outline-none">
      <span className={SECTION_CLASS} id="share-access">Who can join</span>
      <div className="flex flex-col gap-px" role="radiogroup" aria-labelledby="share-access">
        {ACCESS.map((option, index) => {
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
              <span className="flex w-3.5 shrink-0 justify-center">{on && <Check size={13} />}</span>
              <span className="min-w-0 flex-1 truncate">{option.label}</span>
              <span className="shrink-0 text-[12px] text-muted">{option.detail}</span>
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
        {...nav.rowProps(INVITE_ROW)}
        role={undefined}
        aria-expanded={invite}
        className={`${ROW_CLASS} mt-1 ${rowState(INVITE_ROW, invite)}`}
      >
        <UserPlus size={14} className="shrink-0 text-muted" />
        <span className="min-w-0 flex-1 truncate">Invite a device</span>
        <span className="shrink-0 text-[12px] text-muted">iPhone or computer</span>
      </button>
      {invite && (
        <PairingCode
          workspaceId={workspaceId}
          onSameNetworkProblem={setProblem}
          onStale={() => setInvite(false)}
        />
      )}
      <span className="px-2 pb-1 pt-1 text-[11px] text-muted">Devices you invite can run commands and read files as you.</span>

      <WorkspaceDevices workspaceId={workspaceId} />
    </div>
  )
}
