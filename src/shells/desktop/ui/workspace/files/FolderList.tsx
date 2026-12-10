// The folder part of a list dialog that picks a place (Save As, a machine's
// folder): the breadcrumb as its section header, what is here (folders, and
// files where the dialog lists them) as one run of numbered rows and a
// "New folder…" row that becomes a field in place. The dialog owns the
// list's keys (`useListNavigation`) and the rows around it, and what picking
// a row does.

import { Folder, FolderPlus } from 'lucide-react'
import type { ReactNode } from 'react'
import { Kbd, ListField, ListRow, ListSection, LoadingState, MUTED_TEXT, type ListRowNavProps } from '../../kernel/interaction'

export interface FolderCrumb { name: string; path: string }
export interface FolderEntry {
  name: string
  path: string
  detail?: string
  detailClassName?: string
  /** Default: a folder. */
  icon?: ReactNode
}

export function FolderList({ crumbs, onCrumb, canGoUp, entries, row, newFolder, onNewFolder, onCreateFolder, disabled = false, emptyLabel }: {
  /** From the top the list may reach down to the folder shown. */
  crumbs: readonly FolderCrumb[]
  onCrumb(path: string): void
  canGoUp: boolean
  /** What is here; null while it loads. */
  entries: readonly FolderEntry[] | null
  /** The dialog list's props for row `index`: the entries, then the new-folder row. */
  row(index: number): ListRowNavProps & { onDoubleClick?: () => void }
  /** The new folder's name while it is typed; null shows the row. */
  newFolder: string | null
  onNewFolder(name: string | null): void
  onCreateFolder(): void
  disabled?: boolean
  /** Shown when there are no entries. */
  emptyLabel?: string
}): JSX.Element {
  const count = entries?.length ?? 0
  return (
    <>
      <ListSection>
        <nav aria-label="Folder" className="no-scrollbar flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto">
          {crumbs.map((crumb, index) => (
            <span key={crumb.path} className="flex shrink-0 items-center gap-0.5">
              {index > 0 && crumbs[index - 1].name !== '/' && <span aria-hidden="true">/</span>}
              <button
                type="button"
                disabled={disabled}
                onClick={() => onCrumb(crumb.path)}
                className={`rounded px-0.5 hover:text-primary ${index === crumbs.length - 1 ? 'text-secondary' : ''}`}
              >{crumb.name}</button>
            </span>
          ))}
        </nav>
        {canGoUp && <span className={`flex shrink-0 items-center gap-1 font-normal ${MUTED_TEXT}`}><Kbd>⌫</Kbd>up</span>}
      </ListSection>
      {entries === null && <LoadingState size={12} className="justify-start px-2.5 py-1.5 text-[12px]" />}
      {entries?.length === 0 && emptyLabel && <div className={`px-2.5 py-1.5 text-[12px] ${MUTED_TEXT}`}>{emptyLabel}</div>}
      {entries?.map((entry, index) => (
        <ListRow
          key={entry.path}
          icon={entry.icon ?? <Folder size={14} />}
          label={entry.name}
          detail={entry.detail}
          detailClassName={entry.detailClassName}
          {...row(index)}
        />
      ))}
      {newFolder !== null ? (
        <form onSubmit={(event) => { event.preventDefault(); onCreateFolder() }}>
          <ListField
            autoFocus
            icon={<FolderPlus size={14} />}
            aria-label="New folder name"
            placeholder="Folder name"
            value={newFolder}
            disabled={disabled}
            onChange={(event) => onNewFolder(event.target.value)}
          />
        </form>
      ) : (
        <ListRow
          icon={<FolderPlus size={14} />}
          label="New folder…"
          {...row(count)}
        />
      )}
    </>
  )
}
