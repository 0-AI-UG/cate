// What ssh asks while it signs in to a machine (a password, a passphrase, a
// one-time code), in ssh's own words. Prompts queue: one at a time; one
// main withdraws (ssh stopped waiting) leaves the queue, and what was typed
// into it goes with it.

import { useEffect, useState } from 'react'
import { KeyRound, LockKeyhole } from 'lucide-react'
import { ListField, Modal } from '../../kernel/interaction'
import { useDesktopPort, type MachinePrompt } from '../desktop'

export function MachinePromptDialog(): JSX.Element | null {
  const port = useDesktopPort()
  const [queue, setQueue] = useState<MachinePrompt[]>([])

  useEffect(() => {
    if (!port) return
    const offPrompt = port.onMachinePrompt((prompt) => setQueue((q) => [...q, prompt]))
    const offCancel = port.onMachinePromptCancel((id) => setQueue((q) => q.filter((p) => p.id !== id)))
    return () => { offPrompt(); offCancel() }
  }, [port])

  const current = queue[0]
  if (!current || !port) return null
  const reply = (value: string | null) => {
    port.answerMachinePrompt(current.id, value)
    setQueue((q) => q.slice(1))
  }

  return <PromptDialog key={current.id} prompt={current} reply={reply} />
}

/** One prompt; keyed by its id, so its answer never outlives it. */
function PromptDialog({ prompt: current, reply }: { prompt: MachinePrompt; reply: (value: string | null) => void }): JSX.Element {
  const [answer, setAnswer] = useState('')
  return (
    <Modal
      onClose={() => reply(null)}
      width={400}
      hints={[{ keys: ['Enter'], label: 'Continue' }]}
      escapeLabel="Cancel"
      icon={<KeyRound size={16} />}
      title={current.machine ? `Sign in to ${current.machine}` : 'Sign in'}
      subtitle={<span title={current.prompt.trim() || undefined}>{current.prompt.trim() || 'Password:'}</span>}
      showClose={false}
      bodyClassName="px-1.5 pb-1.5 pt-1"
    >
      <form
        onSubmit={(e) => {
          e.preventDefault()
          reply(answer)
        }}
      >
        <ListField autoFocus type="password" aria-label="Answer" icon={<LockKeyhole size={14} />} value={answer} onChange={(e) => setAnswer(e.target.value)} />
      </form>
    </Modal>
  )
}
