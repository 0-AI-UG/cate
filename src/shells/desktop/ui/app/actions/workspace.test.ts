import { afterEach, describe, expect, it, vi } from 'vitest'
import { declaredActions } from '@kernel/interaction'
import { setRuntimeResolver } from '@kernel/rpc/client'
import { createClientIdentity, installClientIdentity, readWorkspaceRoot } from '@client/connections'
import { canRunAction, focusPanel, runAction } from '@client/host'
import { fakeStream } from '@services/agents/client/testing'
import type { TerminalStatus } from '@services/terminal/contract'
import { MAIN_WINDOW } from '@workspace/document/contract'
import { installMockClientUi } from '../../../../../test/clientUi'
import { add, attachTestWorkspace, buildDocument } from '../../../../../test/clientWorkspace'
import { installFakeApp, pairedComputer, thisComputer } from '../../../../../test/fakeClientApp'
import { installClientApp, type ClientApp } from '../app'
import { useUIStore } from '../state/uiStore'
import { registerWorkspaceActions } from './workspace'

let stop: (() => void) | null = null
afterEach(() => {
  stop?.()
  stop = null
  installClientApp(null)
  useUIStore.setState({ renamingWorkspaceId: null, sidebarHidden: false })
})

describe('workspace actions', () => {
  it('are offered in the workspace menu, those that end or remove marked destructive', () => {
    stop = registerWorkspaceActions()
    const offered = declaredActions().filter(({ spec }) => spec.contextMenus?.includes('workspace'))
    expect(offered.map(({ id }) => id)).toEqual(['renameWorkspace', 'copyWorkingDirectory', 'closeAllPanels', 'hideWorkspace', 'stopWorkspace', 'removeWorkspace'])
    expect(offered.filter(({ spec }) => spec.danger).map(({ id }) => id)).toEqual(['hideWorkspace', 'stopWorkspace', 'removeWorkspace'])
  })

  it('rename asks the named workspace row to edit its name, showing the sidebar', async () => {
    installFakeApp()
    stop = registerWorkspaceActions()
    useUIStore.setState({ sidebarHidden: true })
    await runAction('renameWorkspace', { workspaceId: 'this/ws' })
    expect(useUIStore.getState()).toMatchObject({ renamingWorkspaceId: 'this/ws', sidebarHidden: false })
  })

  it('rename and remove only while the computer is connected', () => {
    installFakeApp({ machines: [thisComputer, pairedComputer('m', 'Studio', { kind: 'offline', lastSeen: 1, retrying: true })] })
    stop = registerWorkspaceActions()
    for (const action of ['renameWorkspace', 'removeWorkspace']) {
      expect(canRunAction(action, { workspaceId: 'this/a' })).toBe(true)
      expect(canRunAction(action, { workspaceId: 'paired:m/a' })).toBe(false)
    }
    expect(canRunAction('hideWorkspace', { workspaceId: 'paired:m/a' })).toBe(true)
  })

  it('copies the focused terminal directory on first use with no status snapshot', async () => {
    const { writeClipboard } = installMockClientUi()
    const terminal = (panelId: string, cwd: string): TerminalStatus => ({
      id: panelId, panelId, cwd, pid: 1, shell: 'sh', alive: true,
      exitCode: null, activity: { type: 'idle' }, viewers: 1,
    })
    const runtime = {
      process: {
        list: vi.fn(async () => [terminal('other', '/workspace/other'), terminal('focused', '/workspace/focused')]),
        statuses: vi.fn(() => fakeStream().sub),
      },
      workspace: { info: async () => ({ root: '/workspace' }) },
    }
    const uninstallRuntime = setRuntimeResolver((id) => id === 'ws' ? runtime as never : null)
    installClientIdentity(createClientIdentity({ device: { name: 'test', publicKey: 'test' }, features: ['clipboard'] }))
    installClientApp({ machines: { getSnapshot: () => ({ open: ['ws'] }) } } as unknown as ClientApp)
    const ws = attachTestWorkspace('ws', buildDocument([
      add('focused', { to: 'window', windowId: MAIN_WINDOW }),
    ]))
    focusPanel('ws', 'focused')
    try {
      await readWorkspaceRoot(runtime as never)
      stop = registerWorkspaceActions()

      expect(await runAction('copyWorkingDirectory', { workspaceId: 'ws' })).toBe(true)
      expect(writeClipboard).toHaveBeenCalledExactlyOnceWith('/workspace/focused')
      expect(runtime.process.list).toHaveBeenCalledOnce()
      expect(runtime.process.statuses).not.toHaveBeenCalled()
    } finally {
      ws.detach()
      uninstallRuntime()
      installClientApp(null)
      installClientIdentity(null)
    }
  })

  it('needs a workspace, and an open one for its panels', () => {
    stop = registerWorkspaceActions()
    expect(canRunAction('renameWorkspace', { workspaceId: null })).toBe(false)
    expect(canRunAction('hideWorkspace', { workspaceId: 'closed' })).toBe(true)
    expect(canRunAction('closeAllPanels', { workspaceId: 'closed' })).toBe(false)
    expect(canRunAction('copyWorkingDirectory', { workspaceId: 'closed' })).toBe(false)
  })
})
