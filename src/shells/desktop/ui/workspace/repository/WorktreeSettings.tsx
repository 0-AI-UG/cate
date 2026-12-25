// Settings: the repository slice of a machine's settings.

import { setMachineSetting, useMachineSetting } from '../../kernel/settings'
import { SettingRow, Toggle } from '../../kernel/interaction'

export function WorktreeSettings({ machine }: { machine: string }) {
  const closePanels = useMachineSetting(machine, 'closeWorktreePanelsOnDelete')
  return (
    <div className="flex flex-col gap-1">
      <SettingRow
        label="Close panels when discarding a worktree"
        description="Discarding a worktree also closes its terminals, agents, files, documents, and reviews."
      >
        <Toggle
          checked={closePanels}
          onChange={(v) => { void setMachineSetting(machine, 'closeWorktreePanelsOnDelete', v).catch(() => {}) }}
        />
      </SettingRow>
    </div>
  )
}
