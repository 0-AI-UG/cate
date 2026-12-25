// Creation menus: the "New <type>" entries every creation surface shows,
// generated from the definitions, with a worktree submenu for types created
// in a checkout (`creation.inWorktree`) when the workspace has several.

import type { ContextMenuItem } from '@kernel/interaction/contract'
import type { AnyPanelDefinition } from '@panels/framework/contract'
import type { WorktreeId, WorktreeMeta } from '@workspace/document/contract'
import { primaryFirst, readyWorktrees, worktreeLabel } from '@workspace/repository/contract'
import { newPanelActionId } from './panelActions'

export interface WorktreeChoice {
  id: string
  path: string
  label: string
}

/** The ready checkouts a new panel can be created in; the first is the
 *  primary. */
export function worktreeChoices(worktrees: Readonly<Record<WorktreeId, WorktreeMeta>> | undefined, root: string): WorktreeChoice[] {
  return primaryFirst(readyWorktrees(worktrees), root).map((worktree) => ({
    id: worktree.id,
    path: worktree.path,
    label: worktreeLabel(worktree) + (worktree.isPrimary ? ' (primary)' : ''),
  }))
}

/** What a picked creation entry creates: the type and, for a worktree pick,
 *  the create options binding it to that checkout. */
export interface CreationPick {
  type: string
  options: { worktreeId?: string; cwd?: string }
}

const PREFIX = 'new:'

/** Menu entries for `definitions`, ids parsed by `creationPick`. Each shows
 *  the key of its type's `panel.new.<type>` action. In a bound area
 *  (`inBoundArea`) the area says the worktree, so a plain entry comes before
 *  the one that names another. */
export function creationMenuItems(
  definitions: readonly AnyPanelDefinition[],
  worktrees: readonly WorktreeChoice[],
  { label = (definition) => definition.creation?.title ?? `New ${definition.label}`, inBoundArea = false }: {
    label?: (definition: AnyPanelDefinition) => string
    inBoundArea?: boolean
  } = {},
): ContextMenuItem[] {
  return definitions.flatMap((definition): ContextMenuItem[] => {
    const title = label(definition)
    const action = newPanelActionId(definition.type)
    const plain = { id: `${PREFIX}${definition.type}`, label: title, action }
    if (!definition.creation?.inWorktree || worktrees.length < 2) return [plain]
    const submenu = worktrees.map((worktree) => ({ id: `${PREFIX}${definition.type}:${worktree.id}`, label: worktree.label }))
    return inBoundArea ? [plain, { label: `${title} in`, submenu }] : [{ label: title, action, submenu }]
  })
}

/** The creation a menu id from `creationMenuItems` names, or null. */
export function creationPick(id: string | null, worktrees: readonly WorktreeChoice[]): CreationPick | null {
  if (!id?.startsWith(PREFIX)) return null
  const [type, worktreeId] = id.slice(PREFIX.length).split(':')
  const worktree = worktreeId ? worktrees.find((w) => w.id === worktreeId) : undefined
  return { type, options: worktree ? { worktreeId: worktree.id, cwd: worktree.path } : {} }
}
