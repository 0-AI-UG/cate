import { channelStream, defineCapability, method } from '@kernel/rpc/contract'
import type { SkillEntry, SkillSource, SkillToInstall, WorkspaceSkills } from './types'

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
    listSources: method<void, SkillSource[]>(),
    addSource: method<{ repo: string; ref?: string; path?: string }, SkillSource>({ mutates: true }),
    removeSource: method<{ id: string }, void>({ mutates: true }),
  },
  streams: {
    /** The workspace's skills, live. */
    installed: channelStream<void, WorkspaceSkills>(),
  },
})

declare module '@kernel/rpc/contract' {
  interface CapabilityRegistry {
    skills: typeof skillsCapability
  }
}
