// Append-only chat logs, cached for one watched conversation. Store parsers
// report new messages or text extending the last message. The checkpoint
// excludes an unterminated line, which can still be shown provisionally.

import { stat } from 'node:fs/promises'
import type { Stats } from 'node:fs'
import type { AgentConversationMessage } from '../../contract'
import { readTranscript, type CreateParser, type TranscriptPosition } from '../transcripts'
import { object } from './storeFiles'

type MessageEdit = AgentConversationMessage | string
type ConversationParser = CreateParser<MessageEdit>

export interface ConversationLog {
  read(file: string, parser: ConversationParser): Promise<AgentConversationMessage[] | null>
}

/** Parser state belongs to one transcript. It holds only what a later record
 *  needs, and is copied when parsing a provisional line. */
export function conversationParser<State extends object>(
  initial: State,
  visit: (record: Record<string, unknown>, state: State, edits: MessageEdit[]) => void,
): ConversationParser {
  return (_file, saved) => {
    const state = { ...((saved as State | undefined) ?? initial) }
    return {
      line(line) {
        if (!line) return []
        let value: unknown
        try { value = JSON.parse(line) } catch { return [] }
        const record = object(value)
        const edits: MessageEdit[] = []
        if (record) visit(record, state, edits)
        return edits
      },
      state: () => state,
    }
  }
}

function applyEdits(before: AgentConversationMessage[], edits: readonly MessageEdit[]): AgentConversationMessage[] {
  if (!edits.length) return before
  const messages = [...before]
  for (const edit of edits) {
    if (typeof edit !== 'string') messages.push(edit)
    else {
      const last = messages.at(-1)
      if (last) messages[messages.length - 1] = { ...last, text: last.text + edit }
    }
  }
  return messages
}

interface Checkpoint {
  file: string
  parser: ConversationParser
  info: Stats
  position: TranscriptPosition
  committed: AgentConversationMessage[]
  shown: AgentConversationMessage[]
}

export function createConversationLog(): ConversationLog {
  let checkpoint: Checkpoint | undefined
  return {
    async read(file, parser) {
      const info = await stat(file).catch(() => null)
      if (!info) return null
      const previous = checkpoint?.file === file && checkpoint.parser === parser
        && checkpoint.info.dev === info.dev && checkpoint.info.ino === info.ino ? checkpoint : undefined
      if (previous?.info.size === info.size && previous.info.mtimeMs === info.mtimeMs && previous.info.ctimeMs === info.ctimeMs) {
        return previous.shown
      }

      // Same-size edits and truncations restart the scan. The shared reader
      // also checks the bytes preceding the checkpoint before resuming.
      const resume = previous && info.size > previous.info.size ? previous.position : undefined
      const read = await readTranscript(file, parser, resume)
      if (!read) return null
      const committed = applyEdits(read.resumed && previous ? previous.committed : [], read.records)
      const shown = applyEdits(committed, read.tailRecords)
      checkpoint = { file, parser, info, position: read.position, committed, shown }
      return shown
    },
  }
}
