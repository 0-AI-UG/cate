// The one question Cate asks before running anything from a workspace it has
// not been trusted with: do you trust it?
//
// There are exactly two answers, as rows. "Trust and open" trusts the
// workspace (for every client, 9.2). "Don't open" leaves it closed. Every exit
// that isn't the trust row means "don't open": Escape and the backdrop decline
// rather than dismiss, the decline row comes first and is active so a stray
// Enter can't grant trust, and the rows have no digits to pick them by.
//
// Renders the head of the trust store's queue: as a modal, or as a card in
// the place of the workspace it is about while that workspace's opening
// surface is on screen (WorkspaceGate claims it with `useTrustInPlace`), so
// the question takes the spot the opening status held.
//
// The session lives in the runtime's data, not the project, so a project
// cannot supply a layout that starts processes (GHSA-8769-jp52-985f). What it
// still controls: its git config and hooks, `.cate/skills.json`, and files
// that shells and agents run when started in it.

import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type KeyboardEvent, type ReactNode } from 'react'
import { DoorClosed, ShieldAlert as ShieldWarning, ShieldCheck } from 'lucide-react'
import { ListRow, MUTED_TEXT, Modal, ModalCard, Spinner, useDialogHints, useListNavigation } from '../../../kernel/interaction'
import { errorMessage } from '@kernel/interaction'
import { trustStore as defaultStore, type TrustPrompt, type TrustStore } from '@client/workspaces'

const TITLE = 'Do you trust this workspace?'
const ICON = <ShieldWarning size={16} className="text-warning" />
const DECLINE = 'Don\'t open'

/** Which workspace asks, which matters at launch when the person didn't
 *  open anything themselves. */
const where = (prompt: TrustPrompt): ReactNode => <span className="font-mono" title={prompt.label}>{prompt.label}</span>

/** Workspaces whose question shows in their place, not as the modal. */
const inPlace = new Map<string, number>()
const listeners = new Set<() => void>()
const subscribeInPlace = (listener: () => void) => {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}
const notifyInPlace = () => { for (const listener of [...listeners]) listener() }

/** While `active`, the question about `workspaceId` shows in its place
 *  (WorkspaceTrustCard) instead of as the modal. A layout effect: the modal
 *  never paints in the frame the card takes over. */
export function useTrustInPlace(workspaceId: string | null, active: boolean): void {
  useLayoutEffect(() => {
    if (!workspaceId || !active) return
    inPlace.set(workspaceId, (inPlace.get(workspaceId) ?? 0) + 1)
    notifyInPlace()
    return () => {
      const left = (inPlace.get(workspaceId) ?? 1) - 1
      if (left > 0) inPlace.set(workspaceId, left)
      else inPlace.delete(workspaceId)
      notifyInPlace()
    }
  }, [workspaceId, active])
}

/** The head question as a modal, unless its workspace shows it in place. */
export function WorkspaceTrustDialog({ store = defaultStore }: { store?: TrustStore }): JSX.Element | null {
  const prompt = useSyncExternalStore(store.subscribe, store.current)
  const shownInPlace = useSyncExternalStore(subscribeInPlace, () => !!prompt && inPlace.has(prompt.workspaceId))
  const answering = useAnswer(store)

  if (!prompt || shownInPlace) return null

  return (
    <Modal
      onClose={() => answering.answer(false)}
      width={420}
      icon={ICON}
      title={TITLE}
      subtitle={where(prompt)}
      showClose={false}
      dismissable={!answering.busy}
      escapeLabel={DECLINE}
      bodyClassName="min-h-0 overflow-auto px-1.5 pb-1.5"
    >
      <TrustQuestion answering={answering} />
    </Modal>
  )
}

/** The question about `workspaceId` as a card in the workspace's place,
 *  while it is the head of the queue. Not a dialog layer: Escape declines
 *  only while focus is in the card, never from elsewhere in the window. */
export function WorkspaceTrustCard({ workspaceId, store = defaultStore }: { workspaceId: string; store?: TrustStore }): JSX.Element | null {
  const prompt = useSyncExternalStore(store.subscribe, store.current)
  const answering = useAnswer(store)
  if (prompt?.workspaceId !== workspaceId) return null
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== 'Escape' || answering.busy) return
    event.preventDefault()
    event.stopPropagation()
    answering.answer(false)
  }
  return (
    <ModalCard className="w-[420px] max-w-[92%]" icon={ICON} title={TITLE} subtitle={where(prompt)} showClose={false} escapeHint={DECLINE} bodyClassName="min-h-0 overflow-auto px-1.5 pb-1.5">
      <div role="group" aria-label={TITLE} onKeyDown={onKeyDown}>
        <TrustQuestion answering={answering} />
      </div>
    </ModalCard>
  )
}

interface Answering {
  busy: boolean
  busyChoice: boolean | null
  error: string | null
  answer(trusted: boolean): void
}

function useAnswer(store: TrustStore): Answering {
  const [busyChoice, setBusyChoice] = useState<boolean | null>(null)
  const [error, setError] = useState<string | null>(null)
  const answer = (trusted: boolean): void => {
    setBusyChoice(trusted)
    setError(null)
    store.answer(trusted).then(
      () => setBusyChoice(null),
      (err: unknown) => {
        setError(errorMessage(err, 'Could not trust this workspace.'))
        setBusyChoice(null)
      },
    )
  }
  return { busy: busyChoice !== null, busyChoice, error, answer }
}

function TrustQuestion({ answering }: { answering: Answering }): JSX.Element {
  const { busy, busyChoice, error, answer } = answering
  const list = useRef<HTMLDivElement>(null)
  /** 0: Don't open; 1: Trust and open. No digits: only a deliberate pick trusts. */
  const nav = useListNavigation({ count: 2, isEnabled: () => !busy, numbered: false, wrap: false, onPick: (index) => answer(index === 1) })
  useDialogHints(nav.hints)
  useEffect(() => { list.current?.focus({ preventScroll: true }) }, [])
  // A failed answer gives the rows back: so does focus.
  useEffect(() => {
    if (!busy && document.activeElement === document.body) list.current?.focus()
  }, [busy])
  return (
    <>
      <p className={`m-0 px-2.5 pb-2 text-[12px] leading-[1.45] ${MUTED_TEXT}`}>
        Trusting lets Cate run terminals, agents and git here and apply its <code className="font-mono">.cate/</code> skills, through which the workspace's files can run code on your machine.
      </p>
      {error && <p role="alert" className="m-0 px-2.5 pb-2 text-[12px] text-danger">{error}</p>}
      <div
        ref={list}
        role="listbox"
        aria-label={TITLE}
        tabIndex={0}
        className="flex flex-col gap-px outline-none"
        onKeyDown={nav.onKeyDown}
      >
        <ListRow
          {...nav.rowProps(0)}
          icon={busyChoice === false ? <Spinner size={14} /> : <DoorClosed size={14} />}
          label={busyChoice === false ? 'Closing' : 'Don\'t open'}
          detail="leaves it closed"
        />
        <ListRow
          {...nav.rowProps(1)}
          icon={busyChoice === true ? <Spinner size={14} /> : <ShieldCheck size={14} />}
          label={busyChoice === true ? 'Opening' : 'Trust and open'}
          detail="remembered for this workspace"
        />
      </div>
    </>
  )
}
