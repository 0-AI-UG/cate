// What the repository UI asks of the client: moving a panel between checkouts
// while the canvas focuses one of them.

import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, expect, it } from 'vitest'
import type { RepositoryHost as Host } from '@workspace/repository/client'
import { useCanvasUi } from '../../client/layout/canvas'
import { useRepositoryUi } from '../../workspace/repository/context'
import { RepositoryHost } from './hosts'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

afterEach(() => useCanvasUi.getState().clearWorktreeLens())

it('moving a panel out of the focused worktree ends the focus, moving one into it keeps it', async () => {
  let host!: Host
  const Read = () => { host = useRepositoryUi(); return null }
  const root = createRoot(document.createElement('div'))
  await act(async () => root.render(<RepositoryHost workspaceId="ws"><Read /></RepositoryHost>))
  await act(async () => { host.focusWorktree('a'); await host.switchPanelWorktree('panel', 'a') })
  expect(useCanvasUi.getState().focusedWorktreeId).toBe('a')
  await act(async () => { await host.switchPanelWorktree('panel', 'b') })
  expect(useCanvasUi.getState().focusedWorktreeId).toBeNull()
  await act(async () => root.unmount())
})
