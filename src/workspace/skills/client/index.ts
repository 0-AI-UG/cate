// Skills from a client (architecture 9.6): a workspace's skills as its runtime
// streams them, and asking for one to be used. One subscription per
// workspace, shared by every consumer and closed when the last one leaves.

import { clientUi, errorMessage } from '@kernel/interaction'
import { mirrorChannel, subscribeRuntimes, tryRuntimeFor, type ChannelMirror } from '@kernel/rpc/client'
import type { RuntimeProxy } from '@kernel/rpc/contract'
import { slugifySkillName, type SkillToInstall, type WorkspaceSkill, type WorkspaceSkills } from '../contract'

interface Entry {
  state: WorkspaceSkills | null
  runtime: RuntimeProxy | null
  mirror: ChannelMirror<WorkspaceSkills> | null
  listeners: Set<() => void>
  stopRuntimes: () => void
}

const entries = new Map<string, Entry>()

function connect(workspaceId: string, entry: Entry): void {
  const runtime = tryRuntimeFor(workspaceId)
  if (runtime === entry.runtime) return
  entry.mirror?.dispose()
  entry.runtime = runtime
  entry.state = null
  entry.mirror = runtime && mirrorChannel(() => runtime.skills.installed(undefined, { resume: true }))
  entry.mirror?.subscribe((state) => {
    entry.state = state?.snapshot ?? null
    for (const listener of [...entry.listeners]) listener()
  })
  for (const listener of [...entry.listeners]) listener()
}

/** Follows a workspace's skills; `workspaceSkills` has them while anyone
 *  does. */
export function subscribeWorkspaceSkills(workspaceId: string, listener: () => void): () => void {
  let entry = entries.get(workspaceId)
  if (!entry) {
    const created: Entry = { state: null, runtime: null, mirror: null, listeners: new Set(), stopRuntimes: () => {} }
    entries.set(workspaceId, created)
    created.stopRuntimes = subscribeRuntimes(() => connect(workspaceId, created))
    connect(workspaceId, created)
    entry = created
  }
  const own = entry
  own.listeners.add(listener)
  return () => {
    own.listeners.delete(listener)
    if (own.listeners.size > 0 || entries.get(workspaceId) !== own) return
    own.stopRuntimes()
    own.mirror?.dispose()
    entries.delete(workspaceId)
  }
}

/** The workspace's skills; null until they are known. */
export function workspaceSkills(workspaceId: string): WorkspaceSkills | null {
  return entries.get(workspaceId)?.state ?? null
}

/** Installs a skill, or its latest version. Its progress, and an install that
 *  failed, show in `workspaceSkills`; an update that failed is told here. */
export function installSkill(workspaceId: string, skill: SkillToInstall): void {
  const name = slugifySkillName(skill.name)
  tryRuntimeFor(workspaceId)?.skills.install({ skill }).catch((error: unknown) => {
    const shown = workspaceSkills(workspaceId)?.skills.find((other) => other.name === name)?.state === 'failed'
    if (!shown) clientUi().showError(errorMessage(error, `Could not install ${skill.name}.`))
  })
}

/** A skill a person picked to use: one of the workspace, or one from the
 *  catalog to install first. */
export type PickedSkill = { name: string; install?: SkillToInstall }

/** Starts the install a picked skill needs. False, saying why, when its name
 *  is taken by another skill. */
export function ensureSkill(workspaceId: string, { name, install }: PickedSkill): boolean {
  if (!install) return true
  const here = workspaceSkills(workspaceId)?.skills.find((skill) => skill.name === name)
  if (here && here.id !== install.id) {
    clientUi().showError(`Another skill named ${name} is already in this workspace.`)
    return false
  }
  if (here?.state !== 'installed' && here?.state !== 'installing') installSkill(workspaceId, install)
  return true
}

/** A catalog skill as it is picked. */
export const pickedFromCatalog = (skill: SkillToInstall): PickedSkill => ({
  name: slugifySkillName(skill.name),
  install: { id: skill.id, name: skill.name, description: skill.description, source: skill.source },
})

/** A workspace skill as it is picked: one without files is installed again
 *  where its source is known. */
export const pickedFromWorkspace = ({ name, description, id, source, state }: WorkspaceSkill): PickedSkill => ({
  name,
  ...(state !== 'installed' && id && source ? { install: { id, name, description, source } } : {}),
})

// --- Dragging one onto a canvas ------------------------------------------------------

/** The drag type of a skill dragged out of the skills menu. */
export const SKILL_DRAG_TYPE = 'application/cate-skill'

export const skillDragData = (workspaceId: string, skill: PickedSkill): string => JSON.stringify({ workspaceId, ...skill })

/** The skill a drop carries; null for one of another workspace. */
export function droppedSkill(workspaceId: string, data: string): PickedSkill | null {
  try {
    const { workspaceId: from, name, install } = JSON.parse(data) as { workspaceId?: unknown } & PickedSkill
    return from === workspaceId && typeof name === 'string' && name ? { name, ...(install ? { install } : {}) } : null
  } catch {
    return null
  }
}
