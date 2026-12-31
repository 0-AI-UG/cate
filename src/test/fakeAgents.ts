// Installs the stand-in agent CLIs (fakeAgent.cjs) as `claude`, `codex`,
// `opencode` and `pi` on a PATH, and reads what they did. POSIX only.

import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import path from 'node:path'
// The registry itself: Playwright cannot load the whole contract.
import { AGENTS, type AgentId } from '../services/agents/contract/registry'

export interface FakeAgentEvent {
  event: 'launch' | 'prompt' | 'busy-input' | 'dialog-input' | 'interrupt' | 'exit'
  text?: string
  context?: string | null
  argv?: string[]
  cwd?: string
  /** Where its tools run: `cwd`, unless its session names another place. */
  worksIn?: string
  sessionId?: string
}

export interface FakeAgents {
  /** First on PATH, before any installed agent CLI. */
  bin: string
  /** Where the stand-ins keep their log and scene files. */
  state: string
  events(agentId: AgentId): FakeAgentEvent[]
  /** The prompts an agent took a turn for. */
  prompts(agentId: AgentId): string[]
  /** Creates or removes one of the scene files fakeAgent.cjs reads. */
  set(name: 'release' | 'claude-folder-dialog' | 'slow-start' | 'hold-probes', on: boolean): void
}

const quote = (value: string) => `'${value.replaceAll('\'', '\'\\\'\'')}'`

/** `home` is the HOME the agents run with: its shell profiles put the
 *  stand-ins first, since a login shell rebuilds PATH. */
export function installFakeAgents(home: string): FakeAgents {
  const bin = path.join(home, 'fake-bin')
  const node = path.join(home, 'fake-node')
  const state = path.join(home, 'fake-agents')
  for (const dir of [bin, node, state]) mkdirSync(dir, { recursive: true })
  const script = path.join(state, 'fakeAgent.cjs')
  for (const file of ['fakeAgent.cjs', 'claudeEngine.cjs']) copyFileSync(path.join(__dirname, file), path.join(state, file))
  for (const { id, command } of AGENTS) {
    // Node under the CLI's own name: Cate knows an agent by its process.
    symlinkSync(process.execPath, path.join(node, command))
    const launcher = path.join(bin, command)
    writeFileSync(launcher, `#!/bin/sh\nexec ${quote(path.join(node, command))} --no-warnings ${quote(script)} ${id} ${quote(state)} "$@"\n`)
    chmodSync(launcher, 0o755)
  }
  for (const file of ['.zprofile', '.zshrc', '.bash_profile', '.profile']) {
    writeFileSync(path.join(home, file), `export PATH=${quote(bin)}:"$PATH"\n`)
  }
  const events = (agentId: AgentId): FakeAgentEvent[] => {
    const file = path.join(state, `${agentId}.jsonl`)
    return existsSync(file)
      ? readFileSync(file, 'utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line) as FakeAgentEvent) : []
  }
  return {
    bin,
    state,
    events,
    prompts: (agentId) => events(agentId).flatMap((entry) => entry.event === 'prompt' ? [entry.text!] : []),
    set(name, on) {
      if (on) writeFileSync(path.join(state, name), '')
      else rmSync(path.join(state, name), { force: true })
    },
  }
}
