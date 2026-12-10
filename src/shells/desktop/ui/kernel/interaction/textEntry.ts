// Whether an element takes typed keys as text: a text-like input, a textarea,
// a select (type-ahead) or editable content. Every key handler that must
// leave typing alone (shortcuts, menu numbers, chooser letters, hover menus
// kept open while typing, arrow keys in dialogs) asks here.

/** Input types that take no typed text. */
const NON_TEXT_INPUT_TYPES = new Set(['button', 'checkbox', 'color', 'file', 'hidden', 'image', 'radio', 'range', 'reset', 'submit'])

export function isTextEntry(target: EventTarget | null | undefined): boolean {
  const el = target as HTMLElement | null | undefined
  if (!el || typeof el.tagName !== 'string') return false
  if (el.isContentEditable) return true
  switch (el.tagName) {
    case 'TEXTAREA':
    case 'SELECT':
      return true
    case 'INPUT':
      return !NON_TEXT_INPUT_TYPES.has((el as HTMLInputElement).type)
    default:
      return false
  }
}

/** The focused element of `doc` takes typed keys as text. */
export function isTextEntryFocused(doc: Document = document): boolean {
  return isTextEntry(doc.activeElement)
}
