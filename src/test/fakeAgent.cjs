/* global process, require, setTimeout, setInterval */
/* eslint-disable @typescript-eslint/no-require-imports */
// A stand-in for the agent CLIs Cate drives (claude, codex, opencode, pi), for
// tests that need a whole agent in a real terminal without a model. It knows
// nothing of Cate: it reads the hook file Cate installed in its checkout and
// reports through it as that CLI does (shell hooks for claude and codex, the
// plugin for opencode, the extension for pi), keeps its conversation where
// that CLI keeps it, and reads a raw, bracketed-paste terminal input.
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
// line to that file in a tool call (claude and codex).
//
// Files in <stateDir> set the scene: `claude-folder-dialog` (claude asks about
// the folder before its first hook), `codex-trusted` (the person approved the
// hooks; without it codex opens its review dialog, where t approves them),
// `codex-app-server-silent` (codex never answers a config read),
// `slow-start` (its input and cursor come 22 seconds after the launch, and
// what is typed before is lost, as in opencode on a busy machine),
// `hold-probes` (`--version` and login checks hang and leave `probe-held`).
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { spawn } = require('node:child_process')

const [agentId, stateDir, ...args] = process.argv.slice(2)
const cwd = process.cwd()
const at = (name) => path.join(stateDir, name)
const log = (event, extra = {}) => fs.appendFileSync(at(`${agentId}.jsonl`), JSON.stringify({ event, ...extra }) + '\n')
const say = (text) => process.stdout.write(`${text}\r\n`)
const readJson = (file) => { try { return JSON.parse(fs.readFileSync(file, 'utf8')) } catch { return null } }
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

/** Codex reads the project's `.codex` from the folder it runs in up to the
 *  project root (the repository's top), and nowhere else. In a linked worktree
 *  that has one it runs the main checkout's instead. */
const CODEX_HOOKS = (() => {
  for (let dir = cwd; ; dir = path.dirname(dir)) {
    const file = path.join(dir, '.codex', 'hooks.json')
    const git = path.join(dir, '.git')
    if (fs.existsSync(file) && fs.existsSync(git) && fs.statSync(git).isFile()) {
      const gitDir = fs.readFileSync(git, 'utf8').replace('gitdir:', '').trim()
      return path.join(path.resolve(gitDir, '..', '..', '..'), '.codex', 'hooks.json')
    }
    if (fs.existsSync(file) || fs.existsSync(git) || dir === path.dirname(dir)) return file
  }
})()
const codexTrusted = () => fs.existsSync(at('codex-trusted'))

// ---- The CLI's other commands -------------------------------------------------

/** `codex app-server`: the config reads Cate makes. */
function codexAppServer() {
  setInterval(() => {}, 1000)
  let buffer = ''
  process.stdin.on('end', () => process.exit(0))
  process.stdin.setEncoding('utf8').on('data', (chunk) => {
    buffer += chunk
    for (let end = buffer.indexOf('\n'); end >= 0; end = buffer.indexOf('\n')) {
      const message = JSON.parse(buffer.slice(0, end))
      buffer = buffer.slice(end + 1)
      if (message.id === undefined || fs.existsSync(at('codex-app-server-silent'))) continue
      let result = {}
      if (message.method === 'hooks/list') {
        const trustStatus = codexTrusted() ? 'trusted' : 'untrusted'
        const hooks = Object.values(readJson(CODEX_HOOKS)?.hooks ?? {}).flat().flatMap((group) => group.hooks)
        result = { data: message.params.cwds.map((dir) => ({ cwd: dir, errors: [], hooks: hooks.map((hook) => (
          { sourcePath: CODEX_HOOKS, handlerType: 'command', command: hook.command, enabled: true, trustStatus })) })) }
      } else if (message.method === 'config/read') {
        result = { config: { approval_policy: 'on-request', approvals_reviewer: 'user' } }
      }
      process.stdout.write(JSON.stringify({ id: message.id, result }) + '\n')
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

/** Runs the shell hooks of `event` in `hooksFile`, hook JSON on stdin, and
 *  answers with the context a prompt hook printed. */
async function shellHooks(hooksFile, event, extra) {
  let context = null
  for (const { command } of (readJson(hooksFile)?.hooks?.[event] ?? []).flatMap((group) => group.hooks)) {
    const stdout = await new Promise((resolve) => {
      const child = spawn(command, { shell: true, stdio: ['pipe', 'pipe', 'ignore'] })
      let out = ''
      child.stdout.on('data', (chunk) => { out += chunk })
      child.on('close', () => resolve(out))
      child.stdin.on('error', () => {})
      child.stdin.end(JSON.stringify({ hook_event_name: event, session_id: sessionId, cwd, ...extra }))
    })
    try { context = JSON.parse(stdout).hookSpecificOutput?.additionalContext ?? context } catch { /* no context */ }
  }
  return context
}

const COMMAND = { command: 'rm -rf build' }

const CLIS = {
  'claude-code': () => {
    const transcript = path.join(os.homedir(), '.claude', 'projects', cwd.replace(/[^a-zA-Z0-9]/g, '-'), `${sessionId}.jsonl`)
    const hook = (event, extra) => shellHooks(path.join(cwd, '.claude', 'settings.local.json'), event, { transcript_path: transcript, ...extra })
    copyFork(path.join(os.homedir(), '.claude', 'projects'), transcript)
    const user = (content) => appendTo(transcript, { type: 'user', sessionId, timestamp: now(), message: { role: 'user', content } })
    return {
      interruptKeys: '\x1b',
      folderDialog: () => fs.existsSync(at('claude-folder-dialog')),
      open: () => hook('SessionStart'),
      async begin(prompt) { user(prompt); return hook('UserPromptSubmit', { prompt }) },
      async ask() {
        await hook('PreToolUse', { tool_name: 'Bash', tool_input: COMMAND })
        await hook('PermissionRequest', { tool_name: 'Bash', tool_input: COMMAND })
        await hook('Notification', { notification_type: 'permission_prompt', message: 'Run rm -rf build' })
      },
      approved: () => hook('PostToolUse', { tool_name: 'Bash', tool_input: COMMAND, tool_use_id: randomUUID() }),
      async tool(input, run) {
        const call = { tool_name: 'Write', tool_input: input, tool_use_id: randomUUID() }
        await hook('PreToolUse', call)
        run()
        await hook('PostToolUse', call)
      },
      async end(answer) {
        appendTo(transcript, { type: 'assistant', sessionId, timestamp: now(), message: { id: randomUUID(), role: 'assistant', content: [{ type: 'text', text: answer }] } })
        await hook('Stop')
      },
      // As Claude Code before 2.1.335: no Interrupt hook, only its transcript.
      interrupted: async () => user([{ type: 'text', text: '[Request interrupted by user]' }]),
    }
  },

  codex: () => {
    const transcript = path.join(os.homedir(), '.codex', 'sessions', '2026', '01', '01', `rollout-2026-01-01T00-00-00-${sessionId}.jsonl`)
    let turn
    const hook = async (event, extra) => codexTrusted()
      ? shellHooks(CODEX_HOOKS, event, { transcript_path: transcript, turn_id: turn, ...extra }) : null
    const ui = (payload) => appendTo(transcript, { timestamp: now(), type: 'event_msg', payload })
    let reported = false
    return {
      interruptKeys: '\x03',
      hookReview: () => fs.existsSync(CODEX_HOOKS) && !codexTrusted(),
      // Codex sends no hook until its first prompt.
      open: async () => {},
      async begin(prompt) {
        turn = randomUUID()
        if (!reported) {
          reported = true
          if (!resumed) appendTo(transcript, { type: 'session_meta', payload: { id: sessionId, cwd, source: 'cli' } })
          await hook('SessionStart')
        }
        ui({ type: 'user_message', message: prompt })
        return hook('UserPromptSubmit', { prompt })
      },
      ask: () => hook('PermissionRequest', { tool_name: 'shell', tool_input: COMMAND }),
      async approved() {
        await hook('PreToolUse', { tool_name: 'shell', tool_input: COMMAND })
        await hook('PostToolUse', { tool_name: 'shell', tool_input: COMMAND, tool_use_id: randomUUID() })
      },
      async tool(input, run) {
        const call = { tool_name: 'shell', tool_input: input, tool_use_id: randomUUID() }
        await hook('PreToolUse', call)
        run()
        await hook('PostToolUse', call)
      },
      async end(answer) { ui({ type: 'agent_message', message: answer }); await hook('Stop') },
      interrupted: () => hook('Interrupt'),
    }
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
    return {
      interruptKeys: '\x1b\x1b',
      worksIn: resumed && db.prepare('SELECT directory FROM session WHERE id = ?').get(resumed)?.directory,
      async open() {
        const source = path.join(cwd, '.opencode', 'plugin', 'cate-hook.js')
        if (fs.existsSync(source)) plugin = await (await importCopy(source)).CateHookBridge()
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
      ask: () => emit('permission.asked', { permission: 'bash', metadata: COMMAND }),
      async approved() {
        await emit('permission.replied', {})
        await emit('message.part.updated', { part: { type: 'tool', tool: 'bash', callID: randomUUID(), state: { status: 'completed', input: COMMAND } } })
      },
      async end(answer) { message('assistant', answer); await status('idle') },
      interrupted: () => status('idle'),
    }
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
    const ctx = { cwd, isIdle: () => !busy, sessionManager: { getSessionId: () => sessionId, getSessionFile: () => transcript, getLeafId: () => leaf } }
    const emit = (type, extra = {}) => handlers.get(type)?.({ type, ...extra }, ctx)
    return {
      interruptKeys: '\x1b',
      async open() {
        const source = path.join(cwd, '.pi', 'extensions', 'cate-hook.ts')
        if (fs.existsSync(source)) (await importCopy(source)).default({ on: (type, handler) => handlers.set(type, handler) })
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

  const finish = (code) => { log('exit'); process.exit(code) }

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
    else await cli.end(`Did: ${prompt}`)
    busy = ending = false
    if (prompt.includes('[exit]')) finish(0)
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
    if (ending) { queued = prompt; return }
    if (busy) { log('busy-input', { text: prompt }); return }
    if (prompt) void turn(prompt)
  }

  process.stdin.setRawMode(true)
  process.stdin.setEncoding('utf8')
  let reading = !fs.existsSync(at('slow-start'))
  if (reading) process.stdout.write('\x1b[?2004h')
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
    if (chunk === '\x03') { finish(130); return }
    if (chunk === 't' && dialog?.trust) { const { trust } = dialog; dialog = null; trust(); return }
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
    say('Do you trust the files in this folder? (Enter to proceed)')
    await new Promise((resolve) => { dialog = resolve })
  }
  if (cli.hookReview?.()) {
    say('Hooks need review: t trusts them, Enter continues without them')
    await new Promise((resolve) => {
      dialog = () => resolve()
      dialog.trust = () => { fs.writeFileSync(at('codex-trusted'), ''); resolve() }
    })
  }
  // It reads no input until its start screen is drawn, as a CLI busy starting.
  process.stdin.pause()
  await cli.open()
  await pause(50)
  say(`FAKE_AGENT_READY ${agentId}`)
  say('> ')
  await pause(50)
  process.stdin.resume()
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
else if (agentId === 'codex' && args[0] === 'app-server') codexAppServer()
else if (agentId === 'codex' && args[0] === 'login') say('Logged in using ChatGPT')
else if (agentId === 'opencode' && ['export', 'import'].includes(args[0])) openCodeTransfer(args[0], args[1])
else if (args[0] === 'auth') say(agentId === 'opencode' ? '1 credentials' : JSON.stringify({ loggedIn: true }))
else void interactive()
