// Test helper: a fake `skills` proxy behind the runtime slot.

import { vi } from 'vitest'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import type { ChannelEvent, WorkspaceProxy } from '@kernel/rpc/contract'
import type { SkillEntry, SkillRepoPreview, SkillSources, WorkspaceSkill, WorkspaceSkills } from '@workspace/skills/contract'

export function entry(id: string, repo = 'owner/repo', extra: Partial<SkillEntry> = {}): SkillEntry {
  return { id, name: id, description: '', tags: [], format: 'skill-md', source: { repo, ref: 'main', path: id }, provenance: 'user', sourceId: '', ...extra }
}

export function workspaceSkill(name: string, extra: Partial<WorkspaceSkill> = {}): WorkspaceSkill {
  return { name, title: name, description: `About ${name}`, state: 'installed', path: `/w/.cate/skills/${name}/SKILL.md`, id: `cat/${name}`, source: { repo: 'owner/repo', ref: 'main', path: name }, ...extra }
}

export function installFakeSkills(workspaceId = 'ws', init: { index?: SkillEntry[]; installed?: WorkspaceSkill[]; trusted?: boolean; sources?: SkillSources['sources']; removed?: string[]; preview?: SkillRepoPreview } = {}) {
  const listeners = new Set<(event: ChannelEvent<WorkspaceSkills, WorkspaceSkills>) => void>()
  let rev = 1
  let snapshot: WorkspaceSkills = { trusted: init.trusted ?? true, skills: init.installed ?? [] }
  const skills = {
    installed: vi.fn(() => {
      const own = new Set<(event: ChannelEvent<WorkspaceSkills, WorkspaceSkills>) => void>()
      return {
        onEvent(listener: (event: ChannelEvent<WorkspaceSkills, WorkspaceSkills>) => void) {
          own.add(listener); listeners.add(listener)
          queueMicrotask(() => { if (listeners.has(listener)) listener({ kind: 'snapshot', rev, snapshot }) })
          return () => { own.delete(listener); listeners.delete(listener) }
        },
        onBytes: () => () => {},
        write() {},
        ack() {},
        done: new Promise<unknown>(() => {}),
        cancel: () => { for (const listener of own) listeners.delete(listener) },
      }
    }),
    index: vi.fn(async () => init.index ?? []),
    rescan: vi.fn(async () => {}),
    install: vi.fn(async ({ skill }: { skill: { name: string } }) => ({ name: skill.name })),
    uninstall: vi.fn(async () => {}),
    listSources: vi.fn(async (): Promise<SkillSources> => ({ sources: init.sources ?? [], removed: init.removed ?? [] })),
    previewSource: vi.fn(async ({ repo }: { repo: string }): Promise<SkillRepoPreview> => init.preview ?? { repo, skills: [] }),
    addSource: vi.fn(async () => {}),
    restoreSources: vi.fn(async () => {}),
    removeSource: vi.fn(async () => {}),
  }
  const runtime = { skills } as unknown as WorkspaceProxy
  const remove = setWorkspaceResolver((id) => (id === workspaceId ? runtime : null))
  return {
    skills,
    remove,
    /** The workspace's skills changed. */
    emit(next: WorkspaceSkill[]) {
      snapshot = { ...snapshot, skills: next }
      rev++
      for (const listener of [...listeners]) listener({ kind: 'snapshot', rev, snapshot })
    },
  }
}
