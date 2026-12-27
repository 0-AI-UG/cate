// Tapped links on the phone. A link opens through the
// core's `openClickedLink`, like every client's; the question where a web
// link opens is the app's to ask, so it waits in the state (`linkPrompt`)
// until the app answers `links.answer`.

import { markdownLinkTarget, openClickedLink, openLink } from '@client/host'
import type { MobileCoreMethods } from '../contract'
import type { MobileClient } from './boot'

export type LinkChoice = 'cate' | 'external' | 'cancel'

export interface MobileLinks {
  /** `ClientUi.promptLinkOpen`: a newer question cancels a pending one. */
  ask(url: string): Promise<LinkChoice>
  prompt(): { url: string } | null
  answer(choice: LinkChoice): void
  subscribe(listener: () => void): () => void
}

export function createMobileLinks(): MobileLinks {
  let pending: { url: string; resolve(choice: LinkChoice): void } | null = null
  const listeners = new Set<() => void>()
  const notify = () => { for (const listener of [...listeners]) listener() }
  const settle = (choice: LinkChoice) => {
    const current = pending
    pending = null
    current?.resolve(choice)
  }
  return {
    ask(url) {
      settle('cancel')
      return new Promise((resolve) => {
        pending = { url, resolve }
        notify()
      })
    },
    prompt: () => (pending ? { url: pending.url } : null),
    answer(choice) {
      settle(choice)
      notify()
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
}

/** Opens a file where files open, from `panelId` when no panel shows it yet
 *  (on a canvas the person picks the new panel's spot); answers with the panel, which the app then shows. */
export async function openFilePanel(workspaceId: string, path: string, panelId: string): Promise<string | null> {
  const opened = await openLink(workspaceId, { kind: 'file', path }, { from: panelId })
  return opened === 'external' ? null : opened
}

type Handlers<M extends keyof MobileCoreMethods> = {
  [K in M]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

type LinkMethod = 'links.open' | 'links.answer' | 'links.setTarget'

export function createLinkHandlers(client: MobileClient, links: MobileLinks): Handlers<LinkMethod> {
  return {
    async 'links.open'({ workspaceId, panelId, href, filePath }) {
      const target = markdownLinkTarget(href, filePath)
      const opened = target && await openClickedLink(workspaceId, target, { from: panelId })
      return opened === 'external' ? null : opened
    },
    async 'links.answer'({ choice }) {
      links.answer(choice)
      return null
    },
    async 'links.setTarget'({ target }) {
      client.settings.set('linkOpenTarget', target)
      return null
    },
  }
}
