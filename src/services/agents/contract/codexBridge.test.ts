// Cate's launcher and bridge for Codex, run against the stand-in Codex: which
// Codex the launcher starts and how, what the bridge says of a session, and
// what it does with what Cate wants. That the real Codex speaks this protocol
// is checked live (live/*.itest.ts). POSIX only, as the stand-in is.

import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { createServer, type Server } from 'node:http'
import type { AddressInfo } from 'node:net'
import os from 'node:os'
import path from 'node:path'
import * as pty from 'node-pty'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installFakeAgents, type FakeAgents } from '../../../test/fakeAgents'
import { CODEX_LAUNCHER_FILES } from './codexBridge'

vi.setConfig({ testTimeout: 30_000 })
const soon = { timeout: 15_000, interval: 20 }
const alive = (pid: number) => { try { process.kill(pid, 0); return true } catch { return false } }

let dir: string, folder: string, agents: FakeAgents, server: Server, env: Record<string, string>
/** What Cate heard, as `Name` or `Name detail`; its next commands; its answers
 *  by what was asked; the context the next prompt takes along. */
let heard: string[], commands: object[], answers: Map<string, object>, context: string
let stops: Array<() => void>
/** Every start of the real `codex`, by its arguments. */
const starts = () => existsSync(path.join(dir, 'starts')) ? readFileSync(path.join(dir, 'starts'), 'utf8').trim().split('\n') : []

beforeEach(async () => {
  dir = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'cate-codex-bridge-')))
  folder = path.join(dir, 'launcher')
  const real = path.join(dir, 'real')
  for (const made of [folder, real]) mkdirSync(made)
  for (const [file, content] of Object.entries(CODEX_LAUNCHER_FILES)) writeFileSync(path.join(folder, file), content, { mode: 0o755 })
  agents = installFakeAgents(dir)
  writeFileSync(path.join(real, 'codex'), `#!/bin/sh\necho "$*" >>'${dir}/starts'\nif [ "$1" = app-server ] && [ -e '${dir}/no-server' ]; then exit 1; fi\nexec '${agents.bin}/codex' "$@"\n`)
  chmodSync(path.join(real, 'codex'), 0o755)
  heard = []; commands = []; answers = new Map(); context = ''; stops = []
  server = createServer((request, response) => {
    let text = ''
    request.on('data', (chunk) => { text += chunk })
    request.on('end', () => {
      const body = JSON.parse(text) as { payload: Record<string, unknown>; askId?: string; hello?: boolean }
      const reply = (status: number, value?: string) => { response.writeHead(status); response.end(value) }
      if (request.url === '/hook') {
        const { hook_event_name: name, tool_input: input, interrupted, error, plan } = body.payload
        heard.push([name, (input as { command?: string } | undefined)?.command ?? (plan ? 'plan' : interrupted ? 'interrupted' : error)].filter(Boolean).join(' '))
        reply(204)
      } else if (request.url === '/prompt-context') { reply(200, context); context = '' }
      else if (body.hello) reply(204)
      else {
        // This test's: one that waits on from the last takes none of the next.
        const queue = commands
        const look = setInterval(() => {
          const answer = body.askId ? [...answers].find(([asked]) => heard.includes(asked)) : undefined
          const command = body.askId ? answer && { kind: 'answer', answer: answer[1] } : queue.shift()
          if (command) { clearInterval(look); reply(200, JSON.stringify(command)) }
        }, 10)
        response.on('close', () => { clearInterval(look) })
      }
    })
  })
  await new Promise<void>((resolve) => { server.listen(0, '127.0.0.1', resolve) })
  env = {
    PATH: [folder, real, '/usr/bin', '/bin'].join(':'), HOME: dir, TMPDIR: dir, TERM: 'xterm',
    CATE_HOOK_ENDPOINT: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, CATE_HOOK_TOKEN: 'token', CATE_TERMINAL_ID: 't', CATE_HOOK_NODE: process.execPath,
  }
})
afterEach(async () => {
  for (const stop of stops) stop()
  server.closeAllConnections()
  server.close()
  await vi.waitFor(() => rmSync(dir, { recursive: true, force: true }), soon)
})

describe.skipIf(process.platform === 'win32')('the launcher', () => {
  /** Runs it in a terminal, until Codex shows itself. */
  const run = async (args: string[], file = path.join(folder, 'codex')) => {
    const terminal = pty.spawn(file, args, { cwd: dir, env })
    let screen = ''
    terminal.onData((data) => { screen += data })
    stops.push(() => { try { terminal.kill('SIGKILL') } catch { /* gone */ } })
    await vi.waitFor(() => expect(screen).toContain('FAKE_AGENT_READY codex'), soon)
    return terminal
  }
  const launched = () => agents.events('codex').find(({ event }) => event === 'launch')?.argv
  const windows = (args: string[]) => run([path.join(folder, 'launch.mjs'), ...args], process.execPath)

  it.each([['sh', run], ['Windows\'', windows]] as const)('%s: starts Codex on a server of its own, and hands each its arguments', async (_name, start) => {
    await start(['-c', 'a="b c"', '--add-dir', '/more', '-m', 'big', '--add-dir=/else', 'fix it', '--', '--add-dir'])
    expect(launched()).toEqual(['-c', 'a="b c"', '-m', 'big', 'fix it', '--', '--add-dir'])
    const [serve, codex] = starts()
    expect(serve).toMatch(/^app-server --listen .* -c a="b c" -c sandbox_workspace_write\.writable_roots=\["\/more","\/else"\]$/)
    expect(codex).toMatch(/^--remote ws:\/\/127\.0\.0\.1:\d+ --remote-auth-token-env CATE_CODEX_REMOTE_TOKEN -c /)
    // The token is on no command line.
    expect(starts().join('\n')).not.toMatch(/--remote-auth-token-env [0-9a-f]{20}/)
    await vi.waitFor(() => expect(heard).toEqual(['SessionStart']), soon)
  })

  it.each([['sh', run], ['Windows\'', windows]] as const)('%s: starts Codex as without Cate when the server does not come up', async (_name, start) => {
    writeFileSync(path.join(dir, 'no-server'), '')
    await start(['--add-dir', '/more', 'a  b'])
    expect(launched()).toEqual(['--add-dir', '/more', 'a  b'])
    expect(heard).toEqual([])
  })

  it.each([['--no-daemon'], ['--worktree'], ['-m', 'big', '--remote', 'ws://mine']])('leaves alone what brings its own way to run: %s', async (...args) => {
    await run(args)
    expect(starts()).toEqual([args.join(' ')])
  })

  it('does nothing outside a terminal, or outside Cate', async () => {
    const plain = (over: Record<string, string>) => new Promise<void>((resolve) => {
      const child = spawn(path.join(folder, 'codex'), ['app-server'], { cwd: dir, env: { ...env, ...over }, stdio: ['pipe', 'ignore', 'ignore'] })
      child.once('exit', () => resolve())
      child.stdin.end()
    })
    await plain({})
    env = { ...env, CATE_HOOK_ENDPOINT: '' }
    await run(['hello'])
    expect(starts()).toEqual(['app-server', 'hello'])
  })

  it('says so when there is no Codex', () => {
    expect(() => execFileSync(path.join(folder, 'codex'), { env: { ...env, PATH: `${folder}:/usr/bin:/bin` }, stdio: 'pipe' })).toThrow(/command not found/)
  })
})

describe.skipIf(process.platform === 'win32')('the bridge', () => {
  let bridge: ChildProcess, codex: ChildProcess
  type Message = { id?: number; method?: string; params?: Record<string, unknown>; result?: Record<string, unknown> }
  /** The terminal's Codex, connected through the bridge. */
  async function open(method = 'thread/start') {
    const run = path.join(dir, 'run')
    mkdirSync(run, { recursive: true })
    codex = spawn('sleep', ['60'])
    bridge = spawn(process.execPath, [path.join(folder, 'bridge.mjs'), path.join(dir, 'real', 'codex'), run, String(codex.pid)], { cwd: dir, env, stdio: 'ignore' })
    stops.push(() => { codex.kill('SIGKILL'); bridge.kill('SIGTERM') })
    await vi.waitFor(() => expect(existsSync(path.join(run, 'ready'))).toBe(true), soon)
    const [url, token] = readFileSync(path.join(run, 'ready'), 'utf8').trim().split('\n')
    return { connect: () => connect(url, token, method) }
  }
  async function connect(url: string, token: string, method: string) {
    const socket = new WebSocket(url, { headers: { authorization: `Bearer ${token}` } } as never)
    await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject })
    stops.push(() => socket.close())
    const got: Message[] = []
    socket.onmessage = ({ data }) => { got.push(JSON.parse(String(data)) as Message) }
    let last = 0
    const call = async (name: string, params: object) => {
      const id = ++last
      socket.send(JSON.stringify({ id, method: name, params }))
      return vi.waitFor(() => { const answer = got.find((message) => message.id === id && !message.method); expect(answer).toBeDefined(); return answer!.result }, soon)
    }
    const tell = (name: string, params: object, asks = false) => socket.send(JSON.stringify({ method: 'fake/tell', params: { method: name, params, asks } }))
    const thread = { id: 'th', path: '/rollout', cwd: dir, ephemeral: false, parentThreadId: null }
    await call(method, { fake: thread })
    const item = (command: string, id = 'c1') => ({ item: { type: 'commandExecution', id, command, status: 'inProgress', aggregatedOutput: '' } })
    let turn: unknown
    return {
      got, tell, call,
      prompt: async (text: string, extra: object = {}) => {
        const said = await call('turn/start', { threadId: 'th', input: [{ type: 'text', text }], ...extra })
        turn = said?.turn
        return said
      },
      item,
      quick: (command: string, over = false) => socket.send(JSON.stringify({ method: 'fake/quick', params: { ...item(command), over } })),
      ends: (status = 'completed', error?: object) => tell('turn/completed', { turn: { id: turn, status, items: [], error } }),
    }
  }
  const hears = (...expected: string[]) => vi.waitFor(() => expect(heard).toEqual(expected), soon)
  const start = async (method?: string) => (await open(method)).connect()

  it('says what the session does, from its opening to how each turn ended', async () => {
    const codex = await start()
    await hears('SessionStart')
    await codex.prompt('go')
    await hears('SessionStart', 'TurnStart')
    codex.tell('item/started', codex.item(`/bin/zsh -lc 'echo "it'"'"'s"'`))
    codex.tell('item/completed', codex.item('/bin/zsh -lc ls'))
    codex.ends('failed', { message: 'no credit' })
    await hears('SessionStart', 'TurnStart', 'PreToolUse echo "it\'s"', 'PostToolUse ls', 'TurnEnd no credit')
  })

  it.each([['as', false], ['before', true]] as const)('says a turn in its order that is over %s Cate joins it', async (_when, over) => {
    const codex = await start()
    await hears('SessionStart')
    codex.quick('ls', over)
    await codex.prompt('go')
    await hears('SessionStart', 'TurnStart', 'PreToolUse ls', 'PostToolUse ls', 'TurnEnd')
  })

  it('says a resumed session as it opens, before any prompt, and none of its turns from before', async () => {
    const codex = await start('thread/resume')
    await hears('SessionStart')
    await codex.prompt('go')
    codex.ends()
    await hears('SessionStart', 'TurnStart', 'TurnEnd')
  })

  it('takes a prompt only once the terminal has opened its session', async () => {
    commands.push({ kind: 'prompt', text: 'go on', sessionId: 'th' })
    const { connect } = await open('thread/resume')
    // Its server is up, and knows no session yet.
    expect(heard).toEqual([])
    const codex = await connect()
    await vi.waitFor(() => expect(codex.got).toContainEqual(expect.objectContaining({ method: 'fake/take', params: expect.objectContaining({ text: 'go on' }) })), soon)
  })

  it('puts the panels\' context into the session before a prompt, typed or Cate\'s, once', async () => {
    const codex = await start()
    await hears('SessionStart')
    context = 'Use the browser.'
    expect((await codex.prompt('go'))?.context).toBe('Use the browser.')
    codex.ends()
    expect((await codex.prompt('more'))?.context).toBeNull()
    codex.ends()
    context = 'And the notes.'
    commands.push({ kind: 'prompt', text: 'from Cate', sessionId: 'th' })
    await vi.waitFor(() => expect(codex.got).toContainEqual({ method: 'fake/take', params: { text: 'from Cate' } }), soon)
    expect((await codex.prompt('from Cate'))?.context).toBe('And the notes.')
  })

  it('answers what Codex asks, and says when it was answered in the terminal', async () => {
    const codex = await start()
    await codex.prompt('go')
    await hears('SessionStart', 'TurnStart')
    codex.tell('item/commandExecution/requestApproval', { itemId: 'c1', command: 'rm a' }, true)
    await hears('SessionStart', 'TurnStart', 'Ask rm a')
    codex.tell('serverRequest/resolved', {})
    await hears('SessionStart', 'TurnStart', 'Ask rm a', 'AskEnd')
    answers.set('Ask rm b', { kind: 'allow' })
    codex.tell('item/commandExecution/requestApproval', { itemId: 'c2', command: 'rm b' }, true)
    await vi.waitFor(() => expect(codex.got).toContainEqual({ method: 'fake/answered', params: { decision: 'accept' } }), soon)
  })

  it.each([
    ['allows the like by the rule Codex proposes', { proposedExecpolicyAmendment: ['rm'] }, { kind: 'allow', always: true }, { acceptWithExecpolicyAmendment: { execpolicy_amendment: ['rm'] } }],
    ['allows it for the session without one', {}, { kind: 'allow', always: true }, 'acceptForSession'],
    ['denies it and stops', {}, { kind: 'deny' }, 'cancel'],
  ])('%s', async (_name, extra, answer, decision) => {
    const codex = await start()
    await codex.prompt('go')
    answers.set('Ask rm a', answer)
    codex.tell('item/commandExecution/requestApproval', { itemId: 'c1', command: 'rm a', ...extra }, true)
    await vi.waitFor(() => expect(codex.got).toContainEqual({ method: 'fake/answered', params: { decision } }), soon)
  })

  it('answers its questions, own words as a note', async () => {
    const codex = await start()
    await codex.prompt('go')
    answers.set('Ask', { kind: 'answers', answers: [['Red'], ['Sky']] })
    const options = [{ label: 'Red', description: '' }]
    codex.tell('item/tool/requestUserInput', { itemId: 'q', questions: [{ id: 'a', question: 'Which?', options }, { id: 'b', question: 'Which?', options }] }, true)
    await vi.waitFor(() => expect(codex.got).toContainEqual({ method: 'fake/answered', params: { answers: { a: { answers: ['Red'] }, b: { answers: ['user_note: Sky'] } } } }), soon)
  })

  describe('a question it asks while it works on', () => {
    const asks = async () => {
      const codex = await start()
      const turn = (await codex.prompt('go'))?.turn
      codex.tell('item/completed', { item: { type: 'agentMessage', id: 'q', text: 'Which?', delivery: 'async', questions: [{ title: 'Which?', options: ['Red', 'Blue'] }, { title: 'Name?', options: null }] } })
      return { codex, turn }
    }
    const said = { kind: 'answers', answers: [['Red'], ['Sky "light"']] }
    const reply = '<send_user_message_question_reply>\n' + JSON.stringify([
      { answer: 'Red', question: 'Which?', questionItemId: '["request_user_input_async","q",0]' },
      { answer: 'Sky "light"', question: 'Name?', questionItemId: '["request_user_input_async","q",1]' },
    ]) + '\n</send_user_message_question_reply>'

    it('is answered into the turn that runs, as its terminal does', async () => {
      const { codex, turn } = await asks()
      await hears('SessionStart', 'TurnStart', 'Ask')
      answers.set('Ask', said)
      await vi.waitFor(() => expect(codex.got).toContainEqual({ method: 'fake/steer', params: { text: reply, turn } }), soon)
    })

    it('is answered with a turn of its own after that', async () => {
      const { codex } = await asks()
      codex.ends()
      await hears('SessionStart', 'TurnStart', 'Ask', 'TurnEnd')
      answers.set('Ask', said)
      await vi.waitFor(() => expect(codex.got).toContainEqual({ method: 'fake/take', params: { text: reply } }), soon)
    })

    it('is over once the terminal answered it, not with any other message', async () => {
      const { codex } = await asks()
      const message = (text: string) => codex.tell('item/completed', { item: { type: 'userMessage', id: 'u', content: [{ type: 'text', text }] } })
      message('go on')
      message(reply)
      await hears('SessionStart', 'TurnStart', 'Ask', 'AskEnd')
    })

    it('asks on what the terminal has not answered yet', async () => {
      const { codex } = await asks()
      const message = (index: number) => codex.tell('item/completed', { item: { type: 'userMessage', id: 'u', content: [{ type: 'text',
        text: `<send_user_message_question_reply>\n${JSON.stringify([{ answer: 'x', question: 'y', questionItemId: `["request_user_input_async","q",${index}]` }])}\n</send_user_message_question_reply>` }] } })
      message(0)
      await hears('SessionStart', 'TurnStart', 'Ask', 'AskEnd', 'Ask')
      message(1)
      await hears('SessionStart', 'TurnStart', 'Ask', 'AskEnd', 'Ask', 'AskEnd')
    })
  })

  describe('a plan', () => {
    const mode = (name: string) => ({ collaborationMode: { mode: name, settings: { model: 'm', reasoning_effort: 'high' } } })
    /** Codex worked, and ends a turn in plan mode with a plan. */
    const planned = async (status = 'completed') => {
      const codex = await start()
      await codex.prompt('go', mode('default'))
      codex.ends()
      await hears('SessionStart', 'TurnStart', 'TurnEnd')
      await codex.prompt('plan', mode('plan'))
      codex.tell('item/completed', { item: { type: 'plan', id: 'p', text: '# Paint' } })
      codex.ends(status)
      return codex
    }
    const upTo = ['SessionStart', 'TurnStart', 'TurnEnd', 'TurnStart', 'TurnEnd plan']

    it.each([
      ['is started on, working as before it', { kind: 'allow' }, { text: 'Implement the plan.', ...mode('default') }],
      ['is changed in plan mode', { kind: 'revise', text: 'Blue' }, { text: 'Blue' }],
    ])('%s', async (_name, answer, params) => {
      answers.set('TurnEnd plan', answer)
      const codex = await planned()
      await vi.waitFor(() => expect(codex.got).toContainEqual({ method: 'fake/take', params }), soon)
    })

    it('is offered no more once the terminal went on, nor after a turn that was stopped', async () => {
      const codex = await planned()
      await hears(...upTo)
      await codex.prompt('something else')
      await hears(...upTo, 'TurnStart')
      answers.set('TurnEnd plan', { kind: 'allow' })
      codex.tell('item/completed', { item: { type: 'plan', id: 'p', text: '# Paint' } })
      codex.ends('interrupted')
      await hears(...upTo, 'TurnStart', 'TurnEnd interrupted')
      expect(codex.got.filter(({ method }) => method === 'fake/take')).toEqual([])
    })
  })

  it('stops the turn that runs', async () => {
    const codex = await start()
    await codex.prompt('go')
    await hears('SessionStart', 'TurnStart')
    commands.push({ kind: 'interrupt', sessionId: 'th' })
    await vi.waitFor(() => expect(codex.got).toContainEqual({ method: 'fake/stop' }), soon)
    codex.ends('interrupted')
    await hears('SessionStart', 'TurnStart', 'TurnEnd interrupted')
  })

  it('ends the turn of a server that died, and goes on with a new one', async () => {
    const { connect } = await open()
    const codex = await connect()
    await codex.prompt('go')
    await hears('SessionStart', 'TurnStart')
    const [child] = execFileSync('pgrep', ['-P', String(bridge.pid)], { encoding: 'utf8' }).trim().split('\n').map(Number)
    process.kill(child, 'SIGKILL')
    await hears('SessionStart', 'TurnStart', 'TurnEnd Codex stopped unexpectedly.')
    await vi.waitFor(() => expect(starts().filter((line) => line.startsWith('app-server'))).toHaveLength(2), soon)
    const again = await vi.waitFor(() => connect(), soon)
    await again.prompt('go on')
    await hears('SessionStart', 'TurnStart', 'TurnEnd Codex stopped unexpectedly.', 'TurnStart')
  })

  it('says no turn of a compaction the person asked for', async () => {
    const codex = await start()
    await codex.prompt('go')
    codex.ends()
    await hears('SessionStart', 'TurnStart', 'TurnEnd')
    await codex.call('thread/compact/start', { threadId: 'th' })
    codex.tell('turn/started', { turn: { id: 'c1', status: 'inProgress', items: [] } })
    codex.tell('item/started', { turnId: 'c1', item: { type: 'contextCompaction', id: 'c' } })
    codex.tell('item/completed', { turnId: 'c1', item: { type: 'contextCompaction', id: 'c' } })
    codex.tell('turn/completed', { turn: { id: 'c1', status: 'completed', items: [] } })
    await hears('SessionStart', 'TurnStart', 'TurnEnd', 'PreCompact', 'PostCompact', 'TurnEnd')
    await codex.prompt('on')
    await hears('SessionStart', 'TurnStart', 'TurnEnd', 'PreCompact', 'PostCompact', 'TurnEnd', 'TurnStart')
  })

  it('goes with the terminal\'s Codex, and takes the server along', async () => {
    await start()
    const [child] = execFileSync('pgrep', ['-P', String(bridge.pid)], { encoding: 'utf8' }).trim().split('\n').map(Number)
    codex.kill('SIGKILL')
    await vi.waitFor(() => expect(bridge.exitCode).toBe(0), soon)
    expect(alive(child)).toBe(false)
  })
})
