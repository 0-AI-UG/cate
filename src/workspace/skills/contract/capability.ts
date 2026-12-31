import { channelStream, defineCapability, method } from '@kernel/rpc/contract'
import type { SkillEntry, SkillRepoPreview, SkillSources, SkillToInstall, WorkspaceSkills } from './types'

/** Skills of this workspace. Installs and uninstalls write into `.cate/`, so
 *  they need trust. */
export const skillsCapability = defineCapability('skills', {
  methods: {
    /** Bundled skills, the curated index and the workspace sources' crawl. */
    index: method<{ refresh?: boolean }, SkillEntry[]>(),
    /** Read `.cate/skills/` again: a person may have changed it by hand. */
    rescan: method<void, void>(),
    /** Installs a skill, or the latest version over the one that is there.
     *  Answers once its files are in place. */
    install: method<{ skill: SkillToInstall }, { name: string }>({ mutates: true }),
    uninstall: method<{ name: string }, void>({ mutates: true }),
    /** The repositories the workspace added, each with why it could not be read,
     *  if so, and those of Cate's it removed. */
    listSources: method<void, SkillSources>(),
    /** What a repo holds, before it is added. Rejects, saying why, when it
     *  cannot be read. */
    previewSource: method<{ repo: string; ref?: string; path?: string }, SkillRepoPreview>(),
    /** Adds a repo to the catalog, or puts back one of Cate's that was removed. */
    addSource: method<{ repo: string; ref?: string; path?: string }, void>({ mutates: true }),
    /** Takes a repo out of the catalog, whoever added it. Skills installed from
     *  it stay. */
    removeSource: method<{ repo: string }, void>({ mutates: true }),
    /** Puts back every repo of Cate's that was removed. */
    restoreSources: method<void, void>({ mutates: true }),
  },
  streams: {
    /** The workspace's skills, live. */
    installed: channelStream<void, WorkspaceSkills>(),
  },
})

declare module '@kernel/rpc/contract' {
  interface WorkspaceCapabilityRegistry {
    skills: typeof skillsCapability
  }
}
