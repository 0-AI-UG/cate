// Agent hooks tests against the real implementation: the hooks dir is
// written to disk, the loopback endpoint runs and workspace preparation
// writes project hook files.

import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync, statSync, existsSync } from 'node:fs'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { afterAll, describe, expect, test, vi } from 'vitest'
import {
  createAgentHooks,
  ensureGitExcluded,
  isRepoLocalCwd,
  withoutInheritedHookIdentity,
  type AgentHooks,
  type AgentHooksDeps,
} from './agentHooks'
import { AGENT_SESSION_STORES } from '../sessions'
import { mainCheckoutOf } from './mainCheckout'
import { AGENT_HOOK_SPECS, CATE_HOOK_MARKER, agentHookFolder, type AgentHookEvent } from '../../contract'

const cleanups: Array<() => void> = []
afterAll(() => {
  for (const fn of cleanups.reverse()) {
    try { fn() } catch { /* best-effort */ }
  }
})

function tmpDir(sub: string): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), `cate-hooks-test-${sub}-`))
  cleanups.push(() => rmSync(dir, { recursive: true, force: true }))
  return dir
}

/** Every test capability gets its OWN hooks dir (the production default is a
 *  fixed per-user dir — sharing it across tests would leak state and files
 *  into the real ~/.cate). */
function makeCap(
  deps: Partial<AgentHooksDeps> = {},
): AgentHooks {
  const cap = createAgentHooks({
    hooksDir: tmpDir('stable'),
    changesDir: tmpDir('changes'),
    ...deps,
  })
  cleanups.push(() => cap.dispose())
  return cap
}

function collect(cap: AgentHooks): AgentHookEvent[] {
  const events: AgentHookEvent[] = []
  cleanups.push(cap.subscribe((e) => events.push(e)))
  return events
}

async function waitFor(pred: () => boolean, timeoutMs = 5000): Promise<void> {
  const start = Date.now()
  while (!pred()) {
    if (Date.now() - start > timeoutMs) throw new Error('waitFor timed out')
    await new Promise((r) => setTimeout(r, 25))
  }
}

const post = (url: string, token: string | null, body: unknown): Promise<Response> =>
  fetch(`${url}/hook`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      ...(token ? { authorization: `Bearer ${token}` } : {}),
    },
    body: JSON.stringify(body),
  })

describe('agentHooks capability', () => {
  test.each(['claude-code', 'codex'] as const)('%s: what a subagent writes is recorded as the edits of its panel', async (agentId) => {
    const patches = ['']
    const cap = makeCap({ patchHistory: { snapshot: async () => patches.shift() ?? '', capture: async () => undefined, reconcile: async () => new Map() } })
    cap.registerChangeTerminal('t', { cwd: '/repo', panelId: 'panel' })
    await cap.listChanges('/repo')
    const { url, tokenFor } = await cap.endpoint()
    const send = (payload: Record<string, unknown>) => post(url, tokenFor('t'), { agentId, terminalId: 't', payload: { session_id: 's', ...payload } })
    const call = { agent_id: 'child', tool_use_id: 'call', tool_name: agentId === 'codex' ? 'apply_patch' : 'Edit', tool_input: { file_path: 'a.ts', old_string: 'old', new_string: 'new' } }
    await send({ hook_event_name: 'TurnStart' })
    await send({ hook_event_name: 'PreToolUse', ...call })
    patches.push('diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-old\n+new\n')
    await send({ hook_event_name: 'PostToolUse', ...call, tool_response: {} })
    await vi.waitFor(async () => expect(await cap.listChanges('/repo')).toMatchObject([{ agentId, panelId: 'panel', files: [{ path: 'a.ts' }] }]))
  })

  test('envForPty plants the hook env, agent-agnostic and non-clobbering', async () => {
    const cap = makeCap()
    const env = await cap.envForPty('rpty-1-local', { PATH: '/usr/bin:/bin', HOME: '/home/u' })

    expect(env.CATE_TERMINAL_ID).toBe('rpty-1-local')
    expect(env.CATE_HOOK_ENDPOINT).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/)
    expect(env.CATE_HOOK_TOKEN).toMatch(/^[0-9a-f]{64}$/)
    // Untouched caller env survives; only Codex's launcher comes before PATH.
    expect(env.HOME).toBe('/home/u')
    const { dir } = await cap.endpoint()
    const launcher = path.join(dir, AGENT_HOOK_SPECS.codex.launcher!.folder)
    expect(env.PATH).toBe([launcher, '/usr/bin:/bin'].join(path.delimiter))
    expect(env.CATE_PATH_FIRST).toBe(launcher)
    expect(env.CATE_HOOK_NODE).toBe(process.execPath)

    // Beside Cate's own there is only where Claude finds Cate's module.
    expect(Object.keys(env).filter((k) => !k.startsWith('CATE_')).sort()).toEqual(['CLAUDE_CODE_PLUGIN_DIRS', 'HOME', 'PATH'])

    const env2 = await cap.envForPty('rpty-2-local', { PATH: '/bin' })
    // The token is PER TERMINAL — one pty's env spoofs nothing for another.
    expect(env2.CATE_HOOK_TOKEN).toMatch(/^[0-9a-f]{64}$/)
    expect(env2.CATE_HOOK_TOKEN).not.toBe(env.CATE_HOOK_TOKEN)
  })

  test('Codex gets Cate\'s launcher, a file to run, unless it is off', async () => {
    const cap = makeCap()
    const { dir } = await cap.endpoint()
    const { folder, files } = AGENT_HOOK_SPECS.codex.launcher!
    for (const [file, content] of Object.entries(files)) expect(readFileSync(path.join(dir, folder, file), 'utf-8')).toBe(content)
    if (process.platform !== 'win32') expect(statSync(path.join(dir, folder, 'codex')).mode & 0o111).toBe(0o111)
    const off = await cap.envForPty('t', { PATH: '/bin' }, { codex: 'off' })
    expect(off.PATH).toBe('/bin')
    expect(off).not.toHaveProperty('CATE_PATH_FIRST')
    expect(await cap.hooksInstalled('/anywhere', 'codex', 't')).toBe(false)
    await cap.envForPty('t2', { PATH: '/bin' })
    expect(await cap.hooksInstalled('/anywhere', 'codex', 't2')).toBe(true)
  })

  test('Claude gets Cate\'s module beside the person\'s own plugins, unless it is off', async () => {
    const cap = makeCap()
    const { dir } = await cap.endpoint()
    const { folder, files } = AGENT_HOOK_SPECS['claude-code'].module!
    const module = path.join(dir, folder)
    for (const [file, content] of Object.entries(files)) expect(readFileSync(path.join(module, file), 'utf-8')).toBe(content)
    const planted = async (env: Record<string, string>, config = {}) => (await cap.envForPty('t', env, config)).CLAUDE_CODE_PLUGIN_DIRS
    expect(await planted({})).toBe(module)
    // Also in a terminal of a Cate started in one: only this Cate's.
    expect(await planted({ CLAUDE_CODE_PLUGIN_DIRS: ['/mine', path.join('/other-cate', folder)].join(path.delimiter) })).toBe(['/mine', module].join(path.delimiter))
    expect(await planted({}, { 'claude-code': 'off' })).toBeUndefined()
    expect(await planted({ CLAUDE_CODE_PLUGIN_DIRS: '/mine' }, { 'claude-code': 'off' })).toBe('/mine')
  })

  describe('commands for an agent', () => {
    const setUp = async (deps: Partial<AgentHooksDeps> = {}) => {
      const cap = makeCap(deps)
      const { url, tokenFor } = await cap.endpoint()
      const ask = (body: object, token = tokenFor('t')) => fetch(`${url}/commands`, {
        method: 'POST', headers: { 'content-type': 'application/json', authorization: `Bearer ${token}` },
        body: JSON.stringify({ agentId: 'pi', terminalId: 't', ...body }),
      })
      return { cap, ask, tokenFor }
    }

    test('reach the agent that waits in that terminal, and each ask its own answer', async () => {
      const { cap, ask } = await setUp()
      const prompt = ask({}), answer = ask({ askId: 'a1' })
      expect(await cap.command('t', { kind: 'answer', answer: { kind: 'deny' } }, 'a1')).toBe(true)
      expect(await cap.command('t', { kind: 'prompt', text: 'go', sessionId: 's' })).toBe(true)
      expect(await (await prompt).json()).toEqual({ kind: 'prompt', text: 'go', sessionId: 's' })
      expect(await (await answer).json()).toEqual({ kind: 'answer', answer: { kind: 'deny' } })
    })

    test('go to nobody without that terminal\'s token, and to no CLI that takes none', async () => {
      const { ask, tokenFor } = await setUp()
      expect((await ask({}, 'wrong')).status).toBe(401)
      expect((await ask({}, tokenFor('other'))).status).toBe(401)
      expect((await ask({ agentId: 'nope' })).status).toBe(401)
    })

    test('an agent inside the terminal\'s own is turned away, and the one before is told', async () => {
      const { ask } = await setUp({ onPost: async ({ pid }) => pid !== 7 })
      expect((await ask({ hello: true, pid: 5 })).status).toBe(204)
      expect((await ask({ hello: true, pid: 7 })).status).toBe(403)
      const first = ask({})
      await new Promise((resolve) => setTimeout(resolve, 50))
      const second = ask({})
      expect((await first).status).toBe(409)
      void second.catch(() => {})
    })
  })

  test('gives every CLI the context its next prompt takes along, until it is cleared', async () => {
    const cap = makeCap()
    const terminalId = 'rpty-context'
    const endpoint = await cap.endpoint()
    const ask = async (agentId: string) => (await fetch(endpoint.url + '/prompt-context', {
      method: 'POST',
      headers: { 'content-type': 'application/json', authorization: `Bearer ${endpoint.tokenFor(terminalId)}` },
      body: JSON.stringify({ agentId, terminalId, payload: {} }),
    })).text()
    cap.setPromptContext(terminalId, 'Use Browser panel "Docs".')
    for (const agentId of ['claude-code', 'codex', 'opencode', 'pi']) expect(await ask(agentId), agentId).toBe('Use Browser panel "Docs".')
    cap.setPromptContext(terminalId, null)
    for (const agentId of ['claude-code', 'codex', 'opencode', 'pi']) expect(await ask(agentId), agentId).toBe('')
  })

  test('a failed setup yields a plain shell, then a retry on the same dir succeeds', async () => {
    // Fail setup at the endpoint bind — the last setup step, so the stable
    // dir is already partially built. That partial dir is harmless (stale
    // files are overwritten) and the retry must reuse it.
    const serverSpy = vi.spyOn(http, 'createServer').mockImplementationOnce(() => {
      throw new Error('boom')
    })
    try {
      const cap = makeCap()
      const env = await cap.envForPty('rpty-fail', { PATH: '/bin' })
      expect(env).toEqual({ PATH: '/bin' }) // failed setup → plain shell
      // The reset retries setup on the next PTY create — and now succeeds.
      const env2 = await cap.envForPty('rpty-retry', { PATH: '/bin' })
      expect(env2.CATE_HOOK_ENDPOINT).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/)
    } finally {
      serverSpy.mockRestore()
    }
  })

  test('ingestion: valid posts emit normalized events; bad token / unknown payloads do not', async () => {
    const cap = makeCap()
    const events = collect(cap)
    const { url, tokenFor } = await cap.endpoint()

    const claudeStart = {
      hook_event_name: 'SessionStart',
      source: 'startup',
      session_id: '11111111-2222-4333-8444-555555555555',
      transcript_path: '/h/.claude/projects/x/1.jsonl',
      cwd: '/w',
    }
    expect((await post(url, tokenFor('rpty-9'), { agentId: 'claude-code', terminalId: 'rpty-9', payload: claudeStart })).status).toBe(204)
    await waitFor(() => events.length === 1)
    expect(events[0]).toMatchObject({
      terminalId: 'rpty-9',
      agentId: 'claude-code',
      kind: 'session-start',
      sessionId: claudeStart.session_id,
      cwd: '/w',
    })

    // Wrong/missing token → rejected, no event.
    expect((await post(url, 'not-the-token', { agentId: 'claude-code', terminalId: 'rpty-9', payload: claudeStart })).status).toBe(401)
    expect((await post(url, null, { agentId: 'claude-code', terminalId: 'rpty-9', payload: claudeStart })).status).toBe(401)
    // ANOTHER terminal's valid token → rejected: the token is bound to the
    // terminalId the post claims, so one pty's env can't forge events for a
    // different terminal.
    expect((await post(url, tokenFor('rpty-other'), { agentId: 'claude-code', terminalId: 'rpty-9', payload: claudeStart })).status).toBe(401)
    // Unknown agent / untracked payload / missing terminal id → accepted, dropped.
    await post(url, tokenFor('rpty-9'), { agentId: 'nope', terminalId: 'rpty-9', payload: claudeStart })
    await post(url, tokenFor('rpty-9'), { agentId: 'claude-code', terminalId: 'rpty-9', payload: { hook_event_name: 'Unknown' } })
    await post(url, tokenFor(''), { agentId: 'claude-code', terminalId: '', payload: claudeStart })
    await new Promise((r) => setTimeout(r, 100))
    expect(events.length).toBe(1)
  })

  test('resolves CLI metadata into a normal session-title event without delaying the hook', async () => {
    const resolver = vi.fn(async () => 'Fix terminal titles')
    const cap = makeCap({
      sessionStores: new Proxy({}, { get: () => ({ title: resolver, conversation: async () => null }) }) as AgentHooksDeps['sessionStores'],
      titleRetryDelaysMs: [0],
    })
    const events = collect(cap)
    const { url, tokenFor } = await cap.endpoint()
    const payload = {
      hook_event_name: 'TurnEnd',
      session_id: '11111111-2222-4333-8444-555555555555',
      transcript_path: '/h/.claude/projects/x/1.jsonl',
      cwd: '/w',
    }

    const response = await post(url, tokenFor('rpty-title'), {
      agentId: 'claude-code', terminalId: 'rpty-title', payload,
    })

    expect(response.status).toBe(204)
    expect(events[0]?.kind).toBe('turn-end')
    await waitFor(() => events.some((event) => event.kind === 'session-title'))
    expect(events.at(-1)).toMatchObject({
      terminalId: 'rpty-title',
      agentId: 'claude-code',
      kind: 'session-title',
      sessionId: payload.session_id,
      title: 'Fix terminal titles',
    })
  })

  test('onPost fires per authenticated known-agent post — awaited before the response, with the lineage pid', async () => {
    const calls: Array<{ terminalId: string; agentId: string; pid?: number }> = []
    let postSettledBeforeResponse = false
    const cap = makeCap({
      onPost: async (post) => {
        // Async on purpose: the response must WAIT for this (the bridge holds
        // its process chain alive only until it hears back).
        await new Promise((r) => setTimeout(r, 50))
        calls.push(post)
        postSettledBeforeResponse = true
      },
    })
    const events = collect(cap)
    const { url, tokenFor } = await cap.endpoint()

    const payload = { hook_event_name: 'TurnEnd', session_id: '11111111-2222-4333-8444-555555555555', cwd: '/w' }
    const res = await post(url, tokenFor('rpty-p'), { agentId: 'claude-code', terminalId: 'rpty-p', pid: 4242, payload })
    expect(res.status).toBe(204)
    expect(postSettledBeforeResponse).toBe(true)
    expect(calls).toEqual([{ terminalId: 'rpty-p', agentId: 'claude-code', pid: 4242, sessionId: payload.session_id, starts: false }])
    await waitFor(() => events.length === 1)

    // A payload that normalizes to null still proves the agent is alive.
    await post(url, tokenFor('rpty-p'), { agentId: 'claude-code', terminalId: 'rpty-p', pid: 4242, payload: { hook_event_name: 'Unknown' } })
    await waitFor(() => calls.length === 2)
    expect(events.length).toBe(1) // still no normalized event

    // Missing/malformed pid → undefined (the tracker ignores it), never a crash.
    await post(url, tokenFor('rpty-p'), { agentId: 'claude-code', terminalId: 'rpty-p', pid: 'nope', payload })
    await waitFor(() => calls.length === 3)
    expect(calls[2].pid).toBeUndefined()

    // No onPost for a bad token or an unknown agent.
    await post(url, 'wrong-token', { agentId: 'claude-code', terminalId: 'rpty-p', pid: 4242, payload })
    await post(url, tokenFor('rpty-p'), { agentId: 'not-an-agent', terminalId: 'rpty-p', pid: 4242, payload })
    await new Promise((r) => setTimeout(r, 150))
    expect(calls.length).toBe(3)
  })

  const PLUGIN = path.join('.opencode', 'plugin', 'cate-hook.js')
  /** What Cate once wrote into Codex's own hook file. */
  const OLD_CODEX = { hooks: { SessionStart: [{ hooks: [{ type: 'command', command: `/old/${CATE_HOOK_MARKER}-bridge-codex` }] }] } }
  const plantOldCodex = (cwd: string, extra: { hooks?: object } = {}) => {
    mkdirSync(path.join(cwd, '.codex'), { recursive: true })
    writeFileSync(path.join(cwd, '.codex', 'hooks.json'), JSON.stringify({ ...extra, hooks: { ...extra.hooks, ...OLD_CODEX.hooks } }))
  }
  const codexFile = (cwd: string) => { try { return readFileSync(path.join(cwd, '.codex', 'hooks.json'), 'utf-8') } catch { return null } }

  test('prepareWorkspace writes the hook files in use and git-excludes them', async () => {
    const cap = makeCap()
    const cwd = tmpDir('ws')
    mkdirSync(path.join(cwd, '.git')) // enough of a repo for info/exclude
    for (const id of ['claude-code', 'codex', 'opencode'] as const) mkdirSync(path.join(cwd, agentHookFolder(id)))

    await cap.prepareWorkspace(cwd)
    // Claude and Codex get Cate's code with the terminal, no file in the checkout.
    expect(existsSync(path.join(cwd, '.claude', 'settings.local.json'))).toBe(false)
    expect(codexFile(cwd)).toBeNull()
    expect(readFileSync(path.join(cwd, PLUGIN), 'utf-8')).toContain(CATE_HOOK_MARKER)

    // Idempotent: a second prepare does not duplicate exclude lines.
    await cap.prepareWorkspace(cwd)
    const exclude = readFileSync(path.join(cwd, '.git', 'info', 'exclude'), 'utf-8')
    expect(exclude.split('\n').filter((l) => l === '/.opencode/plugin/cate-hook.js')).toHaveLength(1)
    expect(exclude).not.toContain('.codex')
  })

  test.each(['on', 'off'] as const)('takes out what Cate once wrote into Codex\'s hook file and keeps the person\'s, set to %s', async (codex) => {
    const cap = makeCap()
    const cwd = tmpDir('ws-old-codex')
    const theirs = { permissions: { allow: ['Bash(ls:*)'] }, hooks: { Stop: [{ hooks: [{ type: 'command', command: 'user-thing' }] }] } }
    plantOldCodex(cwd, theirs)
    await cap.prepareWorkspace(cwd, { codex })
    expect(JSON.parse(codexFile(cwd)!)).toEqual(theirs)
  })

  describe('in a linked worktree', () => {
    /** A main checkout and a linked worktree of it, as git lays them out. */
    const checkouts = () => {
      const main = tmpDir('main')
      const worktree = tmpDir('worktree')
      const gitDir = path.join(main, '.git', 'worktrees', 'wt')
      mkdirSync(gitDir, { recursive: true })
      writeFileSync(path.join(gitDir, 'commondir'), '../..\n')
      writeFileSync(path.join(worktree, '.git'), `gitdir: ${gitDir}\n`)
      return { main, worktree }
    }

    test('finds the main checkout, and none for a main checkout or no repository', async () => {
      const { main, worktree } = checkouts()
      expect(await mainCheckoutOf(worktree)).toBe(main)
      expect(await mainCheckoutOf(main)).toBeNull()
      expect(await mainCheckoutOf(tmpDir('plain'))).toBeNull()
      // Neither a broken pointer, nor a worktree of a bare repository.
      const broken = tmpDir('broken')
      writeFileSync(path.join(broken, '.git'), 'not a pointer')
      expect(await mainCheckoutOf(broken)).toBeNull()
      const bare = tmpDir('bare')
      mkdirSync(path.join(bare, 'worktrees', 'wt'), { recursive: true })
      writeFileSync(path.join(bare, 'worktrees', 'wt', 'commondir'), '../..\n')
      writeFileSync(path.join(broken, '.git'), `gitdir: ${path.join(bare, 'worktrees', 'wt')}\n`)
      expect(await mainCheckoutOf(broken)).toBeNull()
    })

    test('agents get their hooks only in the worktree; Cate\'s old ones for Codex go from the main checkout too', async () => {
      const { main, worktree } = checkouts()
      const cap = makeCap({ installed: () => true })
      plantOldCodex(main)
      await cap.prepareWorkspace(worktree, {}, main)
      expect(codexFile(main) ?? '').not.toContain(CATE_HOOK_MARKER)
      expect(existsSync(path.join(worktree, '.pi'))).toBe(true)
      for (const folder of ['.claude', '.opencode', '.pi']) expect(existsSync(path.join(main, folder)), folder).toBe(false)
    })

    test('never writes to a main checkout outside the workspace', async () => {
      const { main, worktree } = checkouts()
      const cap = makeCap({ installed: () => true })
      plantOldCodex(main)
      await cap.prepareWorkspace(worktree, {})
      await cap.prepareWorkspace(worktree, {}, tmpDir('other-root'))
      expect(codexFile(main)).toContain(CATE_HOOK_MARKER)
    })
  })

  test('prepareWorkspace never touches the user home dir or a non-absolute cwd', async () => {
    // ~/.codex and ~/.claude are the CLIs' USER-GLOBAL config dirs — writing
    // agent files there is exactly the policy isRepoLocalCwd enforces.
    const home = os.homedir()
    expect(isRepoLocalCwd(home, home)).toBe(false)
    expect(isRepoLocalCwd(home + path.sep, home)).toBe(false) // trailing-slash spelling
    expect(isRepoLocalCwd('', home)).toBe(false)
    expect(isRepoLocalCwd('relative/path', home)).toBe(false)
    expect(isRepoLocalCwd(path.join(home, 'code', 'repo'), home)).toBe(true)

    const cap = makeCap({ installed: () => true })
    // The guard actually short-circuits prepareWorkspace: every agent is
    // installed and would otherwise write into home, so a clean home subtree
    // proves it.
    await cap.prepareWorkspace(home)
    await cap.prepareWorkspace('')
    expect(existsSync(path.join(home, PLUGIN))).toBe(false)

    // Sanity: the same capability still prepares a real workspace.
    const cwd = tmpDir('ws-guard')
    await cap.prepareWorkspace(cwd)
    expect(existsSync(path.join(cwd, PLUGIN))).toBe(true)
  })

  test('prepareWorkspace never clobbers unparseable user hook files and skips CLIs with no folder', async () => {
    const capAll = makeCap()
    const cwd = tmpDir('ws2')
    // Broken files are the person's to mend.
    const files = [['.claude', 'settings.local.json'], ['.codex', 'hooks.json']]
    for (const [folder, file] of files) {
      mkdirSync(path.join(cwd, folder))
      writeFileSync(path.join(cwd, folder, file), '{broken json')
    }
    await capAll.prepareWorkspace(cwd)
    for (const file of files) expect(readFileSync(path.join(cwd, ...file), 'utf-8')).toBe('{broken json')

    // No agent folders present and no CLI installed → nothing is written.
    const capNone = makeCap()
    const cwd2 = tmpDir('ws3')
    await capNone.prepareWorkspace(cwd2)
    expect(existsSync(path.join(cwd2, '.claude'))).toBe(false)
    expect(existsSync(path.join(cwd2, '.codex'))).toBe(false)
  })

  test('of agents that are not installed, writes only for those whose config folder exists', async () => {
    const cap = makeCap()
    const cwd = tmpDir('ws-auto')
    mkdirSync(path.join(cwd, '.git'))
    mkdirSync(path.join(cwd, '.opencode')) // only opencode is "in use" here

    await cap.prepareWorkspace(cwd) // no config → all on

    expect(existsSync(path.join(cwd, PLUGIN))).toBe(true)
    // The rest have no folder → auto skips them (no litter).
    expect(existsSync(path.join(cwd, '.pi'))).toBe(false)
  })

  test('auto also uses the base workspace folder signal but writes only in the linked worktree', async () => {
    const cap = makeCap()
    const baseCwd = tmpDir('ws-auto-base')
    const worktreeCwd = tmpDir('ws-auto-worktree')
    mkdirSync(path.join(baseCwd, '.opencode'))
    mkdirSync(path.join(worktreeCwd, '.git'))

    await cap.prepareWorkspace(worktreeCwd, undefined, baseCwd)

    expect(existsSync(path.join(worktreeCwd, PLUGIN))).toBe(true)
    expect(existsSync(path.join(baseCwd, PLUGIN))).toBe(false)
    // Other agents remain gated when their folder is absent in both checkouts.
    expect(existsSync(path.join(worktreeCwd, '.pi'))).toBe(false)
  })

  test('opencode: writes the plugin file where it is in use, off removes it', async () => {
    const cap = makeCap()
    const everywhere = makeCap({ installed: (id) => id === 'opencode' })
    const rel = path.join('.opencode', 'plugin', 'cate-hook.js')
    const gated = tmpDir('ws-opencode-auto')

    // Neither configured nor installed → no file (the ambient env var still covers it).
    await cap.prepareWorkspace(gated)
    expect(existsSync(path.join(gated, rel))).toBe(false)

    // Installed, it is written even without the folder; it must land in opencode's scan
    // glob (`{plugin,plugins}/*.{ts,js}`) and carry Cate's marker.
    await everywhere.prepareWorkspace(gated)
    expect(readFileSync(path.join(gated, rel), 'utf-8')).toContain(CATE_HOOK_MARKER)

    await cap.prepareWorkspace(gated, { opencode: 'off' })
    expect(existsSync(path.join(gated, rel))).toBe(false)

    // .opencode present → injected, and a user's own plugin is left alone.
    const used = tmpDir('ws-opencode-used')
    mkdirSync(path.join(used, '.opencode', 'plugin'), { recursive: true })
    writeFileSync(path.join(used, '.opencode', 'plugin', 'user.js'), '// mine\n')
    await cap.prepareWorkspace(used)
    expect(existsSync(path.join(used, rel))).toBe(true)
    await cap.prepareWorkspace(used, { opencode: 'off' })
    expect(existsSync(path.join(used, rel))).toBe(false)
    expect(readFileSync(path.join(used, '.opencode', 'plugin', 'user.js'), 'utf-8')).toBe('// mine\n')
  })

  test('inspectWorkspace reports per-agent folder + injected state for the Settings UI', async () => {
    const cap = makeCap()
    const cwd = tmpDir('ws-inspect')
    mkdirSync(path.join(cwd, '.git'))
    mkdirSync(path.join(cwd, '.claude')) // folder present but left un-injected
    mkdirSync(path.join(cwd, '.codex'))
    await cap.prepareWorkspace(cwd, { codex: 'on', 'claude-code': 'off' })

    const states = await cap.inspectWorkspace(cwd)
    const byId = Object.fromEntries(states.map((s) => [s.agentId, s]))

    expect(byId.codex).toMatchObject({ folderPresent: true, injected: true })
    // Their code is Cate's own; whether it is used is the setting's word.
    expect(byId['claude-code']).toMatchObject({ folderPresent: true, injected: true })
    // opencode injects a repo file like every other agent.
    expect(byId.opencode).toMatchObject({ folderPresent: false, injected: false })
    // Every agent carries a display name for the UI.
    expect(states.every((s) => s.displayName.length > 0)).toBe(true)
  })

  test('inspectFolders reads only the config folders', async () => {
    const cap = makeCap()
    const cwd = tmpDir('ws-folders')
    mkdirSync(path.join(cwd, '.codex'))
    const states = await cap.inspectFolders(cwd)
    expect(states.filter((s) => s.folderPresent).map((s) => s.agentId)).toEqual(['codex'])
    expect(await cap.inspectFolders(os.homedir())).toSatisfy((list: typeof states) => list.every((s) => !s.folderPresent))
  })

  test('inspectWorkspace touches no files for a home / relative cwd', async () => {
    const cap = makeCap()
    const states = await cap.inspectWorkspace(os.homedir())
    expect(states.length).toBeGreaterThan(0) // still lists agents for the UI
    expect(states.every((s) => !s.folderPresent && !s.injected)).toBe(true)
  })

  test('subscribe/unsubscribe stops delivery; dispose keeps the stable hooks dir', async () => {
    const cap = createAgentHooks({ hooksDir: tmpDir('dispose'), changesDir: tmpDir('changes') })
    const { url, tokenFor, dir } = await cap.endpoint()
    const events: AgentHookEvent[] = []
    const unsub = cap.subscribe((e) => events.push(e))
    const payload = { hook_event_name: 'TurnEnd', session_id: 's-1', transcript_path: '/f', cwd: '/w' }
    await post(url, tokenFor('t'), { agentId: 'codex', terminalId: 't', payload })
    await waitFor(() => events.length === 1)
    unsub()
    await post(url, tokenFor('t'), { agentId: 'codex', terminalId: 't', payload })
    await new Promise((r) => setTimeout(r, 100))
    expect(events.length).toBe(1)

    cap.dispose()
    const env = await cap.envForPty('t2', { PATH: '/bin' })
    expect(env).toEqual({ PATH: '/bin' }) // disposed → plain env
    // The dir survives dispose: terminals that outlive this daemon use it.
    expect(existsSync(dir)).toBe(true)
  })
})

describe('ensureGitExcluded', () => {
  test('resolves a worktree .git file through gitdir + commondir', async () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'cate-hooks-wt-'))
    cleanups.push(() => rmSync(root, { recursive: true, force: true }))
    // Main repo layout with a linked worktree, no real git needed.
    const mainGit = path.join(root, 'main', '.git')
    mkdirSync(path.join(mainGit, 'worktrees', 'wt'), { recursive: true })
    const wt = path.join(root, 'wt')
    mkdirSync(wt, { recursive: true })
    writeFileSync(path.join(wt, '.git'), `gitdir: ${path.join(mainGit, 'worktrees', 'wt')}\n`)
    writeFileSync(path.join(mainGit, 'worktrees', 'wt', 'commondir'), '../..\n')

    await ensureGitExcluded(wt, ['.claude/settings.local.json'])
    const exclude = readFileSync(path.join(mainGit, 'info', 'exclude'), 'utf-8')
    expect(exclude).toContain('/.claude/settings.local.json')
  })

  test('a non-repo cwd is a silent no-op', async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cate-hooks-norepo-'))
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }))
    await expect(ensureGitExcluded(dir, ['.claude/settings.local.json'])).resolves.toBeUndefined()
    expect(existsSync(path.join(dir, '.git'))).toBe(false)
  })
})

describe('relocateSession', () => {
  test('runs no CLI once the workspace is not trusted', async () => {
    let trusted = true
    const relocate = vi.fn(async () => {})
    const cap = makeCap({
      isTrusted: () => trusted,
      sessionStores: { ...AGENT_SESSION_STORES, opencode: { ...AGENT_SESSION_STORES.opencode, relocate } },
    })
    await cap.relocateSession('opencode', 'ses_1', '/repo/new', {})
    expect(relocate).toHaveBeenCalledExactlyOnceWith('ses_1', '/repo/new', {})
    trusted = false
    await expect(cap.relocateSession('opencode', 'ses_1', '/repo/new', {})).rejects.toMatchObject({ code: 'untrusted' })
    expect(relocate).toHaveBeenCalledOnce()
  })
})

describe('withoutInheritedHookIdentity', () => {
  test('strips the hook identity and what an agent spec plants; keeps user values', () => {
    const { module } = AGENT_HOOK_SPECS['claude-code'], { launcher } = AGENT_HOOK_SPECS.codex
    const own = path.join('/home/u/.cate/agent-hooks', launcher!.folder)
    expect(withoutInheritedHookIdentity({
      PATH: [own, '/bin'].join(path.delimiter),
      CATE_TERMINAL_ID: 'pty-1',
      CATE_PATH_FIRST: own,
      CATE_HOOK_NODE: '/node',
      CLAUDE_CODE_PLUGIN_DIRS: `/home/u/.cate/agent-hooks/${module!.folder}`,
      UNSET: undefined,
    })).toEqual({ PATH: '/bin' })
  })
})
