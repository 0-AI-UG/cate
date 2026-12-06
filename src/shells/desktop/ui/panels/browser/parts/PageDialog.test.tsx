import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import { PageDialog } from './PageDialog'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root

beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
})

const press = (key: string) => act(() => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }))
})

it('asks a confirm as rows: OK selected, the arrows and Enter pick, a digit picks, Escape cancels', () => {
  const onAnswer = vi.fn()
  act(() => root.render(<PageDialog dialog={{ id: '1', type: 'confirm', message: 'Continue workflow?' }} origin="https://app.test" onAnswer={onAnswer} />))
  const dialog = host.querySelector('[role="alertdialog"]')!
  expect(dialog.textContent).toContain('Continue workflow?')
  expect(dialog.textContent).toContain('https://app.test asks')
  expect(dialog.textContent).toContain('Agents can answer too')
  expect([...host.querySelectorAll('[role="option"]')].map((o) => o.getAttribute('aria-selected'))).toEqual(['true', 'false'])
  for (const hint of ['↑↓Navigate', 'EnterSelect', '1–2Pick', 'EscCancel']) expect(dialog.textContent).toContain(hint)
  press('Enter')
  expect(onAnswer).toHaveBeenLastCalledWith(true, undefined)
  press('ArrowDown')
  press('Enter')
  expect(onAnswer).toHaveBeenLastCalledWith(false)
  onAnswer.mockClear()
  press('2')
  expect(onAnswer).toHaveBeenLastCalledWith(false)
  onAnswer.mockClear()
  press('Escape')
  expect(onAnswer).toHaveBeenLastCalledWith(false)
})

it('answers a prompt with what was typed in its field', () => {
  const onAnswer = vi.fn()
  act(() => root.render(<PageDialog dialog={{ id: '2', type: 'prompt', message: 'Name?', defaultPrompt: 'release-ready' }} origin="https://app.test" onAnswer={onAnswer} />))
  const field = host.querySelector('input[aria-label="Answer"]') as HTMLInputElement
  // Focus is on the answers, numbered; the default text is selected for the first key typed to replace.
  expect(document.activeElement).toBe(host.querySelector('[role="listbox"]'))
  expect(field.value).toBe('release-ready')
  expect(field.selectionStart).toBe(0)
  expect(field.selectionEnd).toBe('release-ready'.length)
  expect(host.textContent).toContain('1–2Pick')
  press('x')
  expect(document.activeElement).toBe(field)
  press('Enter')
  expect(onAnswer).toHaveBeenLastCalledWith(true, 'release-ready')
  // ↓ from the field moves to Cancel, which Enter then picks.
  press('ArrowDown')
  press('Enter')
  expect(onAnswer).toHaveBeenLastCalledWith(false)
})

it('shows a long message under an "origin says" title, and an alert has one OK row', () => {
  const message = 'A long message\nover two lines'
  act(() => root.render(<PageDialog dialog={{ id: '3', type: 'alert', message }} origin="https://app.test" onAnswer={() => {}} />))
  expect(host.textContent).toContain('https://app.test says')
  expect(host.querySelector('p')?.textContent).toBe(message)
  expect([...host.querySelectorAll('[role="option"]')].map((o) => o.textContent)).toEqual(['OK'])
  // One answer: nothing to move to and no digit.
  expect(host.textContent).not.toContain('Navigate')
  expect(host.textContent).not.toContain('Pick')
})
