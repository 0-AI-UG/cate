// Recent workspaces first, then opening a folder (on which computer, once
// there are several) and connecting to another computer. Keys from
// `useListNavigation`.

import { useMemo } from 'react'
import { X } from 'lucide-react'
import type { ActionId } from '@kernel/interaction/contract'
import { ActionKeys, ListRow, ListSection, useDialogHints, useListNavigation, IconButton } from '../../kernel/interaction'
import { clientApp } from '../app'
import { useDesktopPort } from '../desktop'
import { useMachineList } from '../../client/machines'
import { THIS_MACHINE } from '@client/machines'
import { openFolder, removeWorkspaces, selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'

interface PickerItem {
  key: string
  section: 'Recent workspaces' | 'Open' | 'Open a folder on'
  label: string
  detail?: string
  /** The action it does: its key is shown. */
  action?: ActionId
  run(): void
  /** Takes it off its computer's list, while that is connected. */
  remove?: () => void
}

export function WorkspacePicker({ autoFocus = false, onPicked, listClassName = '' }: {
  autoFocus?: boolean
  /** Bounds the list's height (it scrolls past it). */
  listClassName?: string
  /** Something was picked (the dialog closes). */
  onPicked?: () => void
}): JSX.Element {
  const app = clientApp()
  const port = useDesktopPort()
  const { machines, recent } = useMachineList(app.machines)

  const items = useMemo(() => {
    const ui = useUIStore.getState()
    const several = machines.length > 1
    // The picker stays when the native folder dialog is cancelled.
    const pickFolder = async () => {
      const root = await port?.pickFolder()
      if (!root) return
      onPicked?.()
      await openFolder(THIS_MACHINE, root)
    }
    const out: PickerItem[] = recent.map((entry) => ({
      key: entry.id,
      section: 'Recent workspaces',
      label: entry.name,
      detail: several ? machines.find((machine) => machine.key === entry.machine)?.name : undefined,
      run: () => { onPicked?.(); void selectWorkspace(entry.id) },
      remove: machines.find((machine) => machine.key === entry.machine)?.live ? () => void removeWorkspaces([entry.id]) : undefined,
    }))
    for (const machine of machines) {
      const here = machine.key === THIS_MACHINE
      if (here && !port) continue
      out.push({
        key: machine.key,
        section: several ? 'Open a folder on' : 'Open',
        label: several ? `${machine.name}…` : 'Open Folder…',
        action: here ? 'openFolder' : undefined,
        // Another computer's folders open their own dialog.
        run: () => { if (here) void pickFolder(); else ui.openFolderDialog(machine.key) },
      })
    }
    if (app.pair || app.setup) {
      out.push({ key: 'connect', section: several ? 'Open a folder on' : 'Open', label: 'Connect to a Computer…', action: 'connectComputer', run: () => ui.openConnectComputer() })
    }
    return out
  }, [machines, recent, port, onPicked, app])

  const nav = useListNavigation({ count: items.length, onPick: (index) => items[index].run(), pickLabel: 'Open' })
  useDialogHints(nav.hints)

  let lastSection: string | null = null
  return (
    <div className="flex flex-col min-h-0">
      <div
        role="listbox"
        aria-label="Open a workspace"
        tabIndex={0}
        autoFocus={autoFocus}
        // The remove buttons keep their own keys.
        onKeyDown={nav.onKeyDown}
        className={`min-h-0 overflow-y-auto outline-none ${listClassName}`}>
        {items.map((item, index) => {
          const header = item.section !== lastSection ? item.section : null
          lastSection = item.section
          return (
            <div key={item.key} className="group">
              {header && <ListSection>{header}</ListSection>}
              <div className="relative">
                <ListRow
                  {...nav.rowProps(index)}
                  label={item.label}
                  detail={item.detail}
                  trailing={item.action && <ActionKeys action={item.action} />}
                  className={`pr-7 ${item.action ? '[&::after]:!ml-2' : ''}`}
                />
                {item.remove && (
                  <IconButton
                    label={`Remove ${item.label}`}
                    size={18}
                    tone="danger"
                    onClick={item.remove}
                    className="absolute right-1.5 top-1/2 -translate-y-1/2 opacity-0 focus:opacity-100 group-hover:opacity-100"
                  >
                    <X size={13} />
                  </IconButton>
                )}
              </div>
            </div>
          )
        })}
      </div>
    </div>
  )
}
