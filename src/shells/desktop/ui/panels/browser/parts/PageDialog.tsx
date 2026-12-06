// A page's JavaScript dialog (`alert`, `confirm`, `prompt`), shown over the
// page it belongs to. The page waits until it is answered here or by an
// agent (`cate browser dialog`).

import { useEffect, useRef, useState } from 'react'
import { Check, Globe, TextCursorInput, X } from 'lucide-react'
import type { BrowserDialog } from '@services/browser/contract'
import { BACKDROP, DIALOG_TOP, ListField, ListRow, MUTED_TEXT, ModalCard, useListNavigation } from '../../../kernel/interaction'

interface PageDialogProps {
  dialog: BrowserDialog & { id: string }
  origin: string
  onAnswer(accept: boolean, text?: string): void
}

/** A message short enough to be the dialog's title. */
const isShort = (message: string) => message.length > 0 && message.length <= 80 && !message.includes('\n')

export function PageDialog({ dialog, origin, onAnswer }: PageDialogProps): JSX.Element {
  const [text, setText] = useState(dialog.defaultPrompt ?? '')
  const input = useRef<HTMLInputElement | null>(null)
  const list = useRef<HTMLDivElement | null>(null)
  const accept = () => onAnswer(true, dialog.type === 'prompt' ? text : undefined)
  const answers = dialog.type === 'alert' ? 1 : 2
  /** 0: OK; 1: Cancel. Focus stays on the answers (their digits work) and
   *  typing goes to the prompt's field, its default text selected so the
   *  first key replaces it; Enter there picks the active answer (OK unless moved). */
  const nav = useListNavigation({ count: answers, onPick: (index) => index === 0 ? accept() : onAnswer(false), typeInto: input })
  const { setActive } = nav
  useEffect(() => {
    setText(dialog.defaultPrompt ?? '')
    setActive(0)
    list.current?.focus()
  }, [dialog.id, dialog.defaultPrompt, setActive])
  useEffect(() => { input.current?.select() }, [dialog.id, dialog.defaultPrompt])
  const site = origin || 'This page'
  const short = isShort(dialog.message)

  return (
    <div className={`absolute inset-0 z-40 flex items-start justify-center ${DIALOG_TOP} ${BACKDROP}`} data-browser-dialog>
      <div
        role="alertdialog"
        aria-label={`${site} says`}
        className="flex w-96 max-w-[calc(100%-2rem)] flex-col"
        onKeyDown={(event) => {
          if (event.key === 'Escape') { event.preventDefault(); onAnswer(false); return }
          nav.onKeyDown(event)
        }}
      >
        <ModalCard
          icon={<Globe size={16} />}
          title={short ? dialog.message : `${site} says`}
          subtitle={`${site} asks`}
          showClose={false}
          bodyClassName="min-h-0 flex-1 overflow-auto px-1.5 pb-1.5 pt-0.5"
          hints={[...nav.hints, { keys: ['Esc'], label: 'Cancel' }]}
          footer="Agents can answer too"
        >
          {!short && dialog.message && <p className={`m-0 max-h-60 overflow-auto whitespace-pre-wrap break-words px-2.5 pb-2 text-[12px] leading-[1.45] ${MUTED_TEXT}`}>{dialog.message}</p>}
          <div ref={list} role="listbox" aria-label="Answers" tabIndex={-1} className="flex flex-col gap-px outline-none">
            {dialog.type === 'prompt' && (
              <ListField
                ref={input}
                {...nav.fieldProps}
                icon={<TextCursorInput size={14} />}
                aria-label="Answer"
                value={text}
                onChange={(event) => setText(event.target.value)}
              />
            )}
            <ListRow icon={<Check size={14} />} label="OK" {...nav.rowProps(0)} />
            {answers > 1 && <ListRow icon={<X size={14} />} label="Cancel" {...nav.rowProps(1)} />}
          </div>
        </ModalCard>
      </div>
    </div>
  )
}
