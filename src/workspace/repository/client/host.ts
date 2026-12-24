// What the repository flows and views need from the client that shows them:
// the current workspace, its document data (worktree metadata, panels) and
// the client actions that open or switch panels. The workspace layer may not
// import the client layer, so the client fills it.

import type { IconName } from '@kernel/interaction/contract'
import type { PanelId, PanelRecord, WorktreeMeta } from '@workspace/document/contract'
import type { GitComparisonSpec, JoinedWorktree } from '../contract'

/** A panel type created in a checkout (its definition's
 *  `creation.inWorktree`): the worktree menu offers one launch button each. */
export interface WorktreeLaunchType {
  type: string
  label: string
  icon: IconName
  /** A checked-out pull request opens one of each (`creation.onPullRequest`). */
  onPullRequest: boolean
}

export interface ReviewRequest {
  repoPath: string
  spec: GitComparisonSpec
  focusedFile?: string
  /** Title for the comparison (a PR opened in Cate). */
  title?: string
}

export interface WorktreeLosses {
  count: number
  lost: string | null
  discard: PanelId[]
}

export interface RepositoryHost {
  workspaceId: string
  /** Canonical workspace root. */
  root: string
  /** The document's worktree metadata. */
  worktrees: readonly WorktreeMeta[]
  /** The document's panel records. */
  panels: readonly PanelRecord[]
  /** The panel types a worktree can be launched in, in menu order. */
  launchTypes: readonly WorktreeLaunchType[]
  /** Writes one worktree's metadata (`setWorktree`). */
  setWorktree(meta: WorktreeMeta): void
  /** Opens a panel of one of `launchTypes` bound to the checkout. `canvasPanelId` pins it to
   *  that canvas; otherwise the client places it (and may ask). Resolves false
   *  when the person cancelled. */
  launchInWorktree(worktree: Pick<JoinedWorktree, 'id' | 'path'>, type: string, opts?: { canvasPanelId?: string }): Promise<boolean>
  /** What removing the worktree closes: how many panels, the work that would be
   *  lost with them in words, and the panels it is in (`discard`). Nothing
   *  where its panels move to the main checkout instead. */
  worktreeLosses(worktreeId: string): Promise<WorktreeLosses>
  /** Rebinds a panel to another checkout (asks about a running process first). */
  switchPanelWorktree(panelId: string, worktreeId: string): Promise<void>
  openReview(request: ReviewRequest): Promise<void>
  /** The canvas lens: the worktree focused on the canvas and the hovered one. */
  focusedWorktreeId: string | null
  focusWorktree(worktreeId: string | null): void
  setHoveredWorktree(worktreeId: string | null): void
  /** Previews `worktreeId` on a panel (a tint) while its picker menu is open; null clears. */
  previewPanelWorktree(panelId: string, worktreeId: string | null): void
}
