// One workspace in the sidebar: its row (name, connection state, panel count,
// menu) and, expanded, its panel tree from the document: canvases with their
// panels, top-level panels, the panels of its other windows, and its skills.

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { ChevronRight as CaretRight, Folder, Globe, Server } from 'lucide-react'
import { MoreButton, showContextMenu, Tooltip, useSweep } from '../../kernel/interaction'
import { declaredActions } from '@kernel/interaction'
import type { ContextMenuItem, MenuAnchor } from '@kernel/interaction/contract'
import { useConnectionState, useWorkspaceRoot } from '../../client/connections'
import { useDocument } from '../../client/document'
import { actionSupported, canRunAction, closePanels, panelRowLabel, renamePanel, runAction } from '@client/host'
import { machineOf, type WorkspaceEntry } from '@client/workspaces'
import type { PanelRecord } from '@workspace/document/contract'
import { InlineEditInput, canvasKey, toggleCollapsed, useTreeCollapseStore } from '../../workspace/files'
import { PanelIcon, PanelTitle, panelTitleLabel, showPanelMenu, usePanelTitles, type PanelDecoration } from '../../client/host'
import { clientApp } from '../app'
import { revealPanel, selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'
import { useWindowId } from '../state/windowContext'
import { WorkspaceStatus } from './connectionStatus'
import { ShareSlot } from './ShareSlot'
import { workspacePanelTree, type WindowTree } from './panelTree'

const isMiddleClick = (e: React.MouseEvent): boolean => e.button === 1

interface WorkspaceRowProps {
  entry: WorkspaceEntry
  isOpen: boolean
  /** In use (`workspacePlacement`); false: listed under Not open. */
  available?: boolean
  isSelected: boolean
  isMultiSelected?: boolean
  isExpanded: boolean
  onToggleExpand: () => void
  onClick: (e?: React.MouseEvent) => void
  /** Handles a right-click on a multi-selection; true when it did. */
  onBulkContextMenu?: (e: React.MouseEvent) => Promise<boolean>
}

interface RenameState {
  panelId: string
  value: string
}

/** A folder for this computer's workspaces, a server for another computer's and a link for shared ones. */
function WorkspaceGlyph({ kind }: { kind: string }): JSX.Element {
  if (kind === 'paired') return <span aria-hidden="true" className="flex h-5 w-5 shrink-0 items-center justify-center rounded bg-[color-mix(in_srgb,var(--text-primary)_10%,transparent)] text-primary"><Globe size={13} /></span>
  if (kind === 'local') return <span aria-hidden="true" className="flex h-5 w-5 shrink-0 items-center justify-center text-muted"><Folder size={15} /></span>
  return <span aria-hidden="true" className="flex h-5 w-5 shrink-0 items-center justify-center text-muted"><Server size={15} /></span>
}

export function WorkspaceRow({
  entry,
  isOpen,
  available = true,
  isSelected,
  isMultiSelected = false,
  isExpanded,
  onToggleExpand,
  onClick,
  onBulkContextMenu,
}: WorkspaceRowProps): JSX.Element {
  const workspaceId = entry.id
  const app = clientApp()
  const connection = app.connections.get(workspaceId)
  const windowId = useWindowId()
  const doc = useDocument(isOpen ? workspaceId : null, (d) => d)
  const rootPath = useWorkspaceRoot(isOpen ? workspaceId : null) || undefined
  const tree = useMemo(() => workspacePanelTree(doc, { windowId, rootPath }), [doc, windowId, rootPath])
  const titles = usePanelTitles(isOpen ? workspaceId : null)
  const collapsed = useTreeCollapseStore((s) => s.collapsed)

  const [renamingWorkspace, setRenamingWorkspace] = useState<string | null>(null)
  const [rename, setRename] = useState<RenameState | null>(null)
  const [menuOpen, setMenuOpen] = useState(false)
  const renameInputRef = useRef<HTMLInputElement>(null)

  // Focus and select once when renaming starts, not on every keystroke.
  const renamingOpen = renamingWorkspace !== null
  useEffect(() => {
    if (!renamingOpen) return
    renameInputRef.current?.focus()
    renameInputRef.current?.select()
  }, [renamingOpen])

  const beginRename = useCallback(() => setRenamingWorkspace(entry.name), [entry.name])

  const submitWorkspaceRename = () => {
    const name = renamingWorkspace?.trim()
    if (name && name !== entry.name) void app.workspaces.rename(workspaceId, name)
    setRenamingWorkspace(null)
  }

  // A rename asked for elsewhere (the workspace actions, the palette).
  const renameRequested = useUIStore((s) => s.renamingWorkspaceId === workspaceId)
  useEffect(() => {
    if (!renameRequested) return
    useUIStore.getState().renameWorkspace(null)
    beginRename()
  }, [renameRequested, beginRename])

  /** The workspace's menu: the declared workspace actions that run here,
   *  destructive ones last. A right click opens it at the pointer, the "⋯"
   *  under itself. */
  const openWorkspaceMenu = async (anchor?: MenuAnchor) => {
    const context = { workspaceId }
    const actions = declaredActions().filter(({ id, spec }) => spec.contextMenus?.includes('workspace') && actionSupported(id))
    const item = ({ id, spec }: (typeof actions)[number]): ContextMenuItem => ({ id, label: spec.title, action: id, enabled: canRunAction(id, context) })
    const destructive = actions.filter(({ spec }) => spec.danger)
    const items: ContextMenuItem[] = [
      { id: 'select', label: 'Select Workspace', enabled: !isSelected },
      { type: 'separator' },
      ...actions.filter(({ spec }) => !spec.danger).map(item),
      ...(destructive.length > 0 ? [{ type: 'separator' as const }, ...destructive.map(item)] : []),
    ]
    setMenuOpen(true)
    const id = await showContextMenu(items, { anchor })
    setMenuOpen(false)
    if (id === 'select') void selectWorkspace(workspaceId)
    else if (id) void runAction(id, context)
  }

  const handleContextMenu = async (e: React.MouseEvent) => {
    if (onBulkContextMenu && (await onBulkContextMenu(e))) return
    e.preventDefault()
    e.stopPropagation()
    await openWorkspaceMenu()
  }

  const beginPanelRename = (record: PanelRecord) => setRename({ panelId: record.id, value: panelRowLabel(record) })

  /** The panel's menu, the same as its tab's; a rename edits this row. */
  const handlePanelMenu = async (e: React.MouseEvent, record: PanelRecord) => {
    e.preventDefault()
    e.stopPropagation()
    await showPanelMenu(workspaceId, record.id, { rename: () => beginPanelRename(record) })
  }

  const submitPanelRename = () => {
    if (rename) renamePanel(workspaceId, rename.panelId, rename.value)
    setRename(null)
  }

  const renderPanel = (record: PanelRecord, indent: boolean) => (
    <WorkspacePanelRow
      key={record.id}
      record={record}
      indent={indent}
      decoration={titles.decorations[record.id]}
      worktreeKey={titles.props(record).worktreeKey}
      onClick={(e) => { e.stopPropagation(); void revealPanel(workspaceId, record.id) }}
      onClose={() => void closePanels(workspaceId, [record.id])}
      onContextMenu={(e) => void handlePanelMenu(e, record)}
      rename={rename?.panelId === record.id ? {
        value: rename.value,
        onChange: (value) => setRename({ ...rename, value }),
        onSubmit: submitPanelRename,
        onCancel: () => setRename(null),
      } : null}
      onBeginRename={() => beginPanelRename(record)}
    />
  )

  const renderWindow = (w: WindowTree) => (
    <React.Fragment key={w.windowId}>
      {w.canvases.map(({ record, children }) => {
        const isCollapsed = collapsed.has(canvasKey(workspaceId, record.id))
        return (
          <React.Fragment key={record.id}>
            <CanvasRow
              record={record}
              hasChildren={children.length > 0}
              collapsed={isCollapsed}
              onToggle={() => toggleCollapsed(canvasKey(workspaceId, record.id))}
              onClick={(e) => { e.stopPropagation(); void revealPanel(workspaceId, record.id) }}
              onContextMenu={(e) => void handlePanelMenu(e, record)}
            />
            {!isCollapsed && children.map((child) => renderPanel(child, true))}
          </React.Fragment>
        )
      })}
      {w.topLevel.map((record) => renderPanel(record, false))}
    </React.Fragment>
  )

  const location = machineOf(entry)
  const displayTitle = entry.name
  // Only a connected workspace shows its tree: the document mirror outlives a
  // dropped connection (it resumes from it), the sidebar does not show it.
  const connected = useConnectionState(isOpen ? connection : undefined).kind === 'connected'
  const canExpand = connected && tree.count > 0
  // The panels, as small icons, while collapsed.
  const collapsedRecords = tree.primary.canvases.flatMap(({ record, children }) => [record, ...children]).concat(tree.primary.topLevel)
  // A busy icon there pulses once with each shimmer sweep.
  useSweep(!isExpanded && canExpand && collapsedRecords.slice(0, 8).some((record) => titles.decorations[record.id]?.busy))

  return (
    <div
      onContextMenu={(e) => void handleContextMenu(e)}
      data-workspace-id={workspaceId}
      // One card per workspace, like a thread: its header and its panels.
      className={`mx-2 my-1 rounded-md pb-1 transition-colors ${entry.kind !== 'local' ? 'border-l-2 border-[color-mix(in_srgb,var(--text-primary)_30%,transparent)] bg-[color-mix(in_srgb,var(--text-primary)_4%,transparent)]' : ''} ${
        isMultiSelected || menuOpen
          ? 'bg-[color-mix(in_srgb,var(--surface-2)_50%,transparent)]'
          : 'hover:bg-[color-mix(in_srgb,var(--surface-2)_50%,transparent)]'
      }`}
    >
      <div
        className={`group flex items-center gap-1.5 h-9 px-1 cursor-pointer outline-none ${
          isSelected || isMultiSelected ? 'text-primary' : 'text-secondary hover:text-primary'
        }`}
        onClick={(e) => onClick(e)}
        aria-selected={isSelected}
        role="treeitem"
        aria-expanded={canExpand ? isExpanded : undefined}
      >
        {canExpand
          ? (
            <button type="button" aria-label={isExpanded ? 'Collapse workspace' : 'Expand workspace'}
              onClick={(e) => { e.stopPropagation(); onToggleExpand() }}
              className="flex-shrink-0 rounded p-0.5 -m-0.5 hover:text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-strong">
              <WorkspaceGlyph kind={entry.kind} />
            </button>
          )
          : <WorkspaceGlyph kind={entry.kind} />}
        {renamingWorkspace !== null ? (
          <InlineEditInput
            ref={renameInputRef}
            className="flex-1 min-w-0 text-[14px] bg-surface-3 border border-subtle rounded px-1 py-0 outline-none text-primary"
            value={renamingWorkspace}
            onChange={setRenamingWorkspace}
            onSubmit={submitWorkspaceRename}
            onCancel={() => setRenamingWorkspace(null)}
          />
        ) : (
          <span
            className={`flex-1 min-w-0 text-[13px] text-secondary truncate ${available ? '' : 'opacity-70'} ${isSelected ? 'cursor-text' : ''}`}
            title={isSelected ? 'Rename workspace' : rootPath ?? displayTitle}
            onClick={(e) => {
              if (e.shiftKey || e.metaKey || e.ctrlKey || !isSelected) return
              e.stopPropagation()
              beginRename()
            }}
            onDoubleClick={(e) => { e.stopPropagation(); beginRename() }}
          >
            {displayTitle}
          </span>
        )}
        <WorkspaceStatus connection={isOpen ? connection : undefined} />
        {entry.kind !== 'local' && (
          <span className="flex max-w-28 shrink-0 items-center gap-1 rounded-full bg-[color-mix(in_srgb,var(--text-primary)_8%,transparent)] px-1.5 py-0.5 text-[10px] text-secondary" title={entry.kind === 'paired' ? 'Shared workspace, running on another computer' : 'Workspace on another computer'}>
            {entry.kind === 'paired' ? <Globe size={10} className="shrink-0" /> : <Server size={10} className="shrink-0" />}
            <span className="truncate">{'label' in location ? location.label ?? 'Remote computer' : ''}</span>
          </span>
        )}
        <ShareSlot workspaceId={workspaceId} isOpen={isOpen} onShare={() => void runAction('shareWorkspace', { workspaceId })} />
        <MoreButton
          label="Workspace actions"
          open={menuOpen}
          onOpen={(anchor) => void openWorkspaceMenu(anchor)}
          // Always takes its width, so hovering never moves the share slot.
          className={`flex-shrink-0 w-5 h-5 flex items-center justify-center text-secondary hover:text-primary transition-opacity focus:outline-none focus-visible:opacity-100 hover:!opacity-100 ${menuOpen ? 'opacity-100' : 'opacity-0 group-hover:opacity-80'}`}
        />
      </div>
      {!isExpanded && canExpand && (
        <div className="flex items-center justify-start gap-0.5 pl-[7px] pr-2.5 pb-1.5 text-muted" aria-label={`${tree.count} panels`}>
          {collapsedRecords.slice(0, 8).map((record) => (
            <Tooltip key={record.id} label={panelTitleLabel(record, titles.decorations[record.id])}>
            <button
              type="button"
              aria-label={panelTitleLabel(record, titles.decorations[record.id])}
              data-panel-id={record.id}
              onClick={(e) => { e.stopPropagation(); void revealPanel(workspaceId, record.id) }}
              className={`flex h-5 w-5 items-center justify-center rounded-md transition-colors hover:bg-hover hover:text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-strong ${
                titles.decorations[record.id]?.logo ? '' : 'opacity-80 hover:opacity-100'
              } ${titles.decorations[record.id]?.busy ? 'cate-sweep-pulse' : ''}`}
            >
              <PanelIcon type={record.type} size={11} logo={titles.decorations[record.id]?.logo} logoAlt={titles.decorations[record.id]?.logoAlt} />
            </button>
            </Tooltip>
          ))}
          {collapsedRecords.length > 8 && <span className="text-[11px]">+{collapsedRecords.length - 8}</span>}
        </div>
      )}
      {isExpanded && canExpand && (
        <div className="flex flex-col" role="group">
          {renderWindow(tree.primary)}
          {tree.others.length > 0 && (
            <>
              <div className="flex items-center gap-1.5 h-6 pl-7 pr-2 text-[11px] text-muted opacity-70">
                <span className="truncate">Other windows</span>
              </div>
              {tree.others.map(renderWindow)}
            </>
          )}
        </div>
      )}
    </div>
  )
}

interface PanelRowRename {
  value: string
  onChange: (value: string) => void
  onSubmit: () => void
  onCancel: () => void
}

interface WorkspacePanelRowProps {
  record: PanelRecord
  indent: boolean
  decoration?: PanelDecoration
  /** The panel's worktree palette key, when worktrees are told apart. */
  worktreeKey?: string
  onClick: (e: React.MouseEvent) => void
  /** Middle-click closes. */
  onClose?: () => void
  onContextMenu?: (e: React.MouseEvent) => void
  rename?: PanelRowRename | null
  onBeginRename?: () => void
}

export function WorkspacePanelRow({
  record,
  indent,
  decoration,
  worktreeKey,
  onClick,
  onClose,
  onContextMenu,
  rename,
  onBeginRename,
}: WorkspacePanelRowProps): JSX.Element {
  const label = panelTitleLabel(record, decoration)
  const inputRef = useRef<HTMLInputElement>(null)
  const renaming = !!rename
  useEffect(() => {
    if (renaming) { inputRef.current?.focus(); inputRef.current?.select() }
  }, [renaming])

  return (
    <Tooltip label={label} placement="right">
    <button
      className={`group/panel mx-1.5 my-0.5 rounded-lg flex items-center gap-1.5 h-7 pr-2 text-[13px] hover:bg-hover text-left min-w-0 focus:outline-none ${
        indent ? 'pl-10' : 'pl-7'
      } text-muted hover:text-primary`}
      onClick={onClick}
      onContextMenu={onContextMenu}
      onMouseDown={(e) => { if (isMiddleClick(e)) e.preventDefault() }}
      onAuxClick={(e) => {
        if (isMiddleClick(e) && onClose) {
          e.preventDefault()
          e.stopPropagation()
          onClose()
        }
      }}
      data-panel-id={record.id}
    >
      <PanelTitle record={record} decoration={decoration} worktreeKey={worktreeKey} iconSize={11}
        onDoubleClick={(event) => { event.stopPropagation(); onBeginRename?.() }}>
        {rename ? <InlineEditInput
          ref={inputRef}
          className="flex-1 min-w-0 text-[13px] bg-surface-3 border border-subtle rounded px-1 py-0 outline-none text-primary"
          value={rename.value}
          onChange={rename.onChange}
          onSubmit={rename.onSubmit}
          onCancel={rename.onCancel}
        /> : undefined}
      </PanelTitle>
    </button>
    </Tooltip>
  )
}

function CanvasRow({ record, hasChildren, collapsed, onToggle, onClick, onContextMenu }: {
  record: PanelRecord
  hasChildren: boolean
  collapsed: boolean
  onToggle: () => void
  onClick: (e: React.MouseEvent) => void
  onContextMenu: (e: React.MouseEvent) => void
}): JSX.Element {
  const label = panelRowLabel(record)
  return (
    <Tooltip label={label} placement="right">
    <div
      role="button"
      tabIndex={0}
      className="group/panel mx-1.5 my-0.5 rounded-lg flex items-center gap-1.5 h-7 pl-3 pr-2 text-[13px] text-muted hover:text-primary hover:bg-hover text-left min-w-0 cursor-pointer focus:outline-none"
      onClick={onClick}
      onContextMenu={onContextMenu}
      onKeyDown={(e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault()
          onClick(e as unknown as React.MouseEvent)
        }
      }}
      data-panel-id={record.id}
    >
      {hasChildren ? (
        <button
          type="button"
          className="flex-shrink-0 flex items-center justify-center w-[10px] text-muted hover:text-primary focus:outline-none"
          onClick={(e) => { e.stopPropagation(); onToggle() }}
          aria-label={collapsed ? 'Expand canvas' : 'Collapse canvas'}
        >
          <CaretRight size={10} className={`transition-transform ${collapsed ? '' : 'rotate-90'}`} />
        </button>
      ) : (
        <span className="flex-shrink-0 w-[10px]" />
      )}
      <PanelTitle record={record} iconSize={11} />
    </div>
    </Tooltip>
  )
}
