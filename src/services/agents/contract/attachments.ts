// Files that go with a prompt (a photo from the phone, a picked file): paths
// on the runtime's machine. The prompt is typed into the agent's terminal,
// and several CLIs turn an image path in typed text into an attachment of
// their own asynchronously, dropping the Enter that follows (verified live by
// runtime/live/promptInput.itest.ts). So paths go through the agent's submit
// hook, and are typed only for an agent not known yet, never alone.

import type { AgentId } from './registry'

/** Typed for a prompt that is only attachments. */
export const ATTACHMENTS_ONLY_PROMPT = 'See the attached files.'

/** At most this many attachments go with one prompt. */
export const MAX_PROMPT_ATTACHMENTS = 20

/** The media types of the files a chat previews, by extension. */
const PREVIEW_TYPES: Readonly<Record<string, string>> = {
  png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', heic: 'image/heic', bmp: 'image/bmp',
  md: 'text/markdown', markdown: 'text/markdown', mdx: 'text/markdown', html: 'text/html', htm: 'text/html',
}

/** The media type of a file a chat previews (an image, Markdown, HTML) by
 *  its name; null for any other file. */
export function previewTypeOf(path: string): string | null {
  return PREVIEW_TYPES[/\.([a-z]+)$/i.exec(path)?.[1].toLowerCase() ?? ''] ?? null
}

/** A valid attachment list: absolute paths, one line each. */
export function isPromptAttachments(value: unknown): value is string[] {
  return Array.isArray(value) && value.length <= MAX_PROMPT_ATTACHMENTS
    && value.every((path) => typeof path === 'string' && path.startsWith('/') && !/[\0\r\n]/.test(path))
}

/** What reaches the agent for a prompt: `text` is typed (or passed at
 *  launch), `context` goes through its submit hook with the turn (null:
 *  none). An agent not known yet gets the paths typed. */
export function agentPromptInput(agentId: AgentId | null, prompt: string, attachments: readonly string[] = []): { text: string; context: string | null } {
  if (attachments.length === 0) return { text: prompt, context: null }
  const text = prompt.trim() ? prompt : ATTACHMENTS_ONLY_PROMPT
  if (agentId) {
    return { text, context: `Files attached to this prompt:\n${attachments.map((path) => `- ${path}`).join('\n')}` }
  }
  return { text: `${text}\n\n${attachments.join('\n')}`, context: null }
}
