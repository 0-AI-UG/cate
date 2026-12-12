// `cate browser` as an agent uses it: snapshot, act on the ids it prints, check
// the result. Real Cate terminal, real webview; one launch for the whole file.
// Commands write to files, as a script that parses them would, so nothing
// depends on how the terminal wraps long output.

import { test, expect } from '@playwright/test'
import type { ElectronApplication, Page } from 'playwright'
import http from 'node:http'
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { closeApp, guestEvaluate, makeHome, makeProject, seedOnCanvas } from './fixtures/electron-app'
import { launchWithRuntime } from './fixtures/runtime-install'
import { cate, runInTerminal } from './fixtures/cate-terminal'

test.skip(process.platform === 'win32', 'the commands use POSIX redirections')

let app: ElectronApplication
let page: Page
let server: http.Server
let origin = ''
let home = ''
let workspace = ''
let control = ''
let saves = 0

const PAGES: Record<string, string> = {
  '/order': `<title>Order</title><main><h1>Order</h1>
    <label>Customer <input id="customer"></label>
    <label>Country <select id="country"><option value="">Choose</option><option value="de">Germany</option><option value="fr">France</option></select></label>
    <label><input id="terms" type="checkbox"> Accept terms</label>
    <button id="save">Save order</button> <button>Save draft</button>
    <a href="/help" target="_blank">Help</a> <a id="next" href="/menu">Menu page</a>
    <output id="status">new</output></main><script>
    save.onclick = async () => {
      const res = await fetch('/api/save', { method: 'POST' })
      if (!res.ok) { console.error('save failed', res.status); status_.textContent = 'Could not save'; return }
      status_.textContent = 'Saved ' + [customer.value, country.value, terms.checked].join('/')
    }
    const status_ = document.querySelector('#status')</script>`,
  '/help': '<title>Help</title><main><h1>How to order</h1><button onclick="this.textContent=\'Thanks\'">Was this useful</button></main>',
  '/dialogs': `<title>Dialogs</title><main><button onclick="out.textContent=confirm('Delete the order?')?'deleted':'kept'">Delete</button>
    <button onclick="out.textContent='named '+prompt('Name it', 'Untitled')">Rename</button><output id="out">none</output></main>`,
  '/files': `<title>Files</title><main><label>Invoice <input id="invoice" type="file"></label><button onclick="invoice.click()">Choose a file</button>
    <output id="got">none</output></main><script>invoice.onchange = async () => { got.textContent = [...invoice.files].map((f) => f.name).join() + ':' + await invoice.files[0].text() }</script>`,
  '/menu': `<title>Menu</title><style>body{margin:0;min-height:4000px}#track{position:absolute;left:20px;top:200px;width:300px;height:40px;background:#ccc}#knob{position:absolute;left:0;top:0;width:40px;height:40px;background:#333}#items{display:none}#menu:hover #items{display:block}</style>
    <div id="menu"><button>Products</button><div id="items"><a href="#pricing">Pricing</a></div></div><div id="track"><div id="knob"></div></div><script>
    let grab = null
    knob.onmousedown = (e) => { grab = e.clientX; e.preventDefault() }
    onmousemove = (e) => { if (grab !== null) knob.style.left = Math.round(e.clientX - grab) + 'px' }
    onmouseup = () => { grab = null }</script>`,
  '/long': `<title>Long</title><main>${Array.from({ length: 600 }, (_, i) => `<button>Product number ${i + 1}</button>`).join('')}</main>`,
}

let calls = 0
/** Runs `cate browser <args>` against the selected panel, in the project folder. */
async function run(...args: string[]): Promise<{ code: number; out: string; err: string }> {
  const n = ++calls
  const { code } = await runInTerminal(page, control, `${cate('browser', ...args)} >.cli/${n}.out 2>.cli/${n}.err`, 45_000)
  const read = (kind: string) => readFileSync(path.join(workspace, '.cli', `${n}.${kind}`), 'utf8').trim()
  return { code, out: read('out'), err: read('err') }
}
async function ok(...args: string[]): Promise<string> {
  const result = await run(...args)
  expect(result.code, `cate browser ${args.join(' ')}\n${result.err}`).toBe(0)
  return result.out
}
async function fails(message: string, ...args: string[]): Promise<string> {
  const result = await run(...args)
  expect(result, args.join(' ')).toMatchObject({ code: 1, out: '' })
  expect(result.err).toContain(message)
  return result.err
}
/** The ids of a fresh snapshot, by role and name. */
async function ids(): Promise<(line: string) => string> {
  const { state } = JSON.parse(await ok('snapshot', '--json')) as { state: string }
  return (line) => {
    const found = state.split('\n').find((candidate) => candidate.trim().startsWith(`- ${line}`))
    expect(found, `${line} in\n${state}`).toBeDefined()
    return /\[id=(\d+)\]$/.exec(found!)![1]
  }
}
const oracle = (pathname: string, expression: string) => guestEvaluate(app, origin + pathname, expression)

test.beforeAll(async () => {
  test.setTimeout(120_000)
  server = http.createServer((req, res) => {
    if (req.url === '/api/save') return void res.writeHead(++saves === 1 ? 500 : 200).end()
    if (req.url === '/report.csv') return void res.writeHead(200, { 'content-type': 'text/csv', 'content-disposition': 'attachment; filename="report.csv"' }).end('a,b\n1,2\n')
    const body = PAGES[req.url ?? '']
    res.writeHead(body ? 200 : 404, { 'content-type': 'text/html; charset=utf-8' })
    res.end(`<!doctype html>${body ?? 'not found'}`)
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  origin = `http://127.0.0.1:${(server.address() as { port: number }).port}`

  home = makeHome()
  workspace = realpathSync(makeProject(home, { files: { 'invoice.txt': 'total 42', 'second.txt': 'x' } }))
  mkdirSync(path.join(workspace, '.cli'))
  writeFileSync(path.join(home, 'private.txt'), 'private')
  ;({ electronApp: app, mainWindow: page } = await launchWithRuntime({ home, workspace }))
  control = (await seedOnCanvas(page, 'terminal', { x: 120, y: 120 })).panelId
  // Every command below relies on this selection.
  const selected = await runInTerminal(page, control, `cate panel set "$(cate panel create browser ${origin}/order)"`, 45_000)
  expect(selected.code, selected.output).toBe(0)
})
test.afterAll(async () => {
  if (app) await closeApp(app, { home })
  await new Promise<void>((resolve) => server.close(() => resolve()))
})

test('fills a form by id, finds out why saving failed, and tries again', async () => {
  test.setTimeout(120_000)
  await ok('wait', '--text', 'Order')
  const id = await ids()
  await ok('fill', id('textbox "Customer"'), 'Ada "Countess" $HOME')
  await ok('select', id('combobox "Country"'), 'Germany')
  await ok('check', id('checkbox "Accept terms"'))
  // Two buttons start with Save: it names both and clicks neither.
  const ambiguous = await fails('browser-ambiguous-element', 'click', '--role', 'button', '--name', 'Save')
  expect(ambiguous).toContain(id('button "Save order"'))
  expect(ambiguous).toContain(id('button "Save draft"'))
  expect(saves).toBe(0)

  // Console and network record from the first command on.
  await ok('click', id('button "Save order"'))
  await ok('wait', '--text', 'Could not save')
  expect(await ok('console', '--level', 'error')).toContain('save failed 500')
  expect(await ok('network', '--failed', '--clear')).toMatch(/500 canceled POST .*\/api\/save/)
  // Ids hold while the page keeps its document.
  await ok('click', id('button "Save order"'))
  await ok('wait', '--text', 'Saved')
  expect(await oracle('/order', 'document.querySelector("#status").textContent')).toBe('Saved Ada "Countess" $HOME/de/true')
  expect(await ok('network', '--failed')).toBe('(no requests)')
  await ok('check', id('checkbox "Accept terms"'), '--no-checked')
  expect(await oracle('/order', 'document.querySelector("#terms").checked')).toBe(false)
  expect(await ok('attr', id('link "Menu page"'), 'href')).toContain('/menu')
})

test('an id of the page before is refused after a navigation', async () => {
  test.setTimeout(120_000)
  await ok('goto', `${origin}/order`)
  const id = await ids()
  const saveButton = id('button "Save order"')
  const before = saves
  await ok('click', id('link "Menu page"'))
  await ok('wait', '--url', '**/menu')
  await fails('browser-', 'click', saveButton)
  expect(saves).toBe(before)
  await ok('back')
  await ok('wait', '--url', '**/order')
  await ok('forward')
  await ok('wait', '--url', '**/menu')
  expect(await ok('reload')).toContain('/menu')
  await fails('browser-wait-timeout', 'wait', '--text', 'never shown', '--timeout', '300')
})

test('follows a link into the tab it opened and comes back', async () => {
  test.setTimeout(120_000)
  await ok('goto', `${origin}/order`)
  const clicked = await ok('click', '--role', 'link', '--name', 'Help')
  if (!clicked.includes('opened tab t2')) expect(await ok('snapshot')).toContain('opened tab t2')
  await ok('wait', '--text', 'How to order')
  expect(await ok('tab', 'list')).toMatch(/^\*\s+\S+\s+t2\s+page in t1\s+\S+\/help/m)
  // A command meant for the first tab does not act on this one.
  await fails('t1', 'click', '--role', 'button', '--name', 'Was this useful', '--tab', 't1')
  expect(await oracle('/help', 'document.querySelector("button").textContent')).toBe('Was this useful')
  await ok('click', '--role', 'button', '--name', 'Was this useful', '--tab', 't2')
  expect(await oracle('/help', 'document.querySelector("button").textContent')).toBe('Thanks')

  expect(await ok('tab', 'select', 't1')).toContain('/order')
  expect(await ok('tab', 'close', 't2')).toMatch(/closed\s+t2/)
  expect(await ok('snapshot')).toContain('/order')
  await fails('t2', 'tab', 'select', 't2')
})

test('answers the dialogs its clicks open', async () => {
  test.setTimeout(120_000)
  await ok('goto', `${origin}/dialogs`)
  const id = await ids()
  const result = () => oracle('/dialogs', 'document.querySelector("#out").textContent')
  expect(await ok('click', id('button "Delete"'))).toContain('Delete the order?')
  await fails('browser-dialog-open', 'snapshot')
  await ok('dialog', 'dismiss')
  expect(await result()).toBe('kept')
  await ok('click', id('button "Delete"'))
  await ok('dialog', 'accept')
  expect(await result()).toBe('deleted')
  await ok('click', id('button "Rename"'))
  await ok('dialog', 'accept', '--text', 'Q3 order')
  expect(await result()).toBe('named Q3 order')
  await fails('browser-no-dialog', 'dialog', 'accept')
})

test('uploads project files only, and downloads into the workspace', async () => {
  test.setTimeout(120_000)
  await ok('goto', `${origin}/files`)
  const id = await ids()
  const input = (await ok('snapshot')).split('\n').find((line) => line.includes('[file input]'))?.match(/\[id=(\d+)\]/)?.[1]
  expect(input).toBeDefined()
  const got = () => oracle('/files', 'document.querySelector("#got").textContent')
  await fails('outside the files this workspace can read', 'upload', input!, path.join(home, 'private.txt'))
  await fails('browser-upload-single-file-input', 'upload', input!, 'invoice.txt', 'second.txt')
  expect(await got()).toBe('none')
  // Paths are relative to the terminal's folder.
  await ok('upload', input!, 'invoice.txt')
  await expect.poll(got).toBe('invoice.txt:total 42')
  expect(await ok('click', id('button "Choose a file"'))).toContain('cate browser upload chooser')
  await ok('upload', 'chooser', 'second.txt')
  await expect.poll(got).toBe('second.txt:x')

  await ok('download', '/report.csv')
  let listed = ''
  await expect.poll(async () => (listed = await ok('downloads')), { timeout: 20_000 }).toMatch(/completed\s+report\.csv/)
  const saved = /completed\s+report\.csv\s+(\S.*)$/m.exec(listed)![1]
  expect(readFileSync(saved, 'utf8')).toBe('a,b\n1,2\n')
})

test('uses the mouse, the viewport and the page position', async () => {
  test.setTimeout(120_000)
  await ok('goto', `${origin}/menu`)
  await ok('hover', '--role', 'button', '--name', 'Products')
  expect(await ok('find', '--role', 'link', '--name', 'Pricing')).toMatch(/^- link "Pricing"/)
  const shot = /^Screenshot: (.+)$/m.exec(await ok('screenshot'))?.[1]
  expect(shot && existsSync(shot)).toBe(true)
  await ok('drag', '[40,220]', '[160,220]')
  expect(await oracle('/menu', 'document.querySelector("#knob").style.left')).toBe('120px')

  await ok('scroll', 'down', '--pages', '2')
  await expect.poll(() => oracle('/menu', 'scrollY > innerHeight')).toBe(true)
  await ok('viewport', 'custom', '--width', '420', '--height', '700')
  await expect.poll(() => oracle('/menu', '[innerWidth, innerHeight].join("x")')).toBe('420x700')
  await ok('viewport', 'compact')
  await expect.poll(() => oracle('/menu', 'innerWidth')).not.toBe(420)
  await ok('resize', '900', '700')
  await fails('resize', 'resize', '10', '10')
})

test('keeps a long page readable: its start, and the rest in a file', async () => {
  test.setTimeout(120_000)
  const out = await ok('goto', `${origin}/long`)
  expect(out).toContain('Product number 1"')
  expect(out).not.toContain('Product number 600')
  const file = /The full text is in (.+?);/.exec(out)![1]
  const line = readFileSync(file, 'utf8').split('\n').find((candidate) => candidate.includes('"Product number 600"'))
  // An id found by searching the file works, though the element is far off screen.
  await ok('click', /\[id=(\d+)\]/.exec(line!)![1])
  await expect.poll(() => oracle('/long', 'scrollY > 0')).toBe(true)
})
