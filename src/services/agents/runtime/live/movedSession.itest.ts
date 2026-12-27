// A terminal panel moved to another worktree continues its agent's session
// there. Pins what `resume.movedArgs` assumes of each installed CLI: started
// in the new checkout, after its store relocated the session, it opens at its prompt with the old conversation, asks
// nothing, reports hooks from the new checkout and runs its tools in it. Real CLIs against the fake provider,
// as hookLifecycle.itest.ts runs them.
import { randomUUID } from 'node:crypto'
import { existsSync, readFileSync } from 'node:fs'
import { mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { describe, expect, test } from 'vitest'
import { AGENT_DEFS, type AgentHookEvent, type AgentId } from '../../contract'
import { createAgentHooks } from '../hooks/agentHooks'
import { AGENT_SESSION_STORES } from '../sessions'
import { typePrompt } from '../promptInput'
import { runLiveCli, runLiveTui } from '../changes/liveHarness'
import { cleanHookEnv, configureHookCli } from './hookCliFixture'
import { createHookMockProvider } from './hookMockProvider'
import { redactHookSmokeOutput, selectHookSmokeAgents } from './hookSmoke.config'

const selected = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)
const FIRST = 'CATE_FIRST reply briefly'
const SECOND = 'CATE_SECOND run the command'
const WHERE = 'where.txt'

/** A shell command relative to where the CLI works. */
const SHELL: Record<AgentId, { name: string; arguments: Record<string, unknown> }> = {
  'claude-code': { name: 'Bash', arguments: { command: `pwd > ${WHERE}`, description: 'Fixture command' } },
  codex: { name: 'exec_command', arguments: { cmd: `pwd > ${WHERE}` } },
  pi: { name: 'bash', arguments: { command: `pwd > ${WHERE}` } },
  opencode: { name: 'bash', arguments: { command: `pwd > ${WHERE}`, description: 'Fixture command' } },
}

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('installed agent continues its session in another worktree', () => {
  for (const agentId of selected) {
    const { command, resume } = AGENT_DEFS[agentId]
    test.concurrent(agentId, { timeout: 90_000 }, async () => {
      const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : tmpdir(), `cate-moved-${agentId}-`)))
      const repo = path.join(directory, 'repo')
      const worktree = path.join(directory, 'worktree')
      const hooks = createAgentHooks({ hooksDir: path.join(directory, 'hooks'), changesDir: path.join(directory, 'changes') })
      const events: AgentHookEvent[] = []
      const unsubscribe = hooks.subscribe((event) => { events.push(event) })
      const provider = await createHookMockProvider({ reply: (input) => {
        const data = JSON.stringify(input)
        return data.includes(SECOND) && data.includes(SHELL[agentId].name) && !data.includes('call_cate_lifecycle')
          ? { type: 'tool', ...SHELL[agentId] } : { type: 'text' }
      } })
      const env = cleanHookEnv()
      let secrets: Record<string, string> = {}
      try {
        await mkdir(repo)
        await writeFile(path.join(repo, 'target.txt'), 'before\n')
        await runLiveCli('git', ['init', '-q'], { cwd: repo, env })
        await runLiveCli('git', ['add', '.'], { cwd: repo, env })
        await runLiveCli('git', ['-c', 'user.name=Cate Live Test', '-c', 'user.email=cate-live@example.invalid', '-c', 'commit.gpgsign=false', 'commit', '-qnm', 'Fixture'], { cwd: repo, env })
        await runLiveCli('git', ['worktree', 'add', '-q', '-b', 'moved', worktree], { cwd: repo, env })
        for (const cwd of [repo, worktree]) await hooks.prepareWorkspace(cwd, {}, undefined, agentId)
        const base = (await configureHookCli(agentId, directory, repo, env, provider, null, [worktree])).args
        if (agentId === 'claude-code') base.unshift('--allowed-tools=Bash')

        /** Opens the CLI, types `prompt` (if any) once `ready`, ends when `done`. */
        const run = async (cwd: string, args: string[], prompt: string | null, ready: (screen: string) => boolean, done: (own: AgentHookEvent[]) => boolean) => {
          const terminalId = `moved-${randomUUID()}`
          const terminalEnv = secrets = await hooks.envForPty(terminalId, env, { [agentId]: 'on' }, cwd, undefined, agentId)
          const own = () => events.filter((event) => event.terminalId === terminalId)
          const listeners = new Set<() => void>()
          let write: (data: string) => void = () => {}
          let readyAt = 0
          let typed: Promise<void> | undefined
          await runLiveTui(command, args, {
            cwd, env: terminalEnv, renderScreen: true, timeout: 35_000,
            onSpawn: (terminal) => { write = terminal.write },
            onData: () => { for (const listener of [...listeners]) listener() },
            respond: (screen) => {
              if (prompt === null || typed || !ready(screen)) return undefined
              if (!readyAt) readyAt = Date.now()
              if (Date.now() - readyAt < 4000) return undefined
              typed = typePrompt({ write, onOutput: (listener) => { listeners.add(listener); return () => { listeners.delete(listener) } } }, prompt, true)
              return undefined
            },
            complete: () => (prompt === null || !!typed) && done(own()),
          })
          await typed
          return own()
        }
        const ended = (own: AgentHookEvent[]) => own.some((event) => event.kind === 'turn-end')
        /** Claude writes the reply to its transcript after its Stop hook, and the
         *  run ends with a SIGKILL. */
        const replyKept = (own: AgentHookEvent[]) => {
          const transcript = own.find((event) => event.transcriptPath)?.transcriptPath
          return !transcript || (existsSync(transcript) && readFileSync(transcript, 'utf8').includes(provider.answer))
        }

        const before = await run(repo, [...base, ...(agentId === 'opencode' ? ['--prompt', FIRST] : [FIRST])], null, () => true, (own) => ended(own) && replyKept(own))
        const { sessionId } = before.find((event) => event.kind === 'turn-end')!
        expect(before.filter((event) => event.cwd && event.cwd !== repo)).toEqual([])

        await AGENT_SESSION_STORES[agentId].relocate?.(sessionId!, worktree, env)
        const args = resume.movedArgs(sessionId!)
        const after = await run(worktree, args[0].startsWith('-') ? [...base, ...args] : [...args, ...base], SECOND,
          // Its old conversation is on screen: it asked nothing first.
          (screen) => screen.includes(provider.answer),
          (own) => ended(own) && (existsSync(path.join(worktree, WHERE)) || existsSync(path.join(repo, WHERE))))
        expect(after.filter((event) => event.cwd && event.cwd !== worktree)).toEqual([])
        expect(existsSync(path.join(worktree, WHERE)), 'its tools run in the new worktree').toBe(true)
        expect(existsSync(path.join(repo, WHERE)), 'nothing runs in the old one').toBe(false)
        const request = provider.inputText.find((text) => text.includes(SECOND) && text.includes(FIRST))
        expect(request, 'the model gets the old conversation').toBeDefined()
      } catch (error) {
        throw new Error(redactHookSmokeOutput(`${String(error)}\n${events.map((event) => `${event.kind} ${event.cwd}`).join('\n')}`, secrets))
      } finally {
        unsubscribe(); hooks.dispose()
        await provider.close()
        await rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }).catch(() => {})
      }
    })
  }
})
