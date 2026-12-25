// A page's JavaScript dialog (`alert`, `confirm`, `prompt`), shown over the
// page it belongs to. The page waits until it is answered here or by an
// agent (`cate browser dialog`).

import { useEffect, useRef, useState } from 'react'
import type { BrowserDialog } from '@services/browser/contract'
import { DialogPlace, ListField, ListRow, MUTED_TEXT, PlaceDialog, useListNavigation } from '../../../kernel/interaction'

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
    <DialogPlace className="z-40" data-browser-dialog>
      <PlaceDialog
        role="alertdialog"
        label={`${site} says`}
        title={short ? dialog.message : `${site} says`}
        subtitle={short ? site : undefined}
        hints={nav.hints}
        onKeyDown={nav.onKeyDown}
        onEscape={() => onAnswer(false)}
        escapeLabel="Cancel"
      >
        {!short && dialog.message && <p className={`m-0 max-h-60 overflow-auto whitespace-pre-wrap break-words px-2.5 pb-2 text-[12px] leading-[1.45] ${MUTED_TEXT}`}>{dialog.message}</p>}
        <div ref={list} role="listbox" aria-label="Answers" tabIndex={-1} className="flex flex-col gap-px outline-none">
          {dialog.type === 'prompt' && (
            <ListField
              ref={input}
              {...nav.fieldProps}
              aria-label="Answer"
              value={text}
              onChange={(event) => setText(event.target.value)}
            />
          )}
          <ListRow label="OK" {...nav.rowProps(0)} />
          {answers > 1 && <ListRow label="Cancel" {...nav.rowProps(1)} />}
        </div>
      </PlaceDialog>
    </DialogPlace>
  )
}
