// The worktree tint of a panel (`panelWorktreeTint`): a faint wash of its
// checkout's color over the view, also while its picker menu previews
// another worktree. None with a single worktree or with the setting off.

import { panelCheckoutHooks } from '@client/host'
import type { PanelRecord } from '@workspace/document/contract'
import { panelWorktreeTint } from '@workspace/repository/contract'
import { useCanvasUi } from '../layout/canvas'
import { useParallelWorktrees, useTheme } from '../../workspace/repository'
import { useClientSetting } from '../../kernel/settings'
import { useWorkspaceRoot } from '../connections'

export function WorktreeTint({ workspaceId, record }: { workspaceId: string; record: PanelRecord }) {
  const enabled = useClientSetting('worktreeTint')
  const parallel = useParallelWorktrees(workspaceId)
  const root = useWorkspaceRoot(workspaceId)
  const theme = useTheme()
  const preview = useCanvasUi((s) => (s.previewWorktree?.panelId === record.id ? s.previewWorktree.worktreeId : null))
  const color = panelWorktreeTint({ record, parallel, root, hooks: panelCheckoutHooks, theme, enabled, preview })
  return <div aria-hidden className="pointer-events-none absolute inset-0 z-[1] transition-colors duration-150"
    style={{ backgroundColor: color ? `color-mix(in srgb, ${color} 7%, transparent)` : 'transparent' }} />
}
