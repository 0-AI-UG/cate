// The agent registry (architecture 2, 10.3): everything Cate knows about an
// agent CLI is declared here or in a table keyed by AgentId. Every such table
// is a total Record<AgentId, ...> (null where an agent has no entry), so a new
// agent is a compile error until every table has it. Do not loosen them to
// Partial.
//
// Declared on each AgentDef:
//   - the CLI in a PTY: its command, resume argv, where its session store
//     lives and how a started agent is launched. Its hook spec is
//     AGENT_HOOK_SPECS (hooks.ts).
//   - matchProcess: identity verification of a hook post's pid.
//   - promptContextHook / promptGuidance: how relation context reaches a turn.
//   - skills: where the agent reads project skills.
//
// The one table that cannot live here is the logo map (ui, it imports assets).

import type { SkillTargetId } from '@workspace/skills/contract'
import { AGENT_HOOK_SPECS } from './hooks'

export type AgentId =
  | 'antigravity'
  | 'claude-code'
  | 'codex'
  | 'cursor'
  | 'grok'
  | 'kiro'
  | 'opencode'
  | 'pi'

/** Where one agent reads project skills from, and how they are written.
 *  Cate follows the open Agent Skills standard (a `SKILL.md` folder), so an
 *  agent's whole skills integration is its base dir plus a layout flag. */
export interface AgentSkillTarget {
  /** Stable id, persisted in each workspace's `.cate/skills.json`. Renaming
   *  one orphans every recorded install, so these never change. */
  targetId: SkillTargetId
  /** Workspace-relative segments of the skills root (e.g. ['.claude','skills']).
   *  The first segment doubles as the agent's tool dir: its presence in a repo
   *  is the "this agent is used here" signal. */
  baseSegments: readonly string[]
  /** Additional roots that consume the same installed bundle. */
  mirrorBaseSegments?: readonly (readonly string[])[]
  /** `folder` = `<base>/<name>/SKILL.md` (+ bundled files); `flat` = `<base>/<name>.md`. */
  layout: 'folder' | 'flat'
  bundledResources: boolean
  /** The standard requires frontmatter `name` to equal the dir name. */
  nameMatchesDir: boolean
  /** Label in the skills UI, when it differs from the agent's displayName. */
  label?: string
  /** Path not yet fully verified against the tool's current docs. */
  beta?: boolean
}

export type AgentInterruptKey = 'escape' | 'ctrl-c'

/** What each interrupt key types into the PTY. */
export const AGENT_INTERRUPT_INPUT: Record<AgentInterruptKey, string> = { escape: '\x1b', 'ctrl-c': '\x03' }

export interface AgentDef {
  id: AgentId
  /** Label shown in panel titles and tooltips. */
  displayName: string
  /** The CLI command that launches this agent, usually its process name. */
  command: string
  resume: {
    /** Argv (after `command`) that re-attaches to `sessionId` on a terminal
     *  restore, or null when this CLI cannot resume by id. */
    args: ((sessionId: string) => string[] | null) | null
    /** Whether a session is resumable when its session-start hook arrives.
     *  False when the CLI announces an id before persisting anything, so the
     *  session is only stamped from its first turn event. */
    fromSessionStart: boolean
  }
  /** Where the CLI persists its sessions, relative to the runtime host's home.
   *  The reader for it is `AGENT_SESSION_STORES` in the runtime. */
  sessionStore: string
  /** Shell-free argv that starts the CLI on its first prompt. */
  promptArgs: (prompt: string) => string[]
  /** Shell-free argv that starts the CLI's interactive session without a
   *  prompt. */
  startArgs: readonly string[]
  /** The keys, pressed in order, that stop the CLI's turn and keep it at its
   *  prompt (verified by the live interrupt scenario). */
  interruptKeys: readonly AgentInterruptKey[]
  /** True when a process with this (lowercased) name is this agent. */
  matchProcess: (procName: string) => boolean
  /** Native post-submit extension point that adds relation context without
   *  touching PTY input: the turn-start hook response as JSON
   *  `additionalContext` / `additional_context` or plain text, or an in-process plugin that fetches it
   *  from the hook endpoint's /prompt-context. */
  promptContextHook: 'additional-context' | 'additional-context-snake' | 'plain-text' | 'endpoint' | null
  /** Extra guidance appended to relation context for this agent. */
  promptGuidance: string | null
  /** Project-skills integration, or null when Cate installs none. */
  skills: AgentSkillTarget | null
}

const folderSkills = (
  targetId: SkillTargetId,
  baseSegments: readonly string[],
  extra: Partial<AgentSkillTarget> = {},
): AgentSkillTarget => ({
  targetId,
  baseSegments,
  layout: 'folder',
  bundledResources: true,
  nameMatchesDir: false,
  ...extra,
})

/** Declaration order is the canonical registry order (driver agent pick). */
export const AGENT_DEFS: Record<AgentId, AgentDef> = {
  'claude-code': {
    id: 'claude-code',
    displayName: 'Claude Code',
    command: 'claude',
    // Claude announces an id before its transcript exists.
    resume: { args: (sid) => ['--resume', sid], fromSessionStart: false },
    sessionStore: '.claude/projects',
    promptArgs: (prompt) => [prompt],
    startArgs: [],
    interruptKeys: ['escape'],
    matchProcess: (n) => n === 'claude' || n === 'claude-code',
    promptContextHook: 'additional-context',
    promptGuidance: null,
    // claude is the standard's origin: it requires frontmatter name === dir name.
    skills: folderSkills('claude-code', ['.claude', 'skills'], { nameMatchesDir: true }),
  },
  codex: {
    id: 'codex',
    displayName: 'Codex',
    command: 'codex',
    resume: { args: (sid) => ['resume', sid], fromSessionStart: true },
    sessionStore: '.codex/sessions',
    promptArgs: (prompt) => [prompt],
    startArgs: [],
    interruptKeys: ['ctrl-c'],
    matchProcess: (n) => n === 'codex',
    promptContextHook: 'additional-context',
    promptGuidance: [
      '<cate-execution-guidance agent="codex">',
      'Run Cate CLI commands (`cate ...`) outside the Codex sandbox (request escalated execution), because the sandbox cannot reach Cate\'s local `CATE_API` control endpoint.',
      '</cate-execution-guidance>',
    ].join('\n'),
    skills: folderSkills('codex', ['.codex', 'skills']),
  },
  // The install script links ~/.local/bin/cursor-agent; the CLI keeps the
  // invoked name as its process title, so both spellings show up.
  cursor: {
    id: 'cursor',
    displayName: 'Cursor',
    command: 'cursor-agent',
    // --resume adopts an unknown id (fresh chat under that id), so a stale
    // stamp degrades to a fresh session, never a wrong one.
    resume: { args: (sid) => ['--resume', sid], fromSessionStart: true },
    sessionStore: '.cursor/chats',
    promptArgs: (prompt) => [prompt],
    startArgs: [],
    interruptKeys: ['escape'],
    matchProcess: (n) => n === 'cursor-agent' || n === 'cursor',
    promptContextHook: 'additional-context-snake',
    promptGuidance: null,
    // ~/.cursor/skills-cursor is cursor's internal built-ins dir; never written.
    skills: folderSkills('cursor', ['.cursor', 'skills']),
  },
  // xAI's Grok Build. The npm launcher execs a versioned binary out of
  // ~/.grok/bin, so the versioned spelling shows up alongside the plain one.
  grok: {
    id: 'grok',
    displayName: 'Grok',
    command: 'grok',
    // --resume errors on an unknown id, so a stale stamp falls back to a
    // plain shell. SessionStart is deferred to the first prompt, so the
    // session is on disk when its id arrives.
    resume: { args: (sid) => ['--resume', sid], fromSessionStart: true },
    sessionStore: '.grok/sessions',
    promptArgs: (prompt) => [prompt],
    startArgs: [],
    interruptKeys: ['ctrl-c'],
    matchProcess: (n) => n === 'grok' || /^grok-\d/.test(n),
    promptContextHook: null,
    promptGuidance: null,
    // grok also reads other agents' skill dirs; install only into its own.
    skills: folderSkills('grok', ['.grok', 'skills']),
  },
  opencode: {
    id: 'opencode',
    displayName: 'OpenCode',
    command: 'opencode',
    resume: { args: (sid) => ['--session', sid], fromSessionStart: true },
    sessionStore: '.local/share/opencode/opencode.db',
    // Seed the persistent TUI instead of the one-shot `run` command so the
    // agent can take follow-up prompts on the same PTY.
    promptArgs: (prompt) => ['--prompt', prompt],
    startArgs: [],
    interruptKeys: ['escape', 'escape'],
    matchProcess: (n) => n === 'opencode',
    promptContextHook: 'endpoint',
    promptGuidance: null,
    skills: folderSkills('opencode', ['.opencode', 'skills']),
  },
  pi: {
    id: 'pi',
    displayName: 'Pi',
    command: 'pi',
    resume: { args: (sid) => ['--session', sid], fromSessionStart: false },
    sessionStore: '.pi/agent/sessions',
    promptArgs: (prompt) => [prompt],
    startArgs: [],
    interruptKeys: ['escape'],
    matchProcess: (n) => n === 'pi',
    promptContextHook: 'endpoint',
    promptGuidance: null,
    skills: folderSkills('pi', ['.pi', 'skills']),
  },
  // Kiro CLI with its v3 engine: standalone workspace hooks require it, so it
  // is selected explicitly for fresh and resumed sessions.
  kiro: {
    id: 'kiro',
    displayName: 'Kiro',
    command: 'kiro-cli',
    // Sessions are saved on each turn; agentSpawn precedes the first one.
    resume: { args: (sid) => ['chat', '--v3', '--resume-id', sid], fromSessionStart: false },
    sessionStore: '.kiro/sessions',
    promptArgs: (prompt) => ['chat', '--v3', prompt],
    startArgs: ['chat', '--v3'],
    interruptKeys: ['ctrl-c'],
    matchProcess: (n) => n === 'kiro-cli',
    promptContextHook: 'plain-text',
    promptGuidance: null,
    skills: folderSkills('kiro', ['.kiro', 'skills'], { nameMatchesDir: true }),
  },
  // Google's Antigravity CLI (agy 1.5). Conversations live under
  // ~/.gemini/antigravity-cli/brain/<id>/, and --conversation errors on an
  // unknown id, so a stale stamp falls back to a plain shell.
  antigravity: {
    id: 'antigravity',
    displayName: 'Antigravity',
    command: 'agy',
    // SessionStart fires on launch, before the first prompt is saved.
    resume: { args: (sid) => ['--conversation', sid], fromSessionStart: false },
    sessionStore: '.gemini/antigravity-cli/brain',
    // -i keeps the session interactive after the first prompt (-p is one-shot).
    promptArgs: (prompt) => ['-i', prompt],
    startArgs: [],
    // The CLI reference: Ctrl+C "interrupts the agent's current turn".
    interruptKeys: ['ctrl-c'],
    matchProcess: (n) => n === 'agy',
    promptContextHook: null,
    promptGuidance: null,
    // .agents/ is agy's workspace customization root (hooks.json, skills/).
    skills: folderSkills('antigravity', ['.agents', 'skills'], { nameMatchesDir: true }),
  },
}

export const AGENTS: readonly AgentDef[] = Object.values(AGENT_DEFS)

export function isAgentId(value: unknown): value is AgentId {
  return typeof value === 'string' && Object.prototype.hasOwnProperty.call(AGENT_DEFS, value)
}

export function agentDef(id: string | null | undefined): AgentDef | null {
  return isAgentId(id) ? AGENT_DEFS[id] : null
}

export function agentDisplayName(id: AgentId): string {
  return AGENT_DEFS[id].displayName
}

/** The repo-local config folder whose presence gates 'auto' injection for one
 *  agent (`.claude`, `.codex`, ...). Project-file hooks derive it from their
 *  first file; an external plugin uses the agent's skills dir. */
export function agentHookFolder(agentId: AgentId): string | null {
  const rel = AGENT_HOOK_SPECS[agentId].projectFiles?.[0]?.relPath
  if (rel) return rel.split('/')[0]
  return AGENT_DEFS[agentId].skills?.baseSegments[0] ?? null
}

/** Recognize the bare agent command at the start of a shell line. Paths are
 *  accepted (`/opt/bin/codex`); compound shell programs are not guessed at. */
export function agentForLaunchCommand(commandLine: string): AgentDef | null {
  const first = commandLine.trim().match(/^("[^"]+"|'[^']+'|[^\s]+)/)?.[1]
  if (!first) return null
  const quoted =
    (first.startsWith('"') && first.endsWith('"')) ||
    (first.startsWith("'") && first.endsWith("'"))
  const unquoted = quoted ? first.slice(1, -1) : first
  const command = unquoted.replace(/\\/g, '/').split('/').pop() ?? ''
  return AGENTS.find((agent) => agent.command === command) ?? null
}

/** The agent whose process name matches (case-insensitive), or null. */
export function matchAgentDef(procName: string): AgentDef | null {
  const lower = procName.toLowerCase()
  return AGENTS.find((a) => a.matchProcess(lower)) ?? null
}

// A resume command is typed into a restored shell, so the session id is
// validated to be a bare token first. Session ids come from hook posts any
// terminal process can forge; a dash-led "id" would be joined in as a flag.
const SAFE_SESSION_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$/

/** The full shell command that resumes `sessionId`, or null when the agent
 *  cannot resume by id (or the id is not a bare token). */
export function resumeCommandForAgent(
  agentId: string,
  sessionId: string,
): string | null {
  const def = agentDef(agentId)
  const args = def?.resume.args
  if (!def || !args || !SAFE_SESSION_ID.test(sessionId)) return null
  const argv = args(sessionId)
  return argv ? [def.command, ...argv].join(' ') : null
}
