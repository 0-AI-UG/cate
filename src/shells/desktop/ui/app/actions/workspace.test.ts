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
import { installClientApp, type ClientApp } from '../app'
import { useUIStore } from '../state/uiStore'
import { registerWorkspaceActions } from './workspace'

let stop: (() => void) | null = null
afterEach(() => {
  stop?.()
  stop = null
  useUIStore.setState({ renamingWorkspaceId: null, sidebarHidden: false })
})

describe('workspace actions', () => {
  it('are offered in the workspace menu, closing marked destructive', () => {
    stop = registerWorkspaceActions()
    const offered = declaredActions().filter(({ spec }) => spec.contextMenus?.includes('workspace'))
    expect(offered.map(({ id }) => id)).toEqual(['renameWorkspace', 'workspaceSettings', 'copyWorkingDirectory', 'closeAllPanels', 'closeWorkspace'])
    expect(offered.filter(({ spec }) => spec.danger).map(({ id }) => id)).toEqual(['closeWorkspace'])
  })

  it('rename asks the named workspace row to edit its name, showing the sidebar', async () => {
    stop = registerWorkspaceActions()
    useUIStore.setState({ sidebarHidden: true })
    await runAction('renameWorkspace', { workspaceId: 'ws-2' })
    expect(useUIStore.getState()).toMatchObject({ renamingWorkspaceId: 'ws-2', sidebarHidden: false })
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
    installClientApp({ workspaces: { getSnapshot: () => ({ open: ['ws'] }) } } as unknown as ClientApp)
    const dock = { windowId: MAIN_WINDOW }
    const ws = attachTestWorkspace('ws', buildDocument([
      add('focused', { to: 'stack', dock, stackId: 's1' }),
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

  it('needs a workspace, and an open one for its panels and settings', () => {
    stop = registerWorkspaceActions()
    expect(canRunAction('renameWorkspace', { workspaceId: null })).toBe(false)
    expect(canRunAction('closeWorkspace', { workspaceId: 'closed' })).toBe(true)
    expect(canRunAction('workspaceSettings', { workspaceId: 'closed' })).toBe(false)
    expect(canRunAction('closeAllPanels', { workspaceId: 'closed' })).toBe(false)
    expect(canRunAction('copyWorkingDirectory', { workspaceId: 'closed' })).toBe(false)
  })
})
