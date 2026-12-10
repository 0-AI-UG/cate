// "Running in background": workspaces running on this machine that the
// sidebar does not show (client/workspaces `BackgroundRuntimes`), closed here
// while their work goes on or started elsewhere. Each can be opened again or
// stopped, so nothing keeps running unseen.

import { useEffect, useState, useSyncExternalStore } from 'react'
import { Folder, Square } from 'lucide-react'
import { isClientAttentive, onClientAttention } from '@client/document'
import type { BackgroundRuntimes, BackgroundWorkspace } from '@client/workspaces'
import { clientUi, errorMessage } from '@kernel/interaction'
import { showContextMenu, Tooltip } from '../../kernel/interaction'
import { tryClientApp } from '../app'
import { openLocalFolder } from '../navigation'
import { confirmStop } from '../workspace/stopWorkspace'
import { SidebarGroupHeader, useSectionCollapsed } from './SidebarGroupHeader'
import { matchesSearch } from '@kernel/interaction/contract'

/** How often the list is read again while the app has attention. */
const REFRESH_MS = 15_000

const none: readonly BackgroundWorkspace[] = []
const noop = () => () => {}

function useBackground(background: BackgroundRuntimes | undefined): readonly BackgroundWorkspace[] {
  const list = useSyncExternalStore(background?.subscribe ?? noop, background?.getSnapshot ?? (() => none))
  useEffect(() => {
    if (!background) return
    void background.refresh()
    const refresh = () => { if (isClientAttentive()) void background.refresh() }
    const timer = setInterval(refresh, REFRESH_MS)
    const stopAttention = onClientAttention(refresh)
    return () => {
      clearInterval(timer)
      stopAttention()
    }
  }, [background])
  return list
}

export function BackgroundWorkspaces({ query = '' }: { query?: string }): JSX.Element | null {
  const background = tryClientApp()?.background
  const list = useBackground(background).filter((workspace) => matchesSearch(query, workspace.name))
  const collapsed = useSectionCollapsed('background')
  if (!background || list.length === 0) return null

  const stop = (workspace: BackgroundWorkspace) => {
    void background.stop(workspace.root, confirmStop(workspace.name))
      .catch((err: unknown) => clientUi().showError(errorMessage(err, `Could not stop ${workspace.name}`)))
  }

  return (
    <div className="pb-1" role="group" aria-label="Running in background" data-background-workspaces>
      <SidebarGroupHeader id="background" collapsed={collapsed} className="px-3 pt-4 pb-1 text-xs text-muted" tooltip="These workspaces still run on this computer, but are not open here. Open one to use it, or stop it.">
        Running in background
      </SidebarGroupHeader>
      {!collapsed && list.map((workspace) => <BackgroundRow key={workspace.root} workspace={workspace} onStop={() => stop(workspace)} />)}
    </div>
  )
}

/** Like a "Not open" workspace row: the whole row opens it, the name dimmed
 *  (it is not open here); hovering offers Stop where the others offer their
 *  menu, and a right click opens its menu. */
function BackgroundRow({ workspace, onStop }: { workspace: BackgroundWorkspace; onStop(): void }): JSX.Element {
  const [menuOpen, setMenuOpen] = useState(false)
  const open = () => void openLocalFolder(workspace.root)
  const openMenu = async (e: React.MouseEvent) => {
    e.preventDefault()
    e.stopPropagation()
    setMenuOpen(true)
    const id = await showContextMenu([
      { id: 'open', label: 'Open Workspace' },
      { type: 'separator' },
      { id: 'stop', label: 'Stop Workspace' },
    ])
    setMenuOpen(false)
    if (id === 'open') open()
    else if (id === 'stop') onStop()
  }
  return (
    <div onClick={open} onContextMenu={(e) => void openMenu(e)} data-background-workspace={workspace.root}
      className={`group mx-2 my-1 flex h-10 cursor-pointer items-center gap-1.5 rounded-md px-1 pb-1 text-secondary transition-colors hover:text-primary ${
        menuOpen ? 'bg-[color-mix(in_srgb,var(--surface-2)_50%,transparent)]' : 'hover:bg-[color-mix(in_srgb,var(--surface-2)_50%,transparent)]'
      }`}>
      <span className="flex h-5 w-5 shrink-0 items-center justify-center text-muted" aria-hidden="true"><Folder size={15} /></span>
      <Tooltip label={workspace.root}>
        <button type="button" className="min-w-0 flex-1 truncate text-left text-[13px] text-secondary opacity-70 focus:outline-none" aria-label={`Open ${workspace.name}`}>
          {workspace.name}
        </button>
      </Tooltip>
      <Tooltip label="Stop">
        <button
          type="button"
          className="flex h-5 w-5 flex-shrink-0 items-center justify-center text-secondary opacity-0 transition-opacity hover:!opacity-100 hover:text-primary focus:outline-none focus-visible:opacity-100 group-hover:opacity-80"
          onClick={(e) => { e.stopPropagation(); onStop() }}
          aria-label={`Stop ${workspace.name}`}
        >
          <Square size={11} />
        </button>
      </Tooltip>
    </div>
  )
}
