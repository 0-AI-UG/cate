// The Cmd+K palette: every available command, the workspaces, the navigable
// panels of the current workspace (every window of it, from the document) and
// its files by name. With no query it lists recent files instead of searching.

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { flushSync } from 'react-dom'
import { FileText, Search as MagnifyingGlass } from 'lucide-react'
import { ActionKeys, Icon, LoadingState, Modal, ModalCard, PaletteTextInput, useListNavigation } from '../../kernel/interaction'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { useWorkspaceRoot } from '../../client/connections'
import { useDocument } from '../../client/document'
import { PanelTitle, usePanelTitles, type PanelTitleProps } from '../../client/host'
import { useWorkspaceList } from '../../client/workspaces'
import { availableActions, createPanel, creatableDefinitions, newPanelNear, panelDefinition, worktreeChoices } from '@client/host'
import { useActionsVersion } from '../../client/host/hooks'
import { getRecentFiles } from '@workspace/files/client'
import { pathDisplayName } from '@workspace/files/contract'
import { clientApp } from '../app'
import { runWindowAction } from '../actions/run'
import { canOpenFiles, openWorkspaceFile, revealPanel, selectWorkspace } from '../navigation'
import { useWindowId } from '../state/windowContext'
import { useUIStore } from '../state/uiStore'
import { commandItems, panelItems, workspaceItems, type FileItem, type PaletteItem } from './items'

const ICON_SIZE = 16

export function CommandPalette(): JSX.Element | null {
  const open = useUIStore((s) => s.commandPaletteOpen)
  if (!open) return null
  return <OpenPalette />
}

export function CommandPalettePreview(): JSX.Element {
  return <OpenPalette preview />
}

function OpenPalette({ preview = false }: { preview?: boolean }): JSX.Element {
  const setOpen = useUIStore((s) => s.setCommandPaletteOpen)
  const workspaceId = useUIStore((s) => s.selectedWorkspaceId)
  const windowId = useWindowId()
  useActionsVersion()
  const list = useWorkspaceList(clientApp().workspaces)
  const doc = useDocument(workspaceId, (d) => d)
  const root = useWorkspaceRoot(workspaceId)
  const titles = usePanelTitles(workspaceId)

  const [searchText, setSearchText] = useState('')
  const [fileResults, setFileResults] = useState<FileItem[]>([])
  const [searching, setSearching] = useState(false)
  const query = searchText.trim().toLowerCase()

  const close = useCallback(() => setOpen(false), [setOpen])

  const commands = commandItems({
    actions: availableActions({ workspaceId }),
    runAction: (action) => { runWindowAction(action) },
    inWorktree: workspaceId ? creatableDefinitions().filter((definition) => definition.creation?.inWorktree) : [],
    worktrees: worktreeChoices(doc.worktrees, root),
    create: (type, options) => {
      if (workspaceId) createPanel(workspaceId, type, { ...options, near: newPanelNear(workspaceId) })
    },
  }, query)
  const workspaces = workspaceItems(list.entries, workspaceId, query)
  const panels = useMemo(() => panelItems(doc, windowId, panelDefinition, query, titles.label), [doc, windowId, query, titles.label])

  // File names: searched with a query (debounced), recent files without one.
  const filesAvailable = !!workspaceId && canOpenFiles()
  useEffect(() => {
    if (!filesAvailable || !query) { setFileResults([]); return }
    const runtime = tryRuntimeFor(workspaceId!)
    if (!runtime) return
    setSearching(true)
    let cancelled = false
    const timer = setTimeout(() => {
      runtime.search.files({ query: searchText, maxResults: 50 }).then(
        (hits) => {
          if (cancelled) return
          setFileResults(hits.filter((h) => !h.isDirectory).map((h) => ({ kind: 'file', path: h.path, name: h.name, relativePath: h.relativePath })))
        },
        () => { if (!cancelled) setFileResults([]) },
      ).finally(() => { if (!cancelled) setSearching(false) })
    }, 200)
    return () => { cancelled = true; clearTimeout(timer); setSearching(false) }
  }, [filesAvailable, query, searchText, workspaceId])

  const recentFiles = useMemo<FileItem[]>(() => {
    if (query || !filesAvailable) return []
    return getRecentFiles(workspaceId!)
      .map((path) => ({ kind: 'file', path, name: pathDisplayName(path) || path, relativePath: path }))
  }, [query, filesAvailable, workspaceId])

  const files = query ? fileResults : recentFiles
  const flat: PaletteItem[] = [...commands, ...workspaces, ...panels, ...files]
  const total = flat.length

  // Focus stays on the list, so its digits pick rows; typing goes to the search.
  const searchRef = useRef<HTMLInputElement>(null)
  const nav = useListNavigation({ count: total, onPick: (i) => activate(flat[i]), pickLabel: 'Run', typeInto: searchRef })
  const selectedIndex = nav.active

  const activate = (item: PaletteItem): void => {
    // Close first, so an action that opens another overlay is not covered.
    flushSync(close)
    if (item.kind === 'command') item.run()
    else if (item.kind === 'workspace') void selectWorkspace(item.id)
    else if (item.kind === 'panel' && workspaceId) void revealPanel(workspaceId, item.panelId)
    else if (item.kind === 'file' && workspaceId) void openWorkspaceFile(workspaceId, item.path)
  }

  const sections: { label: string; items: PaletteItem[] }[] = [
    { label: 'Commands', items: commands },
    { label: 'Workspaces', items: workspaces },
    { label: 'Panels', items: panels },
    { label: query ? 'Files' : 'Recent Files', items: files },
  ]

  let index = 0
  const bodyClassName = 'flex min-h-0 flex-1 flex-col'
  const content = (
    <>
      <div className="p-1.5 shrink-0">
        <PaletteTextInput
          ref={searchRef}
          aria-label="Search"
          icon={<MagnifyingGlass size={15} />}
          value={searchText}
          {...nav.fieldProps}
          onChange={(e) => { setSearchText(e.target.value); nav.setActive(0) }}
          placeholder="Search commands, workspaces, panels and files"
        />
      </div>
      <div role="listbox" aria-label="Results" tabIndex={-1} data-autofocus="" className="flex-1 overflow-y-auto pb-1 outline-none">
        {total === 0 ? (
          <div className="text-muted text-[13px] text-center py-5">
            {searching ? <LoadingState label="Searching" size={14} /> : 'No results'}
          </div>
        ) : sections.map((section, sectionIndex) => {
          if (section.items.length === 0) return null
          const showSeparator = sections.slice(0, sectionIndex).some((s) => s.items.length > 0)
          return (
            <React.Fragment key={section.label}>
              {showSeparator && <div className="mx-3 my-0.5 border-t border-subtle" />}
              <div className="px-3 pt-1.5 pb-0.5 text-[11px] font-semibold text-muted">{section.label}</div>
              {section.items.map((item) => {
                const i = index++
                const selected = i === selectedIndex
                return (
                  <div
                    key={`${item.kind}:${itemKey(item)}`}
                    {...nav.rowProps(i)}
                    className={`flex items-center gap-2.5 mx-1 px-2 py-1 cursor-pointer rounded-md ${
                      selected ? 'bg-row-selected' : ''
                    }`}
                  >
                    <ItemRow item={item} panelTitle={item.kind === 'panel' && doc.panels[item.panelId] ? titles.props(doc.panels[item.panelId]) : undefined} />
                  </div>
                )
              })}
            </React.Fragment>
          )
        })}
      </div>
    </>
  )

  if (preview) {
    return (
      <div data-onboarding="command-palette" aria-hidden="true" ref={(element) => { if (element) element.inert = true }} className="w-[600px] max-w-full">
        <ModalCard bodyClassName={bodyClassName} className="max-h-[min(44vh,380px)]" hints={nav.hints} escapeHint="Close">
          {content}
        </ModalCard>
      </div>
    )
  }

  return (
    <Modal
      onClose={close}
      ariaLabel="Command palette"
      width={600}
      bodyClassName={bodyClassName}
      hints={nav.hints}
      onKeyDown={nav.onKeyDown}
      blocksShortcuts={false}
    >
      {content}
    </Modal>
  )
}

function itemKey(item: PaletteItem): string {
  switch (item.kind) {
    case 'command': return item.id
    case 'workspace': return item.id
    case 'panel': return item.panelId
    case 'file': return item.path
  }
}

function ItemRow({ item, panelTitle }: { item: PaletteItem; panelTitle?: PanelTitleProps }): JSX.Element {
  switch (item.kind) {
    case 'command':
      return <>
        <span className="shrink-0 text-secondary">{item.icon ? <Icon name={item.icon} size={ICON_SIZE} /> : <FileText size={ICON_SIZE} />}</span>
        <span className="text-[13px] text-primary flex-1 truncate">{item.title}</span>
        {item.action && <ActionKeys action={item.action} />}
      </>
    case 'workspace':
      return <>
        <span className="w-2.5 h-2.5 rounded-full shrink-0 bg-[var(--text-muted)]" />
        <div className="flex-1 min-w-0">
          <div className="text-primary text-[13px] truncate">{item.name}</div>
          {item.detail && <div className="text-muted text-[11px] truncate">{item.detail}</div>}
        </div>
        {item.current && <span className="text-[11px] text-muted">Current</span>}
      </>
    case 'panel':
      return <>
        {panelTitle && <PanelTitle {...panelTitle} iconSize={ICON_SIZE} className="text-[13px] text-primary" />}
        <span className="text-[11px] text-muted">{item.secondary}</span>
      </>
    case 'file':
      return <>
        <span className="shrink-0 text-[var(--panel-editor)]"><FileText size={ICON_SIZE} /></span>
        <div className="flex-1 min-w-0">
          <div className="text-primary text-[13px] truncate">{item.name}</div>
          <div className="text-muted text-[11px] truncate">{item.relativePath}</div>
        </div>
      </>
  }
}
