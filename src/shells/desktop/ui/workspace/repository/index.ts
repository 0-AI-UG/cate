// workspace/repository ui: source control, repository and PR overviews,
// worktree menus, the tab's worktree switch and forms, GitHub and worktree settings, and the React
// hooks over the git status store.

export { RepositoryUiProvider, useRepositoryUi } from './context'
export { gitStatusStoreFor, useGitStatus } from './gitStatus'
export { useJoinedWorktrees, useWorktrees } from './worktrees'
export { usePanelWorktrees, useParallelWorktrees } from './panelWorktrees'
export { useTheme, useWorktreeColor } from './colors'
export { ColorSwatches } from './ColorSwatches'
export { useWorktreeStatuses, worktreeFact, type WorktreeFact, type WorktreeStatuses } from './worktreeStatuses'
export { useParallelWork, runWorktreeContextMenu, worktreeMenuItems, type CardCallbacks, type ParallelWork, type WorktreeMenuContext } from './parallelWork'
export { CreateWorktreeForm, type PrListItem } from './CreateWorktreeForm'
export { WorktreeSwitch } from './WorktreeSwitch'
export { WorktreeTabSwitch } from './WorktreeTabSwitch'
export {
  WorktreeToolbarMenu,
  WorktreeMenuPopover,
  type WorktreeToolbarMenuProps,
  type WorktreeMenuTriggerProps,
  type WorktreeMenuPopoverProps,
} from './WorktreeToolbarMenu'
export { SourceControlView, resetSourceControlViewState, type SourceControlViewProps } from './SourceControlView'
export { GitComparisonView } from './GitComparisonView'
export { PullRequestsOverview, type PullRequestsOverviewProps } from './PullRequestsOverview'
export { RepositoryOverview, type RepositoryOverviewProps, type RepositoryTab } from './RepositoryOverview'
export { GitHubSettings, type GitHubSettingsProps } from './GitHubSettings'
export { WorktreeSettings } from './WorktreeSettings'

export { GitDiff } from './GitDiff'
