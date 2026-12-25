// Test doubles for the desktop renderer: a fake `window.cateDesktop` whose
// local dials reach a machine the test provides (`FakeMachine`), so
// boot and render tests run the real client stack in jsdom.

import { vi } from 'vitest'
import type { ByteDuplex, ClientFeature } from '@kernel/rpc/contract'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import type { FakeMachine } from './fakeMachine'
import type { DesktopApi, DesktopAppInfo, PipeMessage } from '@shells/desktop/contract'

export interface FakeDesktop {
  api: DesktopApi
  info: DesktopAppInfo
  device: ReturnType<typeof createMemoryDeviceStore>
}

/** A `DesktopApi` for jsdom: dialogs answer "cancel", OS actions do nothing,
 *  and `dialLocal` reaches `machine` when one is given. */
export function createFakeDesktop(options: { features?: ClientFeature[]; machine?: Pick<FakeMachine, 'dial'>; device?: Record<string, unknown> } = {}): FakeDesktop {
  const device = createMemoryDeviceStore(options.device)
  const info: DesktopAppInfo = {
    version: '9.0.0',
    platform: 'linux',
    arch: 'x64',
    isPackaged: false,
    e2e: false,
    features: options.features ?? [],
    device: { name: 'test', publicKey: 'FP' },
    window: { kind: 'main' },
  }
  const pipes = new Map<string, ByteDuplex>()
  let nextPipe = 0
  const off = () => () => {}
  const api: DesktopApi = {
    app: {
      info: async () => info,
      setQuitBlockers: vi.fn(),
      onQuitPrepare: off,
      onQuitLeave: off,
      onShowMessage: off,
      onOpenPath: off,
      onOpenUrl: off,
      onAttention: off,
      openRequestsReady: vi.fn(),
      perf: async () => null,
    },
    device,
    windows: { open: vi.fn(async () => {}), close: vi.fn(async () => {}), focus: vi.fn(async () => {}), list: async () => [] },
    window: {
      newMainWindow: async () => {},
      minimize: async () => {},
      keepDrawing: () => {},
      toggleMaximize: async () => {},
      close: async () => {},
      setTitle: vi.fn(async () => {}),
      state: async () => ({ fullscreen: false, maximized: false, focused: true }),
      onState: off,
      onCloseRequested: off,
      anyFullscreen: () => false,
      setZoomFactor: vi.fn(),
    },
    menu: {
      barItems: async () => [],
      popupBarItem: async () => {},
      runNativeAction: async () => {},
      setModel: async () => {},
      onAction: off,
    },
    dialogs: {
      open: async () => null,
      pickCanvasBackground: async () => null,
      readCanvasBackground: async () => null,
    },
    os: {
      openExternal: vi.fn(async () => {}),
      openSettingsFile: vi.fn(async () => {}),
      writeClipboard: async () => {},
      readClipboard: async () => '',
      notify: vi.fn(async () => {}),
      onNotificationAction: off,
    },
    updates: { status: async () => ({ state: 'idle', version: null }), check: async () => {}, dismiss: async () => {}, install: async () => false, onStatus: off },
    analytics: { track: () => {} },
    capture: {
      window: async () => null,
      recentScreenshots: async () => [],
      onRecentScreenshots: off,
      readRecentScreenshot: async () => new Uint8Array(),
      dragRecentScreenshot: async () => {},
      addAnnotatedScreenshot: async (ref) => ({ id: `annotated:${ref.path}`, thumbnail: 'data:image/png;base64,', ref }),
    },
    drag: {
      start: async () => null,
      claim: async () => null,
      end: async () => ({ claimed: false, overAppWindow: false }),
      cancel: async () => {},
      onPointer: off,
      onEnded: off,
    },
    machines: {
      ensureRuntime: async () => { throw new Error('no machines') },
      wslDistros: async () => [],
      sshHosts: async () => [],
      cancel: async () => {},
      onPrompt: () => off,
      onPromptCancel: () => off,
      answerPrompt: () => {},
      installs: async () => [],
      onInstallProgress: () => off,
    },
    transports: {
      async dialLocal() {
        if (!options.machine) throw new Error('no runtime')
        const id = `pipe-${nextPipe++}`
        pipes.set(id, await options.machine.dial())
        return id
      },
      dialCommand: async () => { throw new Error('no machines') },
      dialNetwork: async () => { throw new Error('no network') },
      dialLoopbackTcp: async () => { throw new Error('no loopback') },
      pair: async () => { throw new Error('no pairing') },
      onLoopbackRequest: off,
    },
    pipes: {
      onMessage(pipe, listener: (message: PipeMessage) => void) {
        const duplex = pipes.get(pipe)
        if (!duplex) return () => {}
        duplex.onData((bytes) => listener(bytes))
        duplex.onClose((reason) => listener({ t: 'close', reason }))
        return () => {}
      },
      write: (pipe, bytes) => pipes.get(pipe)?.write(bytes),
      open: () => {},
      close: (pipe, reason) => pipes.get(pipe)?.close(reason),
    },
    web: {
      partitionFor: async ({ machineId, workspaceId }) => `persist:ws-${machineId}-${workspaceId}`,
      release: async () => {},
    },
  }
  return { api, info, device }
}
