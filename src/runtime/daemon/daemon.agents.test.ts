// `cate agent` end to end: the built CLI, run as a terminal runs it, against a
// daemon with every module, driving stand-in agent CLIs (src/test/fakeAgent.cjs)
// in real terminals. The stand-ins report through the hook files Cate installs,
// so everything between a command and the agent's input is the real thing.

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest'
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { installLogSink } from '@kernel/log/contract'
import { createCapabilityProxy } from '@kernel/rpc/client'
import { settingsCapability } from '@kernel/settings/contract'
import { sessionCapability } from '@panels/framework/contract'
import { MAIN_WINDOW } from '@workspace/document/contract'
import { vcsCapability } from '@workspace/repository/contract'
import { AGENT_DEFS, type AgentId } from '@services/agents/contract'
import { buildCliInstall, runCate, startCliDaemon, until, type CliDaemon } from '../../test/cliDaemon'
import { installFakeAgents, type FakeAgents } from '../../test/fakeAgents'

const ALL: AgentId[] = ['claude-code', 'codex', 'opencode', 'pi']
const ENV = ['HOME', 'SHELL', 'PATH', 'CLAUDE_CONFIG_DIR', 'CODEX_HOME', 'XDG_DATA_HOME']

let install: string
let tmp: string
let root: string
let workspace: CliDaemon | undefined
let agents: FakeAgents
let cliEnv: NodeJS.ProcessEnv
const saved = Object.fromEntries(ENV.map((key) => [key, process.env[key]]))

interface Summary {
  panelId: string
  title: string
  agentId: AgentId
  state: string
  canReceivePrompt: boolean
  blocked?: string
  prompts: { id: string; text: string; state: string; error?: string }[]
}

/** Runs `cate agent <args>` in the caller's terminal. */
const cate = (...args: string[]) => runCate(cliEnv, root, ['agent', ...args])

async function ok(...args: string[]): Promise<string> {
  const { code, out, err } = await cate(...args)
  expect(code, `cate agent ${args.join(' ')}: ${err || out}`).toBe(0)
  return out
}
const json = async <T>(...args: string[]): Promise<T> => JSON.parse(await ok('--json', ...args)) as T
const start = async (agentId: AgentId, ...args: string[]): Promise<string> =>
  (await json<{ panelId: string }>('start', '--agent', agentId, ...args)).panelId
const list = () => json<Summary[]>('list')
const stateOf = async (panelId: string) => (await list()).find((entry) => entry.panelId === panelId)

const shell = (id: string) => workspace!.shell(id)
const screen = (panelId: string) => workspace!.screen(panelId)
const press = (panelId: string, keys: string) => workspace!.press(panelId, keys)
const type = (panelId: string, text: string) => workspace!.type(panelId, text)
/** The state a panel's session publishes now. */
const snapshot = (panelId: string) => new Promise<Record<string, unknown>>((resolve) => {
  const sub = createCapabilityProxy(workspace!.client, sessionCapability).subscribe({ panelId })
  sub.onEvent((event) => {
    if (event.kind !== 'snapshot') return
    resolve(event.snapshot)
    sub.cancel()
  })
})
const setHooks = (value: Partial<Record<AgentId, 'on' | 'off'>>) =>
  workspace!.machine.cap(settingsCapability).set({ key: 'agentHookInjection', value })

describe.skipIf(process.platform === 'win32')('cate agent', () => {
  beforeAll(async () => {
    install = await buildCliInstall()
  })
  afterAll(() => fs.rmSync(install, { recursive: true, force: true }))

  beforeEach(async () => {
    installLogSink(() => {})
    // Short paths: a Unix socket path must fit in ~104 bytes.
    tmp = fs.realpathSync(fs.mkdtempSync('/tmp/cate-a-'))
    const home = path.join(tmp, 'h')
    root = path.join(tmp, 'w')
    fs.mkdirSync(home)
    fs.mkdirSync(root)
    agents = installFakeAgents(home)
    for (const key of ENV) delete process.env[key]
    process.env.HOME = home
    process.env.SHELL = '/bin/sh'
    process.env.PATH = `${agents.bin}${path.delimiter}${saved.PATH}`
    const git = (...args: string[]) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd: root })
    git('init', '-q', '-b', 'main')
    git('commit', '-q', '--allow-empty', '-m', 'first')
    workspace = await startCliDaemon({ root, install })
    await setHooks(Object.fromEntries(ALL.map((id) => [id, 'on'])))
    cliEnv = await shell('caller')
  })

  afterEach(async () => {
    workspace?.client.close()
    await workspace?.daemon.stop({ kind: 'signal' })
    workspace = undefined
    for (const key of ENV) {
      if (saved[key] === undefined) delete process.env[key]
      else process.env[key] = saved[key]
    }
    installLogSink(null)
    // Async rm retries ENOTEMPTY (a late write); rmSync ignores maxRetries on Node 22.
    await fs.promises.rm(tmp, { recursive: true, force: true, maxRetries: 10 })
  })

  it.each(ALL)('%s: start, wait, read, queue, withdraw and interrupt', async (agentId) => {
    const id = await start(agentId, 'first task')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts(agentId)).toEqual(['first task'])
    // The prompt is typed into the interactive session, never passed on argv.
    expect(agents.events(agentId)[0]).toMatchObject({ event: 'launch', argv: [], cwd: root })
    expect((await json<{ messages: { role: string; text: string }[] }>('read', id)).messages.map(({ role, text }) => [role, text]))
      .toEqual([['user', 'first task'], ['assistant', 'Did: first task']])

    // A busy agent: prompts queue in order and nothing is typed into its turn.
    await ok('send', id, 'second task [hold]')
    await until(async () => (await stateOf(id))?.state === 'running', 'the second turn')
    const third = await ok('send', id, 'third task')
    await ok('send', id, 'fourth\nin two lines')
    expect((await stateOf(id))?.prompts).toMatchObject([{ text: 'third task', state: 'queued' }, { text: 'fourth\nin two lines', state: 'queued' }])
    expect(await cate('wait', id, '--wait-timeout', '5000')).toMatchObject({ code: 1, out: expect.stringContaining('timed out') })
    expect(await ok('withdraw', id, third)).toBe('third task')

    // Interrupting ends the turn, and the queue goes on.
    await ok('interrupt', id)
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts(agentId)).toEqual(['first task', 'second task [hold]', 'fourth\nin two lines'])
    const seen = agents.events(agentId).map((entry) => entry.event)
    expect(seen).toContain('interrupt')
    expect(seen).not.toContain('busy-input')
    expect(seen).not.toContain('dialog-input')
  }, 120_000)

  // OpenCode declares nothing: its server's own status is what Cate reads.
  it.each(ALL.filter((id) => id !== 'opencode'))('%s: a turn whose end only its terminal declares is over', async (agentId) => {
    const id = await start(agentId, 'first [silent]')
    await until(() => agents.prompts(agentId).length === 1, 'the first turn')
    await ok('send', id, 'next')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts(agentId)).toEqual(['first [silent]', 'next'])
    expect(await stateOf(id)).toMatchObject({ state: 'waitingForInput', canReceivePrompt: true, prompts: [] })
  }, 60_000)

  it.each(ALL)('%s: a permission question holds the queue until it is answered', async (agentId) => {
    const id = await start(agentId, 'clean up [approve]')
    await until(async () => (await screen(id)).includes('Allow rm -rf build?'), 'the question on screen')
    await until(async () => {
      const state = await stateOf(id)
      return state?.state === 'waitingForInput' && !state.canReceivePrompt
    }, 'the question in its state')
    await ok('send', id, 'then this')
    expect(await stateOf(id)).toMatchObject({ canReceivePrompt: false, prompts: [{ text: 'then this', state: 'queued' }] })
    await press(id, 'enter')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts(agentId)).toEqual(['clean up [approve]', 'then this'])
  }, 60_000)

  it('Claude Code: the first prompt waits for its folder dialog, which it says needs an answer', async () => {
    agents.set('claude-folder-dialog', true)
    const id = await start('claude-code', 'after the dialog')
    await until(async () => (await screen(id)).includes('Do you trust the files'), 'the dialog')
    const waited = await json<{ agents: Summary[]; timedOut: boolean }>('wait', id, '--wait-timeout', '60000')
    expect(waited).toMatchObject({ timedOut: false, agents: [{
      canReceivePrompt: false, blocked: expect.stringContaining('agent-integration-unconfirmed'), prompts: [{ text: 'after the dialog', state: 'queued' }],
    }] })
    expect(agents.events('claude-code').map((entry) => entry.event)).toEqual(['launch'])
    await press(id, 'enter')
    await until(() => agents.prompts('claude-code').length > 0, 'the first prompt', 30_000)
    expect(agents.prompts('claude-code')).toEqual(['after the dialog'])
    expect((await stateOf(id))?.blocked).toBeUndefined()
  }, 90_000)

  it('Codex: one started past Cate says it cannot confirm it, and its prompt waits', async () => {
    await shell('by-hand')
    await type('by-hand', path.join(agents.bin, 'codex'))
    await press('by-hand', 'enter')
    await until(async () => (await screen('by-hand')).includes('FAKE_AGENT_READY codex'), 'codex')
    await until(async () => (await stateOf('by-hand'))?.agentId === 'codex', 'the agent in the list')
    await ok('send', 'by-hand', 'for it')
    const waited = await json<{ agents: Summary[]; timedOut: boolean }>('wait', 'by-hand', '--wait-timeout', '60000')
    expect(waited).toMatchObject({ timedOut: false, agents: [{
      canReceivePrompt: false, blocked: expect.stringContaining('agent-integration-unconfirmed'), prompts: [{ text: 'for it', state: 'queued' }],
    }] })
    expect(agents.prompts('codex')).toEqual([])
  }, 90_000)

  it('a first prompt waits for the input of a CLI that starts slowly', async () => {
    agents.set('slow-start', true)
    const id = await start('opencode', 'the task')
    await ok('wait', id, '--wait-timeout', '45000')
    expect(agents.prompts('opencode')).toEqual(['the task'])
  }, 60_000)

  it('a prompt a dialog swallowed is reported as not taken and holds the queue', async () => {
    const id = await start('claude-code', 'first [dialog]')
    await until(async () => (await screen(id)).includes('Rate this session'), 'the dialog')
    const lost = await ok('send', id, 'swallowed')
    await ok('send', id, 'next')
    await ok('wait', id, '--wait-timeout', '30000')
    expect((await stateOf(id))?.prompts).toMatchObject([
      { text: 'swallowed', state: 'failed', error: expect.stringContaining('agent-prompt-not-taken') }, { text: 'next', state: 'queued' },
    ])
    expect(await ok('withdraw', id, lost)).toBe('swallowed')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts('claude-code')).toEqual(['first [dialog]', 'next'])
  }, 60_000)

  it('runs several agents at once, in an idle terminal and in a new worktree', async () => {
    await shell('idle')
    const reused = await start('claude-code', '--panel', 'idle', 'in this terminal')
    expect(reused).toBe('idle')
    const tree = await start('pi', '--new-worktree', 'side-work', '--title', 'Side work', 'in a worktree')
    expect((await cate('start', '--agent', 'pi', '--panel', 'idle', 'again')).err).toContain('terminal-busy')
    expect((await cate('start', '--agent', 'pi', '--panel', 'caller', 'again')).err).toContain('agent-cannot-replace-caller-terminal')

    const { agents: ready } = await json<{ agents: Summary[] }>('wait', reused, tree, '--wait-timeout', '30000')
    expect(ready.map((entry) => [entry.panelId, entry.agentId])).toEqual([[reused, 'claude-code'], [tree, 'pi']])
    // No ids: every agent panel, and never a plain terminal.
    expect((await json<{ agents: Summary[] }>('wait', '--wait-timeout', '30000')).agents.map((entry) => entry.panelId).sort()).toEqual([reused, tree].sort())
    expect((await stateOf(tree))?.title).toBe('Side work')
    expect(agents.events('claude-code')[0].cwd).toBe(root)
    expect(agents.events('pi')[0].cwd).toBe(path.join(root, '.cate', 'worktrees', 'side-work'))
    expect([agents.prompts('claude-code'), agents.prompts('pi')]).toEqual([['in this terminal'], ['in a worktree']])
  }, 90_000)

  it.each(ALL)('%s: takes its session along when its panel switches worktree, there and back', async (agentId) => {
    const id = await start(agentId, '--new-worktree', 'side-work', 'in the worktree')
    await ok('wait', id, '--wait-timeout', '30000')
    const side = path.join(root, '.cate', 'worktrees', 'side-work')
    const worktreeId = (await workspace!.panel(id))!.worktreeId!
    const launches = () => agents.events(agentId).filter((entry) => entry.event === 'launch')
    const contexts = () => agents.events(agentId).filter((entry) => entry.event === 'prompt').map((entry) => entry.context ?? '')
    const move = (to: string | null, discard?: boolean) =>
      workspace!.op(id, { kind: 'switchWorktree', worktreeId: to, ...(discard ? { discard } : {}) })

    // At its prompt: nothing is asked.
    await move(null)
    expect((await workspace!.panel(id))!.worktreeId ?? null).toBeNull()
    await until(() => launches().length === 2, 'the agent in the root')
    expect(launches()[1]).toMatchObject({ cwd: root, worksIn: root })
    await until(async () => (await stateOf(id))?.canReceivePrompt, 'its prompt')
    await ok('send', id, 'in the root')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(contexts()[1]).toContain(`It worked in ${side} and now works in ${root}`)

    // At work: it asks, and touches nothing until told to go on.
    await ok('send', id, 'long work [hold]')
    await until(async () => (await stateOf(id))?.state === 'running', 'the long turn')
    await expect(move(worktreeId)).rejects.toMatchObject({ code: 'dirty', data: { resumes: true } })
    expect(launches()).toHaveLength(2)
    await move(worktreeId, true)
    await until(() => launches().length === 3, 'the agent back in the worktree')
    expect(launches()[2]).toMatchObject({ cwd: side, worksIn: side })
    await until(async () => (await stateOf(id))?.canReceivePrompt, 'its prompt again')
    await ok('send', id, 'back again')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(contexts()[2]).not.toContain('moved to another checkout')
    expect(contexts()[3]).toContain(`It worked in ${root} and now works in ${side}`)

    // One conversation throughout.
    const texts = (await json<{ messages: { text: string }[] }>('read', id)).messages.map((message) => message.text)
    expect(texts).toEqual(expect.arrayContaining(['in the worktree', 'Did: in the worktree', 'in the root', 'Did: in the root', 'long work [hold]', 'back again', 'Did: back again']))
    expect(agents.events(agentId).map((entry) => entry.event)).not.toContain('busy-input')
  }, 120_000)

  it.each(ALL)('%s: opened by hand and not prompted yet, starts anew where its panel switches to', async (agentId) => {
    const tree = await createCapabilityProxy(workspace!.client, vcsCapability).worktreeCreate({ branch: 'other' })
    await shell('hand')
    await type('hand', AGENT_DEFS[agentId].command)
    await press('hand', 'enter')
    await until(async () => (await stateOf('hand'))?.canReceivePrompt, 'the agent')
    await workspace!.op('hand', { kind: 'switchWorktree', worktreeId: tree.id })
    const launches = () => agents.events(agentId).filter((entry) => entry.event === 'launch')
    await until(() => launches().length === 2, 'the agent in the worktree')
    expect(launches()[1]).toMatchObject({ cwd: tree.path, argv: [] })
    await until(async () => (await stateOf('hand'))?.canReceivePrompt, 'its prompt')
    await ok('send', 'hand', 'first words')
    await ok('wait', 'hand', '--wait-timeout', '30000')
    expect(agents.prompts(agentId)).toEqual(['first words'])
  }, 60_000)

  it('refuses a terminal whose program only just started', async () => {
    await shell('idle')
    await type('idle', `"${process.execPath}" -e "console.log('u' + 'p'); setInterval(() => {}, 1000)"`)
    await press('idle', 'enter')
    await until(async () => /^up$/m.test(await screen('idle')), 'the program')
    expect((await cate('start', '--agent', 'pi', '--panel', 'idle', 'task')).err).toContain('terminal-busy')
    expect(agents.events('pi')).toEqual([])
  }, 60_000)

  it('an agent that exits drops its queue, and one opened by hand is an agent like any other', async () => {
    const id = await start('claude-code', 'last one [hold] [exit]')
    await until(async () => (await stateOf(id))?.state === 'running', 'the turn')
    await ok('send', id, 'never delivered')
    agents.set('release', true)
    await until(() => agents.events('claude-code').some((entry) => entry.event === 'exit'), 'the exit')
    await until(async () => (await cate('send', id, 'too late')).err.includes('no-agent-in-terminal'), 'the plain terminal')
    expect((await cate('interrupt', id)).code).toBe(1)

    await type(id, 'claude')
    await press(id, 'enter')
    await until(async () => (await stateOf(id))?.canReceivePrompt, 'the agent opened by hand')
    await ok('send', id, 'hello again')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts('claude-code')).toEqual(['last one [hold] [exit]', 'hello again'])
  }, 90_000)

  it('refuses what no agent can take, and says which CLIs can start', async () => {
    expect((await cate('send', 'caller', 'hi')).err).toContain('no-agent-in-terminal')
    expect((await cate('read', 'caller')).err).toContain('no-agent-in-terminal')
    expect((await cate('start', '--agent', 'nope', 'hi')).err).toContain('unsupported-agent')
    await setHooks({ 'claude-code': 'on', pi: 'off' })
    expect((await cate('start', '--agent', 'pi', 'hi')).err).toContain('agent-hooks-not-ready')
    const types = await json<{ agentId: AgentId; ready: boolean }[]>('types')
    expect(types.find((entry) => entry.agentId === 'claude-code')?.ready).toBe(true)
    expect(types.find((entry) => entry.agentId === 'pi')?.ready).toBe(false)
    expect(await list()).toEqual([])
  }, 60_000)

  it('a runtime restart resumes the session and replays no prompt', async () => {
    const id = await start('claude-code', 'only once')
    await ok('wait', id, '--wait-timeout', '30000')
    const [{ sessionId }] = agents.events('claude-code')
    workspace!.client.close()
    await workspace!.daemon.stop({ kind: 'update', version: 'next', installDir: install })
    workspace = await startCliDaemon({ root, install })
    cliEnv = await shell('caller-2')
    await until(() => agents.events('claude-code').filter((entry) => entry.event === 'launch').length === 2, 'the resumed agent')
    expect(agents.events('claude-code').at(-1)).toMatchObject({ event: 'launch', argv: ['--resume', sessionId] })
    await until(async () => (await stateOf(id))?.canReceivePrompt, 'the resumed prompt')
    await ok('send', id, 'and on')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts('claude-code')).toEqual(['only once', 'and on'])
    expect((await json<{ messages: { text: string }[] }>('read', id)).messages.map((message) => message.text))
      .toEqual(['only once', 'Did: only once', 'and on', 'Did: and on'])
  }, 90_000)

  it('a review of an agent\'s panel lists that agent\'s edits only, also after a runtime restart', async () => {
    fs.writeFileSync(path.join(root, 'by-hand.txt'), 'mine\n')
    const claude = await start('claude-code', 'go [write own.txt]')
    const codex = await start('codex', 'go [write other.txt]')
    await ok('wait', claude, codex, '--wait-timeout', '30000')
    const review = async (panelId: string, agentPanel?: string) => workspace!.apply({
      kind: 'addPanel',
      record: { id: panelId, type: 'review', title: panelId, fields: { repoPath: '', ...(agentPanel ? { request: { agentChanges: { panelId: agentPanel } } } : {}) } },
      at: { to: 'window', windowId: MAIN_WINDOW },
    })
    const listed = async (panelId: string) => {
      const { recorded } = await snapshot(panelId) as unknown as { recorded: { files: { path: string; agentId: string }[] } }
      return recorded.files.map((file) => `${file.agentId} ${file.path}`).sort()
    }
    await review('scoped', claude)
    await review('all')
    await until(async () => (await listed('all')).length === 2, 'both edits')
    expect(await listed('all')).toEqual(['claude-code own.txt', 'codex other.txt'])
    expect(await listed('scoped')).toEqual(['claude-code own.txt'])

    workspace!.client.close()
    await workspace!.daemon.stop({ kind: 'update', version: 'next', installDir: install })
    workspace = await startCliDaemon({ root, install })
    await until(async () => (await listed('all')).length === 2, 'both edits after the restart')
    expect(await listed('scoped')).toEqual(['claude-code own.txt'])
  }, 90_000)

  it('what is connected to an agent goes with its next prompt, once: a note through an area, a skill and an editor, whose typing is on disk', async () => {
    const skill = path.join(root, '.cate', 'skills', 'pdf')
    fs.mkdirSync(skill, { recursive: true })
    fs.writeFileSync(path.join(skill, 'SKILL.md'), '---\nname: pdf\ndescription: Fill in PDF forms.\n---\nUse the tool.\n')
    const draft = path.join(root, 'draft.txt')
    fs.writeFileSync(draft, 'saved\n')
    const id = await start('claude-code', 'first')
    await ok('wait', id, '--wait-timeout', '30000')

    const { apply } = workspace!
    const at = { to: 'window', windowId: MAIN_WINDOW } as const
    const rect = (x: number, y: number, width: number, height: number) => ({ origin: { x, y }, size: { width, height } })
    await apply({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'Canvas', canvasId: 'C', fields: {} }, at })
    await apply({ kind: 'addPanel', record: { id: 'ed', type: 'editor', title: 'draft.txt', fields: { filePath: draft } }, at })
    await apply({ kind: 'addArea', canvasId: 'C', area: { id: 'area', title: 'Work', rect: rect(0, 0, 800, 600) } })
    await apply({ kind: 'addNote', canvasId: 'C', note: { id: 'note', text: 'Use pnpm', rect: rect(-400, 0, 200, 120) } })
    await apply({ kind: 'addSkill', canvasId: 'C', skill: { id: 'skill', names: ['pdf'], rect: rect(-400, 300, 200, 40) } })
    const port = { kind: 'area', id: 'area', port: 'in' } as const
    const agent = { kind: 'panel', id } as const
    await apply({ kind: 'addRelation', relation: { id: 'r1', from: { kind: 'note', id: 'note' }, to: port } })
    await apply({ kind: 'addRelation', relation: { id: 'r2', from: port, to: agent } })
    await apply({ kind: 'addRelation', relation: { id: 'r3', from: { kind: 'skill', id: 'skill' }, to: agent } })
    await apply({ kind: 'addRelation', relation: { id: 'r4', from: { kind: 'panel', id: 'ed' }, to: agent } })
    await until(async () => (await snapshot('ed')).filePath, 'the editor')
    await createCapabilityProxy(workspace!.client, sessionCapability).op({ panelId: 'ed', op: { kind: 'setText', text: 'typed, not saved\n' } })

    await ok('send', id, 'second')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(fs.readFileSync(draft, 'utf8')).toBe('typed, not saved\n')
    await type(id, 'third')
    await press(id, 'enter')
    await until(() => agents.prompts('claude-code').length === 3, 'the typed prompt')
    const [, second, third] = agents.events('claude-code').filter((entry) => entry.event === 'prompt')
    expect(second.context).toContain('From a note:\nUse pnpm')
    expect(second.context).toContain('Skill "pdf" (.cate/skills/pdf/SKILL.md)')
    expect(second.context).toContain(draft)
    expect(third).toMatchObject({ text: 'third', context: null })
  }, 90_000)

  // Seen live: a terminal opened in the checkout, then `cd elsewhere && opencode`.
  // Cate inspected the hooks of the checkout, typed every prompt, and since
  // the agent ran with no Cate hooks, reported each as not taken while it
  // worked on it, holding the next prompt behind it.
  it('OpenCode run by hand outside the workspace: send says why and types nothing', async () => {
    const elsewhere = path.join(tmp, 'elsewhere')
    fs.mkdirSync(elsewhere)
    await shell('by-hand')
    await type('by-hand', `cd ${elsewhere} && opencode`)
    await press('by-hand', 'enter')
    await until(async () => (await screen('by-hand')).includes('FAKE_AGENT_READY opencode'), 'opencode')
    await until(async () => {
      const state = await stateOf('by-hand')
      return state?.blocked !== undefined || state?.canReceivePrompt
    }, 'what it can take')
    expect(await stateOf('by-hand')).toMatchObject({ agentId: 'opencode', canReceivePrompt: false, blocked: expect.stringContaining('agent-outside-workspace') })
    expect(await ok('list')).toMatch(/by-hand\s+agent-outside-workspace/)
    expect(await cate('send', 'by-hand', 'draw the scene')).toMatchObject({
      code: 1, out: '', err: expect.stringMatching(/^cate: cate\.agent\.send: agent-outside-workspace: .*cate terminal type/),
    })
    // `wait` does not sit out its time: only a person can go on here.
    expect(await json<{ timedOut: boolean }>('wait', 'by-hand', '--wait-timeout', '30000')).toMatchObject({ timedOut: false })
    expect(agents.events('opencode').map((entry) => entry.event)).toEqual(['launch'])
    expect(agents.events('opencode')[0].cwd).toBe(elsewhere)
  }, 60_000)

  it('Codex run by hand outside the workspace takes prompts: Cate starts it there too', async () => {
    const elsewhere = path.join(tmp, 'elsewhere')
    fs.mkdirSync(elsewhere)
    await shell('by-hand')
    await type('by-hand', `cd ${elsewhere} && codex`)
    await press('by-hand', 'enter')
    await until(async () => (await stateOf('by-hand'))?.canReceivePrompt, 'the agent at its prompt')
    await ok('send', 'by-hand', 'draw the scene')
    await ok('wait', 'by-hand', '--wait-timeout', '30000')
    expect(agents.prompts('codex')).toEqual(['draw the scene'])
  }, 60_000)

  it('Codex run by hand in a folder of the checkout takes prompts through the checkout\'s hooks', async () => {
    const sub = path.join(root, 'scenes')
    fs.mkdirSync(sub)
    await shell('by-hand')
    await type('by-hand', `cd ${sub} && codex`)
    await press('by-hand', 'enter')
    await until(async () => (await stateOf('by-hand'))?.canReceivePrompt, 'the agent at its prompt')
    await ok('send', 'by-hand', 'draw the scene')
    await ok('send', 'by-hand', 'then the next')
    await ok('wait', 'by-hand', '--wait-timeout', '30000')
    expect(agents.prompts('codex')).toEqual(['draw the scene', 'then the next'])
    expect((await stateOf('by-hand'))?.prompts).toEqual([])
  }, 60_000)

  it('send prints the prompt id; what it refuses exits 1 with why, a bad command line 2', async () => {
    const id = await start('claude-code', 'first')
    await ok('wait', id, '--wait-timeout', '30000')
    const sent = await cate('send', id, 'second')
    expect(sent).toMatchObject({ code: 0, err: expect.stringMatching(/^(sent|queued): /) })
    expect(sent.out).toMatch(/^[0-9a-f-]{36}$/)
    expect(JSON.parse((await cate('--json', 'send', id, 'third')).out)).toEqual({ promptId: expect.stringMatching(/^[0-9a-f-]{36}$/), state: expect.stringMatching(/^(sent|queued)$/) })
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts('claude-code')).toEqual(['first', 'second', 'third'])

    expect(await cate('send', 'caller', 'hi')).toMatchObject({ code: 1, err: expect.stringMatching(/^cate: cate\.agent\.send: no-agent-in-terminal: start one there with cate agent start --panel /) })
    expect(await cate('send', 'f00dbeef', 'hi')).toMatchObject({ code: 1, err: expect.stringContaining('f00dbeef') })
    expect(await cate('withdraw', id, 'no-such-prompt')).toMatchObject({ code: 1, err: 'cate: cate.agent.withdraw: prompt-not-found' })
    expect((await cate('send', id)).code).toBe(2)
    expect((await cate('send')).code).toBe(2)
    expect(agents.prompts('claude-code')).toEqual(['first', 'second', 'third'])
  }, 60_000)

  it('a prompt not taken holds those sent after it, in order, until it is withdrawn; wait and read show it all', async () => {
    const id = await start('claude-code', 'first [dialog]')
    await until(async () => (await screen(id)).includes('Rate this session'), 'the dialog')
    const lost = await ok('send', id, 'swallowed')
    for (const text of ['a', 'b', 'c']) await ok('send', id, text)
    // `wait` comes back at once with the prompt not taken, never sitting out its time.
    const waited = await json<{ agents: Summary[]; timedOut: boolean }>('wait', id, '--wait-timeout', '30000')
    expect(waited).toMatchObject({ timedOut: false, agents: [{ canReceivePrompt: true, prompts: [
      { id: lost, text: 'swallowed', state: 'failed', error: expect.stringContaining('agent-prompt-not-taken') },
      { text: 'a', state: 'queued' }, { text: 'b', state: 'queued' }, { text: 'c', state: 'queued' },
    ] }] })
    expect(await ok('list')).toMatch(/1 failed, 3 queued/)
    const read = await ok('read', id)
    expect(read).toContain('[prompt · failed')
    expect(read).toContain('agent-prompt-not-taken')
    // Nothing more was typed over it.
    await new Promise((resolve) => setTimeout(resolve, 1_000))
    expect(agents.events('claude-code').map((entry) => entry.event)).toEqual(['launch', 'prompt', 'dialog-input'])

    expect(await ok('withdraw', id, lost)).toBe('swallowed')
    await ok('wait', id, '--wait-timeout', '30000')
    expect(agents.prompts('claude-code')).toEqual(['first [dialog]', 'a', 'b', 'c'])
    expect((await json<{ messages: { role: string; text: string }[]; prompts: unknown[] }>('read', id))).toMatchObject({
      prompts: [],
      messages: [
        { role: 'user', text: 'first [dialog]' }, { role: 'assistant', text: 'Did: first [dialog]' },
        { role: 'user', text: 'a' }, { role: 'assistant', text: 'Did: a' },
        { role: 'user', text: 'b' }, { role: 'assistant', text: 'Did: b' },
        { role: 'user', text: 'c' }, { role: 'assistant', text: 'Did: c' },
      ],
    })
    expect((await cate('withdraw', id, lost))).toMatchObject({ code: 1, err: expect.stringContaining('prompt-not-found') })
  }, 90_000)
})
