// The workspace's skills for the app: the list to pick from, and putting one
// on a canvas or giving it to an agent with the shared edits of `client/host`.
// Installing and removing skills stays on the desktop.

import { giveSkill, placeSkill } from '@client/host'
import { documentStoreFor } from '@client/document'
import { workspaceFor } from '@kernel/rpc/client'
import { originCentredOn } from '@workspace/canvas/contract'
import { canvasNodeOf, panelEnd, SKILL_SIZE, type WorkspaceDocument } from '@workspace/document/contract'
import { contextFlow, flowDocument, flowSources } from '@workspace/relations/contract'
import { ensureSkill, pickedFromWorkspace, subscribeWorkspaceSkills, workspaceSkills } from '@workspace/skills/client'
import type { WorkspaceSkills } from '@workspace/skills/contract'
import type { MobileCoreMethods } from '../contract'

type Handlers<M extends keyof MobileCoreMethods> = {
  [K in M]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

/** How long the computer has to say what skills there are. */
const ANSWER_MS = 8_000

/** Runs `read` with the workspace's skills once they are known, following them
 *  meanwhile; null when they do not come. */
async function withSkills<T>(workspaceId: string, read: (skills: WorkspaceSkills) => T): Promise<T | null> {
  let known = () => {}
  const stop = subscribeWorkspaceSkills(workspaceId, () => { if (workspaceSkills(workspaceId)) known() })
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    if (!workspaceSkills(workspaceId)) {
      await new Promise<void>((resolve) => {
        known = resolve
        timer = setTimeout(resolve, ANSWER_MS)
      })
    }
    const skills = workspaceSkills(workspaceId)
    return skills && read(skills)
  } finally {
    clearTimeout(timer)
    stop()
  }
}

/** The names of the skills an agent is given, through areas too. */
function givenTo(doc: WorkspaceDocument, panelId: string): Set<string> {
  const flow = contextFlow(panelEnd(panelId), Object.values(doc.relations), 'in')
  return new Set(flowSources(flow, flowDocument(doc)).flatMap(({ content }) => ('skill' in content ? [content.skill] : [])))
}

/** Readies a skill of the workspace, installing its files again where they are
 *  missing; false when there is none of that name. */
const ready = async (workspaceId: string, name: string): Promise<boolean> =>
  await withSkills(workspaceId, ({ trusted, skills }) => {
    const skill = trusted && skills.find((other) => other.name === name)
    return !!skill && ensureSkill(workspaceId, pickedFromWorkspace(skill))
  }) ?? false

export function createSkillHandlers(): Handlers<'skills.list' | 'canvas.addSkill' | 'agents.addSkill'> {
  return {
    async 'skills.list'({ workspaceId, panelId }) {
      // A person may have put a skill in `.cate/skills/` by hand.
      await workspaceFor(workspaceId).skills.rescan().catch(() => {})
      const doc = documentStoreFor(workspaceId)?.getSnapshot()
      const given = doc && panelId ? givenTo(doc, panelId) : new Set<string>()
      return withSkills(workspaceId, ({ trusted, skills }) => ({
        trusted,
        skills: skills
          .map(({ name, title, description }) => ({ name, title, description, given: given.has(name) }))
          .sort((a, b) => a.title.localeCompare(b.title)),
      }))
    },
    async 'canvas.addSkill'({ workspaceId, canvasId, name, center }) {
      return await ready(workspaceId, name) && placeSkill(workspaceId, canvasId, name, { point: originCentredOn(center, SKILL_SIZE) })
    },
    async 'agents.addSkill'({ workspaceId, panelId, name }) {
      if (!await ready(workspaceId, name)) return false
      const doc = documentStoreFor(workspaceId)?.getSnapshot()
      if (!doc) return false
      if (givenTo(doc, panelId).has(name)) return true
      const at = canvasNodeOf(doc, panelId)
      return !!at && giveSkill(workspaceId, at.canvas.id, name, panelEnd(panelId))
    },
  }
}
