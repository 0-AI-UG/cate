// Shortcuts page (kernel/interaction's shortcut slice): record, disable or reset the
// binding of every declared action. Edits go through the installed shortcut registry, which
// stores only the overrides in `customShortcuts`. A recorded chord already bound to
// another action says so and offers to clear the other binding.

import { useCallback, useEffect, useState } from 'react'
import { ChevronDown, RotateCcw as ArrowCounterClockwise, X } from 'lucide-react'
import { Tooltip, isMacKeyboard, matchesQuery, setShortcutRecording, useSettingsSearch, useDeclaredActions, useResolvedShortcuts } from '../../../kernel/interaction'
import { actionSpec, shortcutRegistry } from '@kernel/interaction'
import { displayString, eventShortcut, storedShortcut, type ActionId, type StoredShortcut } from '@kernel/interaction/contract'

export function ShortcutsPage(): JSX.Element {
  const shortcuts = useResolvedShortcuts()
  const { query, sectionMatched } = useSettingsSearch()
  const visibleActions = useDeclaredActions().filter(
    ({ spec }) => !spec.keyHint && (sectionMatched || matchesQuery(spec.title, query)),
  )
  const [expanded, setExpanded] = useState(false)
  // The last recorded action and the other actions bound to its new key.
  const [conflict, setConflict] = useState<{ action: ActionId; others: ActionId[] } | null>(null)
  const record = (action: ActionId, shortcut: StoredShortcut) => {
    shortcutRegistry().set(action, shortcut)
    const others = shortcutRegistry().boundTo(shortcut, isMacKeyboard(), action)
    setConflict(others.length ? { action, others } : null)
  }
  // A conflict resolved elsewhere (a reset, a settings edit) stops showing.
  const stillBound = conflict ? shortcutRegistry().boundTo(shortcuts[conflict.action] ?? storedShortcut(''), isMacKeyboard(), conflict.action) : []
  const others = conflict?.others.filter((id) => stillBound.includes(id)) ?? []
  const open = expanded || query !== ''
  const shown = open ? visibleActions : []
  return (
    <div className="flex flex-col gap-0">
      {query === '' && (
        <button
          type="button"
          onClick={() => setExpanded(!expanded)}
          aria-expanded={expanded}
          className="flex items-center justify-between py-2 text-left text-[13px] text-secondary hover:text-primary"
        >
          <span>{expanded ? 'Hide shortcuts' : `Show all ${visibleActions.length} shortcuts`}</span>
          <ChevronDown size={14} className={expanded ? 'rotate-180' : ''} />
        </button>
      )}
      {shown.map(({ id: action, spec }) => (
        <div key={action} data-srow className="flex flex-col py-2 border-b border-subtle">
        <div className="flex items-center justify-between">
          <span className="text-sm text-primary">{spec.title}</span>
          <div className="flex items-center gap-2">
            <ShortcutRecorder
              currentShortcut={shortcuts[action] ?? storedShortcut('')}
              onRecord={(shortcut) => record(action, shortcut)}
            />
            <Tooltip label="Disable shortcut">
              <button
                onClick={() => shortcutRegistry().clear(action)}
                disabled={!shortcuts[action]?.key}
                className="w-6 h-6 flex items-center justify-center rounded-[10px] hover:bg-hover text-muted hover:text-secondary disabled:opacity-30 disabled:hover:bg-transparent"
                aria-label="Disable shortcut"
              >
                <X size={12} />
              </button>
            </Tooltip>
            <Tooltip label="Reset to default">
              <button
                onClick={() => shortcutRegistry().reset(action)}
                className="w-6 h-6 flex items-center justify-center rounded-[10px] hover:bg-hover text-muted hover:text-secondary"
                aria-label="Reset to default"
              >
                <ArrowCounterClockwise size={12} />
              </button>
            </Tooltip>
          </div>
        </div>
        {conflict?.action === action && others.length > 0 && (
          <div role="alert" className="flex items-center justify-end gap-2 pt-1 text-xs text-warning">
            <span>Also bound to {others.map((id) => actionSpec(id)?.title ?? id).join(', ')}</span>
            <button
              type="button"
              onClick={() => { for (const id of others) shortcutRegistry().clear(id); setConflict(null) }}
              className="px-1.5 py-0.5 rounded-md border border-subtle text-secondary hover:bg-hover hover:text-primary"
            >
              Clear {others.length === 1 ? 'there' : 'those'}
            </button>
          </div>
        )}
        </div>
      ))}
    </div>
  )
}

interface ShortcutRecorderProps {
  currentShortcut: StoredShortcut
  onRecord: (shortcut: StoredShortcut) => void
}

/** Click, then press a chord with at least one modifier; Escape or a click
 *  elsewhere cancels. While it listens no action runs from a key
 *  (`setShortcutRecording`), and it stores the chord as this keyboard names
 *  it (`eventShortcut`: Ctrl is the primary modifier off a Mac; letters and
 *  digits by their physical key, so Option doesn't turn S into ß). */
export function ShortcutRecorder({ currentShortcut, onRecord }: ShortcutRecorderProps): JSX.Element {
  const [recording, setRecording] = useState(false)

  const handleKeyDown = useCallback((e: KeyboardEvent) => {
    if (!recording) return
    e.preventDefault()
    e.stopPropagation()
    if (e.key === 'Escape') {
      setRecording(false)
      return
    }
    if (['Meta', 'Shift', 'Alt', 'Control'].includes(e.key)) return
    const shortcut = eventShortcut(e, isMacKeyboard())
    if (!shortcut || !(shortcut.command || shortcut.control || shortcut.option)) return
    onRecord(shortcut)
    setRecording(false)
  }, [recording, onRecord])

  useEffect(() => {
    if (!recording) return
    setShortcutRecording(true)
    document.addEventListener('keydown', handleKeyDown, true)
    return () => {
      document.removeEventListener('keydown', handleKeyDown, true)
      setShortcutRecording(false)
    }
  }, [recording, handleKeyDown])

  useEffect(() => {
    if (!recording) return
    const cancel = () => setRecording(false)
    // Deferred so the click that started recording doesn't cancel it.
    const timer = setTimeout(() => document.addEventListener('click', cancel), 100)
    return () => {
      clearTimeout(timer)
      document.removeEventListener('click', cancel)
    }
  }, [recording])

  return (
    <button
      onClick={(e) => {
        e.stopPropagation()
        setRecording(true)
      }}
      className={`min-w-[80px] px-2 py-1 text-xs rounded-md border transition-colors text-center ${
        recording
          ? 'bg-focus-blue/20 border-focus-blue/50 text-focus-blue animate-pulse'
          : 'bg-surface-5 border-subtle text-primary hover:bg-hover'
      }`}
    >
      {recording ? 'Press keys...' : displayString(currentShortcut, isMacKeyboard())}
    </button>
  )
}
