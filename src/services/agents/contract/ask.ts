// What an agent asks the person, for a client that lets them answer it there,
// the same for every CLI: to allow a tool call, to approve a plan, or its
// questions. Each adapter reads its own payload into it (hooks.ts), and the
// CLI's side of the adapter puts the answer in the CLI's terms. What only the
// terminal can answer has none. Pure.

import { toolName, toolRequest } from './tools'

/** To run a tool call. */
export interface AgentPermissionAsk {
  kind: 'permission'
  /** The whole command, or the tool and what it works on. */
  request: string
  /** The input of a tool Cate knows nothing about, or what else was said. */
  detail?: string
  /** All that is allowed from now on by allowing it `always`; absent when the
   *  CLI offers no such thing, or Cate cannot say what it covers. */
  always?: string
}

/** To start on a plan. */
export interface AgentPlanAsk {
  kind: 'plan'
  /** Markdown. */
  plan: string
  always?: string
}

export interface AgentQuestion {
  question: string
  header?: string
  /** None when it is answered in the person's own words. */
  options: Array<{ label: string; description?: string }>
  /** Several options may be picked. */
  multiple?: true
  /** The person's own words are an answer too. */
  own?: true
}

export interface AgentQuestionsAsk {
  kind: 'questions'
  questions: AgentQuestion[]
  /** What it is about, when the questions do not say. */
  detail?: string
  /** The agent works on meanwhile, and they stay open after its turn. */
  standing?: true
}

export type AgentAskContent = AgentPermissionAsk | AgentPlanAsk | AgentQuestionsAsk

/** An open one: an answer names its `id`, so it never goes to a later one. */
export type AgentAsk = AgentAskContent & { id: string }

export type AgentAnswer =
  /** A permission or a plan. */
  | { kind: 'allow'; always?: true }
  /** A permission. Also stops the turn. */
  | { kind: 'deny' }
  /** A plan: what to change about it. The agent goes on planning. */
  | { kind: 'revise'; text: string }
  /** The options picked and own words, for each question in turn. */
  | { kind: 'answers'; answers: string[][] }

const obj = (value: unknown): Record<string, unknown> =>
  value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}
const list = (value: unknown): unknown[] => Array.isArray(value) ? value : []
const words = (value: unknown): string | undefined => typeof value === 'string' && value.trim() ? value.trim() : undefined

/** Whether `answer`, as a client sent it, is one to `ask`. */
export function answersAsk(ask: AgentAskContent, answer: AgentAnswer): boolean {
  switch (obj(answer).kind) {
    case 'allow': return ask.kind !== 'questions' && (!(answer as { always?: true }).always || ask.always !== undefined)
    case 'deny': return ask.kind === 'permission'
    case 'revise': return ask.kind === 'plan' && words((answer as { text?: unknown }).text) !== undefined
    case 'answers': {
      const { answers } = answer as { answers?: unknown }
      return ask.kind === 'questions' && Array.isArray(answers) && answers.length === ask.questions.length
        && ask.questions.every(({ options, multiple, own }, index) => {
          const given = list(answers[index])
          return given.length > 0 && (multiple || given.length === 1)
            && given.every((said) => words(said) !== undefined && (own || options.some(({ label }) => label === said)))
        })
    }
    default: return false
  }
}

/** Whether words typed in one field answer `ask`: one question that takes the
 *  person's own. */
export const takesReply = (ask: AgentAskContent): boolean =>
  ask.kind === 'questions' && ask.questions.length === 1 && ask.questions[0].own === true

/** What a tool call asks to be allowed. */
export function permissionAsk(name: string | null, input: unknown, always?: string): AgentPermissionAsk | undefined {
  const request = toolRequest(name, input)
  if (!request) return undefined
  const unknown = name && toolName(name) === name.trim() && request !== obj(input).command && Object.keys(obj(input)).length > 0
  return { kind: 'permission', request, ...(unknown ? { detail: JSON.stringify(input, null, 2) } : {}), ...(always ? { always } : {}) }
}

export function planAsk(plan: unknown, always?: string): AgentPlanAsk | undefined {
  const text = words(plan)
  return text ? { kind: 'plan', plan: text, ...(always ? { always } : {}) } : undefined
}

/** What a question tool asks. A CLI that takes no own words says so
 *  (`custom`, `isOther`). A secret is typed into the terminal alone. */
export function questionsAsk(input: unknown): AgentQuestionsAsk | undefined {
  const questions = list(obj(input).questions).map(obj).map((asked): AgentQuestion | null => {
    const question = words(asked.question)
    if (!question || asked.isSecret === true) return null
    const options = list(asked.options).map(obj).flatMap(({ label, description }) => {
      const said = words(description)
      return typeof label === 'string' && label ? [{ label, ...(said ? { description: said } : {}) }] : []
    })
    const header = words(asked.header)
    return { question, ...(header && header !== question ? { header } : {}), options,
      ...(asked.multiSelect === true || asked.multiple === true ? { multiple: true } : {}),
      ...(!options.length || (asked.custom !== false && asked.isOther !== false) ? { own: true } : {}) }
  })
  return questions.length && questions.every((question) => question !== null) ? { kind: 'questions', questions } : undefined
}

const YES = /^(yes|allow)\b/i, NO = /^(no|deny|block|cancel)\b/i

/** What a prompt of Pi's asks (`prompt`: how an extension asked), `call` being
 *  the tool call it interrupts. A yes or no is a permission: its command is
 *  shown whole unless the prompt's own words have it. */
export function promptAsk(prompt: unknown, call: { name?: unknown; input?: unknown } | null): AgentAskContent | undefined {
  const { kind, title, message, options } = obj(prompt)
  const about = call ? permissionAsk(words(call.name) ?? null, call.input) : undefined
  if (kind === 'confirm' || (Array.isArray(options) && options.length === 2 && YES.test(String(options[0])) && NO.test(String(options[1])))) {
    const said = [words(title), words(message)].filter(Boolean).join('\n')
    if (!about) return said ? { kind: 'permission', request: said } : undefined
    return { ...about, ...(said && !said.includes(about.request) ? { detail: [said, about.detail].filter(Boolean).join('\n') } : {}) }
  }
  const question = words(title)
  const labels = list(options).filter((option): option is string => typeof option === 'string' && !!option)
  if (!question || (kind === 'select' ? !labels.length : kind !== 'input')) return undefined
  return { kind: 'questions', questions: [{ question, options: labels.map((label) => ({ label })), ...(kind === 'input' ? { own: true } : {}) }],
    ...(about && !question.includes(about.request) ? { detail: about.request } : {}) }
}

/** What a rule of a tool covers, `pattern` with a `*` at its end being a start. */
export function covers(tool: string, pattern?: string): string {
  const start = pattern?.replace(/(?::| )?\*$/, '')
  if (!pattern || !start) return `Every use of ${toolName(tool)}`
  if (toolName(tool) !== 'Bash') return `${toolName(tool)} ${pattern}`
  return start === pattern ? `The command ${pattern}` : `Commands that start with ${start}`
}
