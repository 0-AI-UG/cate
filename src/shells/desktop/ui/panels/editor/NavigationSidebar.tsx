// The editor's files sidebar: the explorer or the content search of its
// checkout. Both are client concerns: the tree model and the search store
// live with the view, over the files client, not in the session.

import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { FileExplorer, SearchView, panelSearchStore, releasePanelSearchStore } from '../../workspace/files'
import { Splitter } from '../../kernel/interaction'
import { clientStateFor } from '@client/document'
import { FileTreeModel, type FileTreeSavedState } from '@workspace/files/client'

const MIN_WIDTH = 180
const MAX_WIDTH = 480
const COLLAPSE_OVERSHOOT = 64


function SidebarFrame({ visible, fill = false, onHide, children }: { visible: boolean; fill?: boolean; onHide: () => void; children: ReactNode }) {
  const sidebarRef = useRef<HTMLElement>(null)
  const [width, setWidth] = useState(260)
  const drag = useRef<{ startWidth: number; scale: number; max: number } | null>(null)
  return (
    <aside
      ref={sidebarRef}
      aria-hidden={!visible}
      className="relative shrink-0 h-full"
      style={{ width: visible ? (fill ? '100%' : width) : 0, maxWidth: fill ? 'none' : '70%' }}
    >
      <div className={`h-full overflow-hidden ${fill ? '' : 'border-l border-subtle'}`} style={{ visibility: visible ? 'inherit' : 'hidden' }}>
        <div className="h-full w-full" style={{ minWidth: fill ? undefined : width }}>{children}</div>
      </div>
      {visible && !fill && (
        <Splitter
          orientation="vertical"
          label="Resize file explorer"
          value={{ now: width, min: MIN_WIDTH, max: MAX_WIDTH }}
          className="absolute left-0 top-0 bottom-0 w-px z-40"
          onResizeStart={() => {
            const sidebar = sidebarRef.current
            const parent = sidebar?.parentElement
            if (!sidebar || !parent) return
            const scale = parent.getBoundingClientRect().width / parent.clientWidth || 1
            drag.current = { startWidth: sidebar.getBoundingClientRect().width / scale, scale, max: Math.max(MIN_WIDTH, Math.min(MAX_WIDTH, parent.clientWidth * 0.7)) }
          }}
          onResize={(offset) => {
            const current = drag.current
            if (!current) return
            // The handle is on the sidebar's left edge: moving left widens it.
            const requested = current.startWidth - offset / current.scale
            if (requested < MIN_WIDTH - COLLAPSE_OVERSHOOT) {
              drag.current = null
              onHide()
              return
            }
            setWidth(Math.max(MIN_WIDTH, Math.min(current.max, requested)))
          }}
          onResizeEnd={() => { drag.current = null }}
        />
      )}
    </aside>
  )
}

export function NavigationSidebar({ workspaceId, panelId, root, view, visible, fill, focusToken, focusInput, onHide, onOpenFiles }: {
  workspaceId: string
  panelId: string
  root: string
  view: 'explorer' | 'search'
  visible: boolean
  fill: boolean
  focusToken: number
  focusInput: boolean
  onHide: () => void
  onOpenFiles: (paths: string[], mode?: 'dock' | 'canvas', reveal?: { line: number; column?: number }) => void
}) {
  // The effect that disposes the model also creates it: a model made during
  // render would stay disposed after a remount (StrictMode, Offscreen) and
  // never load.
  const [owned, setOwned] = useState<FileTreeModel | null>(null)
  useLayoutEffect(() => {
    const next = new FileTreeModel(root, workspaceId, { saved: clientStateFor(workspaceId)?.getSnapshot().panelViews[panelId]?.fileTree as FileTreeSavedState | undefined })
    setOwned(next)
    return () => {
      clientStateFor(workspaceId)?.setPanelView(panelId, 'fileTree', next.capture())
      next.dispose()
    }
  }, [root, workspaceId, panelId])
  const tree = owned && owned.rootPath === root && owned.workspaceId === workspaceId ? owned : null
  useEffect(() => {
    if (visible) tree?.activate()
  }, [tree, visible])
  const search = useMemo(() => (view === 'search' ? panelSearchStore(panelId, workspaceId, root) : null), [view, panelId, workspaceId, root])
  useEffect(() => () => releasePanelSearchStore(panelId), [panelId])

  return (
    <SidebarFrame visible={visible} fill={fill} onHide={onHide}>
      {search
        ? <SearchView store={search} workspaceId={workspaceId} rootPath={root} focusToken={focusToken} focusInput={focusInput} onOpenMatch={(file, line, column) => onOpenFiles([file], 'dock', { line, column })} />
        : tree && <FileExplorer resource={tree} workspaceId={workspaceId} panelId={panelId} rootPath={root} onOpenFiles={onOpenFiles} compact />}
    </SidebarFrame>
  )
}
