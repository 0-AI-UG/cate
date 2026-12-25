// The sidebar's workspaces, in the order the person gave them: with only this
// computer known, those in use and those not open; with several machines, each
// machine's under its heading. Click selects (and opens), Cmd/Ctrl and Shift
// build a multi-selection that Delete hides, rows drag to reorder within their
// machine, and "+" opens the Open picker.

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Plus } from 'lucide-react'
import { SearchField, SidebarHeaderButton, SidebarSectionHeader, showContextMenu } from '../../kernel/interaction'
import { useMachineList } from '../../client/machines'
import type { WorkspaceEntry } from '@client/machines'
import { clientApp } from '../app'
import { browseMachine, hideWorkspaces, selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'
import { WorkspaceRow } from './WorkspaceRow'
import { BackgroundWorkspaces } from './BackgroundWorkspaces'
import { ThreadList } from './ThreadList'
import { MachineHeading } from './MachineHeading'
import { machineGroups } from './machineGroups'
import { SidebarGroupHeader } from './SidebarGroupHeader'
import { useUiState } from '../../kernel/state'
import { useWorkspacePlacements } from './placement'
import { matchesSearch } from '@kernel/interaction/contract'

/** The ids in their new order after moving `from` to insertion slot `to`
 *  (0..n, n is after the last). */
export function moveId(ids: readonly string[], from: number, to: number): string[] {
  if (from < 0 || from >= ids.length) return [...ids]
  const next = [...ids]
  const [moved] = next.splice(from, 1)
  next.splice(to > from ? to - 1 : to, 0, moved)
  return next
}

interface WorkspaceListProps {
  headerTitle?: React.ReactNode
  headerLeadingAction?: React.ReactNode
  /** Sits just left of the "+". */
  headerTrailingAction?: React.ReactNode
}

export function WorkspaceList({ headerTitle = 'Workspaces', headerLeadingAction, headerTrailingAction }: WorkspaceListProps): JSX.Element {
  const list = clientApp().machines
  const snapshot = useMachineList(list)
  const { open } = snapshot
  const byMachine = useMemo(() => machineGroups(snapshot), [snapshot])
  const several = byMachine.length > 1
  const entries = useMemo(() => byMachine.flatMap((group) => group.entries), [byMachine])
  const { sidebarSectionsCollapsed } = useUiState()
  const selectedId = useUIStore((s) => s.selectedWorkspaceId)
  const pickerOpen = useUIStore((s) => s.openDialogOpen)
  const toggleOpenPicker = () => {
    const ui = useUIStore.getState()
    if (ui.openDialogOpen) ui.closeWorkspacePicker()
    else ui.openWorkspacePicker()
  }
  const [query, setQuery] = useState('')
  const [multiSelected, setMultiSelected] = useState<Set<string>>(new Set())
  // Workspaces show their panels unless collapsed here.
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set())
  /** Where a dragged row would land: before or after this one. */
  const [insertAt, setInsertAt] = useState<{ id: string; after: boolean } | null>(null)
  const anchorRef = useRef<number | null>(null)
  /** The workspace being dragged; it stays on its machine. */
  const dragged = useRef<WorkspaceEntry | null>(null)

  useEffect(() => {
    setMultiSelected((prev) => {
      const ids = new Set(entries.map((e) => e.id))
      const kept = new Set([...prev].filter((id) => ids.has(id)))
      return kept.size === prev.size ? prev : kept
    })
  }, [entries])

  const handleClick = useCallback((index: number, id: string, e?: React.MouseEvent) => {
    if (e?.shiftKey && anchorRef.current !== null) {
      const start = Math.min(anchorRef.current, index)
      const end = Math.max(anchorRef.current, index)
      setMultiSelected(new Set(entries.slice(start, end + 1).map((w) => w.id)))
      return
    }
    if (e?.metaKey || e?.ctrlKey) {
      setMultiSelected((prev) => {
        const next = new Set(prev)
        if (next.has(id)) next.delete(id)
        else next.add(id)
        return next
      })
      anchorRef.current = index
      return
    }
    setMultiSelected(new Set())
    anchorRef.current = index
    useUIStore.getState().closeOverlay()
    void selectWorkspace(id)
  }, [entries])

  const hideSelected = useCallback(() => {
    void hideWorkspaces([...multiSelected])
    setMultiSelected(new Set())
    anchorRef.current = null
  }, [multiSelected])

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if ((e.key === 'Delete' || e.key === 'Backspace') && multiSelected.size > 0) {
      e.preventDefault()
      hideSelected()
    }
    if (e.key === 'Escape' && multiSelected.size > 0) {
      e.preventDefault()
      setMultiSelected(new Set())
    }
  }

  const handleBulkContextMenu = async (e: React.MouseEvent, id: string): Promise<boolean> => {
    if (multiSelected.size < 2 || !multiSelected.has(id)) return false
    e.preventDefault()
    e.stopPropagation()
    const choice = await showContextMenu([{ id: 'hide-selected', label: `Hide ${multiSelected.size} Workspaces on This Device` }])
    if (choice === 'hide-selected') hideSelected()
    return true
  }

  const toggleExpanded = (id: string) => setCollapsed((prev) => {
    const next = new Set(prev)
    if (next.has(id)) next.delete(id)
    else next.add(id)
    return next
  })

  // In use (connected, connecting, briefly reconnecting) or not open; those
  // that run although this device hides them are BackgroundWorkspaces.
  const placements = useWorkspacePlacements(entries)
  // The search narrows them by name, like the threads.
  // Reordering a filtered list is ambiguous, so rows don't drag meanwhile.
  const searching = query.trim() !== ''
  const isShown = (e: WorkspaceEntry) => matchesSearch(query, e.name)
  const groups = several
    ? byMachine.map((group) => ({ id: `machine:${group.machine.key}`, title: group.machine.name, machine: group.machine, empty: group.entries.length === 0, entries: group.entries.filter(isShown) }))
      .filter((group) => !searching || group.entries.length > 0)
    : [
      { id: 'workspaces', title: 'Workspaces', machine: null, empty: false, entries: entries.filter((e) => isShown(e) && placements.get(e.id) === 'inUse') },
      { id: 'notOpen', title: 'Not open', machine: null, empty: false, entries: entries.filter((e) => isShown(e) && placements.get(e.id) === 'notOpen') },
    ].filter((group) => group.entries.length > 0)

  const inLowerHalf = (e: React.DragEvent): boolean => {
    const rect = e.currentTarget.getBoundingClientRect()
    return e.clientY > rect.top + rect.height / 2
  }

  return (
    <div className="flex flex-col h-full" tabIndex={-1} data-sidebar-keynav onKeyDown={handleKeyDown}>
      <SidebarSectionHeader
        title={headerTitle}
        actionsClassName="-mr-1"
        large
        leadingAction={headerLeadingAction}
        actions={(<>
          <SidebarHeaderButton action="openWorkspace" onClick={toggleOpenPicker} aria-label="Open Workspace…" aria-expanded={pickerOpen} className="!my-0" style={{ width: 24, height: 24 }}>
            <Plus size={16} />
          </SidebarHeaderButton>
          {headerTrailingAction}
        </>)}
      />
      {entries.length > 0 && (
        <div className="shrink-0 px-2 pt-1 pb-1">
          <SearchField aria-label="Search" value={query} onValueChange={setQuery}
            containerClassName="!h-7 !px-1 !border-transparent !bg-transparent hover:!bg-[color-mix(in_srgb,var(--text-primary)_5%,transparent)] focus-within:!bg-[color-mix(in_srgb,var(--text-primary)_7%,transparent)]" />
        </div>
      )}
      {entries.length === 0 && !several ? (
        <div className="flex-1 overflow-y-auto pb-20" role="tree" aria-label="Workspaces">
          <p className="px-4 py-8 text-center text-xs text-muted">No workspaces yet</p>
          <BackgroundWorkspaces />
        </div>
      ) : (
        <ThreadList entries={entries} open={open} query={query} footer={<BackgroundWorkspaces query={query} />}>
          <div className="pb-1" role="tree" aria-label="Workspaces">
            {groups.map((group) => {
              const collapsedGroup = sidebarSectionsCollapsed.includes(group.id)
              return (
              <div key={group.id} role="group" aria-label={group.title}>
                {group.machine
                  ? <MachineHeading machine={group.machine} sectionId={group.id} collapsed={collapsedGroup} />
                  : <SidebarGroupHeader id={group.id} collapsed={collapsedGroup} className="gap-1.5 px-3 pt-4 pb-1 text-xs text-muted">{group.title}</SidebarGroupHeader>}
                {!collapsedGroup && group.machine && group.empty && (
                  <button type="button" onClick={() => void browseMachine(group.machine!.key)}
                    className="mx-2 my-1 flex h-8 w-[calc(100%-16px)] items-center rounded-md px-2 text-left text-[13px] text-muted hover:bg-hover hover:text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-strong">
                    Open a folder…
                  </button>
                )}
        {!collapsedGroup && group.entries.map((entry) => {
          const index = entries.indexOf(entry)
          const takesDrop = () => !searching && dragged.current?.machine === entry.machine
          return (
            <div
              key={entry.id}
              className="relative"
              draggable={multiSelected.size === 0 && !searching}
              onDragStart={(e) => {
                dragged.current = entry
                e.dataTransfer.setData('text/plain', String(index))
                e.dataTransfer.effectAllowed = 'move'
              }}
              onDragOver={(e) => {
                if (!takesDrop()) return
                e.preventDefault()
                e.dataTransfer.dropEffect = 'move'
                setInsertAt({ id: entry.id, after: inLowerHalf(e) })
              }}
              onDrop={(e) => {
                if (!takesDrop()) return
                e.preventDefault()
                const from = entries.indexOf(dragged.current!)
                const to = inLowerHalf(e) ? index + 1 : index
                setInsertAt(null)
                void list.reorder(moveId(entries.map((w) => w.id), from, to))
              }}
              onDragEnd={() => { dragged.current = null; setInsertAt(null) }}
            >
              {insertAt?.id === entry.id && !insertAt.after && <div className="absolute left-0 right-0 top-0 h-0.5 bg-drop-line z-10 pointer-events-none" />}
              {insertAt?.id === entry.id && insertAt.after && <div className="absolute left-0 right-0 bottom-0 h-0.5 bg-drop-line z-10 pointer-events-none" />}
              <WorkspaceRow
                entry={entry}
                isOpen={open.includes(entry.id)}
                available={placements.get(entry.id) === 'inUse'}
                underMachine={several}
                isSelected={entry.id === selectedId}
                isMultiSelected={multiSelected.has(entry.id)}
                isExpanded={!collapsed.has(entry.id)}
                onToggleExpand={() => toggleExpanded(entry.id)}
                onClick={(e) => handleClick(index, entry.id, e)}
                onBulkContextMenu={(e) => handleBulkContextMenu(e, entry.id)}
              />
            </div>
          )
        })}
              </div>
              )
            })}
          </div>
        </ThreadList>
      )}
    </div>
  )
}
