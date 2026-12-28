import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { ConnectionClosedError, RpcError } from '@kernel/rpc/contract'
import {
  EnvError,
  buildCommands,
  commandHelp,
  helpText,
  parseCommandLine,
  runCli,
  UsageError,
  type ApiCallPort,
  type CliDeps,
} from './engine'
import { CATE_API } from '@panels/api'

const commands = buildCommands(CATE_API)
const parse = (argv: string[]) => parseCommandLine(argv, commands, '/work/repo')
const call = (argv: string[]) => {
  const parsed = parse(argv)
  if (parsed.kind !== 'call') throw new Error(`expected a call, got ${parsed.kind}`)
  return { method: parsed.command.method.method, args: parsed.args, json: parsed.json }
}

describe('commands from specs', () => {
  it('derives command words', () => {
    const words = commands.map((c) => c.words.join(' '))
    expect(words).toEqual(expect.arrayContaining([
      'version', 'panel list', 'panel create', 'panel set', 'panel close', 'editor open',
      'terminal read', 'terminal type', 'terminal press',
      'agent wait', 'agent start',
    ]))
    // Every browser method is a command.
    expect(words).toEqual(expect.arrayContaining([
      'browser snapshot', 'browser click', 'browser fill', 'browser press', 'browser goto', 'browser drag', 'browser find',
      'browser tab list', 'browser tab new', 'browser tab select', 'browser tab close',
    ]))
    expect(words).not.toContain('browser run')
    expect(words.some((word) => word.startsWith('review '))).toBe(false)
    expect(words).not.toContain('panel focus')
  })
})

describe('parseCommandLine', () => {
  it('accepts an optional existing password in the signup flow', () => {
    expect(call(['browser', 'signup', '--user', 'me', '--password', 'existing-secret']).args)
      .toEqual({ username: 'me', password: 'existing-secret' })
    expect(call(['browser', 'signup', '--user', 'me']).args).toEqual({ username: 'me' })
    expect(() => call(['browser', 'signup', '--user', 'me', '--password', ''])).toThrow()
  })

  it('parses positionals, rest words and the session --panel target', () => {
    expect(call(['panel', 'list'])).toEqual({ method: 'cate.panel.list', args: {}, json: false })
    expect(call(['terminal', 'type', 'npm', 'test', '--panel', 'ab12'])).toMatchObject({
      method: 'cate.terminal.type',
      args: { text: 'npm test', panelId: 'ab12' },
    })
    expect(call(['terminal', 'press', 'ctrl-c', 'enter']).args).toEqual({ keys: 'ctrl-c enter' })
    expect(call(['terminal', 'read', '--lines', '20']).args).toEqual({ lines: 20 })
  })

  it('accepts a positional id or --panel for every explicit single-panel command', () => {
    for (const words of [['panel', 'close'], ['panel', 'set'], ['agent', 'read']]) {
      expect(call([...words, '--panel', 'abc']).args).toEqual(call([...words, 'abc']).args)
    }
  })

  it('rejects empty session targets and unsupported click counts before connecting', () => {
    for (const target of ['', '   ']) {
      expect(() => call(['browser', 'click', '12', `--panel=${target}`])).toThrow('non-empty string')
    }
    expect(() => call(['browser', 'click', '12', '--count', '4'])).toThrow()
  })

  it('parses browser page commands on the active tab', () => {
    expect(call(['browser', 'click', '12'])).toEqual({ method: 'cate.browser.click', args: { target: 12 }, json: false })
    expect(call(['browser', 'click', '[40,80]', '--count', '2']).args).toEqual({ target: [40, 80], clickCount: 2 })
    expect(call(['browser', 'fill', '17', '42']).args).toEqual({ target: 17, value: '42' })
    expect(call(['browser', 'type', 'hello', 'world']).args).toEqual({ text: 'hello world' })
    expect(call(['browser', 'select', '34', 'de']).args).toEqual({ target: 34, values: 'de' })
    expect(call(['browser', 'select', '34', '["a","b"]']).args).toEqual({ target: 34, values: ['a', 'b'] })
    expect(call(['browser', 'check', '5', '--no-checked']).args).toEqual({ target: 5, checked: false })
    expect(call(['browser', 'wait', '--text', 'Saved', '--timeout', '3000']).args).toEqual({ text: 'Saved', timeoutMs: 3000 })
    expect(call(['browser', 'scroll', 'down', '--panel', 'b1']).args).toEqual({ direction: 'down', pages: 1, panelId: 'b1' })
    expect(call(['browser', 'drag', '[1,2]', '[30,40]']).args).toEqual({ from: [1, 2], to: [30, 40] })
    expect(call(['browser', 'attr', '42', 'href']).args).toEqual({ target: 42, attribute: 'href' })
  })

  it('leaves an optional element id out when a locator names the element', () => {
    expect(call(['browser', 'click', '--role', 'button', '--name', 'Save']).args).toEqual({ role: 'button', name: 'Save' })
    expect(call(['browser', 'fill', '--name', 'Email', 'me@x.test']).args).toEqual({ name: 'Email', value: 'me@x.test' })
    expect(call(['browser', 'select', '--name', 'Country', 'de', 'fr']).args).toEqual({ name: 'Country', values: 'de fr' })
    expect(call(['browser', 'upload', 'a.pdf']).args).toEqual({ files: [path.resolve('/work/repo/a.pdf')] })
    expect(call(['browser', 'upload', '7', 'a.pdf']).args).toEqual({ target: 7, files: [path.resolve('/work/repo/a.pdf')] })
    expect(call(['browser', 'attr', '--role', 'link', '--name', 'Docs', 'href']).args).toEqual({ role: 'link', name: 'Docs', attribute: 'href' })
  })

  it('parses tab commands with short handles', () => {
    expect(call(['browser', 'tab', 'select', 't2'])).toMatchObject({ method: 'cate.browser.selectTab', args: { tabId: 't2' } })
    expect(call(['browser', 'tab', 'new'])).toMatchObject({ method: 'cate.browser.createTab', args: {} })
    expect(call(['browser', 'tab', 'close', '--mine']).args).toEqual({ mine: true })
    expect(call(['browser', 'click', '3', '--tab', 't1']).args).toEqual({ target: 3, tabId: 't1' })
    expect(() => parse(['browser', 'tab', 'select', '2'])).toThrow(/tab handles look like t2/)
  })

    it('parses flags anywhere, --flag=value, booleans and --no-', () => {
    expect(call(['--json', 'panel', 'close', '--discard', 'ab12'])).toEqual({
      method: 'cate.panel.close',
      args: { panelId: 'ab12', discard: true },
      json: true,
    })
    expect(call(['panel', 'close', 'ab12']).args).toEqual({ panelId: 'ab12', discard: false })
    expect(call(['panel', 'close', '--no-discard', 'ab12']).args).toEqual({ panelId: 'ab12', discard: false })
    expect(call(['agent', 'start', '--agent=codex', 'fix', 'it']).args).toMatchObject({ agentId: 'codex', prompt: 'fix it' })
  })

  it('lets a positional argument come from its flag instead', () => {
    expect(call(['agent', 'send', 'ab12', 'hello', 'there']).args).toEqual({ targetPanelId: 'ab12', prompt: 'hello there' })
    expect(call(['agent', 'send', '--panel', 'ab12', 'hello', 'there']).args).toEqual({ targetPanelId: 'ab12', prompt: 'hello there' })
  })

  it('applies per-argument CLI parsing (ms to seconds) and array rest arguments', () => {
    expect(call(['agent', 'wait', 'a1', 'b2', '--wait-timeout', '10000']).args).toEqual({ panelIds: ['a1', 'b2'], timeoutSeconds: 10 })
    expect(call(['agent', 'wait']).args).toEqual({ timeoutSeconds: 30 })
    expect(() => parse(['agent', 'wait', '--wait-timeout', '100'])).toThrow(/between 5000 and 60000/)
  })

  it('resolves paths against the working directory and splits path:line:column', () => {
    expect(call(['editor', 'open', 'src/app.tsx:42:7']).args).toEqual({ path: path.resolve('/work/repo/src/app.tsx'), line: 42, column: 7 })
    expect(call(['editor', 'open', '/abs/file.ts']).args).toEqual({ path: path.resolve('/abs/file.ts') })
    expect(call(['panel', 'create', 'editor', '--file', 'a.md']).args).toEqual({ type: 'editor', filePath: path.resolve('/work/repo/a.md') })
  })

  it.each([
    [['nope'], /unknown command: nope/],
    [['panel', 'explode'], /unknown command: panel explode/],
    [['panel', 'close'], /missing <panelId>/],
    [['panel', 'close', 'a', 'b'], /unexpected argument: b/],
    [['terminal', 'read', '--bogus'], /unknown flag --bogus/],
    [['terminal', 'read', '--lines'], /missing <lines>/],
    [['terminal', 'read', '--lines', 'x'], /invalid <lines>/],
    [['terminal', 'read', '--lines', '0'], />= 1/],
    [['browser', 'fill'], /missing <text>/],
  ])('rejects %j', (argv, message) => {
    expect(() => parse(argv)).toThrow(message)
  })

  it('reports usage errors as UsageError naming the command or group', () => {
    expect(() => parse(['nope'])).toThrow(UsageError)
    const caught = (argv: string[]) => {
      try { parse(argv) } catch (err) { return err as UsageError }
      throw new Error('expected a usage error')
    }
    expect(caught(['panel', 'close']).context.command?.words).toEqual(['panel', 'close'])
    expect(caught(['panel', 'clos']).context).toMatchObject({ prefix: ['panel'], hint: "Did you mean 'cate panel close'?" })
    expect(caught(['panl']).context.hint).toBe("Did you mean 'cate panel'?")
    expect(caught(['zzzzzz']).context.hint).toBeUndefined()
  })

  it('answers --version, --help, a bare group and cate help', () => {
    expect(parse(['--version'])).toEqual({ kind: 'version' })
    expect(parse(['--help'])).toMatchObject({ kind: 'help' })
    expect(parse([])).toMatchObject({ kind: 'help', text: expect.stringContaining('Commands:') })
    expect(() => parse(['review'])).toThrow('unknown command: review')
    expect(parse(['help', 'panel', 'close'])).toMatchObject({ kind: 'help', text: expect.stringContaining('Usage:\n  cate panel close <panelId>') })
    expect(parse(['help', 'agent'])).toMatchObject({ kind: 'help', text: expect.stringContaining("Run 'cate agent <command> --help'") })
    expect(() => parse(['help', 'nope'])).toThrow(/unknown command: nope/)
    expect(parse(['browser', 'click', '-h'])).toMatchObject({ kind: 'help', text: expect.stringContaining('--role') })
  })
})

describe('help', () => {
  const find = (words: string) => commands.find((c) => c.words.join(' ') === words)!

  it('prints synopses from the argument schemas, wrapped at argument boundaries', () => {
    expect(commandHelp(find('agent send'))).toContain('  cate agent send <panelId>|--panel <panelId> <prompt...>')
    expect(commandHelp(find('agent wait'))).toContain('[<panelId...>] [--wait-timeout <ms>]')
  })

  it('describes every argument and flag with its default, and nothing more', () => {
    const close = commandHelp(find('panel close'))
    expect(close).toMatch(/Arguments:\n {2}<panelId> +Panel id or unique prefix/)
    expect(close).toMatch(/Flags:\n {2}--discard +Discard unsaved changes instead of failing with dirty\n/)
    expect(close).not.toContain('Examples:')
    expect(close).not.toContain('Notes:')
    expect(commandHelp(find('agent wait'))).toContain('(default 30000)')
    expect(commandHelp(find('agent send'), { width: 120, color: false })).toContain('from cate agent list (or --panel <panelId>)')
    expect(commandHelp(find('agent start'), { width: 120, color: false })).toMatch(/--agent <id> +Agent CLI: claude-code, codex/)
  })

  it('gives every command a summary and every visible argument help', () => {
    for (const command of commands) {
      const words = command.words.join(' ')
      expect(command.method.summary, words).toBeTruthy()
      for (const [key, schema] of Object.entries(command.method.args)) {
        if (!schema.cli.hidden) expect(schema.cli.help, `${words} ${key}`).toBeTruthy()
      }
    }
  })

  it('lists command groups at the top level and a group on its own', () => {
    const top = helpText(commands, [], { width: 80, color: false, extras: [['serve', 'Serve a workspace']] })
    expect(top).toMatch(/Commands:\n {2}panel +List, create, select, rename and close panels/)
    expect(top).toMatch(/\n {2}version +Print the cate API version/)
    expect(top).toMatch(/\n {2}serve +Serve a workspace/)
    expect(top).toContain('Global flags:')
    const agent = helpText(commands, ['agent'])
    expect(agent).toMatch(/\n {2}read +Print an agent panel's conversation/)
    expect(agent).not.toContain('panel list')
  })

  it('wraps to the width and bolds headings only with color', () => {
    const narrow = commandHelp(find('agent start'), { width: 60, color: false })
    expect(narrow.split('\n').every((line) => line.length <= 60 || line.startsWith('  cate '))).toBe(true)
    expect(commandHelp(find('panel list'), { width: 80, color: true })).toContain('\x1b[1mUsage:\x1b[22m')
    expect(commandHelp(find('panel list'))).not.toContain('\x1b[')
  })
})

describe('runCli', () => {
  function deps(port: Partial<ApiCallPort> & { call: ApiCallPort['call'] }, overrides: Partial<CliDeps> = {}) {
    const out: string[] = []
    const err: string[] = []
    const connect = vi.fn(() => ({ close: vi.fn(), ...port }))
    const d: CliDeps = {
      env: { CATE_SOCKET: '/tmp/cate.sock', CATE_TOKEN: 'tok' },
      cwd: '/work',
      stdout: (t) => out.push(t),
      stderr: (t) => err.push(t),
      connect,
      storeOutput: async (_port, name) => `/tmp/${name}`,
      ...overrides,
    }
    return { d, out, err, connect }
  }

  it('calls the method with a timeout from the spec and formats the result', async () => {
    const callFn = vi.fn(async () => [{ panelId: '1234567890', type: 'terminal', title: 'zsh', focused: true }])
    const { d, out, connect } = deps({ call: callFn })
    expect(await runCli(['panel', 'list'], CATE_API, d)).toBe(0)
    expect(connect).toHaveBeenCalledWith('/tmp/cate.sock', 'tok')
    expect(callFn).toHaveBeenCalledWith('cate.panel.list', {}, 12_000)
    expect(out).toEqual(['   ID        TYPE      TITLE\n*  12345678  terminal  zsh'])
  })

  it('derives wait timeouts from the arguments', async () => {
    const callFn = vi.fn(async () => ({ agents: [], timedOut: true }))
    const { d, out } = deps({ call: callFn })
    expect(await runCli(['agent', 'wait', '--wait-timeout', '20000'], CATE_API, d)).toBe(1)
    expect(callFn).toHaveBeenCalledWith('cate.agent.wait', { timeoutSeconds: 20 }, 27_000)
    expect(out).toEqual(['(no agent runs)\n(timed out before every agent was ready)'])
  })

  it('prints JSON with --json', async () => {
    const { d, out } = deps({ call: async () => ({ text: 'hi' }) })
    expect(await runCli(['terminal', 'read', '--json'], CATE_API, d)).toBe(0)
    expect(out).toEqual(['{"text":"hi"}'])
  })

  it('prints a page command result as text, its screenshot as a file and a long tree mostly in a file', async () => {
    const observation = { kind: 'ax', observationId: 'o2', url: 'https://example.test/', title: 'Example', viewport: {}, state: '- button "Save" [id=1]', elements: [], diff: false }
    const clicked = deps({ call: async () => ({ action: { method: 'click', status: 'dispatched' }, observation }) })
    expect(await runCli(['browser', 'click', '1'], CATE_API, clicked.d)).toBe(0)
    expect(clicked.out).toEqual(['click: dispatched\nPage: Example (https://example.test/)\n- button "Save" [id=1]'])

    const noticed = deps({ call: async () => ({ ...observation, notices: ['The page in t1 opened tab t2 (https://login.test/).'] }) })
    await runCli(['browser', 'snapshot'], CATE_API, noticed.d)
    expect(noticed.out[0]).toBe('The page in t1 opened tab t2 (https://login.test/).\nPage: Example (https://example.test/)\n- button "Save" [id=1]')
    const found = deps({ call: async () => ({ url: 'u', title: 't', elements: [{ id: 4, role: 'button', name: 'Save' }] }) })
    await runCli(['browser', 'find', '--name', 'Save'], CATE_API, found.d)
    expect(found.out).toEqual(['- button "Save" [id=4]'])
    const attr = deps({ call: async () => ({ value: null, notices: ['Closed: tab t2.'] }) })
    await runCli(['browser', 'attr', '1', 'href'], CATE_API, attr.d)
    expect(attr.out).toEqual(['Closed: tab t2.\n(none)'])

    const storeOutput = vi.fn(async (_port: ApiCallPort, name: string, _data: string) => `/repo/.cate/tmp/${name}`)
    const shot = deps({ call: async () => ({ ...observation, kind: 'image', state: '', screenshot: { mimeType: 'image/png', data: 'AAAA', width: 1, height: 1 } }) }, { storeOutput })
    await runCli(['browser', 'screenshot'], CATE_API, shot.d)
    expect(shot.out[0]).toContain('Screenshot: /repo/.cate/tmp/screenshot.png')
    expect(storeOutput).toHaveBeenLastCalledWith(expect.anything(), 'screenshot.png', 'AAAA')

    const tree = Array.from({ length: 2000 }, (_, i) => `- link "Article ${i}" [id=${i}]`).join('\n')
    const long = deps({ call: async () => ({ ...observation, state: tree }) }, { storeOutput })
    await runCli(['browser', 'snapshot'], CATE_API, long.d)
    expect(storeOutput).toHaveBeenLastCalledWith(expect.anything(), 'page.txt', Buffer.from(tree).toString('base64'))
    expect(long.out[0].length).toBeLessThan(7_000)
    expect(long.out[0]).toMatch(/more lines\. The full text is in \/repo\/\.cate\/tmp\/page\.txt/)
  })

    it('exits 1 on API errors and isError results', async () => {
    const failing = deps({ call: async () => { throw new RpcError('rejected', 'terminal-read-disabled: nope') } })
    expect(await runCli(['terminal', 'read'], CATE_API, failing.d)).toBe(1)
    expect(failing.err).toEqual(['cate: cate.terminal.read: terminal-read-disabled: nope'])
  })

  it('exits 1 when the runtime answers with an error of no code, 3 only when the connection is lost', async () => {
    const refused = deps({ call: async () => { throw new Error('browser-upload-path-denied: outside') } })
    expect(await runCli(['browser', 'upload', '1', 'a.txt'], CATE_API, refused.d)).toBe(1)
    expect(refused.err).toEqual(['cate: cate.browser.upload: browser-upload-path-denied: outside'])
    for (const lost of [new EnvError('cannot reach Cate'), new ConnectionClosedError()]) {
      const { d, err } = deps({ call: async () => { throw lost } })
      expect(await runCli(['panel', 'list'], CATE_API, d)).toBe(3)
      expect(err).toEqual([`cate: ${lost.message}`])
    }
  })

  it('exits 2 on usage errors without connecting, pointing at the right help', async () => {
    const { d, err, connect } = deps({ call: vi.fn() })
    expect(await runCli(['panel', 'close'], CATE_API, d)).toBe(2)
    expect(err).toEqual([
      'cate: missing <panelId>',
      'Usage: cate panel close <panelId>|--panel <panelId> [--discard]',
      "Run 'cate panel close --help' for usage.",
    ])
    err.length = 0
    expect(await runCli(['panel', 'clos'], CATE_API, d)).toBe(2)
    expect(err).toEqual([
      'cate: unknown command: panel clos',
      "Did you mean 'cate panel close'?",
      "Run 'cate panel --help' to see its commands.",
    ])
    expect(connect).not.toHaveBeenCalled()
  })

  it('starts an agent and prints its panel', async () => {
    const call = vi.fn(async () => ({ panelId: 'panel-0123456789', agentId: 'codex' }))
    const { d, out } = deps({ call })
    await runCli(['agent', 'start', '--agent', 'codex', '--new-worktree', 'fix-login', 'Fix', 'the', 'login'], CATE_API, d)
    expect(call).toHaveBeenCalledWith('cate.agent.start', expect.objectContaining({
      prompt: 'Fix the login', agentId: 'codex', newWorktree: 'fix-login',
    }), 92_000)
    expect(out).toEqual(['panel-01'])
  })

  it('sends a prompt and prints its id; list and read show the prompts on their way', async () => {
    const sent = deps({ call: vi.fn(async () => ({ promptId: 'prompt-1' })) })
    await runCli(['agent', 'send', 'panel-1', 'Add', 'a', 'test'], CATE_API, sent.d)
    expect(sent.out).toEqual(['prompt-1'])
    // A queued prompt is not one that runs: it says so beside the id.
    for (const [state, says] of [['sent', /^sent: /], ['queued', /^queued: the agent has NOT seen it.*--now/], ['interrupting', /^interrupting: /]] as const) {
      const call = vi.fn(async () => ({ promptId: 'prompt-1', state }))
      const { d, out, err } = deps({ call })
      await runCli(['agent', 'send', 'panel-1', ...(state === 'interrupting' ? ['--now'] : []), 'Stop'], CATE_API, d)
      expect(out).toEqual(['prompt-1'])
      expect(err[0]).toMatch(says)
      expect(call).toHaveBeenCalledWith('cate.agent.send', { targetPanelId: 'panel-1', prompt: 'Stop', ...(state === 'interrupting' ? { now: true } : {}) }, expect.any(Number))
    }
    const prompts = [{ id: 'prompt-1abcdef', text: 'Add a test', state: 'failed', error: 'agent-prompt-not-taken' }, { id: 'prompt-2', text: 'Then docs', state: 'queued' }]
    const listed = deps({ call: async () => [{ panelId: 'panel-0123456789', title: 'Backend', state: 'waitingForInput', prompts }] })
    await runCli(['agent', 'list'], CATE_API, listed.d)
    expect(listed.out[0]).toMatch(/PROMPTS[\s\S]*1 failed, 1 queued/)
    const read = deps({ call: async () => ({ panelId: 'panel-1', state: 'waitingForInput', messages: [], prompts }) })
    await runCli(['agent', 'read', 'panel-1'], CATE_API, read.d)
    expect(read.out[0]).toContain('[prompt · failed · prompt-1]\nAdd a test\n(agent-prompt-not-taken)')
    expect(read.out[0]).toContain('[prompt · queued · prompt-2]\nThen docs')
  })

  it('formats plain results as key and value lines', async () => {
    const titled = deps({ call: async () => ({ panelId: 'p-1', title: 'API tests' }) })
    await runCli(['panel', 'title', 'API', 'tests'], CATE_API, titled.d)
    expect(titled.out).toEqual(['panelId  p-1\ntitle    API tests'])
    const closed = deps({ call: async () => ({ panelIds: ['a', 'b'] }) })
    await runCli(['panel', 'close', 'a'], CATE_API, closed.d)
    expect(closed.out).toEqual(['panelIds  a, b'])
    const ok = deps({ call: async () => ({ ok: true }) })
    await runCli(['panel', 'title', 'hi'], CATE_API, ok.d)
    expect(ok.out).toEqual(['ok'])
  })

  it('exits 3 when the environment has no socket or token', async () => {
    const { d, err } = deps({ call: vi.fn() }, { env: {} })
    expect(await runCli(['version'], CATE_API, d)).toBe(3)
    expect(err[0]).toMatch(/CATE_SOCKET\/CATE_TOKEN unset/)
  })

  it('dispatches non-API commands before parsing and lists them in help', async () => {
    const run = vi.fn(async () => 7)
    const { d, out, connect } = deps({ call: vi.fn() }, { extraCommands: { serve: { summary: 'Serve it', run } } })
    expect(await runCli(['serve', '/repo', '--connect'], CATE_API, d)).toBe(7)
    expect(run).toHaveBeenCalledWith(['/repo', '--connect'])
    expect(await runCli(['--json', 'serve', '/repo'], CATE_API, d)).toBe(7)
    expect(run).toHaveBeenLastCalledWith(['--json', '/repo'])
    expect(await runCli(['--help', 'serve'], CATE_API, d)).toBe(7)
    expect(run).toHaveBeenLastCalledWith(['--help'])
    expect(await runCli(['help', 'serve'], CATE_API, d)).toBe(7)
    expect(run).toHaveBeenLastCalledWith(['--help'])
    expect(await runCli(['--help'], CATE_API, d)).toBe(0)
    expect(out[0]).toMatch(/\n {2}serve +Serve it/)
    expect(connect).not.toHaveBeenCalled()
  })

  it('prints its version and help without connecting', async () => {
    const { d, out, connect } = deps({ call: vi.fn() })
    expect(await runCli(['--version'], CATE_API, d)).toBe(0)
    expect(out[0]).toMatch(/^cate cli \d+$/)
    expect(await runCli(['terminal', '--help'], CATE_API, d)).toBe(0)
    expect(out[1]).toMatch(/\n {2}read +Print the rendered screen/)
    expect(connect).not.toHaveBeenCalled()
  })
})
