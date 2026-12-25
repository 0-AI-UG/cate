// "Open a folder" on another machine, however it is reached: connect to it,
// then pick or create the folder and open it as a workspace.

import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react'
import { FolderList } from '../../workspace/files'
import { ListDialog, ListField, ListRow, MUTED_TEXT, Spinner, isMacKeyboard, isTextEntry, keyLabel, useListNavigation } from '../../kernel/interaction'
import { shortcutMatches, storedShortcut } from '@kernel/interaction/contract'
import { errorMessage } from '@kernel/interaction'
import type { FolderListing } from '@runtime/workspaces/contract'
import { useConnectionState } from '../../client/connections'
import { clientApp } from '../app'
import { addFolder, selectWorkspace } from '../navigation'
import { connectionActions, statusOf } from '../sidebar/connectionStatus'
import { useMachineConnection } from '../sidebar/MachineHeading'
import { useUIStore } from '../state/uiStore'
import { installTargetOf, useInstallProgress } from '../workspace/installProgress'
import { joinPath, parentDir } from '@workspace/files/contract'
import { MachineSetupView } from './MachineSetupView'
import { crumbsOf } from './paths'

/** The dialog's own key for "Go to a path…". */
const GOTO_KEY = storedShortcut('l', { command: true })

export function MachineFolderDialog(): JSX.Element | null {
  const machine = useUIStore((s) => s.folderMachine)
  return machine ? <FolderDialog key={machine} machine={machine} /> : null
}

function FolderDialog({ machine }: { machine: string }): JSX.Element {
  const { machines } = clientApp()
  const connection = useMachineConnection(machine)
  const state = useConnectionState(connection)
  const connected = state.kind === 'connected'
  const [opening, setOpening] = useState(false)
  const [listing, setListing] = useState<FolderListing | null>(null)
  const onClose = () => useUIStore.getState().openFolderDialog(null)
  /** The workspace opened last on this machine: browsing starts there. */
  const [lastPath] = useState(() => machines.getSnapshot().recent.find((entry) => entry.machine === machine)?.root)
  /** The list's `setActive`, for `open` (the list is set up below, from the listing). */
  const setActiveRow = useRef<(index: number) => void>(() => {})
  /** The path typed into "Go to a path…" while it is open. */
  const [pathInput, setPathInput] = useState<string | null>(null)
  const [newFolder, setNewFolder] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const install = useInstallProgress(listing ? null : installTargetOf(machine))
  // Set on every mount: StrictMode unmounts and remounts once in dev.
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  useEffect(() => { machines.connect(machine) }, [machines, machine])

  /** Lists `path`; null when it cannot. */
  const open = useCallback(async (path: string): Promise<FolderListing | null> => {
    setLoading(true)
    setError(null)
    try {
      const next = await machines.connect(machine).api.workspaces.listFolders({ path })
      if (!mounted.current) return null
      setListing(next)
      setActiveRow.current(0)
      setPathInput(null)
      setNewFolder(null)
      return next
    } catch (err) {
      if (mounted.current) setError(errorMessage(err, 'Could not list the folder.'))
      return null
    } finally {
      if (mounted.current) setLoading(false)
    }
  }, [machine, machines])

  // A folder that is gone since falls back to the home folder.
  const browsing = listing !== null
  useEffect(() => {
    if (!connected || browsing) return
    void (async () => { if (!(lastPath && await open(lastPath)) && mounted.current) await open('') })()
  }, [connected, browsing, lastPath, open])

  const createFolder = async () => {
    if (!listing || !newFolder?.trim()) return
    setLoading(true)
    setError(null)
    try {
      const { path } = await machines.connect(machine).api.workspaces.createFolder({ path: joinPath(listing.path, newFolder.trim()) })
      setNewFolder(null)
      await open(path)
    } catch (err) {
      setError(errorMessage(err, 'Could not create the folder.'))
      setLoading(false)
    }
  }

  const openWorkspace = async () => {
    if (!listing || opening || loading) return
    setOpening(true)
    try {
      const id = await addFolder(machine, listing.path)
      if (!id) {
        if (mounted.current) setOpening(false)
        return
      }
      onClose()
      useUIStore.getState().closeOverlay()
      useUIStore.getState().closeWorkspacePicker()
      await selectWorkspace(id)
    } catch (err) {
      if (!mounted.current) return
      setError(errorMessage(err, 'Could not open the folder.'))
      setOpening(false)
    }
  }

  const busy = opening || loading
  const listRef = useRef<HTMLDivElement>(null)
  // A clicked row or crumb is gone once the next folder lists: keys stay with the list.
  useEffect(() => {
    const list = listRef.current
    if (list && newFolder === null && pathInput === null && !list.contains(document.activeElement)) list.focus({ preventScroll: true })
  }, [listing, newFolder, pathInput, opening])
  const up = listing && parentDir(listing.path) !== listing.path ? parentDir(listing.path) : null
  const folders = listing && !loading
    ? listing.dirs.map((name) => {
      const path = joinPath(listing.path, name)
      return { name, path, detail: path === lastPath ? 'opened last' : undefined }
    })
    : null
  const gotoRow = (folders?.length ?? 0) + 2
  const startGoto = () => { if (listing && !busy) { setError(null); setPathInput(listing.path) } }
  const where = machines.machine(machine)?.name ?? 'the computer'
  const status = connected || state.kind === 'connecting' ? null : statusOf(connection, state)
  const failure = listing ? null : status ? status.message : error
  const actions = status ? connectionActions(connection, state) : failure ? [{ label: 'Try again', run: () => void open('') }] : []

  const folderCount = folders?.length ?? 0
  const newFolderRow = folderCount + 1
  /** 0: "Open this folder"; then the folders, the new-folder row and "Go to a path…".
   *  Before the folders: what to do once connecting failed. */
  const nav = useListNavigation({
    count: browsing ? gotoRow + 1 : actions.length,
    isEnabled: (index) => !browsing || (!busy && (
      index === newFolderRow ? folders !== null && newFolder === null
        : index === gotoRow ? pathInput === null
          : true)),
    numbered: browsing,
    onPick: (index) => {
      if (!browsing) actions[index].run()
      else if (index === 0) void openWorkspace()
      else if (index <= folderCount) void open(folders![index - 1].path)
      else if (index === newFolderRow) { setError(null); setNewFolder('') }
      else startGoto()
    },
    onRight: (index) => { if (browsing && index > 0 && index <= folderCount) void open(folders![index - 1].path) },
    pickLabel: 'Select',
    extraHints: browsing ? [{ keys: ['→'], label: 'Open' }] : [],
  })
  setActiveRow.current = nav.setActive

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (browsing && shortcutMatches(event, GOTO_KEY, isMacKeyboard())) { event.preventDefault(); startGoto(); return }
    // ⌫ goes up, outside the new folder's and the path's fields.
    const plain = !event.metaKey && !event.ctrlKey && !event.altKey
    if (browsing && event.key === 'Backspace' && plain && !isTextEntry(event.target)) {
      event.preventDefault()
      if (up && !busy) void open(up)
      return
    }
    nav.onKeyDown(event)
  }

  const onEscape = () => {
    if (newFolder !== null) setNewFolder(null)
    else if (pathInput !== null) setPathInput(null)
    else if (!opening) onClose()
  }

  return (
    <ListDialog
      onClose={() => { if (!opening) onClose() }}
      onEscape={onEscape}
      ariaLabel={`Open a folder on ${where}`}
      width={560}
      title={`Open a folder on ${where}`}
      hints={nav.hints}
      escapeLabel={!browsing ? 'Cancel' : newFolder !== null || pathInput !== null ? 'Back' : 'Close'}
      onKeyDown={onKeyDown}
    >
      {!browsing ? (
        <MachineSetupView where={where} install={install} error={failure} actions={actions.map((action) => action.label)} rowProps={nav.rowProps} />
      ) : (
        <div ref={listRef} role="listbox" aria-label="Folders" tabIndex={0} className="flex max-h-[54vh] min-h-0 flex-col gap-px overflow-y-auto outline-none">
          <ListRow
            icon={opening ? <Spinner size={14} /> : undefined}
            label={opening ? 'Opening' : 'Open this folder'}
            detail={listing.path}
            detailClassName={`font-mono ${MUTED_TEXT}`}
            {...nav.rowProps(0)}
            // Opening keeps the row lit, with its spinner.
            disabled={loading}
          />
          {error && <div role="alert" className="px-2.5 py-1 text-[12px] text-danger">{error}</div>}
          <FolderList
            crumbs={crumbsOf(listing.path)}
            onCrumb={(path) => void open(path)}
            canGoUp={up !== null}
            entries={folders}
            row={(index) => nav.rowProps(index + 1)}
            newFolder={newFolder}
            onNewFolder={(value) => { setError(null); setNewFolder(value) }}
            onCreateFolder={() => void createFolder()}
            disabled={busy}
            emptyLabel="No folders here."
          />
          {pathInput !== null ? (
            <form onSubmit={(e) => { e.preventDefault(); if (pathInput.trim()) void open(pathInput.trim()) }}>
              <ListField
                autoFocus
                mono
                aria-label="Folder path"
                placeholder="~"
                value={pathInput}
                disabled={busy}
                onChange={(e) => setPathInput(e.target.value)}
              />
            </form>
          ) : (
            <ListRow
              label="Go to a path…"
              detail={keyLabel(GOTO_KEY)}
              {...nav.rowProps(gotoRow)}
            />
          )}
        </div>
      )}
    </ListDialog>
  )
}
