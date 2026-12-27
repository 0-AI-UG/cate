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
  const key = own.toLowerCase()
  return Object.hasOwn(SHARED_TOOLS, key) ? SHARED_TOOLS[key] : own || 'Tool'
}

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

/** What an agent asks to do: the command it wants to run, else the tool and
 *  what it works on. */
export function toolRequest(name: string | null, input: unknown): string | undefined {
  const command = fieldOf(input, COMMAND_FIELDS)?.trim()
  const patched = command ? [...command.matchAll(/^\*\*\* (?:Add|Update|Delete) File: (.+)$/gm)].map((file) => file[1].trim()) : []
  if (patched.length) return `Edit ${patched.join(', ')}`
  if (command) return command
  return name?.trim() ? [toolName(name), toolSubject(input)].filter(Boolean).join(' ') : undefined
}
