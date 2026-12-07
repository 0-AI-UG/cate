// The message box, drawn in the app: a question or notice with its buttons as
// rows (keys from `useListNavigation`). `showMessage(request)` resolves with the index of the button
// picked (Escape picks `cancelId`). `MessageDialogHost` is mounted once per
// window and draws the oldest pending message.

import { useEffect, useState } from 'react'
import { MENU_ROW } from './Menu'
import { COMPACT_DIALOG_WIDTH, Modal } from './Modal'
import { useListNavigation } from '../listNavigation'

export interface MessageRequest {
  type?: 'none' | 'info' | 'error' | 'question' | 'warning'
  message: string
  detail?: string
  buttons: string[]
  defaultId?: number
  cancelId?: number
}

interface Pending { request: MessageRequest; resolve(index: number): void }

const queue: Pending[] = []
const listeners = new Set<() => void>()
const notify = () => { for (const l of [...listeners]) l() }

export function showMessage(request: MessageRequest): Promise<number> {
  return new Promise((resolve) => {
    queue.push({ request, resolve })
    notify()
  })
}

export function MessageDialogHost(): JSX.Element | null {
  const [, force] = useState(0)
  useEffect(() => {
    const l = () => force((n) => n + 1)
    listeners.add(l)
    return () => { listeners.delete(l) }
  }, [])
  const pending = queue[0]
  if (!pending) return null
  return <Message key={queue.length + pending.request.message} pending={pending} done={(index) => { queue.shift(); pending.resolve(index); notify() }} />
}

function Message({ pending: { request }, done }: { pending: Pending; done(index: number): void }): JSX.Element {
  const buttons = request.buttons.length > 0 ? request.buttons : ['OK']
  const cancel = request.cancelId ?? buttons.length - 1
  const nav = useListNavigation({ count: buttons.length, initial: request.defaultId ?? 0, onPick: done })
  return (
    <Modal
      title={request.message}
      wrapTitle
      width={COMPACT_DIALOG_WIDTH}
      dismissable={false}
      closeOnEscape
      escapeLabel={buttons[cancel] ?? 'Close'}
      onClose={() => done(cancel)}
      hints={nav.hints}
      showClose={false}
    >
      {request.detail && <p className="m-0 whitespace-pre-wrap break-words px-4 pb-2 text-[12px] leading-[1.45] text-muted">{request.detail}</p>}
      <div role="listbox" aria-label={request.message} tabIndex={0} data-autofocus onKeyDown={nav.onKeyDown} className="flex flex-col gap-0.5 px-1.5 pb-1.5 outline-none">
        {buttons.map((label, index) => (
          <button
            key={label}
            type="button"
            {...nav.rowProps(index)}
            className={`${MENU_ROW} ${index === nav.active ? 'bg-row-selected' : ''}`}
          >
            <span className="flex-1 truncate">{label}</span>
          </button>
        ))}
      </div>
    </Modal>
  )
}
