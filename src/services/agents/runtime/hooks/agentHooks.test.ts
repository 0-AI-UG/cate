// Agent hooks tests against the real implementation: the hooks dir is
// written to disk, the loopback endpoint runs and workspace preparation
// writes project hook files.

import { mkdtempSync, mkdirSync, readFileSync, readdirSync, writeFileSync, rmSync, statSync, existsSync } from 'node:fs'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'
import { afterAll, describe, expect, test, vi } from 'vitest'
import {
  createAgentHooks,
  isRepoLocalCwd,
  withoutInheritedHookIdentity,
  type AgentHooks,
  type AgentHooksDeps,
} from './agentHooks'
import { AGENT_SESSION_STORES } from '../sessions'
import { mainCheckoutOf } from './mainCheckout'
import { AGENT_HOOK_SPECS, CATE_HOOK_MARKER, type AgentHookEvent, type AgentId } from '../../contract'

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
    // Untouched caller env survives; only the launchers come before PATH.
    expect(env.HOME).toBe('/home/u')
    const { dir } = await cap.endpoint()
    const launchers = env.CATE_PATH_FIRST.split(path.delimiter)
    expect([...launchers].sort()).toEqual([AGENT_HOOK_SPECS.codex, AGENT_HOOK_SPECS.pi].map(({ code }) => path.join(dir, code.folder)).sort())
    expect(env.PATH).toBe([...launchers, '/usr/bin:/bin'].join(path.delimiter))
    expect(env.CATE_HOOK_NODE).toBe(process.execPath)

    // Beside Cate's own there is only where Claude and OpenCode find Cate's code.
    expect(Object.keys(env).filter((k) => !k.startsWith('CATE_')).sort()).toEqual(['CLAUDE_CODE_PLUGIN_DIRS', 'HOME', 'OPENCODE_CONFIG_CONTENT', 'PATH'])

    const env2 = await cap.envForPty('rpty-2-local', { PATH: '/bin' })
    // The token is PER TERMINAL — one pty's env spoofs nothing for another.
    expect(env2.CATE_HOOK_TOKEN).toMatch(/^[0-9a-f]{64}$/)
    expect(env2.CATE_HOOK_TOKEN).not.toBe(env.CATE_HOOK_TOKEN)
  })

  test.each(['codex', 'pi'] as const)('%s gets Cate\'s launcher, a file to run, unless it is off', async (agentId) => {
    const cap = makeCap()
    const { dir } = await cap.endpoint()
    const { folder, files } = AGENT_HOOK_SPECS[agentId].code
    for (const [file, content] of Object.entries(files)) expect(readFileSync(path.join(dir, folder, file), 'utf-8')).toBe(content)
    if (process.platform !== 'win32') expect(statSync(path.join(dir, folder, agentId)).mode & 0o111).toBe(0o111)
    const off = await cap.envForPty('t', { PATH: '/bin' }, { [agentId]: 'off' })
    expect(off.PATH).not.toContain(folder)
    expect(off.CATE_PATH_FIRST).not.toContain(folder)
    expect(cap.hooksInstalled(agentId, 't')).toBe(false)
    await cap.envForPty('t2', { PATH: '/bin' })
    expect(cap.hooksInstalled(agentId, 't2')).toBe(true)
    // Nothing of any of them when all are off.
    expect(Object.keys(await cap.envForPty('t3', { PATH: '/bin' }, { codex: 'off', pi: 'off', opencode: 'off', 'claude-code': 'off' })).filter((key) => !key.startsWith('CATE_HOOK_')).sort()).toEqual(['CATE_TERMINAL_ID', 'PATH'])
  })

  test('OpenCode whose configuration in the environment does not parse keeps it, and is not reached', async () => {
    const cap = makeCap()
    expect((await cap.envForPty('t', { OPENCODE_CONFIG_CONTENT: '{broken' })).OPENCODE_CONFIG_CONTENT).toBe('{broken')
    expect(cap.hooksInstalled('opencode', 't')).toBe(false)
  })

  test('Claude gets Cate\'s module beside the person\'s own plugins, unless it is off', async () => {
    const cap = makeCap()
    const { dir } = await cap.endpoint()
    const { folder, files } = AGENT_HOOK_SPECS['claude-code'].code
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

    // One the CLI got no answer to in time comes again, and counts once.
    const again = () => fetch(`${url}/hook`, { method: 'POST', headers: { 'content-type': 'application/json', authorization: `Bearer ${tokenFor('rpty-9')}`, 'x-cate-post': 'one' },
      body: JSON.stringify({ agentId: 'claude-code', terminalId: 'rpty-9', payload: claudeStart }) })
    expect([(await again()).status, (await again()).status]).toEqual([204, 204])
    expect(events).toHaveLength(2)
    events.pop()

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

  /** What Cate once wrote into a checkout, beside what is the person's. */
  const THEIRS = { permissions: { allow: ['Bash(ls:*)'] }, hooks: { Stop: [{ hooks: [{ type: 'command', command: 'user-thing' }] }] } }
  const plantOld = (cwd: string) => {
    const old = { ...THEIRS, hooks: { ...THEIRS.hooks, SessionStart: [{ hooks: [{ type: 'command', command: `/old/${CATE_HOOK_MARKER}-bridge` }] }] } }
    for (const [file, content] of [
      ['.claude/settings.local.json', JSON.stringify(old)], ['.codex/hooks.json', JSON.stringify(old)],
      ['.opencode/plugin/cate-hook.js', `// ${CATE_HOOK_MARKER}`], ['.opencode/plugin/mine.js', '// mine'],
      ['.pi/extensions/cate-hook.ts', `// ${CATE_HOOK_MARKER}`],
    ]) {
      mkdirSync(path.dirname(path.join(cwd, file)), { recursive: true })
      writeFileSync(path.join(cwd, file), content)
    }
  }
  const has = (cwd: string, file: string) => existsSync(path.join(cwd, file))
  const read = (cwd: string, file: string) => readFileSync(path.join(cwd, file), 'utf-8')

  test('takes out of a checkout what Cate once wrote there, and nothing else', async () => {
    const cap = makeCap()
    const cwd = tmpDir('ws-old')
    plantOld(cwd)
    for (let twice = 0; twice < 2; twice++) {
      await cap.cleanCheckout(cwd)
      for (const file of ['.claude/settings.local.json', '.codex/hooks.json']) expect(JSON.parse(read(cwd, file))).toEqual(THEIRS)
      expect([has(cwd, '.opencode/plugin/cate-hook.js'), has(cwd, '.pi/extensions/cate-hook.ts'), has(cwd, '.opencode/plugin/mine.js')]).toEqual([false, false, true])
    }
    // Broken files are the person's to mend, and nothing is made where nothing was.
    writeFileSync(path.join(cwd, '.codex/hooks.json'), `{broken ${CATE_HOOK_MARKER}`)
    await cap.cleanCheckout(cwd)
    expect(read(cwd, '.codex/hooks.json')).toBe(`{broken ${CATE_HOOK_MARKER}`)
    const empty = tmpDir('ws-empty')
    await cap.cleanCheckout(empty)
    expect(readdirSync(empty)).toEqual([])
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

    test('cleans its main checkout too, but none outside the workspace', async () => {
      const { main, worktree } = checkouts()
      const cap = makeCap()
      plantOld(main)
      await cap.cleanCheckout(worktree)
      await cap.cleanCheckout(worktree, tmpDir('other-root'))
      expect(read(main, '.codex/hooks.json')).toContain(CATE_HOOK_MARKER)
      await cap.cleanCheckout(worktree, main)
      expect(read(main, '.codex/hooks.json')).not.toContain(CATE_HOOK_MARKER)
      expect(has(main, '.pi/extensions/cate-hook.ts')).toBe(false)
    })
  })

  test('never touches the user home dir or a non-absolute cwd', async () => {
    // ~/.codex and ~/.claude are the CLIs' own global config.
    const home = tmpDir('home')
    expect(isRepoLocalCwd(home, home)).toBe(false)
    expect(isRepoLocalCwd(home + path.sep, home)).toBe(false) // trailing-slash spelling
    expect(isRepoLocalCwd('', home)).toBe(false)
    expect(isRepoLocalCwd('relative/path', home)).toBe(false)
    expect(isRepoLocalCwd(path.join(home, 'code', 'repo'), home)).toBe(true)
    plantOld(home)
    const cap = makeCap({ homeDir: home })
    await cap.cleanCheckout(home)
    await cap.cleanCheckout('')
    expect(read(home, '.codex/hooks.json')).toContain(CATE_HOOK_MARKER)
    expect(has(home, '.pi/extensions/cate-hook.ts')).toBe(true)
  })

  test('inspectFolders reads only the config folders', async () => {
    const cap = makeCap()
    const cwd = tmpDir('ws-folders')
    mkdirSync(path.join(cwd, '.codex'))
    const states = await cap.inspectFolders(cwd)
    expect(states.filter((s) => s.folderPresent).map((s) => s.agentId)).toEqual(['codex'])
    expect(await cap.inspectFolders(os.homedir())).toSatisfy((list: typeof states) => list.every((s) => !s.folderPresent))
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
    const at = (id: AgentId) => path.join('/home/u/.cate/agent-hooks', AGENT_HOOK_SPECS[id].code.folder)
    expect(withoutInheritedHookIdentity({
      PATH: [at('pi'), at('codex'), '/bin'].join(path.delimiter),
      CATE_TERMINAL_ID: 'pty-1',
      CATE_PATH_FIRST: [at('pi'), at('codex')].join(path.delimiter),
      CATE_HOOK_NODE: '/node',
      CLAUDE_CODE_PLUGIN_DIRS: at('claude-code'),
      OPENCODE_CONFIG_CONTENT: JSON.stringify({ model: 'a/b', plugin: [pathToFileURL(path.join(at('opencode'), 'cate-hook.js')).href] }),
      UNSET: undefined,
    })).toEqual({ PATH: '/bin', OPENCODE_CONFIG_CONTENT: '{"model":"a/b"}' })
  })
})
