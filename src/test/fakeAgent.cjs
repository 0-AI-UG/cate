/* global process, require, setTimeout, AbortController, Buffer, WebSocket */
/* eslint-disable @typescript-eslint/no-require-imports */
// A stand-in for the agent CLIs Cate drives (claude, codex, opencode, pi), for
// tests that need a whole agent in a real terminal without a model. It knows
// nothing of Cate: it loads what Cate installed for it and reports and takes
// commands through that as the CLI does (the module for claude, a server of
// its own for codex, the plugin for opencode, the extension for pi), keeps its conversation
// where that CLI keeps it, and reads a raw, bracketed-paste terminal input.
//
//   node fakeAgent.cjs <agentId> <stateDir> [the CLI's own arguments]
//
// What happened goes to <stateDir>/<agentId>.jsonl: `launch`, `prompt` (a turn
// started), `busy-input` (Enter during a turn), `dialog-input` (Enter that
// answered a dialog instead of sending a prompt), `interrupt`, `exit`.
//
// A prompt may say how its turn goes: [hold] works until <stateDir>/release
// exists or it is interrupted, [approve] asks for permission, [dialog] opens a
// dialog once the turn is over, [exit] ends the CLI, [write <file>] writes a
// line to that file in a tool call (claude and codex), [silent] ends with no
// word through what Cate installed: the CLI only declares it (OSC 7501).
//
// Files in <stateDir> set the scene: `claude-folder-dialog` (claude asks about
// the folder before its first hook),
// `slow-start` (its input and cursor come 22 seconds after the launch, and
// what is typed before is lost, as in opencode on a busy machine),
// `hold-probes` (`--version` and login checks hang and leave `probe-held`).
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { randomUUID } = require('node:crypto')

const [agentId, stateDir, ...args] = process.argv.slice(2)
/** The server Cate's launcher gives codex. */
const remote = args[0] === '--remote' ? args.splice(0, 4)[1] : undefined
/** What Cate's launcher gives pi. */
const extension = args[0] === '--extension' ? args.splice(0, 2)[1] : undefined
const cwd = process.cwd()
const at = (name) => path.join(stateDir, name)
const log = (event, extra = {}) => fs.appendFileSync(at(`${agentId}.jsonl`), JSON.stringify({ event, ...extra }) + '\n')
const say = (text) => process.stdout.write(`${text}\r\n`)
const readJson = (file) => { try { return JSON.parse(fs.readFileSync(file, 'utf8')) } catch { return null } }
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

// ---- The CLI's other commands -------------------------------------------------

/** `codex app-server --listen`: what the codex in the terminal does, told to
 *  Cate's client, and what that one wants. The turns run in the terminal's. */
function codexServer() {
  const { createHash } = require('node:crypto')
  const expected = args[args.indexOf('--ws-token-sha256') + 1]
  const clients = new Set()
  let tui, thread, turn, quick, before, saved = false, context = null, lastId = 0
  const send = (client, message) => {
    const body = Buffer.from(JSON.stringify(message))
    const head = body.length < 126 ? Buffer.from([0x81, body.length]) : Buffer.from([0x81, 126, body.length >> 8, body.length & 255])
    client.write(Buffer.concat([head, body]))
  }
  const tell = (method, params) => { for (const client of clients) if (client !== tui) send(client, { method, params }) }
  const heard = (client, { id, method, params, result }) => {
    const reply = (value) => send(client, { id, result: value })
    if (method === undefined) { if (result) send(tui, { method: 'fake/answered', params: result }); return }
    switch (method) {
      case 'thread/start': tui = client; thread = params.fake; reply({ thread }); tell('thread/started', { thread }); return
      case 'thread/resume':
        if (params.fake) { tui = client; thread = params.fake; saved = true; before = { id: 'before', status: 'completed', items: [] } }
        // One without a prompt yet cannot be joined.
        if (!saved) send(client, { id, error: { message: 'no rollout found' } })
        else {
          // What follows the answer comes with it, in one piece.
          client.cork()
          reply({ thread: { ...thread, turns: turn ? [{ id: turn, status: 'inProgress', items: quick ? [quick] : [] }] : before ? [before] : [] } })
          if (turn && quick) {
            tell('item/completed', { threadId: thread.id, turnId: turn, item: { ...quick, status: 'completed' } })
            tell('turn/completed', { threadId: thread.id, turn: { id: turn, status: 'completed', items: [] } })
            turn = quick = undefined
          }
          client.uncork()
        }
        return
      // The next turn is over as soon as Cate's client joins it, or before.
      case 'fake/quick': quick = params.over ? params : params.item; return
      case 'thread/inject_items': context = params.items[0].content[0].text; reply({}); return
      case 'turn/start':
        if (client !== tui) { send(tui, { method: 'fake/take', params: { text: params.input[0].text, collaborationMode: params.collaborationMode } }); reply({}); return }
        turn = randomUUID(); saved = true
        reply({ turn, context })
        context = null
        // Over before Cate's client asks to join.
        if (quick?.over) { before = { id: turn, status: 'completed', items: [{ ...quick.item, status: 'completed' }] }; turn = quick = undefined }
        tell('thread/status/changed', { threadId: thread.id, status: { type: 'active' } })
        if (turn) tell('turn/started', { threadId: thread.id, turn: { id: turn, status: 'inProgress', items: [] } })
        return
      case 'turn/steer': send(tui, { method: 'fake/steer', params: { text: params.input[0].text, turn: params.expectedTurnId } }); reply({}); return
      case 'turn/interrupt': send(tui, { method: 'fake/stop' }); reply({}); return
      case 'fake/tell':
        if (params.asks) for (const other of clients) { if (other !== tui) send(other, { id: ++lastId, method: params.method, params: { threadId: thread.id, turnId: turn, ...params.params } }) }
        else tell(params.method, { threadId: thread.id, turnId: turn, ...(params.method === 'serverRequest/resolved' ? { requestId: lastId } : {}), ...params.params })
        if (params.method === 'turn/completed') turn = undefined
        return
      default: if (id !== undefined) reply({})
    }
  }
  const server = require('node:http').createServer()
  server.on('upgrade', (request, socket) => {
    const token = (request.headers.authorization ?? '').replace('Bearer ', '')
    if (createHash('sha256').update(token).digest('hex') !== expected) { socket.end('HTTP/1.1 401 Unauthorized\r\n\r\n'); return }
    const accept = createHash('sha1').update(request.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`)
    clients.add(socket)
    let bytes = Buffer.alloc(0)
    socket.on('error', () => {})
    socket.on('close', () => { clients.delete(socket) })
    socket.on('data', (chunk) => {
      bytes = Buffer.concat([bytes, chunk])
      while (bytes.length >= 6) {
        const short = bytes[1] & 127, mask = short === 126 ? 4 : short === 127 ? 10 : 2
        if (bytes.length < mask + 4) return
        const size = short === 126 ? bytes.readUInt16BE(2) : short === 127 ? Number(bytes.readBigUInt64BE(2)) : short
        if (bytes.length < mask + 4 + size) return
        const text = Buffer.from(bytes.subarray(mask + 4, mask + 4 + size)).map((byte, at) => byte ^ bytes[mask + (at & 3)])
        if ((bytes[0] & 15) === 1) heard(socket, JSON.parse(text.toString()))
        if ((bytes[0] & 15) === 8) socket.end()
        bytes = bytes.subarray(mask + 4 + size)
      }
    })
  })
  server.listen(0, '127.0.0.1', () => { process.stderr.write(`listening on: ws://127.0.0.1:${server.address().port}\n`) })
}

/** `codex app-server` without a port: Cate asks it for the account's limits. */
function codexAppServer() {
  process.stdin.on('end', () => process.exit(0))
  let buffer = ''
  process.stdin.setEncoding('utf8').on('data', (chunk) => {
    buffer += chunk
    for (let end = buffer.indexOf('\n'); end >= 0; end = buffer.indexOf('\n')) {
      const { id } = JSON.parse(buffer.slice(0, end))
      buffer = buffer.slice(end + 1)
      if (id !== undefined) process.stdout.write(JSON.stringify({ id, result: {} }) + '\n')
    }
  })
}

// ---- Hooks and the session store, per CLI -------------------------------------

/** `--resume <id>`, `resume <id>`, `--session <id>`, `--fork <id>`. A fork
 *  (also `--fork-session`) goes on under an id of its own. */
const resumed = ['--resume', 'resume', '--session', '--fork'].includes(args[0]) ? args[1] : undefined
const forked = args[0] === '--fork' || args.includes('--fork-session') ? resumed : undefined
const sessionId = forked || !resumed ? randomUUID() : resumed
/** Copies the forked session's transcript, wherever under `root` it is. */
const copyFork = (root, transcript) => {
  if (!forked) return
  const source = fs.readdirSync(root, { recursive: true }).find((file) => file.endsWith(`${forked}.jsonl`))
  if (!source) { say(`No conversation found with session ID: ${forked}`); process.exit(1) }
  fs.mkdirSync(path.dirname(transcript), { recursive: true })
  fs.writeFileSync(transcript, fs.readFileSync(path.join(root, source), 'utf8').replaceAll(forked, sessionId))
}
/** OpenCode's sessions; one works in the directory its row names. */
const openCodeDb = () => {
  const { DatabaseSync } = require('node:sqlite')
  const file = path.join(os.homedir(), '.local', 'share', 'opencode', 'opencode.db')
  fs.mkdirSync(path.dirname(file), { recursive: true })
  const db = new DatabaseSync(file)
  db.exec(`PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;
    CREATE TABLE IF NOT EXISTS session (id TEXT PRIMARY KEY, title TEXT, directory TEXT);
    CREATE TABLE IF NOT EXISTS message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
    CREATE TABLE IF NOT EXISTS part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, data TEXT);`)
  return db
}
const now = () => new Date().toISOString()
const appendTo = (file, record) => {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.appendFileSync(file, JSON.stringify(record) + '\n')
}

const REMOTE_TOKEN = 'CATE_CODEX_REMOTE_TOKEN'
const COMMAND = { command: 'rm -rf build' }

const CLIS = {
  'claude-code': () => {
    const transcript = path.join(os.homedir(), '.claude', 'projects', cwd.replace(/[^a-zA-Z0-9]/g, '-'), `${sessionId}.jsonl`)
    copyFork(path.join(os.homedir(), '.claude', 'projects'), transcript)
    const user = (content) => appendTo(transcript, { type: 'user', sessionId, timestamp: now(), message: { role: 'user', content } })
    let engine, turnId, call
    const state = (status, waitingFor) => engine.fire('session.state', { status, waitingFor })
    const ends = async (reason) => {
      await engine.fire('turn.complete', { turnId, reason })
      await state('idle')
    }
    /** Calls a tool, which asks the person first when `asks`; `said` takes their answer. */
    const calls = async (tool, input, run, asks) => {
      const id = randomUUID(), refused = new AbortController()
      call = { refuse: () => refused.abort() }
      const done = engine.fire('tool.call', { tool, tool_use_id: id, ...input }, async () => {
        await engine.fire('tool.check', { tool, tool_use_id: id }, async () => ({ decision: asks ? 'ask' : 'allow' }))
        if (asks) {
          const dialog = new Promise((resolve) => { call.allow = () => resolve('allow') })
          const hook = engine.fire('classic.PermissionRequest', { hook_event_name: 'PermissionRequest', tool_name: tool, tool_input: input }, async () => undefined, refused.signal)
          await state('waiting', 'permission prompt')
          call.shown()
          // Cate's answer, or the person's.
          void hook.then((said) => { if (said?.decision) cli.answered(said.decision.behavior === 'allow') })
          await dialog
          await state('busy')
        }
        await engine.fire('tool.run', { tool, tool_use_id: id })
        run()
        return { result: {} }
      }, refused.signal)
      call.done = done
      if (asks) await new Promise((resolve) => { call.shown = resolve })
      else await done
    }
    const cli = {
      interruptKeys: '\x1b',
      folderDialog: () => fs.existsSync(at('claude-folder-dialog')),
      async open() {
        engine = await require('./claudeEngine.cjs').createClaudeEngine({ env: process.env, transcriptPath: transcript, cwd, abort: () => cli.stop() })
        await engine.fire('session.start', { cwd, isInteractive: true })
        await state('idle')
      },
      async begin(prompt) {
        user(prompt)
        const said = await engine.fire('prompt.submit', { text: prompt, wait: false, origin: { kind: 'composer' } }, async (e) => e)
        turnId = randomUUID()
        await state('busy')
        await engine.fire('turn.start', { turnId, text: prompt })
        return said?.context?.join('\n') ?? null
      },
      ask: () => calls('Bash', COMMAND, () => {}, true),
      async approved() { call.allow(); await call.done },
      tool: (input, run) => calls('Write', input, run),
      async end(answer) {
        appendTo(transcript, { type: 'assistant', sessionId, timestamp: now(), message: { id: randomUUID(), role: 'assistant', content: [{ type: 'text', text: answer }] } })
        await engine.fire('classic.Stop', { background_tasks: [] })
        await ends('answer')
      },
      async interrupted() {
        call?.refuse()
        user([{ type: 'text', text: '[Request interrupted by user]' }])
        await ends('aborted')
      },
      exits: () => engine.fire('session.end', { reason: 'prompt_input_exit', sessionId }),
    }
    return cli
  },

  codex: () => {
    const transcript = path.join(os.homedir(), '.codex', 'sessions', '2026', '01', '01', `rollout-2026-01-01T00-00-00-${sessionId}.jsonl`)
    const ui = (payload) => appendTo(transcript, { timestamp: now(), type: 'event_msg', payload })
    const thread = { id: sessionId, path: transcript, cwd, ephemeral: false, parentThreadId: null }
    let socket, turn, started = !!resumed, item
    const calls = new Map()
    const send = (message) => socket?.send(JSON.stringify(message))
    const call = (method, params) => new Promise((resolve) => { const id = calls.size + 1; calls.set(id, resolve); send({ id, method, params }) })
    const tell = (method, params, asks) => send({ method: 'fake/tell', params: { method, params, asks } })
    const command = (input, status) => ({ type: 'commandExecution', id: item, command: input.command ?? JSON.stringify(input), status, aggregatedOutput: '', exitCode: status === 'completed' ? 0 : null })
    const cli = {
      interruptKeys: '\x03',
      async open() {
        if (!remote) return
        socket = new WebSocket(remote, { headers: { authorization: `Bearer ${process.env[REMOTE_TOKEN]}` } })
        await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject })
        socket.onmessage = ({ data }) => {
          const { id, method, params, result } = JSON.parse(data)
          if (method === undefined) calls.get(id)?.(result)
          else if (method === 'fake/take') cli.take(params.text)
          else if (method === 'fake/stop') cli.stop()
          else if (method === 'fake/answered') cli.answered(params.decision === 'accept')
        }
        await call('initialize', {})
        await call(resumed ? 'thread/resume' : 'thread/start', { fake: thread })
      },
      async begin(prompt) {
        if (!started) { started = true; appendTo(transcript, { type: 'session_meta', payload: { id: sessionId, cwd, source: 'cli' } }) }
        const said = socket && await call('turn/start', { threadId: sessionId, input: [{ type: 'text', text: prompt }] })
        turn = said?.turn
        ui({ type: 'user_message', message: prompt })
        return said?.context ?? null
      },
      async ask() {
        item = randomUUID()
        tell('item/started', { item: command(COMMAND, 'inProgress') })
        tell('item/commandExecution/requestApproval', { itemId: item, command: COMMAND.command }, true)
      },
      async approved() {
        tell('serverRequest/resolved', {})
        tell('item/completed', { item: command(COMMAND, 'completed') })
      },
      async tool(input, run) {
        item = randomUUID()
        tell('item/started', { item: command(input, 'inProgress'), startedAtMs: Date.now() })
        run()
        tell('item/completed', { item: command(input, 'completed') })
      },
      async end(answer) {
        ui({ type: 'agent_message', message: answer })
        tell('turn/completed', { turn: { id: turn, status: 'completed', items: [] } })
      },
      async interrupted() {
        tell('serverRequest/resolved', {})
        tell('turn/completed', { turn: { id: turn, status: 'interrupted', items: [] } })
      },
    }
    return cli
  },

  opencode: () => {
    const db = openCodeDb()
    let rows = db.prepare('SELECT count(*) AS n FROM message').get().n
    const message = (role, text) => {
      const id = `msg_${String(++rows).padStart(6, '0')}_${sessionId}`
      db.prepare('INSERT INTO message VALUES (?, ?, ?, ?)').run(id, sessionId, Date.now(), JSON.stringify({ role }))
      db.prepare('INSERT INTO part VALUES (?, ?, ?, ?)').run(`prt_${id}`, id, sessionId, JSON.stringify({ type: 'text', text }))
    }
    let plugin = {}
    let created = !!resumed
    const emit = (type, properties) => plugin.event?.({ event: { type, properties: { sessionID: sessionId, ...properties } } })
    const status = (type) => emit('session.status', { status: { type } })
    /** Its server, as a plugin reaches it. */
    const client = {
      session: {
        messages: async () => ({ data: [] }),
        promptAsync: async ({ body }) => { cli.take(body.parts.map(({ text }) => text).join('')) },
        abort: async () => { cli.stop() },
      },
      postSessionIdPermissionsPermissionId: async ({ body }) => { cli.answered(body.response !== 'reject') },
    }
    const cli = {
      interruptKeys: '\x1b\x1b',
      worksIn: resumed && db.prepare('SELECT directory FROM session WHERE id = ?').get(resumed)?.directory,
      async open() {
        for (const url of JSON.parse(process.env.OPENCODE_CONFIG_CONTENT ?? '{}').plugin ?? []) plugin = await (await importCopy(require('node:url').fileURLToPath(url))).CateHookBridge({ client })
      },
      async begin(prompt) {
        if (!created) {
          created = true
          db.prepare('INSERT INTO session VALUES (?, ?, ?)').run(sessionId, prompt, cwd)
          await emit('session.created', { info: { id: sessionId, directory: cwd } })
        }
        message('user', prompt)
        await status('busy')
        const output = { system: [] }
        await plugin['experimental.chat.system.transform']?.({ sessionID: sessionId }, output)
        return output.system[0] ?? null
      },
      ask: () => emit('permission.asked', { id: 'per_1', permission: 'bash', metadata: COMMAND }),
      async approved() {
        await emit('permission.replied', { requestID: 'per_1' })
        await emit('message.part.updated', { part: { type: 'tool', tool: 'bash', callID: randomUUID(), state: { status: 'completed', input: COMMAND } } })
      },
      async end(answer) { message('assistant', answer); await status('idle') },
      interrupted: () => status('idle'),
    }
    return cli
  },

  pi: () => {
    const transcript = path.join(os.homedir(), '.pi', 'agent', 'sessions', cwd.replace(/[^a-zA-Z0-9]/g, '-'), `2026_${sessionId}.jsonl`)
    copyFork(path.join(os.homedir(), '.pi', 'agent', 'sessions'), transcript)
    const handlers = new Map()
    // A resumed session goes on from its last message.
    let leaf = resumed && fs.existsSync(transcript)
      ? JSON.parse(fs.readFileSync(transcript, 'utf8').trim().split('\n').at(-1)).id : null
    const message = (role, text) => {
      const id = randomUUID()
      appendTo(transcript, { type: 'message', id, parentId: leaf, timestamp: now(), message: { role, content: [{ type: 'text', text }] } })
      leaf = id
    }
    const ctx = { cwd, hasUI: true, ui: { select: async () => undefined, confirm: async () => false }, abort: () => cli.stop(), isIdle: () => !busy, sessionManager: { getSessionId: () => sessionId, getSessionFile: () => transcript, getLeafId: () => leaf } }
    const emit = (type, extra = {}) => handlers.get(type)?.({ type, ...extra }, ctx)
    const cli = {
      interruptKeys: '\x1b',
      async open() {
        if (extension) (await importCopy(extension)).default({ on: (type, handler) => handlers.set(type, handler), sendUserMessage: (text) => cli.take(text) })
        if (!resumed) appendTo(transcript, { type: 'session', id: sessionId, cwd, timestamp: now() })
        await emit('session_start')
      },
      async begin(prompt) {
        const injected = await emit('before_agent_start')
        message('user', prompt)
        return injected?.message?.content ?? null
      },
      ask: () => emit('ui_prompt_start', { title: 'Run rm -rf build' }),
      approved: () => emit('ui_prompt_end'),
      async end(answer) { message('assistant', answer); await emit('agent_settled', { aborted: false }) },
      interrupted: () => emit('agent_settled', { aborted: true }),
    }
    return cli
  },
}

/** Imports an ES module whatever its extension and package say. */
async function importCopy(source) {
  const copy = path.join(fs.mkdtempSync(path.join(stateDir, 'module-')), 'hook.mjs')
  fs.copyFileSync(source, copy)
  return import(`file://${copy}`)
}

// ---- The interactive session ----------------------------------------------------

let busy = false

async function interactive() {
  const cli = CLIS[agentId]()
  log('launch', { argv: args, cwd, worksIn: cli.worksIn || cwd, pid: process.pid, sessionId })
  let input = ''
  /** An open dialog: what Enter does. Typed text goes nowhere. */
  let dialog = null
  let approve = null
  let interrupt = null
  let ending = false
  let queued = ''

  const finish = async (code) => { log('exit'); await cli.exits?.(); process.exit(code) }
  // What comes through Cate's code in the CLI, as if the person did it.
  cli.take = (prompt) => {
    if (ending) queued = prompt
    else if (busy) log('busy-input', { text: prompt })
    else void turn(prompt)
  }
  cli.stop = () => interrupt?.()
  cli.answered = (allowed) => { if (allowed) approve?.(); else interrupt?.() }

  const turn = async (prompt) => {
    busy = true
    log('prompt', { text: prompt, context: await cli.begin(prompt) })
    say('* Working')
    const stopped = new Promise((resolve) => { interrupt = () => resolve(true) })
    let aborted = false
    const file = /\[write ([^\]]+)\]/.exec(prompt)?.[1]
    if (file) await cli.tool({ file_path: path.join(cwd, file) }, () => fs.writeFileSync(path.join(cwd, file), `by ${agentId}\n`))
    if (prompt.includes('[approve]')) {
      await cli.ask()
      say('Allow rm -rf build? (Enter)')
      aborted = await Promise.race([stopped, new Promise((resolve) => { approve = () => resolve(false) })])
      approve = null
      if (!aborted) await cli.approved()
    }
    if (prompt.includes('[hold]')) {
      aborted = await Promise.race([stopped, (async () => {
        while (!fs.existsSync(at('release'))) await pause(50)
        return false
      })()])
    } else await pause(150)
    interrupt = null
    ending = true
    if (aborted) { log('interrupt'); await cli.interrupted() }
    else if (prompt.includes('[silent]')) process.stdout.write(`\x1b]7501;state=working:app=${agentId}\x1b\\\x1b]7501;state=done:app=${agentId}\x1b\\`)
    else await cli.end(`Did: ${prompt}`)
    busy = ending = false
    if (prompt.includes('[exit]')) await finish(0)
    if (prompt.includes('[dialog]')) {
      say('Rate this session (Enter to dismiss)')
      dialog = () => {}
    }
    say('> ')
    if (queued) { const next = queued; queued = ''; void turn(next) }
  }

  const enter = () => {
    if (approve) { approve(); return }
    if (dialog) {
      const answered = dialog
      dialog = null
      log('dialog-input', { text: input })
      input = ''
      answered()
      return
    }
    const prompt = input.trim()
    input = ''
    // The turn is over and its last hooks run: the CLIs keep it for after.
    if (prompt) cli.take(prompt)
  }

  process.stdin.setRawMode(true)
  process.stdin.setEncoding('utf8')
  let reading = !fs.existsSync(at('slow-start'))
  let escapes = ''
  let pasting = false
  process.stdin.on('data', (chunk) => {
    if (!reading) return
    if (interrupt && [...chunk].every((key) => key === '\x1b' || key === '\x03')) {
      escapes += chunk
      if (escapes.endsWith(cli.interruptKeys)) { escapes = ''; interrupt() }
      return
    }
    escapes = ''
    if (chunk === '\x03') { void finish(130); return }
    // An Enter read together with a paste is part of it, as the CLIs take it.
    const pasted = pasting || chunk.includes('\x1b[200~')
    pasting = pasted && !chunk.includes('\x1b[201~')
    const text = chunk.replaceAll('\x1b[200~', '').replaceAll('\x1b[201~', '')
    if (pasted) input += text.replaceAll('\r', '\n').replace(/\n$/, '')
    else for (const part of text.split(/([\r\n])/)) {
      if (part === '\r' || part === '\n') enter()
      else input += part
    }
    if (input) process.stdout.write(`\r> ${input.split('\n')[0]}`)
  })
  process.on('SIGHUP', () => process.exit(0))
  if (!reading) {
    // As OpenCode starts: nothing drawn at first, the shell's cursor still
    // shown, then its screen with the cursor hidden. Input is lost in both.
    // Each outlasts two of Cate's looks at the terminal, 5 seconds apart.
    await pause(11_000)
    process.stdout.write('\x1b[?2004h\x1b[?25l')
    await pause(11_000)
    reading = true
    process.stdout.write('\x1b[?25h')
  }

  if (cli.folderDialog?.()) {
    process.stdout.write('\x1b[?2004h')
    say('Do you trust the files in this folder? (Enter to proceed)')
    await new Promise((resolve) => { dialog = resolve })
  }
  // It reads no input until its start screen is drawn, as a CLI busy starting.
  process.stdin.pause()
  await cli.open()
  await pause(50)
  say(`FAKE_AGENT_READY ${agentId}`)
  say('> ')
  await pause(50)
  process.stdin.resume()
  // Cate types once pastes are taken: said only when it reads.
  process.stdout.write('\x1b[?2004h')
}

/** `opencode export <id>` and `import <file>`, which moves the session to the
 *  directory it runs in. */
function openCodeTransfer(command, value) {
  const db = openCodeDb()
  if (command === 'export') {
    const row = db.prepare('SELECT * FROM session WHERE id = ?').get(value)
    if (!row) { process.stderr.write(`Session not found: ${value}\n`); process.exit(1) }
    process.stdout.write(JSON.stringify({ info: row }))
  } else db.prepare('UPDATE session SET directory = ? WHERE id = ?').run(cwd, readJson(value).info.id)
}

const probe = args.includes('--version') || args[0] === 'login' || args[0] === 'auth'
if (probe && fs.existsSync(at('hold-probes'))) {
  fs.writeFileSync(at('probe-held'), '')
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20_000)
}
if (args.includes('--version')) say('9.9.9')
else if (agentId === 'codex' && args[0] === 'app-server' && args.includes('--listen')) codexServer()
else if (agentId === 'codex' && args[0] === 'app-server') codexAppServer()
else if (agentId === 'codex' && args[0] === 'login') say('Logged in using ChatGPT')
else if (agentId === 'opencode' && ['export', 'import'].includes(args[0])) openCodeTransfer(args[0], args[1])
else if (args[0] === 'auth') say(agentId === 'opencode' ? '1 credentials' : JSON.stringify({ loggedIn: true }))
else void interactive()
