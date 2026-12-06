// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest'
import { isTextEntry, isTextEntryFocused } from './textEntry'

const input = (type: string) => Object.assign(document.createElement('input'), { type })

afterEach(() => { document.body.innerHTML = '' })

describe('isTextEntry', () => {
  it('takes text-like inputs, textareas and selects', () => {
    for (const type of ['text', 'search', 'email', 'password', 'number', 'url', 'tel', 'date']) expect(isTextEntry(input(type))).toBe(true)
    expect(isTextEntry(document.createElement('textarea'))).toBe(true)
    expect(isTextEntry(document.createElement('select'))).toBe(true)
  })

  it('leaves buttons, checkboxes and other non-text inputs out', () => {
    for (const type of ['checkbox', 'radio', 'button', 'submit', 'range', 'file', 'color']) expect(isTextEntry(input(type))).toBe(false)
    expect(isTextEntry(document.createElement('button'))).toBe(false)
    expect(isTextEntry(document.createElement('div'))).toBe(false)
    expect(isTextEntry(null)).toBe(false)
    expect(isTextEntry(window)).toBe(false)
  })

  it('takes editable content', () => {
    // jsdom does not compute isContentEditable; the browser does.
    const div = document.createElement('div')
    Object.defineProperty(div, 'isContentEditable', { value: true })
    expect(isTextEntry(div)).toBe(true)
  })

  it('reads the focused element', () => {
    const field = document.body.appendChild(input('text'))
    const box = document.body.appendChild(input('checkbox'))
    field.focus()
    expect(isTextEntryFocused()).toBe(true)
    box.focus()
    expect(isTextEntryFocused()).toBe(false)
  })
})
