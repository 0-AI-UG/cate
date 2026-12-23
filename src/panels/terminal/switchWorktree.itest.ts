// A terminal panel switched to another worktree takes its agent along, end to
// end: the production terminal session, terminal service (a real shell in a
// PTY) and agents core with a real installed CLI, against the fake provider.
// Pins that the old CLI process is gone when its session resumes, that the
// resume command runs in the new checkout's shell, and that the next prompt
// reaches the model with the old conversation and the note about the move. Also
// that an agent opened first in a worktree, before any in the main checkout,
// is known to Cate like any other. Every agent CLI must behave the same.
import { mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { describe, expect, test, vi } from 'vitest'
import { createLogger } from '@kernel/log/contract'
import type { Json, PanelRecord, WorkspaceDocument } from '@workspace/document/contract'
import { createDocument } from '@workspace/document/contract'
import { AGENT_DEFS, AGENT_HOOK_SPECS, type AgentHookEvent } from '@services/agents/contract'
import { createAgentsCore } from '@services/agents/runtime/core'
import { createTerminalAgents, type TerminalAgents } from '@services/agents/runtime/terminal'
import { runLiveCli } from '@services/agents/runtime/changes/liveHarness'
import { cleanHookEnv, configureHookCli } from '@services/agents/runtime/live/hookCliFixture'
import { createHookMockProvider } from '@services/agents/runtime/live/hookMockProvider'
import { selectHookSmokeAgents } from '@services/agents/runtime/live/hookSmoke.config'
import { createTerminalService, snapshotProcessTree } from '@services/terminal/runtime'
import type { SessionKit } from '@panels/framework/runtime'
import { TerminalSession } from './session'

const selected = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)
const PANEL = 'term'

const running = (pid: number): boolean => {
  try { process.kill(pid, 0); return true } catch { return false }
}

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('terminal panel switched to another worktree', () => {
  for (const agentId of selected) for (const opened of ['main checkout', 'worktree'] as const) {
    test.concurrent(`${agentId} opened in the ${opened} continues its session in the other`, { timeout: 90_000 }, async () => {
      const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : tmpdir(), `cate-switch-${agentId}-`)))
      const root = path.join(directory, 'repo')
      const worktree = path.join(directory, 'worktree')
      const config = { [agentId]: 'on' as const }
      const env = cleanHookEnv()
      const log = createLogger('test')
      const trust = { isTrusted: () => true, requireTrusted: () => {} }
      const [from, to] = opened === 'worktree' ? [worktree, root] : [root, worktree]
      let panel: PanelRecord = { id: PANEL, type: 'terminal', title: 'Terminal', fields: {}, ...(opened === 'worktree' ? { worktreeId: 'wt' } : {}) }
      const doc = (): WorkspaceDocument => ({
        ...createDocument(), panels: { [PANEL]: panel },
        worktrees: { wt: { id: 'wt', path: worktree, color: 'green', status: 'ready' as never } },
      })
      const provider = await createHookMockProvider()
      const terminal = createTerminalService({
        root, logDir: path.join(directory, 'logs'), trust, log, env: () => env,
        settings: { getAll: () => ({ terminalScrollback: 1000 }) as never, subscribe: () => () => {} },
        resolveShell: () => ({ path: '/bin/sh', args: ['-i'] }),
      })
      let agentTerminals!: TerminalAgents
      const agents = createAgentsCore({
        root, agentsDir: path.join(directory, 'agents'), trust,
        settings: { agentHookInjection: () => config, panelRelationsEnabled: () => false },
        relationRole: () => undefined,
        hostsAgent: (type) => type === 'terminal',
        document: {
          panel: (id) => id === PANEL ? panel : undefined,
          panels: () => [panel],
          relations: () => [],
          worktreePath: (id) => id === 'wt' ? worktree : undefined,
          setRelationContextMode: () => {}, setTitleFromAgent: () => {}, onChange: () => () => {},
        },
        resolveCheckout: async (dir) => dir ?? root,
        snapshot: snapshotProcessTree,
        notify: () => {},
        homeDir: path.join(directory, 'home'),
      }, (base) => agentTerminals = createTerminalAgents(base, terminal, { stampsFile: path.join(directory, 'agents', 'stamps.json'), env: () => env }))
      const events: AgentHookEvent[] = []
      const off = agents.hooks.subscribe((event) => { events.push(event) })
      let stored: Json | undefined
      const session = new TerminalSession({
        panelId: PANEL,
        document: {
          get: doc,
          apply: (change: { patch: { worktreeId?: string | null; fields?: Record<string, Json> } }) => {
            const { worktreeId: _old, ...rest } = panel
            panel = { ...rest, ...(change.patch.worktreeId ? { worktreeId: change.patch.worktreeId } : {}), fields: change.patch.fields ?? {} }
          },
        },
        store: { read: () => stored, write: (value: Json) => { stored = value }, flush: async () => {} },
        log,
      } as unknown as SessionKit, panel, { terminal, root, agents: agentTerminals })
      const until = (what: string, check: () => boolean) => vi.waitFor(async () => {
        if (!check()) throw new Error(`${what}\n${JSON.stringify(agentTerminals.state(PANEL))}\n${events.map((event) => `${event.kind} ${event.cwd}`).join('\n')}\n${(await session.read(30).catch(() => null))?.text}`)
      }, { timeout: 20_000, interval: 100 })
      const ends = () => events.filter((event) => event.kind === 'turn-end').length
      try {
        await mkdir(root)
        await writeFile(path.join(root, 'target.txt'), 'before\n')
        await runLiveCli('git', ['init', '-q'], { cwd: root, env })
        await runLiveCli('git', ['add', '.'], { cwd: root, env })
        await runLiveCli('git', ['-c', 'user.name=Cate Live Test', '-c', 'user.email=cate-live@example.invalid', '-c', 'commit.gpgsign=false', 'commit', '-qnm', 'Fixture'], { cwd: root, env })
        await runLiveCli('git', ['worktree', 'add', '-q', '-b', 'moved', worktree], { cwd: root, env })
        // The fixture's CLI config approves the hook files Cate writes.
        for (const cwd of [root, worktree]) await agents.hooks.prepareWorkspace(cwd, config)
        const { args } = await configureHookCli(agentId, directory, root, env, provider, null, [worktree])
        // Only opening the terminal installs them where the agent needs them.
        for (const cwd of [root, worktree]) for (const file of AGENT_HOOK_SPECS[agentId].projectFiles ?? []) await rm(path.join(cwd, file.relPath))
        await session.start()
        expect(session.snapshot()).toMatchObject({ status: 'running', error: null })
        const { command } = AGENT_DEFS[agentId]
        terminal.write(session.ptyId!, `${[command, ...args].join(' ')}\r`)
        await until('the agent is up', () => agentTerminals.state(PANEL)?.present === true)
        agents.send(PANEL, 'CATE_FIRST')
        await until('the first turn ends', () => ends() === 1)
        await until('the agent is at its prompt', () => agentTerminals.movable(PANEL)?.ready === true)
        const shell = terminal.list().find((status) => status.id === session.ptyId)!.pid
        const { childrenByPid, nameByPid } = await snapshotProcessTree()
        const own = (childrenByPid.get(shell) ?? []).filter((pid) => AGENT_DEFS[agentId].matchProcess(nameByPid.get(pid)?.toLowerCase() ?? ''))
        expect(own).toHaveLength(1)

        // At its prompt: nothing to discard, so nothing is asked.
        await session.handleOp({ kind: 'switchWorktree', worktreeId: opened === 'worktree' ? null : 'wt' }, { clientId: 'c', connectionId: 1 })
        expect(running(own[0]), 'the old process is gone once the resume command is typed').toBe(false)

        // A prompt sent through Cate reaches it before any hook of its own.
        await until('the agent is up again', () => agentTerminals.state(PANEL)?.present === true)
        agents.send(PANEL, 'CATE_SECOND')
        await until('the second turn ends', () => ends() === 2)
        const request = provider.inputText.find((text) => text.includes('CATE_SECOND') && text.includes('CATE_FIRST'))
        expect(request, 'the model gets the old conversation').toBeDefined()
        expect(request).toContain(`It worked in ${from} and now works in ${to}`)
        expect(agentTerminals.state(PANEL)?.session?.cwd).toBe(to)
        expect(session.snapshot().cwd).toBe(to)
      } finally {
        off()
        session.dispose('removed')
        await terminal.shutdown()
        agents.dispose()
        await provider.close()
        await rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }).catch(() => {})
      }
    })
  }
})
