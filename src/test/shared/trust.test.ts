// Trust through the client core: the question every shell shows, and the
// answer that applies for every client of the workspace.

import fs from 'node:fs'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { createTrustStore } from '@client/machines'
import { AGENTS } from '@services/agents/contract'
import { vcsCapability } from '@workspace/repository/contract'
import { startSharedWorkspace, until, type SharedWorkspace } from '../sharedWorkspace'

let ws: SharedWorkspace | undefined
const savedPath = process.env.PATH
let bin: string | undefined
afterEach(async () => {
  await ws?.stop()
  ws = undefined
  process.env.PATH = savedPath
  if (bin) fs.rmSync(bin, { recursive: true, force: true })
  bin = undefined
})

/** Puts stand-ins for git, gh and every agent CLI first on PATH. Each notes
 *  that it ran and fails. */
function recordCommands(): () => string[] {
  bin = fs.realpathSync(fs.mkdtempSync('/tmp/cate-t-'))
  const log = path.join(bin, 'ran.log')
  for (const command of ['git', 'gh', ...AGENTS.map((agent) => agent.command)]) {
    fs.writeFileSync(path.join(bin, command), `#!/bin/sh\necho ${command} >> '${log}'\nexit 1\n`, { mode: 0o755 })
  }
  process.env.PATH = `${bin}${path.delimiter}${savedPath}`
  return () => (fs.existsSync(log) ? fs.readFileSync(log, 'utf8').trim().split('\n') : [])
}

const codeOf = (call: Promise<unknown>) => call.then(() => 'ran', (error: { code?: string }) => error.code ?? String(error))

describe.skipIf(process.platform === 'win32')('shared workspace: trust', () => {
  it('a client asks, the person trusts, and the runtime trusts the workspace for everyone', async () => {
    ws = await startSharedWorkspace({ trusted: false })
    const store = createTrustStore(() => ws!.b.connection.runtime.workspace)
    const kept = store.ensureTrusted(ws.b.workspaceId, 'shared')
    await new Promise((r) => setTimeout(r, 50))
    expect(store.current()).toMatchObject({ workspaceId: ws.b.workspaceId, label: 'shared' })
    await store.answer(true)
    await expect(kept).resolves.toBe(true)
    expect(store.current()).toBeNull()
    expect((await ws.a.connection.runtime.workspace.getTrust()).trusted).toBe(true)
  })

  it('until it is trusted, every call that would run a process is refused, and none runs', async () => {
    const ran = recordCommands()
    ws = await startSharedWorkspace({ trusted: false, git: false })
    const { runtime } = ws.b.connection
    // Enough for any git call: the refusal comes before a call looks at it.
    const args = { cwd: ws.root, dir: ws.root, path: ws.root, branch: 'x', name: 'x', message: 'x', from: 'x', to: 'y', baseBranch: 'x', worktreeId: 'x', repository: 'a/b', number: 1, operation: 'state', side: 'new', spec: { kind: 'workingTree' } }
    const vcs = runtime.vcs as unknown as Record<string, (args: unknown) => Promise<unknown>>
    const skill = { id: 's', name: 's', description: '', source: { owner: 'a', repo: 'b', ref: 'main', path: 's' } }
    const calls: Record<string, () => Promise<unknown>> = {
      ...Object.fromEntries(Object.keys(vcsCapability.methods).map((name) => [`vcs.${name}`, () => vcs[name]!(args)])),
      'search.content': () => runtime.search.content({ options: { query: 'x', isRegex: false, matchCase: false, wholeWord: false, includes: [], excludes: [], respectIgnore: true } }).done,
      'process.spawn': () => runtime.process.spawn({ cols: 80, rows: 24 }),
      'agents.start': () => runtime.agents.start({ agentId: 'codex' }),
      'agents.types': () => runtime.agents.types(),
      'agents.setupBegin': () => runtime.agents.setupBegin({ agentId: 'codex', action: 'login' }),
      'agents.inspectHooks': () => runtime.agents.inspectHooks({}),
      'skills.install': () => runtime.skills.install({ skill } as never),
      'skills.uninstall': () => runtime.skills.uninstall({ name: 's' }),
    }
    const answers = Object.fromEntries(await Promise.all(Object.entries(calls).map(async ([name, call]) => [name, await codeOf(call())])))
    expect(answers).toEqual(Object.fromEntries(Object.keys(calls).map((name) => [name, 'untrusted'])))
    expect(ran()).toEqual([])
    expect(await runtime.process.list()).toEqual([])

    // The same stand-ins do run once a person trusts the workspace.
    await runtime.workspace.setTrust({ trusted: true })
    await codeOf(runtime.vcs.readStatus({}))
    await until(() => ran().includes('git') || undefined, 5_000, 'git to run')
  }, 30_000)

  it('the agent CLIs and the GitHub account are the computer\'s: they answer whatever a workspace is trusted with', async () => {
    const ran = recordCommands()
    ws = await startSharedWorkspace({ trusted: false, git: false })
    const { api } = ws.b.machine
    let agents: readonly { agentId: string }[] | null = null
    const stream = api.agentClis.state()
    stream.onEvent((event) => { agents = event.kind === 'snapshot' ? event.snapshot.agents : event.change.agents })
    await until(() => agents ?? undefined, 15_000, 'the agent CLIs')
    stream.cancel()
    expect(agents!.map((agent) => agent.agentId).sort()).toEqual(AGENTS.map((agent) => agent.id).sort())
    expect(await api.github.connection()).toMatchObject({ status: 'missing-cli' })
    expect(ran()).toEqual(expect.arrayContaining(['gh', 'codex']))
  }, 30_000)

  it('taking trust back ends the running terminals', async () => {
    ws = await startSharedWorkspace()
    const id = ws.a.createPanel('terminal')
    await ws.b.session<{ status: string }>(id).until((s) => s.status === 'running')
    await ws.b.connection.runtime.workspace.setTrust({ trusted: false })
    await until(async () => (await ws!.a.connection.runtime.process.list()).every((t) => !t.alive) || undefined, 10_000, 'the shell to end')
    expect(await codeOf(ws.a.connection.runtime.process.spawn({ cols: 80, rows: 24 }))).toBe('untrusted')
  }, 30_000)
})
