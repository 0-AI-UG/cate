// A dialog's content while it waits for a machine: connecting, installing
// Cate there the first time, or why that failed (with rows for what to do).

import type { RuntimeInstallProgress } from '@runtime/daemon/contract'
import { ListRow, MUTED_TEXT, Spinner, type ListRowNavProps } from '../../kernel/interaction'
import { InstallProgressView } from '../workspace/installProgress'

export function MachineSetupView({ where, install, error, actions, rowProps }: {
  where: string
  install: RuntimeInstallProgress | null
  error: string | null
  /** The labels of the rows under an error. */
  actions: readonly string[]
  rowProps(index: number): ListRowNavProps
}): JSX.Element {
  return (
    <div className="flex flex-col gap-1.5 px-2.5 pb-1.5 pt-1">
      {error ? (
        <>
          <span className="text-[13px] text-primary">Could not connect to {where}</span>
          <span role="alert" className={`break-words text-[12px] leading-relaxed ${MUTED_TEXT}`}>{error}</span>
          <div role="listbox" aria-label="Setup" tabIndex={0} autoFocus className="-mx-2.5 mt-1 outline-none">
            {actions.map((label, index) => <ListRow key={label} label={label} {...rowProps(index)} />)}
          </div>
        </>
      ) : install ? (
        <>
          <span className="text-[13px] text-primary">Setting up {where}</span>
          <div className="mt-2 w-full text-left"><InstallProgressView progress={install} where={where} /></div>
        </>
      ) : (
        <span role="status" className="flex items-center gap-2 text-[13px] text-primary"><Spinner size={14} />Connecting to {where}</span>
      )}
    </div>
  )
}
