// What a tool call reads as in a chat and in a question to the person (pure),
// the same for every CLI: one name for the tools they all have, and what the
// call works on.

/** The CLIs' own names (lower case) for the tools they share. Any other tool
 *  (an MCP server's, an extension's) keeps its name. */
const SHARED_TOOLS: Readonly<Record<string, string>> = {
  bash: 'Bash', shell: 'Bash', shell_command: 'Bash', local_shell: 'Bash', exec_command: 'Bash', powershell: 'Bash',
  edit: 'Edit', multiedit: 'Edit', apply_patch: 'Edit', patch: 'Edit', edit_file: 'Edit',
  write: 'Write', write_file: 'Write',
  read: 'Read', read_file: 'Read',
  grep: 'Search', glob: 'Search', find: 'Search', ls: 'Search', list: 'Search',
  webfetch: 'Web', websearch: 'Web', web_search: 'Web', fetch: 'Web',
  task: 'Agent', agent: 'Agent', subagent: 'Agent', spawn_agent: 'Agent',
  todowrite: 'Plan', update_plan: 'Plan', exitplanmode: 'Plan', plan_exit: 'Plan',
  askuserquestion: 'Question', request_user_input: 'Question', question: 'Question',
}

export function toolName(name: string): string {
  const own = name.trim()
  // Codex puts the group before the name of a tool of one.
  const key = own.toLowerCase().replace(/^collaboration[._]*/, '')
  return Object.hasOwn(SHARED_TOOLS, key) ? SHARED_TOOLS[key] : own || 'Tool'
}

/** What a chat shows of an agent's work, by `toolName`. Any other tool is the
 *  agent's own business (looking up tools, messages between agents, its to-do
 *  list) or shows otherwise (an agent it started has a row of its own). */
const SHOWN_TOOLS: ReadonlySet<string> = new Set(['Bash', 'Read', 'Write', 'Edit', 'Search', 'Web', 'Question'])

/** Whether a chat shows a step: also one of any tool that changed a file or
 *  made one to look at. */
export const stepShown = ({ tool, edits, file }: { tool: string; edits?: readonly unknown[]; file?: string }): boolean =>
  SHOWN_TOOLS.has(tool) || !!edits?.length || file !== undefined

const COMMAND_FIELDS = ['command', 'cmd'] as const
/** Input fields that say what a tool call works on, in the spellings the CLIs
 *  use; the first one present is its subject. */
const SUBJECT_FIELDS = [
  ...COMMAND_FIELDS, 'file_path', 'filePath', 'filepath', 'path', 'target_file', 'pattern', 'query', 'url', 'description', 'prompt',
] as const
const MAX_SUBJECT = 160

const fieldOf = (input: unknown, fields: readonly string[]): string | undefined => {
  if (!input || typeof input !== 'object') return undefined
  for (const field of fields) {
    const value = (input as Record<string, unknown>)[field]
    if (typeof value === 'string' && value.trim()) return value
    if (Array.isArray(value) && value.length && value.every((part) => typeof part === 'string')) return value.join(' ')
  }
  return undefined
}

/** What a call works on, on one line. */
export function toolSubject(input: unknown): string | undefined {
  const line = (typeof input === 'string' ? input : fieldOf(input, SUBJECT_FIELDS))?.trim().split('\n')[0]?.trim()
  if (!line) return undefined
  return line.length > MAX_SUBJECT ? `${line.slice(0, MAX_SUBJECT - 1)}…` : line
}

/** The start or the end of a long text. */
const clipped = (text: string, max: number, keep: 'start' | 'end' = 'start'): string =>
  text.length <= max ? text : keep === 'start' ? `${text.slice(0, max - 1)}…` : `…${text.slice(1 - max)}`

const MAX_DETAIL = 2_000
const MAX_OUTPUT = 1_200
const MAX_FIELDS = 400

/** What a call was asked beyond its subject: why, in the CLI's words, and the
 *  whole command or task. A tool Cate knows nothing about shows its input. */
export function toolDetail(name: string, input: unknown): { description?: string; detail?: string } {
  const subject = toolSubject(input)
  const command = fieldOf(input, COMMAND_FIELDS)?.trim()
  const said = command && !command.startsWith('*** Begin Patch') ? fieldOf(input, ['description'])?.trim() : undefined
  const task = toolName(name) === 'Agent' ? fieldOf(input, ['prompt', 'message', 'task'])?.trim() : undefined
  const fields = input && typeof input === 'object' && Object.keys(input).length > 0 ? JSON.stringify(input) : undefined
  const whole = command ?? task ?? (subject === undefined && fields ? clipped(fields, MAX_FIELDS) : undefined)
  return {
    ...(said ? { description: clipped(said.split('\n')[0], MAX_SUBJECT) } : {}),
    ...(whole && whole !== subject ? { detail: clipped(whole, MAX_DETAIL) } : {}),
  }
}

// eslint-disable-next-line no-control-regex
const ESCAPES = /\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g

/** A result as a chat shows it: its end, where the outcome is. */
export function toolOutput(output: string | undefined): string | undefined {
  const text = output?.replace(ESCAPES, '').replace(/\r\n?/g, '\n').trim()
  return text ? clipped(text, MAX_OUTPUT, 'end') : undefined
}

/** What an agent asks to do: the command it wants to run, else the tool and
 *  what it works on. */
export function toolRequest(name: string | null, input: unknown): string | undefined {
  const command = fieldOf(input, COMMAND_FIELDS)?.trim()
  const patched = command ? [...command.matchAll(/^\*\*\* (?:Add|Update|Delete) File: (.+)$/gm)].map((file) => file[1].trim()) : []
  const { changes } = (input ?? {}) as { changes?: unknown }
  if (Array.isArray(changes)) patched.push(...changes.flatMap((change: { path?: unknown } | null) => typeof change?.path === 'string' ? [change.path] : []))
  if (patched.length) return `Edit ${patched.join(', ')}`
  if (command) return command
  return name?.trim() ? [toolName(name), toolSubject(input)].filter(Boolean).join(' ') : undefined
}
