import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createTrustStore, type TrustApi } from '@client/workspaces'
import { WorkspaceTrustCard, WorkspaceTrustDialog, useTrustInPlace } from './TrustQuestion'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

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

function setup() {
  const setTrust = vi.fn(async () => ({ trusted: true, decidedAt: null }))
  const api = { getTrust: async () => ({ trusted: false, decidedAt: null }), setTrust } as unknown as TrustApi
  const store = createTrustStore(() => api)
  act(() => root.render(<WorkspaceTrustDialog store={store} />))
  return { store, setTrust }
}

/** A row by its label (its detail follows in the text). */
const button = (text: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent?.startsWith(text)) as HTMLButtonElement

describe('WorkspaceTrustDialog', () => {
  it('renders nothing without a question', () => {
    setup()
    expect(document.body.textContent).not.toContain('Do you trust this workspace?')
  })

  it('shows the asking workspace and trusts it on the primary button', async () => {
    const { store, setTrust } = setup()
    let gate!: Promise<boolean>
    await act(async () => { gate = store.ensureTrusted('ws', '/Users/me/repo') })
    const dialog = document.querySelector('[aria-modal="true"]')!
    expect(dialog.textContent).toContain('/Users/me/repo')
    expect(dialog.textContent).toContain('Trust lets this workspace run code on its host.')
    expect(dialog.querySelector('svg')).toBeNull()
    // The safe answer is active: a stray Enter declines.
    expect(document.activeElement?.getAttribute('role')).toBe('listbox')
    expect(button('Don\'t open').getAttribute('aria-selected')).toBe('true')
    await act(async () => { button('Trust and open').click() })
    await expect(gate).resolves.toBe(true)
    expect(setTrust).toHaveBeenCalledWith({ trusted: true })
    expect(document.body.textContent).not.toContain('Do you trust this workspace?')
  })

  it('leaves the question to the card of a workspace that shows it in place', async () => {
    const api = { getTrust: async () => ({ trusted: false, decidedAt: null }), setTrust: vi.fn() } as unknown as TrustApi
    const store = createTrustStore(() => api)
    function Place({ id }: { id: string }) { useTrustInPlace(id, true); return <WorkspaceTrustCard workspaceId={id} store={store} /> }
    act(() => root.render(<><WorkspaceTrustDialog store={store} /><Place id="ws" /></>))
    await act(async () => { void store.ensureTrusted('ws', '/repo') })
    expect(host.textContent).toContain('/repo')
    expect(host.querySelector('svg')).toBeNull()
    expect(document.querySelector('[aria-modal="true"]')).toBeNull()
    await act(async () => { void store.ensureTrusted('other', '/other') })
    await act(async () => { await store.answer(false) })
    expect(document.querySelector('[aria-modal="true"]')?.textContent).toContain('/other')
  })

  it('shows why trusting failed and lets the person retry', async () => {
    const { store, setTrust } = setup()
    setTrust.mockRejectedValueOnce(new Error('The runtime did not answer'))
    let gate!: Promise<boolean>
    await act(async () => { gate = store.ensureTrusted('ws', '/repo') })
    await act(async () => { button('Trust and open').click() })
    expect(document.querySelector('[role="alert"]')?.textContent).toBe('The runtime did not answer')
    expect(document.body.textContent).toContain('Do you trust this workspace?')
    await act(async () => { button('Trust and open').click() })
    await expect(gate).resolves.toBe(true)
    expect(setTrust).toHaveBeenCalledTimes(2)
  })

  it('moves between the answers with the arrows and has no digits that could grant trust', async () => {
    const { store, setTrust } = setup()
    await act(async () => { void store.ensureTrusted('ws', '/repo') })
    expect(document.querySelector('[data-menu-item]')).toBeNull()
    await act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: '2', bubbles: true })) })
    expect(setTrust).not.toHaveBeenCalled()
    expect(document.body.textContent).not.toContain('Pick')
    const key = (k: string) => act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true })) })
    // ↑ on the safe row stays there: the list does not wrap round to trust.
    await key('ArrowUp')
    expect(button('Don\'t open').getAttribute('aria-selected')).toBe('true')
    await key('ArrowDown')
    expect(button('Trust and open').getAttribute('aria-selected')).toBe('true')
    await key('ArrowUp')
    expect(button('Don\'t open').getAttribute('aria-selected')).toBe('true')
    await key('Enter')
    expect(setTrust).not.toHaveBeenCalled()
  })

  it('declines on Escape, in the dialog and in the card drawn in place', async () => {
    const { store, setTrust } = setup()
    let gate!: Promise<boolean>
    await act(async () => { gate = store.ensureTrusted('ws', '/repo') })
    expect(document.body.textContent).toContain('EscDon\'t open')
    await act(async () => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true })) })
    await expect(gate).resolves.toBe(false)
    expect(setTrust).not.toHaveBeenCalled()

    act(() => root.render(<WorkspaceTrustCard workspaceId="card" store={store} />))
    await act(async () => { gate = store.ensureTrusted('card', '/card') })
    expect(document.body.textContent).toContain('EscDon\'t open')
    // The card is not a window-wide layer: Escape elsewhere (a sidebar
    // field) leaves the question open; Escape inside the card declines.
    const elsewhere = document.createElement('input')
    document.body.appendChild(elsewhere)
    elsewhere.focus()
    await act(async () => { elsewhere.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true, bubbles: true })) })
    expect(store.current()?.workspaceId).toBe('card')
    elsewhere.remove()
    const list = document.querySelector<HTMLElement>('[role="listbox"]')!
    list.focus()
    await act(async () => { list.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true, bubbles: true })) })
    await expect(gate).resolves.toBe(false)
    expect(setTrust).not.toHaveBeenCalled()
  })

  it('declines on the secondary button', async () => {
    const { store, setTrust } = setup()
    let gate!: Promise<boolean>
    await act(async () => { gate = store.ensureTrusted('ws', '/repo') })
    await act(async () => { button('Don\'t open').click() })
    await expect(gate).resolves.toBe(false)
    expect(setTrust).not.toHaveBeenCalled()
  })
})
