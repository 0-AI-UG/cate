import { afterEach, describe, expect, it } from 'vitest'
import { declaredActions } from '@kernel/interaction'
import { canRunAction, runAction } from '@client/host'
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

  it('needs a workspace, and an open one for its panels and settings', () => {
    stop = registerWorkspaceActions()
    expect(canRunAction('renameWorkspace', { workspaceId: null })).toBe(false)
    expect(canRunAction('closeWorkspace', { workspaceId: 'closed' })).toBe(true)
    expect(canRunAction('workspaceSettings', { workspaceId: 'closed' })).toBe(false)
    expect(canRunAction('closeAllPanels', { workspaceId: 'closed' })).toBe(false)
    expect(canRunAction('copyWorkingDirectory', { workspaceId: 'closed' })).toBe(false)
  })
})
