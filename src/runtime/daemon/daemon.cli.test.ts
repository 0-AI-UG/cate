// The `cate` CLI end to end, apart from `cate agent` (daemon.agents.test.ts)
// and pages (e2e/cate-cli*.spec.ts, which need a window): the built CLI, run as
// a terminal runs it, against a daemon with every module and real shells.

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'
import { installLogSink } from '@kernel/log/contract'
import { createCapabilityProxy } from '@kernel/rpc/client'
import { settingsCapability } from '@kernel/settings/contract'
import { sessionCapability } from '@panels/framework/contract'
import { BRIDGE_READY, RUNTIME_VERSION } from '@runtime/daemon/contract'
import { pairWithRuntime } from '@runtime/pairing/client'
import { decodePairingUri, pairingCapability } from '@runtime/pairing/contract'
import { generateKeyPair } from '@runtime/security/contract'
import { dialSameNetwork } from '@runtime/transports/client'
import { nodeWebSocketFactory } from '@runtime/transports/node'
import { presenceCapability } from '@workspace/document/contract'
import { notificationsCapability, type NotificationEvent } from '@workspace/notifications/contract'
import { buildCliInstall, runCate, startCliDaemon, until, type CliDaemon, type CliResult } from '../../test/cliDaemon'
import { connectSocket } from '../../cli/socketPort'
import { envOutsideCate } from '../../test/outsideCate'

interface Row { panelId: string; type: string; title: string; focused: boolean; filePath?: string; url?: string }

let install: string
let tmp: string
let root: string
let workspace: CliDaemon
/** The environment of the terminal the commands run in. */
let caller: NodeJS.ProcessEnv
const saved = { HOME: process.env.HOME, SHELL: process.env.SHELL }

const cate = (...args: string[]) => runCate(caller, root, args)

async function okIn(env: NodeJS.ProcessEnv, cwd: string, ...args: string[]): Promise<string> {
  const { code, out, err } = await runCate(env, cwd, args)
  expect(code, `cate ${args.join(' ')}: ${err || out}`).toBe(0)
  return out
}
const ok = (...args: string[]) => okIn(caller, root, ...args)
const json = async <T>(...args: string[]): Promise<T> => JSON.parse(await ok('--json', ...args)) as T
const panels = () => json<Row[]>('panel', 'list')
const panelIds = async () => (await panels()).map((row) => row.panelId).sort()
/** Creates a panel and resolves with its full id. */
const create = async (...args: string[]) => (await json<{ panelId: string }>('panel', 'create', ...args)).panelId
const short = (id: string) => id.slice(0, 8)
const failed = (message: string): CliResult => ({ code: 1, out: '', err: expect.stringContaining(message) as unknown as string })

const file = (name: string) => path.join(root, name)
const contents = (name: string) => fs.existsSync(file(name)) ? fs.readFileSync(file(name), 'utf8') : null
const setSetting = (key: string, value: boolean) => workspace.machine.cap(settingsCapability).set({ key, value })
/** The person types into an editor without saving. */
const edit = (panelId: string, text: string) =>
  createCapabilityProxy(workspace.client, sessionCapability).op({ panelId, op: { kind: 'setText', text } })

/** Types a command line into a terminal and presses Enter, as an agent does. */
async function enter(panelId: string, line: string): Promise<void> {
  await ok('terminal', 'type', '--panel', panelId, '--', line)
  await ok('terminal', 'press', 'enter', '--panel', panelId)
}

const SERVER = `const server = require('node:http').createServer((_, res) => res.end('up'))
server.listen(0, '127.0.0.1', () => console.log('listening on ' + server.address().port))
`
const answers = (port: string) => fetch(`http://127.0.0.1:${port}`).then((res) => res.text()).then((text) => text === 'up', () => false)

/** Starts the dev server in a terminal; resolves with the port its output names. */
async function devServer(panelId: string): Promise<string> {
  fs.writeFileSync(file('server.cjs'), SERVER)
  await enter(panelId, `"${process.execPath}" server.cjs`)
  let port: string | undefined
  await until(async () => (port = /listening on (\d+)/.exec(await ok('terminal', 'read', '--panel', panelId))?.[1]), 'the server')
  expect(await answers(port!)).toBe(true)
  return port!
}

describe.skipIf(process.platform === 'win32')('cate CLI', () => {
  beforeAll(async () => { install = await buildCliInstall() })
  afterAll(() => fs.rmSync(install, { recursive: true, force: true }))

  beforeEach(async () => {
    installLogSink(() => {})
    // Short paths: a Unix socket path must fit in ~104 bytes.
    tmp = fs.realpathSync(fs.mkdtempSync('/tmp/cate-c-'))
    root = path.join(tmp, 'w')
    process.env.HOME = path.join(tmp, 'h')
    process.env.SHELL = '/bin/sh'
    fs.mkdirSync(process.env.HOME)
    fs.mkdirSync(root)
    workspace = await startCliDaemon({ root, install })
    caller = await workspace.shell('caller')
  })

  afterEach(async () => {
    workspace.client.close()
    await workspace.daemon.stop({ kind: 'signal' })
    process.env.HOME = saved.HOME
    process.env.SHELL = saved.SHELL
    installLogSink(null)
    // Async rm retries ENOTEMPTY (a late write); rmSync ignores maxRetries on Node 22.
    await fs.promises.rm(tmp, { recursive: true, force: true, maxRetries: 10 })
  })

  describe('cate notify', () => {
    it('reaches a connected client, from the calling panel, only while the person allows it', async () => {
      const heard: NotificationEvent[] = []
      createCapabilityProxy(workspace.client, notificationsCapability).events().onEvent((event) => { heard.push(event) })

      expect(await cate('notify', 'Too early')).toEqual(failed('notify-disabled: turn on “Agents can send notifications” in Cate Settings → Agents'))

      await setSetting('cliNotifyEnabled', true)
      await ok('panel', 'title', 'Release')
      await ok('notify', 'The build', 'failed')
      await ok('notify', '--title', 'Again', 'The build failed')
      await until(() => heard.length === 2, 'both messages')
      const caller = (await panels()).find((panel) => panel.title === 'Release')!.panelId
      expect(heard).toEqual([
        { kind: 'message.sent', id: expect.any(String), panelId: caller, title: 'Release', body: 'The build failed' },
        { kind: 'message.sent', id: expect.any(String), panelId: caller, title: 'Again', body: 'The build failed' },
      ])
      expect(new Set(heard.map((event) => event.kind === 'message.sent' && event.id)).size).toBe(2)
      expect((await cate('notify')).code).toBe(2)
    }, 60_000)
  })

  describe('choosing a panel', () => {
    it('two agents each select their own terminal, and neither types into the other\'s', async () => {
      const other = await workspace.shell('other')
      const [mine, theirs] = [await create('terminal'), await create('terminal')]
      expect(await ok('panel', 'current')).toBe('(no panel selected)')

      // The short id `panel list` prints is enough.
      expect(await ok('panel', 'set', short(mine))).toBe(short(mine))
      expect(await okIn(other, root, 'panel', 'set', theirs)).toBe(short(theirs))
      await Promise.all([
        okIn(caller, root, 'terminal', 'type', 'echo mine > mine.txt'),
        okIn(other, root, 'terminal', 'type', 'echo theirs > theirs.txt'),
      ])
      await Promise.all([okIn(caller, root, 'terminal', 'press', 'enter'), okIn(other, root, 'terminal', 'press', 'enter')])
      await until(() => contents('mine.txt') && contents('theirs.txt'), 'both commands')
      expect(await ok('terminal', 'read')).toContain('mine.txt')
      expect(await ok('terminal', 'read')).not.toContain('theirs.txt')
      expect(await okIn(other, root, 'terminal', 'read')).toContain('theirs.txt')

      // `--panel` is for one command; the selection stays.
      expect(await ok('terminal', 'read', '--panel', theirs)).toContain('theirs.txt')
      expect(await json('panel', 'current')).toEqual({ panelId: mine })
      await ok('panel', 'clear')
      expect(await ok('panel', 'current')).toBe('(no panel selected)')
      expect(await okIn(other, root, 'panel', 'current')).toBe(short(theirs))
    }, 60_000)

    it('typing never guesses a terminal, not even after the selected one closed', async () => {
      const only = await create('terminal')
      await ok('panel', 'set', only)
      await ok('panel', 'close', only)
      expect(await ok('panel', 'current')).toBe('(no panel selected)')
      const before = await workspace.screen('caller')
      expect(await cate('terminal', 'type', 'echo stray')).toEqual(failed('terminal-target-required'))
      expect(await cate('terminal', 'press', 'enter')).toEqual(failed('cate panel set <id>'))
      expect(await workspace.screen('caller')).toBe(before)
    }, 60_000)

    it('refuses a selected panel of another type instead of picking one', async () => {
      const browser = await create('browser', 'https://example.test')
      await ok('panel', 'set', browser)
      expect(await cate('terminal', 'read')).toEqual(failed('selected-panel-is-browser-not-terminal'))
      expect(await cate('terminal', 'read', '--panel', browser)).toEqual(failed('panel-is-browser-not-terminal'))
      expect((await cate('terminal', 'read', '--panel', 'caller')).code).toBe(0)
    }, 60_000)

    it('reads choose the panel in use, and ask when it could be several', async () => {
      const worker = await workspace.shell('worker')
      await okIn(worker, root, 'panel', 'title', 'Worker')
      expect(await cate('terminal', 'read')).toEqual(failed('several terminal panels, pass --panel <id>'))
      await createCapabilityProxy(workspace.client, presenceCapability).report({ viewing: ['worker'], focused: 'worker' })
      expect((await json<{ panelId: string }>('terminal', 'read')).panelId).toBe('worker')
      expect((await panels()).map((row) => [row.panelId, row.title, row.focused])).toEqual([['caller', 'caller', false], ['worker', 'Worker', true]])
      expect(await ok('panel', 'list')).toMatch(/^\*\s+worker\s+terminal\s+Worker$/m)
    }, 60_000)

    it('names the panels an ambiguous id matches, and says when none does', async () => {
      await workspace.shell('job-1')
      await workspace.shell('job-2')
      expect(await cate('panel', 'close', 'job')).toEqual(failed('matches job-1, job-2'))
      expect(await cate('panel', 'set', 'nope')).toEqual(failed('no panel matching \'nope\''))
      expect(await panelIds()).toEqual(['caller', 'job-1', 'job-2'])
      await ok('panel', 'close', 'job-2')
      await ok('panel', 'set', 'job')
      expect(await json('panel', 'current')).toEqual({ panelId: 'job-1' })
    }, 60_000)
  })

  describe('panels', () => {
    it('creates each kind with what it opens, renames and closes them', async () => {
      fs.writeFileSync(file('notes.md'), '# Notes\n')
      fs.mkdirSync(file('sub'))
      const browser = await create('browser', 'https://example.test/docs')
      const canvas = await create('canvas')
      // The file is relative to where the command runs.
      const editor = (JSON.parse(await okIn(caller, file('sub'), '--json', 'panel', 'create', 'editor', '--file', '../notes.md')) as { panelId: string }).panelId
      const rows = await panels()
      expect(rows.find((row) => row.panelId === browser)).toMatchObject({ type: 'browser', url: 'https://example.test/docs' })
      expect(rows.find((row) => row.panelId === canvas)).toMatchObject({ type: 'canvas' })
      expect(rows.find((row) => row.panelId === editor)).toMatchObject({ type: 'editor', filePath: file('notes.md') })

      // Without --panel, the calling panel, whatever is selected.
      await ok('panel', 'set', canvas)
      await ok('panel', 'title', 'API', 'tests')
      await ok('panel', 'title', 'Überblick "Q3"', '--panel', short(canvas))
      const titles = Object.fromEntries((await panels()).map((row) => [row.panelId, row.title]))
      expect(titles).toMatchObject({ caller: 'API tests', [canvas]: 'Überblick "Q3"' })

      for (const id of [browser, canvas, editor]) await ok('panel', 'close', short(id))
      expect(await panelIds()).toEqual(['caller'])
      expect(await cate('panel', 'close', editor)).toEqual(failed('no panel matching'))
    }, 60_000)

    it('refuses an unknown type and an empty title, changing nothing', async () => {
      const before = await panels()
      expect(await cate('panel', 'create', 'spreadsheet')).toEqual(failed('spreadsheet'))
      expect((await cate('panel', 'title', '')).code).toBe(2)
      expect(await panels()).toEqual(before)
    }, 60_000)

    it('stores what a command cannot print in .cate/tmp, the same bytes once', async () => {
      const port = connectSocket(caller.CATE_SOCKET!, caller.CATE_TOKEN!, RUNTIME_VERSION)
      const store = async (text: string) =>
        (await port.call('cate.file.store', { name: 'page.txt', data: Buffer.from(text).toString('base64') }, 10_000) as { path: string }).path
      try {
        const first = await store('one')
        expect(fs.realpathSync(first)).toBe(fs.realpathSync(file('.cate/tmp/page.txt')))
        expect(await store('one')).toBe(first)
        expect(path.basename(await store('two'))).toBe('page (2).txt')
        expect(contents('.cate/tmp/page (2).txt')).toBe('two')
      } finally {
        port.close()
      }
    }, 60_000)

    it('serves several commands at once', async () => {
      const ids = await Promise.all(Array.from({ length: 6 }, () => create('browser')))
      expect(new Set(ids).size).toBe(6)
      expect(await panelIds()).toEqual(['caller', ...ids].sort())
      await Promise.all(ids.map((id) => ok('panel', 'close', id)))
      expect(await panelIds()).toEqual(['caller'])
    }, 60_000)
  })

  describe('terminals', () => {
    it('runs a dev server, reads it, stops it and goes on in the same terminal', async () => {
      const id = await create('terminal')
      const port = await devServer(id)
      await ok('terminal', 'press', 'ctrl-c', '--panel', id)
      await until(async () => !await answers(port), 'the server to stop')
      await enter(id, 'echo "exit $?" > after.txt')
      await until(() => contents('after.txt'), 'the next command')
      expect(contents('after.txt')).toBe('exit 130\n')
      // Nothing runs in it any more: it closes without --discard.
      await until(async () => (await cate('panel', 'close', id)).code === 0, 'the idle terminal to close')
    }, 60_000)

    it('stopping the runtime ends the programs of its terminals', async () => {
      const port = await devServer('caller')
      await workspace.daemon.stop({ kind: 'stop' })
      await until(async () => !await answers(port), 'the server to end')
    }, 60_000)

    it('refuses to close a terminal with a running program; --discard stops the program', async () => {
      const id = await create('terminal')
      const port = await devServer(id)
      // At once: Cate looks at the terminal now, not at its last periodic scan.
      const refused = await cate('panel', 'close', id)
      expect(refused).toEqual(failed('pass --discard to close it anyway'))
      expect(refused.err).toContain('is running in')
      expect(await panelIds()).toContain(id)
      expect(await answers(port)).toBe(true)

      await ok('panel', 'close', id, '--discard')
      expect(await panelIds()).not.toContain(id)
      await until(async () => !await answers(port), 'the server to stop')
    }, 60_000)

    it('types text exactly as given, without running it', async () => {
      const id = await create('terminal')
      await enter(id, 'cat > typed.txt')
      const lines = [`it's "quoted" $HOME \`date\` \\n *`, '--flag -x', 'Grüße 日本 🎉']
      for (const line of lines) await enter(id, line)
      await ok('terminal', 'press', 'ctrl-d', '--panel', id)
      await enter(id, 'echo done > done.txt')
      await until(() => contents('done.txt'), 'the file')
      expect(contents('typed.txt')).toBe(`${lines.join('\n')}\n`)

      // No Enter is appended: the command waits on the line.
      await ok('terminal', 'type', 'echo ran > ran.txt', '--panel', id)
      await until(async () => (await ok('terminal', 'read', '--panel', id)).includes('echo ran > ran.txt'), 'the text on the line')
      expect(contents('ran.txt')).toBeNull()
      await ok('terminal', 'press', 'backspace', 'backspace', 'backspace', 'enter', '--panel', id)
      await until(() => contents('ran.') !== null, 'the edited command')
      expect(contents('ran.txt')).toBeNull()
    }, 60_000)

    it('sends none of the keys when one is unknown', async () => {
      const id = await create('terminal')
      await ok('terminal', 'type', 'echo ran > ran.txt', '--panel', id)
      expect(await cate('terminal', 'press', 'enter', 'hyper-q', '--panel', id)).toEqual(failed('unsupported key "hyper-q"'))
      await ok('terminal', 'press', 'ctrl-c', '--panel', id)
      await enter(id, 'echo later > later.txt')
      await until(() => contents('later.txt'), 'the next command')
      expect(contents('ran.txt')).toBeNull()
    }, 60_000)

    it('reads long output whole, or only its last lines', async () => {
      const id = await create('terminal')
      await enter(id, 'i=1; while [ $i -le 900 ]; do echo "row $i of the log"; i=$((i+1)); done; echo finished')
      await until(async () => /^finished$/m.test(await ok('terminal', 'read', '--lines', '5', '--panel', id)), 'the output')
      const rows = (text: string) => text.match(/^row \d+ of the log$/gm) ?? []
      const all = rows(await ok('terminal', 'read', '--panel', id))
      expect([all.length, all[0], all.at(-1)]).toEqual([900, 'row 1 of the log', 'row 900 of the log'])
      const tail = await ok('terminal', 'read', '--lines', '5', '--panel', id)
      expect(tail.split('\n').length).toBeLessThanOrEqual(5)
      expect(rows(tail).at(-1)).toBe('row 900 of the log')
    }, 60_000)

    it('still reads a terminal whose shell exited, but types nothing into it', async () => {
      const id = await create('terminal')
      await enter(id, 'echo last words; exit 3')
      await until(async () => (await cate('terminal', 'type', 'x', '--panel', id)).err.includes('terminal-not-ready'), 'the exit')
      expect(await ok('terminal', 'read', '--panel', id)).toContain('last words')
      await ok('panel', 'close', id)
    }, 60_000)
  })

  describe('editors', () => {
    it('opens files from any directory, one editor per file', async () => {
      fs.mkdirSync(file('src/my app'), { recursive: true })
      fs.writeFileSync(file('src/my app/main.ts'), 'one\ntwo\nthree\n')
      const first = await okIn(caller, file('src/my app'), 'editor', 'open', 'main.ts:3:2')
      expect(await ok('editor', 'open', 'src/my app/main.ts')).toBe(first)
      expect(await ok('editor', 'open', file('src/my app/main.ts'), '--line', '2')).toBe(first)
      expect((await panels()).filter((row) => row.type === 'editor')).toMatchObject([{ filePath: file('src/my app/main.ts') }])
      expect(await json('editor', 'active')).toMatchObject({ filePath: file('src/my app/main.ts'), dirty: false })

      fs.writeFileSync(file('b.ts'), '')
      const second = await ok('editor', 'open', 'b.ts')
      expect(second).not.toBe(first)
      expect(await cate('editor', 'active')).toEqual(failed('several editor panels'))
      expect((await json<{ filePath: string }>('editor', 'active', '--panel', second)).filePath).toBe(file('b.ts'))
    }, 60_000)

    it('refuses to close unsaved work; --discard drops it and leaves the file alone', async () => {
      fs.writeFileSync(file('draft.txt'), 'saved\n')
      const id = (await json<{ panelId: string }>('editor', 'open', 'draft.txt')).panelId
      await until(() => edit(id, 'unsaved\n').then(() => true, () => false), 'the editor to load')
      expect(await json('editor', 'active')).toMatchObject({ panelId: id, dirty: true })
      const refused = await cate('panel', 'close', id)
      expect(refused).toEqual(failed('draft.txt has unsaved changes'))
      expect(refused.err).toContain('--discard')
      expect(await panelIds()).toContain(id)

      await ok('panel', 'close', id, '--discard')
      expect(await panelIds()).not.toContain(id)
      expect(contents('draft.txt')).toBe('saved\n')
    }, 60_000)

    it('refuses what is no file of the workspace, and opens nothing', async () => {
      fs.mkdirSync(file('dir'))
      fs.writeFileSync(path.join(tmp, 'secret.txt'), 'x')
      fs.symlinkSync(path.join(tmp, 'secret.txt'), file('link.txt'))
      expect(await cate('editor', 'open', 'missing.ts:4')).toEqual(failed('file not found'))
      expect(await cate('editor', 'open', 'dir')).toEqual(failed('is a directory'))
      for (const outside of ['../secret.txt', 'link.txt']) expect((await cate('editor', 'open', outside)).code, outside).toBe(1)
      expect(await cate('editor', 'active')).toEqual(failed('no-editor'))
      expect(await panelIds()).toEqual(['caller'])
    }, 60_000)
  })

  describe('permissions', () => {
    const ACTS: string[][] = [
      ['panel', 'create', 'browser'], ['panel', 'close', 'worker'], ['panel', 'title', 'x'],
      ['terminal', 'type', 'x', '--panel', 'worker'], ['terminal', 'press', 'enter', '--panel', 'worker'],
      ['editor', 'open', 'a.txt'], ['browser', 'goto', 'https://example.test'], ['agent', 'start', 'x'],
    ]

    it('with the CLI off nothing works but help', async () => {
      await setSetting('cliEnabled', false)
      for (const args of [['panel', 'list'], ['terminal', 'read'], ['version'], ...ACTS]) {
        expect(await cate(...args), args.join(' ')).toEqual(failed('cli-disabled'))
      }
      expect(await ok('panel', '--help')).toContain('cate panel <command>')
      // The switch holds for the next command, without a new terminal.
      await setSetting('cliEnabled', true)
      expect(await panelIds()).toEqual(['caller'])
    }, 60_000)

    it('browser passwords need their own switch', async () => {
      await create('browser', 'https://example.test')
      for (const args of [['browser', 'login'], ['browser', 'signup', '--user', 'me', '--password', 'hunter2-secret']]) {
        const refused = await cate(...args)
        expect(refused).toEqual(failed('browser-passwords-disabled'))
        expect(refused.err).not.toContain('hunter2')
      }
    }, 60_000)
  })

  describe('connection', () => {
    it('says a page needs a window when no Cate window is connected', async () => {
      await create('browser', 'https://example.test')
      expect(await ok('browser', 'tab', 'list')).toMatch(/\*\s+\S+\s+t1\s+person\s+https:\/\/example\.test/)
      expect(await cate('browser', 'snapshot')).toEqual(failed('cate.browser.getAXState'))
    }, 60_000)

    it('tells usage errors, a plain shell and an unreachable runtime apart', async () => {
      expect(await cate('panel', 'clos', 'caller')).toMatchObject({ code: 2, err: expect.stringContaining("Did you mean 'cate panel close'?") })
      const bare = installedCate()
      expect(await runCate(bare, root, ['panel', 'list'])).toMatchObject({ code: 3, err: expect.stringContaining('not a Cate terminal') })
      expect(await runCate({ ...bare, CATE_SOCKET: path.join(tmp, 'gone.sock'), CATE_TOKEN: 'abcdefghijklmnop.x' }, root, ['panel', 'list'])).toMatchObject({ code: 3, out: '' })
      expect(await runCate({ ...bare, CATE_SOCKET: workspace.daemon.endpoint, CATE_TOKEN: `${workspace.workspace.id}.forged` }, root, ['panel', 'list'])).toMatchObject({ code: 3, out: '' })
      expect(await panelIds()).toEqual(['caller'])
    }, 60_000)

    it('a program that outlives its closed terminal loses the CLI', async () => {
      const other = await workspace.shell('other')
      const held = { ...installedCate(), CATE_SOCKET: other.CATE_SOCKET, CATE_TOKEN: other.CATE_TOKEN }
      expect((await runCate(other, root, ['panel', 'list'])).code).toBe(0)
      expect((await runCate(held, root, ['panel', 'list'])).code).toBe(0)
      await ok('panel', 'close', 'other', '--discard')
      // Its launcher goes, and the token it kept names no one any more.
      await until(async () => (await runCate(other, root, ['panel', 'list'])).code === 127, 'the launcher to go')
      expect(await runCate(held, root, ['panel', 'create', 'browser'])).toMatchObject({ code: 3, err: expect.stringContaining('unknown or revoked cate token') })
      expect(await panelIds()).toEqual(['caller'])
    }, 60_000)
  })

  describe('serve', () => {
    const person = (): NodeJS.ProcessEnv => ({ ...installedCate(), TEST_ENDPOINT: workspace.daemon.endpoint })
    const pair = async (uri: string, deviceName: string) => {
      const target = decodePairingUri(uri)
      const channel = await dialSameNetwork({ machineId: target.machineId, addresses: target.addresses, webSocket: nodeWebSocketFactory, timeoutMs: 3_000 })
      await pairWithRuntime(channel, { deviceKeys: generateKeyPair(), deviceName, target })
    }
    const devices = async () => (await workspace.machine.cap(pairingCapability).list()).map((device) => device.name)

    it('prints a code a device pairs with, once', async () => {
      // From a folder above, by a relative path.
      const printed = JSON.parse(await okIn(person(), tmp, 'serve', 'w', '--json')) as { folders: string[]; uri: string; code: string }
      expect(printed.folders).toEqual([root])
      await pair(printed.uri, 'phone')
      expect(await devices()).toEqual(['phone'])
      await expect(pair(printed.uri, 'stranger')).rejects.toThrow()
      expect(await devices()).toEqual(['phone'])

      // Serving again is how the next device gets a code.
      const again = JSON.parse(await okIn(person(), root, 'serve', '--json')) as { uri: string; code: string }
      expect(again.code).not.toBe(printed.code)
      await pair(again.uri, 'tablet')
      expect((await devices()).sort()).toEqual(['phone', 'tablet'])

      const shown = await okIn(person(), root, 'serve')
      expect(shown).toContain('Serving this machine')
      expect(shown).toMatch(/Or type the pairing code: \S+/)
    }, 60_000)

    it('an agent cannot share the machine from its terminal', async () => {
      expect(await cate('serve')).toEqual(failed('can\'t run inside a Cate terminal'))
      expect(workspace.daemon.network.addresses()).toEqual([])
    }, 60_000)

    it('passes on why the runtime did not start', async () => {
      expect(await runCate({ ...person(), TEST_ENDPOINT: '' }, root, ['serve'])).toEqual(failed('cate serve: cannot start'))
    }, 60_000)
  })

  /** A shell of the person, outside Cate, with the installed `cate` on PATH. */
  function installedCate(): NodeJS.ProcessEnv {
    const env = envOutsideCate()
    return { ...env, PATH: `${path.join(stagedInstall(), 'cate', 'bin')}${path.delimiter}${env.PATH}` }
  }

  /** Completes the install into what a release ships: its own Node, the `cate`
   *  launcher, and a stand-in `runtime.cjs` whose bridge reaches this daemon. */
  function stagedInstall(): string {
    const node = path.join(install, 'runtime', 'bin', 'node')
    if (fs.existsSync(node)) return install
    fs.mkdirSync(path.dirname(node), { recursive: true })
    try { fs.linkSync(process.execPath, node) } catch { fs.copyFileSync(process.execPath, node) }
    // A Node that loads libnode from `../lib` (Homebrew) needs it next to the link.
    const lib = path.join(path.dirname(process.execPath), '..', 'lib')
    if (fs.existsSync(lib)) fs.symlinkSync(fs.realpathSync(lib), path.join(install, 'runtime', 'lib'))
    fs.mkdirSync(path.join(install, 'cate', 'bin'))
    fs.copyFileSync('src/cli/bin/cate', path.join(install, 'cate', 'bin', 'cate'))
    fs.chmodSync(path.join(install, 'cate', 'bin', 'cate'), 0o755)
    fs.writeFileSync(path.join(install, 'runtime.cjs'), `
      if (!process.env.TEST_ENDPOINT) { console.error('cate runtime: cannot start'); process.exit(1) }
      const socket = require('node:net').connect(process.env.TEST_ENDPOINT, () => {
        process.stdout.write(${JSON.stringify(BRIDGE_READY)})
        process.stdin.pipe(socket).pipe(process.stdout)
      })
    `)
    return install
  }
})
