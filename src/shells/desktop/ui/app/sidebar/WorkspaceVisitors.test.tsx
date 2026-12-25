import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import { workspaceEntry } from '../../../../../test/fakeClientApp'
import { WorkspaceVisitors } from './WorkspaceVisitors'

const state = vi.hoisted(() => ({ others: [] as unknown[] }))
vi.mock('../../client/document', () => ({ useOtherClients: () => state.others }))
vi.mock('@client/connections', () => ({ clientIdentity: () => ({ device: { publicKey: 'mine' } }) }))

let host: HTMLDivElement
let root: Root

const render = (devices: { name: string; publicKey: string }[] = []) => {
  act(() => root.render(<WorkspaceVisitors entry={workspaceEntry('this/a', { devices })} />))
  return host.querySelector('[role="img"]')
}
const client = (name: string) => ({ clientId: name, device: { name }, attentive: true })

beforeEach(() => {
  state.others = []
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
})

it('shows nothing while nobody else is there, this device not counted', () => {
  expect(render()).toBeNull()
  expect(render([{ name: 'My Mac', publicKey: 'mine' }])).toBeNull()
})

it('shows who else is in an open workspace', () => {
  state.others = [client('Anna Phone')]
  const avatars = render()!
  expect(avatars.getAttribute('aria-label')).toBe('Also here: Anna Phone')
  expect(avatars.textContent).toBe('AP')
})

it('shows who is in a workspace this device has not open', () => {
  expect(render([{ name: 'My Mac', publicKey: 'mine' }, { name: 'Studio', publicKey: 'other' }])!.getAttribute('aria-label')).toBe('Also here: Studio')
})
