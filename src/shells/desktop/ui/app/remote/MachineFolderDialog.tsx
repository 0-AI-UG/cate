// "Open a workspace" on a machine this device runs commands on (SSH, WSL):
// check (and, the first time, install) the runtime there, shown on its own,
// then pick or create the folder and open it as a workspace. Its connection runs the machine's
// bridge, which starts the runtime whenever nothing answers.

import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react'
import { AlertCircle, CornerDownRight, FolderOpen, RotateCw, Server } from 'lucide-react'
import { FolderList } from '../../workspace/files'
import { ListDialog, ListField, ListRow, MUTED_TEXT, Spinner, isMacKeyboard, isTextEntry, keyLabel, useListNavigation, type ListRowNavProps } from '../../kernel/interaction'
import { shortcutMatches, storedShortcut } from '@kernel/interaction/contract'
import { errorMessage } from '@kernel/interaction'
import { machineKey, machineLabel, type Machine, type MachineSetup, type RuntimeInstallProgress, type SshDirListing } from '@runtime/daemon/contract'
import { clientApp } from '../app'
import { selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'
import { InstallProgressView, useInstallProgress } from '../workspace/installProgress'
import { crumbsOf, joinPath, parentPath } from './paths'

/** The dialog's own key for "Go to a path…". */
const GOTO_KEY = storedShortcut('l', { command: true })

type Step = 'checking' | 'browse' | 'opening'

export function MachineFolderDialog({ machine, setup, lastPath, onReady, onOpened, onClose }: {
  machine: Machine
  setup: MachineSetup
  /** The folder opened last on this machine, listed first. */
  lastPath?: string
  /** The machine answered and has the runtime. */
  onReady?: () => void
  onOpened?: (path: string) => void
  onClose: () => void
}): JSX.Element {
  const [step, setStep] = useState<Step>('checking')
  const [listing, setListing] = useState<SshDirListing | null>(null)
  /** The list's `setActive`, for `open` (the list is set up below, from the listing). */
  const setActiveRow = useRef<(index: number) => void>(() => {})
  const [home, setHome] = useState('')
  /** The path typed into "Go to a path…" while it is open. */
  const [pathInput, setPathInput] = useState<string | null>(null)
  const [newFolder, setNewFolder] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [attempt, setAttempt] = useState(0)
  const install = useInstallProgress(step === 'checking' ? machineKey(machine) : null)
  // Set on every mount: StrictMode unmounts and remounts once in dev.
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  // Read when the check ends, so a new callback does not check again.
  const ready = useRef({ onReady, lastPath })
  ready.current = { onReady, lastPath }

  /** Lists `path`; null when it cannot. */
  const open = useCallback(async (path: string): Promise<SshDirListing | null> => {
    setLoading(true)
    setError(null)
    try {
      const next = await setup.listDir(machine, path)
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
  }, [machine, setup])

  // Each run owns its check: its cleanup drops what it reports and stops what
  // still runs on the machine (an install can take minutes), so a run
  // cancelled by StrictMode or a close never reaches the dialog.
  useEffect(() => {
    let ignore = false
    setStep('checking')
    setError(null)
    void (async () => {
      try {
        const status = await setup.ensureRuntime(machine)
        if (ignore) return
        setHome(status.home)
        setStep('browse')
        const { onReady, lastPath } = ready.current
        onReady?.()
        // A folder that is gone since falls back to the home folder.
        if (!(lastPath && await open(lastPath)) && !ignore) await open(status.home)
      } catch (err) {
        if (!ignore) setError(errorMessage(err, 'Could not set up the machine.'))
      }
    })()
    return () => {
      ignore = true
      void setup.cancel(machine).catch(() => {})
    }
  }, [machine, open, setup, attempt])

  const createFolder = async () => {
    if (!listing || !newFolder?.trim()) return
    setLoading(true)
    setError(null)
    try {
      const created = await setup.mkdir(machine, joinPath(listing.path, newFolder.trim()))
      setNewFolder(null)
      await open(created)
    } catch (err) {
      setError(errorMessage(err, 'Could not create the folder.'))
      setLoading(false)
    }
  }

  const openWorkspace = async () => {
    const target = listing
    if (!target || step !== 'browse' || loading) return
    setStep('opening')
    try {
      const entry = await clientApp().workspaces.addMachine(machine, target.path)
      onOpened?.(target.path)
      onClose()
      useUIStore.getState().closeOverlay()
      useUIStore.getState().closeWorkspacePicker()
      await selectWorkspace(entry.id)
    } catch (err) {
      if (!mounted.current) return
      setError(errorMessage(err, 'Could not open the folder.'))
      setStep('browse')
    }
  }

  const busy = step !== 'browse' || loading
  const listRef = useRef<HTMLDivElement>(null)
  // A clicked row or crumb is gone once the next folder lists: keys stay with the list.
  useEffect(() => {
    const list = listRef.current
    if (list && newFolder === null && pathInput === null && !list.contains(document.activeElement)) list.focus({ preventScroll: true })
  }, [listing, newFolder, pathInput, step])
  const up = listing && parentPath(listing.path) !== listing.path ? parentPath(listing.path) : null
  const folders = listing && !loading
    ? listing.dirs.map((name) => {
      const path = joinPath(listing.path, name)
      return { name, path, detail: path === lastPath ? 'opened last' : undefined }
    })
    : null
  const gotoRow = (folders?.length ?? 0) + 2
  const startGoto = () => { if (listing && !busy) { setError(null); setPathInput(listing.path) } }
  const where = machineLabel(machine)
  const kind = machine.kind === 'ssh' ? 'SSH' : 'WSL'

  const folderCount = folders?.length ?? 0
  const newFolderRow = folderCount + 1
  /** 0: "Open this folder"; then the folders, the new-folder row and "Go to a path…".
   *  While checking: "Try again" once it failed. */
  const nav = useListNavigation({
    count: step === 'checking' ? (error ? 1 : 0) : gotoRow + 1,
    isEnabled: (index) => step === 'checking' || (!busy && !!listing && (
      index === newFolderRow ? folders !== null && newFolder === null
        : index === gotoRow ? pathInput === null
          : true)),
    numbered: step !== 'checking',
    onPick: (index) => {
      if (step === 'checking') setAttempt((n) => n + 1)
      else if (index === 0) void openWorkspace()
      else if (index <= folderCount) void open(folders![index - 1].path)
      else if (index === newFolderRow) { setError(null); setNewFolder('') }
      else startGoto()
    },
    onRight: (index) => { if (step !== 'checking' && index > 0 && index <= folderCount) void open(folders![index - 1].path) },
    pickLabel: step === 'checking' ? 'Try again' : 'Select',
    extraHints: step === 'checking' ? [] : [{ keys: ['→'], label: 'Open' }],
  })
  setActiveRow.current = nav.setActive

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (step !== 'checking' && shortcutMatches(event, GOTO_KEY, isMacKeyboard())) { event.preventDefault(); startGoto(); return }
    // ⌫ goes up, outside the new folder's and the path's fields.
    const plain = !event.metaKey && !event.ctrlKey && !event.altKey
    if (step !== 'checking' && event.key === 'Backspace' && plain && !isTextEntry(event.target)) {
      event.preventDefault()
      if (up && !busy) void open(up)
      return
    }
    nav.onKeyDown(event)
  }

  const onEscape = () => {
    if (newFolder !== null) setNewFolder(null)
    else if (pathInput !== null) setPathInput(null)
    else if (step !== 'opening') onClose()
  }

  return (
    <ListDialog
      onClose={() => { if (step !== 'opening') onClose() }}
      onEscape={onEscape}
      ariaLabel={`Open a workspace on ${where}`}
      width={560}
      icon={<Server size={16} />}
      title={`Open a workspace on ${where}`}
      subtitle={`${kind} · ${step === 'checking' ? (error ? 'not ready' : 'connecting') : 'runtime ready'}`}
      hints={nav.hints}
      escapeLabel={step === 'checking' ? 'Cancel' : newFolder !== null || pathInput !== null ? 'Back' : 'Close'}
      onKeyDown={onKeyDown}
    >
      {step === 'checking' ? (
        <MachineSetupView
          where={where}
          install={install}
          error={error}
          retry={nav.rowProps(0)}
        />
      ) : (
        <div ref={listRef} role="listbox" aria-label="Folders" tabIndex={0} className="flex max-h-[54vh] min-h-0 flex-col gap-px overflow-y-auto outline-none">
          <ListRow
            icon={step === 'opening' ? <Spinner size={14} /> : <FolderOpen size={14} />}
            label={step === 'opening' ? 'Opening…' : 'Open this folder'}
            detail={listing?.path}
            detailClassName={`font-mono ${MUTED_TEXT}`}
            {...nav.rowProps(0)}
            // Opening keeps the row lit, with its spinner.
            disabled={(busy && step !== 'opening') || !listing}
          />
          {error && <div role="alert" className="px-2.5 py-1 text-[12px] text-danger">{error}</div>}
          <FolderList
            crumbs={listing ? crumbsOf(listing.path) : []}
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
                icon={<CornerDownRight size={14} />}
                aria-label="Folder path"
                placeholder={home}
                value={pathInput}
                disabled={busy}
                onChange={(e) => setPathInput(e.target.value)}
              />
            </form>
          ) : (
            <ListRow
              icon={<CornerDownRight size={14} />}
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

/** Before the folders: reaching the machine and, the first time, installing
 *  the runtime there, or why that failed (with a row to try again). */
function MachineSetupView({ where, install, error, retry }: {
  where: string
  install: RuntimeInstallProgress | null
  error: string | null
  /** The "Try again" row's list props. */
  retry: ListRowNavProps
}): JSX.Element {
  return (
    <div className="flex flex-col gap-1.5 px-2.5 pb-1.5 pt-1">
      {error ? (
        <>
          <span className="flex items-center gap-2 text-[13px] text-primary"><AlertCircle size={14} className="shrink-0 text-danger" />Could not set up {where}</span>
          <span role="alert" className={`break-words text-[12px] leading-relaxed ${MUTED_TEXT}`}>{error}</span>
          <div role="listbox" aria-label="Setup" tabIndex={0} autoFocus className="-mx-2.5 mt-1 outline-none">
            <ListRow icon={<RotateCw size={14} />} label="Try again" {...retry} />
          </div>
        </>
      ) : install ? (
        <>
          <span className="text-[13px] text-primary">Setting up {where}</span>
          <span className={`text-[12px] ${MUTED_TEXT}`}>Cate installs its runtime there once. This can take a few minutes.</span>
          <div className="mt-2 w-full text-left"><InstallProgressView progress={install} where={where} /></div>
        </>
      ) : (
        <>
          <span role="status" className="flex items-center gap-2 text-[13px] text-primary"><Spinner size={14} />Connecting to {where}</span>
          <span className={`text-[12px] ${MUTED_TEXT}`}>Checking for the Cate runtime there.</span>
        </>
      )}
    </div>
  )
}
