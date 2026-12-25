// Recent workspaces first, then opening a folder (on which computer, once
// there are several) and connecting to another computer. Keys from
// `useListNavigation`.

import { useMemo } from 'react'
import { X } from 'lucide-react'
import type { ActionId } from '@kernel/interaction/contract'
import { ActionKeys, useDialogHints, useListNavigation, IconButton } from '../../kernel/interaction'
import { clientApp } from '../app'
import { useDesktopPort } from '../desktop'
import { useMachineList } from '../../client/machines'
import { THIS_MACHINE } from '@client/machines'
import { openFolder, removeWorkspace, selectWorkspace } from '../navigation'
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
      remove: machines.find((machine) => machine.key === entry.machine)?.live ? () => void removeWorkspace(entry.id) : undefined,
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
  const active = nav.active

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
              {header && <div className="px-2.5 pt-3 pb-1 text-[12px] font-medium text-muted">{header}</div>}
              <div className="relative">
                <button
                  type="button"
                  {...nav.rowProps(index)}
                  className={`w-full min-h-8 flex items-center gap-2.5 rounded-md px-2.5 py-1.5 pr-7 text-left ${item.action ? '[&::after]:!ml-2' : ''} ${index === active ? 'bg-row-selected' : ''}`}
                >
                  <span className="min-w-0 break-words text-[13px] text-primary">{item.label}</span>
                  {item.detail && <span className="min-w-0 text-[12px] text-[color-mix(in_srgb,var(--text-muted)_85%,transparent)] truncate">{item.detail}</span>}
                  {/* Holds the row number at the right when the action has no key. */}
                  {item.action && <span className="ml-auto"><ActionKeys action={item.action} /></span>}
                </button>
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
