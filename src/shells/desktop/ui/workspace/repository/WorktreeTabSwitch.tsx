// The worktree switch on the tab of a panel that holds a worktree
// (`holdsWorktree`): one that moves between checkouts, or a surface, which
// hands it to the type picked in it. Hidden with fewer than two worktrees.

import { panelCheckoutHooks } from '@client/host'
import type { PanelRecord } from '@workspace/document/contract'
import { isReadyWorktree, panelCheckout } from '@workspace/repository/contract'
import { useRepositoryUi } from './context'
import { useWorktrees } from './worktrees'
import { WorktreeSwitch } from './WorktreeSwitch'

export function WorktreeTabSwitch({ panel, compact = false }: { panel: PanelRecord; compact?: boolean }) {
  const { root, switchPanelWorktree, previewPanelWorktree } = useRepositoryUi()
  const live = useWorktrees().filter(isReadyWorktree)
  if (!panelCheckoutHooks.bound?.(panel.type) || live.length < 2) return null
  const current = panelCheckout(panel, live, root, panelCheckoutHooks)
  if (!current) return null
  return (
    <WorktreeSwitch
      worktrees={live}
      current={current}
      compact={compact}
      onPick={(id) => switchPanelWorktree(panel.id, id)}
      onPreview={(id) => previewPanelWorktree(panel.id, id)}
    />
  )
}
