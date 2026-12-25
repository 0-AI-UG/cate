// "Running in background": workspaces that run although this device hides
// them, because work there goes on or another device uses them. Each can be
// opened again or stopped, so nothing keeps running unseen.

import { useState } from 'react'
import { Folder, Square } from 'lucide-react'
import { backgroundWorkspaces, workspaceLocation, type WorkspaceEntry } from '@client/machines'
import { matchesSearch } from '@kernel/interaction/contract'
import { showContextMenu, Tooltip, IconButton } from '../../kernel/interaction'
import { useMachineList } from '../../client/machines'
import { clientApp } from '../app'
import { selectWorkspace, stopWorkspace } from '../navigation'
import { SidebarGroupHeader, useSectionCollapsed } from './SidebarGroupHeader'

export function BackgroundWorkspaces({ query = '' }: { query?: string }): JSX.Element | null {
  const list = backgroundWorkspaces(useMachineList(clientApp().machines)).filter((workspace) => matchesSearch(query, workspace.name))
  const collapsed = useSectionCollapsed('background')
  if (list.length === 0) return null
  return (
    <div className="pb-1" role="group" aria-label="Running in background" data-background-workspaces>
      <SidebarGroupHeader id="background" collapsed={collapsed} className="px-3 pt-4 pb-1 text-xs text-muted" tooltip="These workspaces still run, but are hidden on this device. Open one to use it, or stop it.">
        Running in background
      </SidebarGroupHeader>
      {!collapsed && list.map((workspace) => <BackgroundRow key={workspace.id} workspace={workspace} />)}
    </div>
  )
}

/** Like a "Not open" workspace row: the whole row opens it, the name dimmed
 *  (it is not open here); hovering offers Stop where the others offer their
 *  menu, and a right click opens its menu. */
function BackgroundRow({ workspace }: { workspace: WorkspaceEntry }): JSX.Element {
  const [menuOpen, setMenuOpen] = useState(false)
  const open = () => void selectWorkspace(workspace.id)
  const stop = () => void stopWorkspace(workspace.id)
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
    else if (id === 'stop') stop()
  }
  return (
    <div onClick={open} onContextMenu={(e) => void openMenu(e)} data-background-workspace={workspace.root}
      className={`group mx-2 my-1 flex h-10 cursor-pointer items-center gap-1.5 rounded-md px-1 pb-1 text-secondary transition-colors hover:text-primary ${
        menuOpen ? 'bg-[color-mix(in_srgb,var(--surface-2)_50%,transparent)]' : 'hover:bg-[color-mix(in_srgb,var(--surface-2)_50%,transparent)]'
      }`}>
      <span className="flex h-5 w-5 shrink-0 items-center justify-center text-muted" aria-hidden="true"><Folder size={15} /></span>
      <Tooltip label={workspaceLocation(workspace, clientApp().machines.machine(workspace.machine))}>
        <button type="button" className="min-w-0 flex-1 truncate text-left text-[13px] text-secondary opacity-70 focus:outline-none" aria-label={`Open ${workspace.name}`}>
          {workspace.name}
        </button>
      </Tooltip>
      <IconButton
        label={`Stop ${workspace.name}`}
        tooltip="Stop"
        size={20}
        onClick={(e) => { e.stopPropagation(); stop() }}
        className="opacity-0 transition-opacity hover:!opacity-100 focus-visible:opacity-100 group-hover:opacity-80"
      >
        <Square size={11} />
      </IconButton>
    </div>
  )
}
