// The files an agent chat previews (images, Markdown, HTML), by the ids its
// messages and steps carry (`agents.preview`): an absolute path on this
// machine, or the session store's own id. A CLI's store has what was pasted
// into it. Files sent with a prompt go through the agent's submit hook, which no store ties to the prompt, so
// they are matched here to the message the prompt became, the same for every
// CLI (in memory only). A reply names files in its Markdown.

import { open, readFile, stat } from 'node:fs/promises'
import path from 'node:path'
import { ATTACHMENTS_ONLY_PROMPT, previewTypeOf, type AgentConversationMessage, type AgentFilePreview, type AgentPrompt } from '../contract'

const MAX_IMAGE_BYTES = 20 * 1024 * 1024
/** A preview shows the start of a text. */
const TEXT_BYTES = 16 * 1024
const MAX_SENT = 100
/** How coarsely a CLI's store may date a prompt. */
const STORE_PRECISION_MS = 60_000

/** Prompts that went out with files a chat previews, oldest first. */
export interface SentFiles {
  /** A panel's prompts as they are now. */
  note(prompts: readonly AgentPrompt[]): void
  /** The messages with the files of the prompts they were. */
  attach(messages: readonly AgentConversationMessage[]): AgentConversationMessage[]
}

export function createSentFiles(now: () => number = Date.now): SentFiles {
  const sent = new Map<string, { text: string; files: string[]; at: number }>()
  return {
    note(prompts) {
      for (const { id, state, text, attachments } of prompts) {
        const files = attachments.filter((file) => previewTypeOf(file))
        if (state !== 'sending' || sent.has(id) || !files.length) continue
        sent.set(id, { text: text.trim() || ATTACHMENTS_ONLY_PROMPT, files, at: now() })
        if (sent.size > MAX_SENT) sent.delete(sent.keys().next().value!)
      }
    },
    attach(messages) {
      const shown = [...messages]
      let from = 0
      for (const { text, files, at } of sent.values()) {
        const index = shown.findIndex((message, i) => i >= from && message.role === 'user' && message.text.trim() === text
          && (!message.createdAt || Date.parse(message.createdAt) >= at - STORE_PRECISION_MS))
        if (index < 0) continue
        shown[index] = { ...shown[index], files: [...files, ...(shown[index].files ?? [])] }
        from = index + 1
      }
      return shown
    },
  }
}

const MARKDOWN_FILE = /\[[^\]]*\]\(<?([^)>\s]+)>?(?:\s+"[^"]*")?\)/g

/** Replies with the files their Markdown shows or links that a chat
 *  previews; paths are relative to `cwd`. */
export function withReplyFiles(messages: readonly AgentConversationMessage[], cwd: string | undefined): AgentConversationMessage[] {
  return messages.map((message) => {
    if (message.role !== 'assistant' || !message.text.includes('](')) return message
    const files = [...message.text.matchAll(MARKDOWN_FILE)].flatMap(([, target]) => {
      const local = target.replace(/^file:\/\//i, '').replace(/#.*$/, '')
      if (/^[a-z][a-z0-9+.-]+:/i.test(local) || !previewTypeOf(local)) return []
      let file = local
      try { file = decodeURIComponent(local) } catch { /* not encoded */ }
      return path.isAbsolute(file) ? [file] : cwd ? [path.resolve(cwd, file)] : []
    })
    return files.length ? { ...message, files: [...new Set(files)] } : message
  })
}

/** What a preview of a file shows; null when it is gone, nothing a chat
 *  previews, or an image too large to show. */
export async function readPreview(file: string): Promise<AgentFilePreview | null> {
  const type = previewTypeOf(file)
  if (!type) return null
  try {
    const info = await stat(file)
    if (!info.isFile()) return null
    if (type.startsWith('image/')) return info.size > MAX_IMAGE_BYTES ? null : { type, data: (await readFile(file)).toString('base64') }
    const handle = await open(file)
    try {
      const { buffer, bytesRead } = await handle.read(Buffer.alloc(Math.min(info.size, TEXT_BYTES)), 0, Math.min(info.size, TEXT_BYTES), 0)
      return { type, data: buffer.subarray(0, bytesRead).toString('base64') }
    } finally {
      await handle.close()
    }
  } catch {
    return null
  }
}
