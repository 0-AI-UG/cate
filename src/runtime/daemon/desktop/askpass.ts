// SSH prompts (a password, a passphrase, a one-time code) answered in the
// app: ssh runs `SSH_ASKPASS` for each prompt instead of reading a terminal.
// The helper is this app's Node (Electron as Node) running a tiny script that
// sends the prompt over a socket in a private folder and prints the answer.
// Each machine gets one shared connection (ControlMaster), so a password is
// asked once, not for every command. Not on Windows: its OpenSSH shares no
// connections, so it stays keys and agent only.

import fs from 'node:fs'
import net from 'node:net'
import path from 'node:path'
import { machineLabel, type Machine } from '../contract'

/** What ssh needs to ask through the app. */
export interface SshPrompting {
  /** The environment of an ssh command for `machine`; its prompts belong
   *  to `owner` (one per ssh process). */
  env(machine: Machine, owner: string): NodeJS.ProcessEnv
  /** Withdraws the questions `owner` still waits on: its ssh went away. */
  withdraw(owner: string): void
  /** ssh's ControlPath for shared connections. */
  controlPath: string
}

/** Where a running askpass server listens: enough for another process of the
 *  app to give its ssh commands the same prompts (`askpassPrompting`). */
export interface AskpassPaths {
  node: string
  helper: string
  script: string
  socket: string
  controlPath: string
}

export interface AskpassServer extends SshPrompting {
  readonly paths: AskpassPaths
  close(): Promise<void>
}

/** Prompting through the server at `paths`; `withdraw` reaches the server. */
export function askpassPrompting(paths: AskpassPaths, withdraw: (owner: string) => void): SshPrompting {
  return {
    controlPath: paths.controlPath,
    env: (machine, owner) => ({
      ...process.env,
      SSH_ASKPASS: paths.script,
      // ssh 8.4+; an older one keeps to keys and the agent.
      SSH_ASKPASS_REQUIRE: 'force',
      CATE_ASKPASS_NODE: paths.node,
      CATE_ASKPASS_HELPER: paths.helper,
      CATE_ASKPASS_SOCKET: paths.socket,
      CATE_ASKPASS_MACHINE: machineLabel(machine),
      CATE_ASKPASS_OWNER: owner,
    }),
    withdraw,
  }
}

/** Prints the answer, or exits 1 when the person cancelled. */
const HELPER = `const net = require('net')
const socket = net.connect(process.env.CATE_ASKPASS_SOCKET)
let reply = ''
socket.setEncoding('utf8')
socket.on('data', (chunk) => { reply += chunk })
socket.on('error', () => process.exit(1))
socket.on('end', () => {
  const { answer } = JSON.parse(reply || '{}')
  if (typeof answer !== 'string') process.exit(1)
  process.stdout.write(answer + '\\n')
})
socket.end(JSON.stringify({ prompt: process.argv[2] || '', machine: process.env.CATE_ASKPASS_MACHINE || '', owner: process.env.CATE_ASKPASS_OWNER || '' }))
`

/** Writes the helper and listens; throws when it cannot. */
export function startAskpass(opts: {
  /** A folder only this user can read (the socket and helper live there). */
  dir: string
  /** The Node that runs the helper: Electron's binary as Node. */
  node: string
  /** Asks the person; null when they cancel. `signal` aborts when ssh no
   *  longer waits (its helper went away). */
  ask(request: { machine: string; prompt: string }, signal: AbortSignal): Promise<string | null>
  onError?(error: Error): void
}): AskpassServer {
  fs.mkdirSync(opts.dir, { recursive: true, mode: 0o700 })
  fs.chmodSync(opts.dir, 0o700)
  const helper = path.join(opts.dir, 'askpass.js')
  const script = path.join(opts.dir, 'askpass')
  const socketPath = path.join(opts.dir, `askpass-${process.pid}.sock`)
  fs.writeFileSync(helper, HELPER, { mode: 0o600 })
  fs.writeFileSync(script, '#!/bin/sh\nELECTRON_RUN_AS_NODE=1 exec "$CATE_ASKPASS_NODE" "$CATE_ASKPASS_HELPER" "$@"\n', { mode: 0o700 })
  fs.rmSync(socketPath, { force: true })

  /** The questions each owner waits on. */
  const waiting = new Map<string, Set<AbortController>>()
  // Half-open: the helper ends its side once it has sent the prompt.
  const server = net.createServer({ allowHalfOpen: true }, (socket) => {
    let request = ''
    socket.setEncoding('utf8')
    socket.on('data', (chunk) => { request += chunk })
    socket.on('error', () => {})
    const gone = new AbortController()
    socket.on('close', () => gone.abort())
    socket.on('end', () => {
      let parsed: { prompt?: unknown; machine?: unknown; owner?: unknown }
      try { parsed = JSON.parse(request) as typeof parsed } catch { return void socket.end('{}') }
      const owner = String(parsed.owner ?? '')
      const questions = waiting.get(owner) ?? new Set()
      waiting.set(owner, questions.add(gone))
      gone.signal.addEventListener('abort', () => {
        questions.delete(gone)
        if (questions.size === 0 && waiting.get(owner) === questions) waiting.delete(owner)
      }, { once: true })
      opts.ask({ machine: String(parsed.machine ?? ''), prompt: String(parsed.prompt ?? '') }, gone.signal).then(
        (answer) => socket.end(JSON.stringify({ answer })),
        () => socket.end('{}'),
      )
    })
  })
  server.on('error', (error) => opts.onError?.(error))
  server.listen(socketPath)

  const paths: AskpassPaths = { node: opts.node, helper, script, socket: socketPath, controlPath: path.join(opts.dir, '%C') }
  return {
    ...askpassPrompting(paths, (owner) => {
      for (const question of [...(waiting.get(owner) ?? [])]) question.abort()
    }),
    paths,
    close: () => new Promise<void>((resolve) => server.close(() => resolve())),
  }
}
