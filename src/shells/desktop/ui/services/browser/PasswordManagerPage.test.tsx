import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import { installBrowserPageBridge } from '@services/browser/desktop/renderer'
import { installClientApp } from '../../app/app'
import { BrowserPasswordManagerPage } from './PasswordManagerPage'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const removePassword = vi.fn(async () => undefined)
const savePassword = vi.fn(async () => ({
  action: 'created' as const,
  credential: { id: 'credential-2', origin: 'https://new.example', username: 'new@example.com' },
}))
const importPasswords = vi.fn(async () => ({ imported: 1, skipped: 0 }))
const readChromePasswordCsv = vi.fn(async () => ({ canceled: false, credentials: [{ origin: 'https://a.example', username: 'a', password: 'p' }], skipped: 0 }))
let passwords: ReturnType<typeof vi.fn>
let host: HTMLDivElement
let root: Root
let restore: () => void

beforeEach(async () => {
  vi.clearAllMocks()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  passwords = vi.fn(async () => [{ id: 'credential-1', origin: 'https://example.com', username: 'person@example.com' }])
  const runtime = {
    browserData: {
      passwords,
      removePassword,
      savePassword,
      importPasswords,
      clearPasswords: vi.fn(),
    },
  } as unknown as WorkspaceProxy
  restore = setWorkspaceResolver((id) => (id === 'ws' ? runtime : null))
  installBrowserPageBridge({ chromeProfiles: vi.fn(async () => ({ directImportSupported: false, profiles: [] })), readChromePasswordCsv } as never)
  await render()
})

async function render(): Promise<void> {
  await act(async () => {
    root.render(<BrowserPasswordManagerPage workspaceId="ws" />)
    await Promise.resolve()
  })
}

const button = (label: string) => [...host.querySelectorAll('button')].find((b) => b.textContent?.includes(label)) as HTMLButtonElement

async function click(label: string): Promise<void> {
  await act(async () => {
    button(label).click()
    await new Promise((r) => setTimeout(r, 0))
  })
}

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  restore()
  installBrowserPageBridge(null)
  installClientApp(null)
})

describe('BrowserPasswordManagerPage', () => {
  it('fills the browser content surface instead of shrink-wrapping to its contents', () => {
    const page = host.querySelector('[data-browser-password-manager]')
    expect(page).not.toBeNull()
    expect(page?.classList).toContain('absolute')
    expect(page?.classList).toContain('inset-0')
    expect(page?.classList).toContain('w-full')
    expect(page?.classList).toContain('h-full')
  })

  it('renders saved credential metadata without exposing passwords', () => {
    expect(host.textContent).toContain('Password manager')
    expect(host.textContent).toContain('example.com')
    expect(host.textContent).toContain('person@example.com')
    expect(host.textContent).not.toContain('correct horse battery staple')
  })

  it('deletes an individual saved credential', async () => {
    const removeButton = host.querySelector<HTMLButtonElement>(
      'button[aria-label="Remove password for https://example.com"]',
    )
    await act(async () => {
      removeButton?.click()
      await Promise.resolve()
    })

    expect(removePassword).toHaveBeenCalledWith({ id: 'credential-1' })
    expect(host.textContent).not.toContain('person@example.com')
  })

  it('adds a password explicitly from the trusted manager UI', async () => {
    const addButton = [...host.querySelectorAll('button')]
      .find((button) => button.textContent?.includes('Add password'))
    act(() => addButton?.click())
    const inputs = host.querySelectorAll<HTMLInputElement>('form input')
    const values = ['https://new.example/login', 'new@example.com', 'new secret']
    await act(async () => {
      inputs.forEach((input, index) => {
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
        setter?.call(input, values[index])
        input.dispatchEvent(new Event('input', { bubbles: true }))
      })
      await Promise.resolve()
    })

    const saveButton = [...host.querySelectorAll<HTMLButtonElement>('form button')]
      .find((button) => button.textContent?.includes('Save'))
    await act(async () => {
      saveButton?.click()
      await Promise.resolve()
    })

    expect(savePassword).toHaveBeenCalledWith({
      input: { origin: 'https://new.example/login', username: 'new@example.com', password: 'new secret' },
    })
    expect(host.textContent).toContain('Password saved.')
  })

  it('imports at once when the runtime is on this computer', async () => {
    await click('Advanced')
    await click('Choose Chrome export')
    expect(importPasswords).toHaveBeenCalledTimes(1)
    expect(host.textContent).not.toContain('not on this one')
  })

  it('asks before importing into a workspace on another computer', async () => {
    installClientApp({ connections: { get: () => ({ machine: { reachesClientNetwork: false } }) } } as never)
    await render()
    await click('Advanced')
    await click('Choose Chrome export')
    expect(readChromePasswordCsv).not.toHaveBeenCalled()
    expect(host.textContent).toContain('These passwords will be stored on the computer this workspace is on, not on this one.')
    await click('Cancel')
    expect(host.textContent).not.toContain('not on this one')
    await click('Choose Chrome export')
    await click('Import anyway')
    expect(importPasswords).toHaveBeenCalledWith({ credentials: [{ origin: 'https://a.example', username: 'a', password: 'p' }] })
  })
})


it('waits for saved passwords before displaying the empty state', async () => {
  let finish!: (value: []) => void
  passwords.mockReturnValue(new Promise((resolve) => { finish = resolve }))
  await act(async () => root.render(<BrowserPasswordManagerPage key="pending" workspaceId="ws" />))
  expect(host.textContent).toContain('Loading passwords')
  expect(host.textContent).not.toContain('No saved passwords')
  await act(async () => finish([]))
  expect(host.textContent).toContain('No saved passwords')
})

it('reports a failed password read without claiming there are no passwords', async () => {
  passwords.mockRejectedValue(new Error('Runtime unavailable'))
  await act(async () => root.render(<BrowserPasswordManagerPage key="failed" workspaceId="ws" />))
  expect(host.querySelector('[role="alert"]')?.textContent).toContain('Runtime unavailable')
  expect(host.textContent).not.toContain('No saved passwords')
})
