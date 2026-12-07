// "Running in background": workspaces running on this machine that the
// sidebar does not show (client/workspaces `BackgroundRuntimes`), closed here
// while their work goes on or started elsewhere. Each can be opened again or
// stopped, so nothing keeps running unseen.

import { useEffect, useSyncExternalStore } from 'react'
import { Folder, Square } from 'lucide-react'
import { isClientAttentive, onClientAttention } from '@client/document'
import type { BackgroundRuntimes, BackgroundWorkspace } from '@client/workspaces'
import { clientUi, errorMessage } from '@kernel/interaction'
import { tryClientApp } from '../app'
import { openLocalFolder } from '../navigation'
import { confirmStop } from '../workspace/stopWorkspace'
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
  if (!background || list.length === 0) return null

  const stop = (workspace: BackgroundWorkspace) => {
    void background.stop(workspace.root, confirmStop(workspace.name))
      .catch((err: unknown) => clientUi().showError(errorMessage(err, `Could not stop ${workspace.name}`)))
  }

  return (
    <div className="pb-1" role="group" aria-label="Running in background" data-background-workspaces>
      <div className="px-3 pt-4 pb-1 text-xs text-muted" title="These workspaces still run on this computer, but are not open here. Open one to use it, or stop it.">
        Running in background
      </div>
      {list.map((workspace) => (
        <div key={workspace.root} className="group mx-1.5 flex h-7 items-center gap-2 rounded-md px-2 text-[13px] text-secondary hover:bg-hover" title={workspace.root} data-background-workspace={workspace.root}>
          <span className="flex h-5 w-5 shrink-0 items-center justify-center text-muted opacity-45" aria-hidden="true"><Folder size={15} /></span>
          <button type="button" className="min-w-0 flex-1 truncate text-left hover:text-primary focus:outline-none" onClick={() => void openLocalFolder(workspace.root)} aria-label={`Open ${workspace.name}`}>
            {workspace.name}
          </button>
          <button
            type="button"
            className="flex h-5 items-center gap-1 rounded px-1.5 text-[11px] text-muted opacity-0 hover:bg-hover hover:text-primary focus:opacity-100 group-hover:opacity-100"
            onClick={() => stop(workspace)}
            aria-label={`Stop ${workspace.name}`}
          >
            <Square size={9} />
            Stop
          </button>
        </div>
      ))}
    </div>
  )
}
