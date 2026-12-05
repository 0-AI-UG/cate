// The worktree tint of a panel whose type switches worktrees: a faint wash of
// its worktree's color over the view, also while its picker menu previews
// another worktree. None with a single worktree or with the setting off.

import type { PanelRecord } from '@workspace/document/contract'
import { useCanvasUi } from '../layout/canvas'
import { usePanelWorktrees, useWorktreeColor } from '../../workspace/repository'
import { useClientSetting } from '../../kernel/settings'

export function WorktreeTint({ workspaceId, record }: { workspaceId: string; record: PanelRecord }) {
  const enabled = useClientSetting('worktreeTint')
  const { worktrees, worktreeOf } = usePanelWorktrees(workspaceId)
  const preview = useCanvasUi((s) => (s.previewWorktree?.panelId === record.id ? s.previewWorktree.worktreeId : null))
  const worktree = (preview ? worktrees.find((w) => w.id === preview) : undefined) ?? worktreeOf(record)
  const color = useWorktreeColor(worktree?.color)
  return <div aria-hidden className="pointer-events-none absolute inset-0 z-[1] transition-colors duration-150"
    style={{ backgroundColor: enabled && color ? `color-mix(in srgb, ${color} 7%, transparent)` : 'transparent' }} />
}
