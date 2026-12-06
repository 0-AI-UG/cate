// The in-app "Save As" dialog: browses the workspace's files through its
// runtime (whichever machine that is), never above `rootPath`, and resolves
// the chosen absolute path,
// or null when cancelled. Mounted on demand by `showSavePathDialog`, which a
// shell installs as `ClientUi.pickSavePath`.

import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import { createRoot } from 'react-dom/client'
import { FilePen, Replace, Save } from 'lucide-react'
import { getFileIcon } from './FileTreeNode'
import { FolderList } from './FolderList'
import { ListDialog, ListField, ListRow, useListNavigation } from '../../kernel/interaction'
import { errorMessage } from '@kernel/interaction'
import { pathDisplayName, pathHasPrefix, pathKey, relativeDisplayPath, toAbsolutePath, type FileEntry } from '@workspace/files/contract'
import { fsClient } from '@workspace/files/client'

export interface SavePathRequest {
  workspaceId: string
  /** Absolute path suggested: the dialog opens in its folder with its name. */
  defaultPath: string
  /** The folder the dialog cannot leave: the breadcrumb starts here. */
  rootPath: string
  title?: string
}

/** The folder above `dir`; `dir` itself at a filesystem root. */
export function parentDir(dir: string): string {
  const trimmed = dir.replace(/[\\/]+$/, '')
  const cut = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  if (cut < 0) return dir
  if (cut === 0) return trimmed[0]
  const up = trimmed.slice(0, cut)
  return /^[A-Za-z]:$/.test(up) ? `${up}${trimmed[cut]}` : up
}

const isRoot = (dir: string, root: string) => pathKey(dir) === pathKey(root)

function crumbsOf(dir: string, root: string): Array<{ name: string; path: string }> {
  const out: Array<{ name: string; path: string }> = []
  for (let current = dir; ; current = parentDir(current)) {
    out.unshift({ name: pathDisplayName(current) || current, path: current })
    if (isRoot(current, root) || parentDir(current) === current) return out
  }
}

const byName = (a: FileEntry, b: FileEntry) => a.name.localeCompare(b.name)

const badName = (name: string) => /[\\/]/.test(name) || name === '.' || name === '..'

/** Where `path` lies under `root`, for display: the root's own name at the root. */
const relativeTo = (path: string, root: string) => isRoot(path, root) ? pathDisplayName(root) || root : relativeDisplayPath(path, root)

export function SavePathDialog({ workspaceId, defaultPath, rootPath, title = 'Save As', onDone }: SavePathRequest & { onDone: (path: string | null) => void }) {
  const fs = useMemo(() => fsClient(workspaceId), [workspaceId])
  const [dir, setDir] = useState(() => {
    const start = parentDir(defaultPath)
    return pathHasPrefix(pathKey(start), pathKey(rootPath)) ? start : rootPath
  })
  const [entries, setEntries] = useState<FileEntry[] | null>(null)
  const [name, setName] = useState(() => pathDisplayName(defaultPath))
  const [folderName, setFolderName] = useState<string | null>(null)
  const [replacing, setReplacing] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  /** Bumped to select the name's stem again (on open, back from Replace). */
  const [stem, setStem] = useState(0)
  const nameRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  /** The list's `setActive`, for `open` (the list is set up below, from the entries). */
  const setActiveRow = useRef<(index: number) => void>(() => {})

  /** Opens `next`: on its first row when browsed from a row, else on the name. */
  const open = useCallback((next: string, from: 'name' | 'list' = 'name') => {
    setDir(next)
    setActiveRow.current(from === 'list' ? 0 : -1)
    setFolderName(null)
    setReplacing(null)
    setError(null)
  }, [])

  useEffect(() => {
    let live = true
    setEntries(null)
    fs.readDir(dir).then(
      (list) => { if (live) setEntries([...list].sort(byName)) },
      (err: unknown) => { if (live) { setEntries([]); setError(errorMessage(err, 'Could not read this folder.')) } },
    )
    return () => { live = false }
  }, [fs, dir])

  // Focus stays on the list, so its digits pick rows; typing goes to the
  // name (`typeInto`). A clicked row or crumb hands it back to the list.
  useEffect(() => {
    if (replacing || folderName === null) listRef.current?.focus({ preventScroll: true })
  }, [dir, replacing, folderName])

  // Select the name without its extension, as native dialogs do: the first
  // key typed replaces it.
  useEffect(() => {
    const input = nameRef.current
    if (!input) return
    const dot = input.value.lastIndexOf('.')
    input.setSelectionRange(0, dot > 0 ? dot : input.value.length)
  }, [stem])

  /** Folders first, then files, in one list. */
  const listed = useMemo(() => entries && [...entries.filter((e) => e.isDirectory), ...entries.filter((e) => !e.isDirectory)], [entries])
  const up = isRoot(dir, rootPath) ? null : parentDir(dir)
  const typed = name.trim()

  const save = async (fileName = name) => {
    const trimmed = fileName.trim()
    if (!trimmed) return
    if (badName(trimmed)) { setError('A file name can’t contain / or \\.'); return }
    const target = toAbsolutePath(trimmed, dir)
    const existing = await fs.stat(target).catch(() => null)
    if (existing?.isDirectory) { setError(`“${trimmed}” is a folder.`); return }
    if (existing) { replaceNav.setActive(0); setReplacing(target); return }
    onDone(target)
  }

  const takeName = (fileName: string) => {
    setName(fileName)
    setError(null)
    nav.setActive(-1)
    setStem((n) => n + 1)
  }

  const createFolder = async () => {
    const trimmed = folderName?.trim()
    if (!trimmed) { setFolderName(null); return }
    if (badName(trimmed)) { setError('A folder name can’t contain / or \\.'); return }
    const target = toAbsolutePath(trimmed, dir)
    try {
      await fs.mkdir(target)
      open(target)
    } catch (err) {
      setError(errorMessage(err, 'Could not create the folder.'))
    }
  }

  const chooseAnother = () => { setReplacing(null); nav.setActive(-1); setStem((n) => n + 1) }

  // Choosing to replace or not: two rows, the safe one first.
  const replaceNav = useListNavigation({ count: 2, onPick: (index) => { if (index === 0) chooseAnother(); else if (replacing) onDone(replacing) } })
  // The rows: what is here, then the new-folder row. The name field above
  // them is no row: -1 is "on the name", where Enter saves.
  const entryCount = listed?.length ?? 0
  const entryAt = (index: number) => index >= 0 && index < entryCount ? listed![index] : undefined
  const nav = useListNavigation({
    count: entryCount + 1,
    initial: -1,
    typeInto: nameRef,
    isEnabled: (index) => index < entryCount || (listed !== null && folderName === null),
    onPick: (index) => {
      const entry = entryAt(index)
      if (!entry) { setError(null); setFolderName('') }
      else if (entry.isDirectory) open(entry.path, 'list')
      else takeName(entry.name)
    },
    onRight: (index) => { const entry = entryAt(index); if (entry?.isDirectory) open(entry.path, 'list') },
    pickLabel: (index) => {
      if (index < 0) return 'Save'
      const entry = entryAt(index)
      return !entry ? 'Select' : entry.isDirectory ? 'Open' : 'Use name'
    },
  })
  setActiveRow.current = nav.setActive
  const active = nav.active

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const plain = !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey
    const inName = event.target === nameRef.current
    // A crumb or the new folder's field keeps its keys.
    const control = !inName && (event.target as HTMLElement).closest('input, button:not([data-list-row])')
    if (plain && !control) {
      if (event.key === 'Enter' && (inName || active < 0)) { event.preventDefault(); void save(); return }
      // ⌫ goes up from a row, and from the name once it is empty; on the
      // name with text it edits the name.
      if (event.key === 'Backspace' && (active >= 0 || name === '')) {
        if (!inName || name === '') event.preventDefault()
        if (up && (!inName || name === '')) open(up, active < 0 ? 'name' : 'list')
        return
      }
      // ↑ from the first row goes back to the name.
      if (event.key === 'ArrowUp' && !inName && active === 0) { event.preventDefault(); nav.setActive(-1); return }
    }
    nav.onKeyDown(event)
  }

  const onEscape = () => {
    if (folderName !== null) setFolderName(null)
    else if (replacing) chooseAnother()
    else onDone(null)
  }

  if (replacing) {
    const replaceName = pathDisplayName(replacing)
    return (
      <ListDialog
        onClose={() => onDone(null)}
        onEscape={onEscape}
        ariaLabel={`Replace ${replaceName}`}
        width={520}
        icon={<Save size={16} />}
        title={`Replace “${replaceName}”?`}
        subtitle={`It already exists in ${relativeTo(dir, rootPath)}`}
        hints={replaceNav.hints}
        escapeLabel="Back"
        onKeyDown={replaceNav.onKeyDown}
      >
        <div ref={listRef} role="listbox" aria-label={`Replace ${replaceName}`} tabIndex={0} className="flex flex-col gap-px outline-none">
          <ListRow icon={<FilePen size={14} />} label="Choose another name" {...replaceNav.rowProps(0)} />
          <ListRow icon={<Replace size={14} />} label="Replace" detail="overwrites it" danger {...replaceNav.rowProps(1)} />
        </div>
      </ListDialog>
    )
  }

  const rows = listed?.map((entry) => entry.isDirectory
    ? { name: entry.name, path: entry.path }
    : {
      name: entry.name,
      path: entry.path,
      icon: <EntryIcon name={entry.name} />,
      detail: entry.name === typed ? 'same name' : undefined,
      detailClassName: 'text-warning',
    }) ?? null

  return (
    <ListDialog
      onClose={() => onDone(null)}
      onEscape={onEscape}
      ariaLabel={title}
      width={520}
      icon={<Save size={16} />}
      title={title}
      subtitle={pathDisplayName(rootPath) || rootPath}
      hints={[...nav.hints, ...(entryAt(active)?.isDirectory ? [{ keys: ['→'], label: 'Open' }] : [])]}
      escapeLabel={folderName !== null ? 'Cancel' : 'Close'}
      footer={<span className="block max-w-[200px] truncate font-mono" title={toAbsolutePath(typed || '…', dir)}>{relativeDisplayPath(toAbsolutePath(typed || '…', dir), rootPath)}</span>}
      onKeyDown={onKeyDown}
    >
      <div ref={listRef} role="listbox" aria-label="Files" tabIndex={-1} data-autofocus="" className="flex max-h-[54vh] min-h-0 flex-col gap-px overflow-y-auto outline-none">
        <ListField
          ref={nameRef}
          {...nav.fieldProps}
          aria-label="File name"
          placeholder="File name"
          active={active < 0}
          icon={<FilePen size={14} />}
          value={name}
          onFocus={() => nav.setActive(-1)}
          onChange={(event) => { setName(event.target.value); setError(null); nav.setActive(-1) }}
        />
        {error && <div role="alert" className="px-2.5 pt-1.5 text-[12px] text-danger">{error}</div>}
        <FolderList
          crumbs={crumbsOf(dir, rootPath)}
          onCrumb={(path) => open(path)}
          canGoUp={up !== null}
          entries={rows}
          row={(index) => {
            const entry = entryAt(index)
            return entry && !entry.isDirectory
              ? { ...nav.rowProps(index), onDoubleClick: () => { setName(entry.name); void save(entry.name) } }
              : nav.rowProps(index)
          }}
          newFolder={folderName}
          onNewFolder={(value) => { setError(null); setFolderName(value) }}
          onCreateFolder={() => void createFolder()}
          emptyLabel={entries?.length === 0 && !error ? 'This folder is empty.' : undefined}
        />
      </div>
    </ListDialog>
  )
}

/** Shows the dialog in this document until the person picks a path or
 *  cancels. Portable: needs only the DOM and the workspace's runtime. */
export function showSavePathDialog(request: SavePathRequest): Promise<string | null> {
  return new Promise((resolve) => {
    const host = document.createElement('div')
    document.body.appendChild(host)
    const root = createRoot(host)
    let settled = false
    const done = (path: string | null) => {
      if (settled) return
      settled = true
      resolve(path)
      queueMicrotask(() => { root.unmount(); host.remove() })
    }
    root.render(<SavePathDialog {...request} onDone={done} />)
  })
}

/** The Explorer's icon for a file. */
function EntryIcon({ name }: { name: string }): JSX.Element {
  const dot = name.lastIndexOf('.')
  const def = getFileIcon(dot > 0 ? name.slice(dot + 1) : '', false, false)
  return <span className="flex shrink-0 items-center" style={{ color: def.color }}>{def.icon}</span>
}
