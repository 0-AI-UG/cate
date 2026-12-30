// A terminal panel switched to another worktree takes its agent along: a real
// daemon, real git and a real installed CLI, against the fake provider. Pins
// that the old CLI process is gone when its session resumes, and that the next
// prompt reaches the model with the old conversation and the note about the
// move. Also that an agent opened first in a worktree, before any in the main
// checkout, is known to Cate like any other, and that one without a
// conversation starts anew instead of leaving a shell. Every agent CLI must behave the
// same.
import { execFileSync } from 'node:child_process'
import { mkdir, mkdtemp, realpath, rm } from 'node:fs/promises'
import path from 'node:path'
import { afterAll, beforeAll, describe, expect, test } from 'vitest'
import { createCapabilityProxy } from '@kernel/rpc/client'
import { settingsCapability } from '@kernel/settings/contract'
import { vcsCapability } from '@workspace/repository/contract'
import { snapshotProcessTree } from '@services/terminal/runtime'
import { buildCliInstall, runCate, startCliDaemon, until } from '../../../../test/cliDaemon'
import { AGENT_DEFS, AGENT_HOOK_SPECS, type AgentId } from '../../contract'
import { cleanHookEnv, configureHookCli } from './hookCliFixture'
import { createHookMockProvider } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'

const PANEL = 'term'

const running = (pid: number): boolean => {
  try { process.kill(pid, 0); return true } catch { return false }
}

/** The agent processes the daemon's shells run. The daemon is this process;
 *  what it runs itself (hook inspection) is no panel's agent. */
async function agentsInShells(agentId: AgentId): Promise<number[]> {
  const { childrenByPid, nameByPid } = await snapshotProcessTree()
  const name = (pid: number) => nameByPid.get(pid)?.toLowerCase() ?? ''
  return (childrenByPid.get(process.pid) ?? []).filter((pid) => /sh$/.test(name(pid)))
    .flatMap((shell) => childrenByPid.get(shell) ?? []).filter((pid) => AGENT_DEFS[agentId].matchProcess(name(pid)))
}

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('terminal panel switched to another worktree', () => {
  let install: string
  const saved = { ...process.env }
  const restoreEnv = () => {
    for (const key of Object.keys(process.env)) if (!(key in saved)) delete process.env[key]
    Object.assign(process.env, saved)
  }
  beforeAll(async () => { install = await buildCliInstall() })
  afterAll(() => rm(install, { recursive: true, force: true }))

  for (const agentId of selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)) for (const [opened, prompted] of [['main checkout', true], ['worktree', true], ['main checkout', false]] as const) {
    test(`${agentId} opened in the ${opened} ${prompted ? 'continues its session' : 'and not prompted yet starts anew'} in the other`, { timeout: 120_000 }, async () => {
      // Short: a Unix socket path must fit in ~104 bytes.
      const directory = await realpath(await mkdtemp('/tmp/cate-w-'))
      const home = path.join(directory, 'h')
      const root = path.join(directory, 'w')
      const provider = await createHookMockProvider()
      const env: Record<string, string> = { ...cleanHookEnv(), SHELL: '/bin/sh' }
      let workspace: Awaited<ReturnType<typeof startCliDaemon>> | undefined
      try {
        await mkdir(home)
        await mkdir(root)
        const git = (...args: string[]) => execFileSync('git', ['-c', 'user.name=Cate Live Test', '-c', 'user.email=cate-live@example.invalid', '-c', 'commit.gpgsign=false', ...args], { cwd: root })
        git('init', '-q')
        git('commit', '-q', '--allow-empty', '-m', 'Fixture')
        for (const key of Object.keys(process.env)) delete process.env[key]
        Object.assign(process.env, env)

        workspace = await startCliDaemon({ root, install, cateHome: path.join(home, '.cate') })
        const { client, op, panel, screen, type, press, shell } = workspace
        await workspace.machine.cap(settingsCapability).set({ key: 'agentHookInjection', value: { [agentId]: 'on' } })
        const tree = await createCapabilityProxy(client, vcsCapability).worktreeCreate({ branch: 'moved' })
        const [from, to] = opened === 'worktree' ? [tree.path, root] : [root, tree.path]
        const cliEnv = await shell('caller')
        await shell('in-worktree', tree.id)
        // The fixture's CLI config approves the hook files Cate wrote.
        const { args } = await configureHookCli(agentId, directory, root, env, provider, null, [tree.path])
        Object.assign(process.env, env)
        // Only opening the panel installs them where the agent needs them.
        for (const cwd of [root, tree.path]) for (const file of AGENT_HOOK_SPECS[agentId].projectFiles ?? []) await rm(path.join(cwd, file.relPath), { force: true })
        await shell(PANEL, opened === 'worktree' ? tree.id : undefined)

        const cate = async (...command: string[]) => {
          const { code, out, err } = await runCate(cliEnv, root, ['--json', 'agent', ...command])
          expect(code, `cate agent ${command.join(' ')}: ${err || out}\n${await screen(PANEL)}`).toBe(0)
          return out
        }
        const state = async () => (JSON.parse(await cate('list')) as { panelId: string; canReceivePrompt: boolean }[]).find((entry) => entry.panelId === PANEL)
        const turn = async (prompt: string) => {
          await until(state, `the agent for ${prompt}`)
          await cate('send', PANEL, prompt)
          const waited = JSON.parse(await cate('wait', PANEL, '--wait-timeout', '40000')) as { timedOut: boolean }
          expect(waited, await screen(PANEL)).toMatchObject({ timedOut: false, agents: [{ canReceivePrompt: true, prompts: [] }] })
        }
        await type(PANEL, [AGENT_DEFS[agentId].command, ...args].join(' '))
        await press(PANEL, 'enter')
        if (prompted) await turn('CATE_FIRST')
        else await until(async () => (await state())?.canReceivePrompt, 'the prompt of the agent')
        const own = await agentsInShells(agentId)
        expect(own).toHaveLength(1)

        // At its prompt: nothing to discard, so nothing is asked.
        await op(PANEL, { kind: 'switchWorktree', worktreeId: opened === 'worktree' ? null : tree.id })
        // Two processes must not write one session.
        if (prompted) expect(running(own[0]!), 'the old process is gone once the resume command is typed').toBe(false)
        else await until(() => !running(own[0]!), 'the old process ends')
        expect((await panel(PANEL))?.worktreeId ?? null).toBe(opened === 'worktree' ? null : tree.id)

        // A prompt sent through Cate reaches it before any hook of its own.
        await turn('CATE_SECOND')
        if (!prompted) return
        const request = provider.inputText.find((text) => text.includes('CATE_SECOND') && text.includes('CATE_FIRST'))
        expect(request, 'the model gets the old conversation').toBeDefined()
        expect(request).toContain(`It worked in ${from} and now works in ${to}`)
      } finally {
        workspace?.client.close()
        await workspace?.daemon.stop({ kind: 'signal' })
        restoreEnv()
        await provider.close()
        await rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }).catch(() => {})
      }
    })
  }
})
