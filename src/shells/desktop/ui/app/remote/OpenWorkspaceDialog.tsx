// The "Open…" picker: a modal; nothing while the page shows the picker itself
// (the welcome page focuses its own). It steps aside for a machine’s folder dialog and
// comes back when that dialog is dismissed; joining stays inline.

import { ListDialog, COMPACT_DIALOG_WIDTH } from '../../kernel/interaction'
import { useUIStore } from '../state/uiStore'
import { WorkspacePicker } from './WorkspacePicker'

export function OpenWorkspaceDialog(): JSX.Element | null {
  const open = useUIStore((s) => s.openDialogOpen && !s.pickerOnPage && !s.machineFolder)
  if (!open) return null
  const close = () => useUIStore.getState().closeWorkspacePicker()
  return (
    <ListDialog onClose={close} ariaLabel="Open a workspace" width={COMPACT_DIALOG_WIDTH} title="Open a workspace" wrapTitle>
      <WorkspacePicker autoFocus onPicked={close} listClassName="max-h-[54vh]" />
    </ListDialog>
  )
}
