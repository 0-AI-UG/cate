import { EventEmitter } from 'node:events'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  on: vi.fn(), handle: vi.fn(), registered: vi.fn(() => true),
  available: vi.fn(() => true), request: vi.fn(), cancel: vi.fn(), owner: undefined as any,
}))
vi.mock('electron', () => ({
  app: { isPackaged: false, getAppPath: () => '/test' },
  BrowserWindow: { fromWebContents: () => mocks.owner },
  ipcMain: { on: mocks.on, handle: mocks.handle },
}))
vi.mock('node:module', () => ({ createRequire: () => () => ({ isAvailable: mocks.available, request: mocks.request, cancel: mocks.cancel }) }))
import { registerBrowserPasskeys } from './passkeys'

let frame: any
let contents: any
const input = { id: '11111111-1111-4111-8111-111111111111', operation: 'get', options: { challenge: 'AQ' } }
const invoke = (event = { sender: contents, senderFrame: frame }, value = input) => mocks.handle.mock.calls[0][1](event, value)
beforeEach(() => {
  vi.clearAllMocks()
  vi.stubGlobal('process', { ...process, platform: 'darwin', getSystemVersion: () => '15.0' })
  frame = { url: 'https://example.com/login', isDestroyed: () => false }
  contents = Object.assign(new EventEmitter(), { id: 5, mainFrame: frame, getType: () => 'webview', isFocused: () => true, isDestroyed: () => false })
  mocks.owner = Object.assign(new EventEmitter(), { isDestroyed: () => false, isVisible: () => true, getNativeWindowHandle: () => Buffer.alloc(8) })
  mocks.request.mockResolvedValue(JSON.stringify({ error: 'NotAllowedError' }))
  mocks.available.mockReturnValue(true)
  mocks.registered.mockReturnValue(true)
  registerBrowserPasskeys({ isRegistered: mocks.registered })
})
afterEach(() => vi.unstubAllGlobals())

it('derives origin from the calling frame and validates RP before native dispatch', async () => {
  await invoke()
  expect(JSON.parse(mocks.request.mock.calls[0][0])).toMatchObject({ origin: 'https://example.com', options: { rpId: 'example.com' } })
  mocks.request.mockClear()
  expect(await invoke(undefined, { ...input, options: { challenge: 'AQ', rpId: 'evil.com' } } as any)).toEqual({ error: 'SecurityError' })
  expect(mocks.request).not.toHaveBeenCalled()
})
it('rejects unregistered guests and subframes', async () => {
  expect(await invoke({ sender: contents, senderFrame: { ...frame } })).toEqual({ error: 'NotAllowedError' })
  mocks.registered.mockReturnValue(false)
  expect(await invoke()).toEqual({ error: 'NotAllowedError' })
  expect(mocks.request).not.toHaveBeenCalled()
})
it('cancels on navigation and suppresses stale authenticator results', async () => {
  let resolve!: (result: string) => void
  mocks.request.mockImplementation(() => new Promise<string>((done) => { resolve = done }))
  const pending = invoke()
  contents.emit('did-start-navigation', {}, 'https://other.example', false, true)
  expect(mocks.cancel).toHaveBeenCalledWith(input.id)
  resolve(JSON.stringify({ id: 'AQ' }))
  expect(await pending).toEqual({ error: 'AbortError' })
  expect(contents.listenerCount('did-start-navigation')).toBe(0)
})
it('only accepts cancellation for the calling guest’s pending request', async () => {
  let resolve!: (result: string) => void
  mocks.request.mockImplementation(() => new Promise<string>((done) => { resolve = done }))
  const pending = invoke()
  const cancel = mocks.on.mock.calls.find(([name]) => name === 'cate-passkeys-cancel')![1]
  cancel({ sender: contents, senderFrame: frame }, 'other-request')
  expect(mocks.cancel).not.toHaveBeenCalled()
  cancel({ sender: contents, senderFrame: frame }, input.id)
  expect(mocks.cancel).toHaveBeenCalledWith(input.id)
  resolve('{}')
  await pending
})
it('refuses a page without focus or in a hidden window, and a second request while one is open', async () => {
  contents.isFocused = () => false
  expect(await invoke()).toEqual({ error: 'NotAllowedError' })
  contents.isFocused = () => true
  mocks.owner.isVisible = () => false
  expect(await invoke()).toEqual({ error: 'NotAllowedError' })
  expect(mocks.request).not.toHaveBeenCalled()

  mocks.owner.isVisible = () => true
  let resolve!: (result: string) => void
  mocks.request.mockImplementation(() => new Promise<string>((done) => { resolve = done }))
  const pending = invoke()
  expect(await invoke(undefined, { ...input, id: '22222222-2222-4222-8222-222222222222' })).toEqual({ error: 'NotAllowedError' })
  expect(mocks.request).toHaveBeenCalledOnce()
  resolve('{}')
  await pending
})
it.each([
  ['the page goes away', () => contents.emit('destroyed')],
  ['its window closes', () => mocks.owner.emit('closed')],
  ['the time the site allows passes', () => vi.advanceTimersByTime(5_000)],
])('cancels the prompt when %s, and gives the page no late result', async (_when, end) => {
  vi.useFakeTimers()
  try {
    let resolve!: (result: string) => void
    mocks.request.mockImplementation(() => new Promise<string>((done) => { resolve = done }))
    const pending = invoke(undefined, { ...input, options: { challenge: 'AQ', timeout: 5_000 } } as any)
    expect(mocks.cancel).not.toHaveBeenCalled()
    end()
    expect(mocks.cancel).toHaveBeenCalledWith(input.id)
    resolve(JSON.stringify({ id: 'AQ' }))
    expect(await pending).toEqual({ error: 'AbortError' })
  } finally {
    vi.useRealTimers()
  }
})
it('offers the bridge to a page only where the system grants it, else pages keep the built-in WebAuthn', () => {
  const offered = (senderFrame = frame) => {
    const event = { sender: contents, senderFrame, returnValue: undefined as unknown }
    mocks.on.mock.calls.findLast(([name]) => name === 'cate-passkeys-available')![1](event)
    return event.returnValue
  }
  expect(offered()).toBe(true)
  expect(offered({ ...frame })).toBe(false)
  // An unsigned build: the addon loads, but macOS grants it nothing.
  mocks.available.mockReturnValue(false)
  expect(registerBrowserPasskeys({ isRegistered: mocks.registered })).toEqual({ available: false })
  expect(offered()).toBe(false)
  mocks.available.mockReturnValue(true)
  for (const [platform, version, available] of [['darwin', '14.4', true], ['darwin', '14.3', false], ['win32', '15.0', false], ['linux', '15.0', false]] as const) {
    vi.stubGlobal('process', { ...process, platform, getSystemVersion: () => version })
    expect(registerBrowserPasskeys({ isRegistered: mocks.registered }), `${platform} ${version}`).toEqual({ available })
  }
})
