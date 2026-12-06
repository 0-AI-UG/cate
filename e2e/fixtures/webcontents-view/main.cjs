/* global require, process, performance, setInterval, clearInterval, clearTimeout, setTimeout, __dirname, global */
/* eslint @typescript-eslint/no-require-imports: "off" */
// Standalone Electron testbed: browser panels on a CSS-transformed canvas, as
// <webview> guests (mode "webview"), as WebContentsViews that follow the
// transform with setBounds every frame (mode "follow"), or as WebContentsViews
// that are live only at rest and replaced by a capturePage() placeholder while
// the canvas moves or DOM overlaps them (mode "swap"). Independent of Cate's
// bundles; see docs/performance/webcontents-view-canvas-2026-12-06.md.
const { app, BrowserWindow, WebContentsView, ipcMain, session } = require('electron')
const fs = require('node:fs')
const path = require('node:path')

const mode = process.env.WCV_MODE
if (!['webview', 'follow', 'swap'].includes(mode)) throw new Error('WCV_MODE must be webview, follow or swap')
const dataDir = process.env.WCV_DATA
fs.mkdirSync(dataDir, { recursive: true })
app.setPath('userData', dataDir)
app.commandLine.appendSwitch('deadline-to-synchronize-surfaces', '0') // as Cate ships
if (process.platform === 'darwin') app.setActivationPolicy('regular')

const wall = () => performance.timeOrigin + performance.now()
const PARTITION = 'persist:page'
const CAPTURE_INTERVAL_MS = Number(process.env.WCV_CAPTURE_INTERVAL_MS || 1000)
const CAPTURE_QUALITY = 80

let win = null
const views = [] // { view, visible, zoom, timer, capturing }
const guests = [] // webview guest webContents, in attach order
const captures = [] // { i, reason, startedAt, durMs, encMs, bytes, ok, error }
const layoutCalls = [] // follow mode: per setBounds batch
const samples = []
const lags = [] // browser-process main-thread stalls: { at (Date.now at end), gapMs }
const response = { held: null, timer: null, info: null }

app.on('web-contents-created', (_e, contents) => {
  if (contents.getType() !== 'webview') return
  guests.push(contents)
  contents.once('destroyed', () => { const i = guests.indexOf(contents); if (i >= 0) guests.splice(i, 1) })
})

function target(i = 0) {
  return mode === 'webview' ? guests[i] : views[i]?.view.webContents
}

function send(channel, data) {
  if (win && !win.isDestroyed()) win.webContents.send(channel, data)
}

async function capture(i, reason) {
  const entry = views[i]
  if (!entry || entry.capturing) return
  entry.capturing = true
  const startedAt = wall()
  const record = { i, reason, startedAt, ok: false }
  try {
    const image = await entry.view.webContents.capturePage()
    record.durMs = wall() - startedAt
    const encStart = wall()
    const jpeg = image.toJPEG(CAPTURE_QUALITY)
    record.encMs = wall() - encStart
    record.bytes = jpeg.length
    record.size = image.getSize()
    record.ok = !image.isEmpty()
    if (record.ok) send('wcv:shot', { i, reason, capturedAt: startedAt, jpeg })
  } catch (error) {
    record.error = String(error)
  } finally {
    entry.capturing = false
    captures.push(record)
  }
}

function scheduleCaptures(i) {
  const entry = views[i]
  clearInterval(entry.timer)
  entry.timer = null
  if (mode !== 'swap' || !entry.visible) return
  void capture(i, 'periodic')
  entry.timer = setInterval(() => { if (entry.visible) void capture(i, 'periodic') }, CAPTURE_INTERVAL_MS)
}

function applyRect(entry, rect, zoom) {
  const t0 = wall()
  entry.view.setBounds({ x: Math.round(rect.x), y: Math.round(rect.y), width: Math.round(rect.width), height: Math.round(rect.height) })
  const t1 = wall()
  let zoomMs = 0
  // Chromium page zoom is per origin: read the live factor, another view may have changed it.
  if (Math.abs(entry.view.webContents.getZoomFactor() - zoom) > 1e-4) {
    entry.view.webContents.setZoomFactor(zoom)
    entry.zoom = zoom
    zoomMs = wall() - t1
  }
  return { boundsMs: t1 - t0, zoomMs }
}

function destroyViews() {
  for (const entry of views.splice(0)) {
    clearInterval(entry.timer)
    win.contentView.removeChildView(entry.view)
    entry.view.webContents.close()
  }
}

const FIXTURE = 'data:text/html,' + encodeURIComponent(fs.readFileSync(path.join(__dirname, 'page.html'), 'utf8'))

ipcMain.handle('wcv:create', async (event, count) => {
  if (event.sender !== win.webContents) return
  destroyViews()
  await Promise.all(Array.from({ length: count }, async (_, i) => {
    const view = new WebContentsView({ webPreferences: {
      partition: PARTITION, sandbox: true, contextIsolation: true, nodeIntegration: false, backgroundThrottling: false,
    } })
    view.setBackgroundColor('#ffffff')
    // On-screen bounds so macOS starts rendering; hidden until the host lays it out.
    view.setBounds({ x: 0, y: 0, width: 400, height: 300 })
    view.setVisible(false)
    win.contentView.addChildView(view)
    view.webContents.on('dom-ready', () => view.webContents.setBackgroundThrottling(false))
    views[i] = { view, visible: false, zoom: 1, timer: null, capturing: false }
    await view.webContents.loadURL(FIXTURE)
    view.webContents.setZoomFactor(1)
  }))
  return { count: views.length }
})

// follow mode: one batch of rects per host animation frame
ipcMain.on('wcv:layout', (event, msg) => {
  if (event.sender !== win.webContents) return
  const receivedAt = wall()
  let boundsMs = 0, zoomMs = 0
  msg.rects.forEach((rect, i) => {
    const entry = views[i]
    if (!entry) return
    const cost = applyRect(entry, rect, msg.zoom)
    boundsMs += cost.boundsMs; zoomMs += cost.zoomMs
    if (msg.show && !entry.visible) { entry.view.setVisible(true); entry.visible = true }
  })
  const appliedAt = wall()
  layoutCalls.push({ seq: msg.seq, sentAt: msg.sentAt, receivedAt, appliedAt, boundsMs, zoomMs })
  send('wcv:ack', { kind: 'layout', seq: msg.seq, receivedAt, appliedAt, boundsMs, zoomMs })
})

// swap mode: hide every view; the DOM placeholder is already underneath
ipcMain.on('wcv:hide', (event, msg) => {
  if (event.sender !== win.webContents) return
  const receivedAt = wall()
  views.forEach((entry, i) => {
    if (!entry.visible) return
    if (msg.captureOnHide) void capture(i, 'on-hide')
    entry.view.setVisible(false)
    entry.visible = false
    clearInterval(entry.timer); entry.timer = null
  })
  send('wcv:ack', { kind: 'hide', seq: msg.seq, receivedAt, appliedAt: wall() })
})

// swap mode: lay out at rest (bounds + page zoom), then show
ipcMain.on('wcv:show', (event, msg) => {
  if (event.sender !== win.webContents) return
  const receivedAt = wall()
  let boundsMs = 0, zoomMs = 0
  msg.rects.forEach((rect, i) => {
    const entry = views[i]
    if (!entry) return
    const cost = applyRect(entry, rect, msg.zoom)
    boundsMs += cost.boundsMs; zoomMs += cost.zoomMs
    entry.view.setVisible(true)
    entry.visible = true
    scheduleCaptures(i)
  })
  send('wcv:ack', { kind: 'show', seq: msg.seq, receivedAt, appliedAt: wall(), boundsMs, zoomMs })
})

ipcMain.on('wcv:release', event => {
  if (event.sender !== win.webContents) return
  clearTimeout(response.timer)
  if (response.info) response.info.releasedAt = wall()
  response.held?.({}); response.held = null
})

function summarizeMetrics() {
  const metrics = app.getAppMetrics()
  const ws = m => m.memory.workingSetSize / 1024
  const byType = {}
  for (const m of metrics) byType[m.type] = (byType[m.type] || 0) + ws(m)
  return {
    at: Date.now(), focused: !!win && !win.isDestroyed() && win.isFocused(),
    totalMiB: metrics.reduce((s, m) => s + ws(m), 0),
    gpuMiB: metrics.filter(m => m.type === 'GPU').reduce((s, m) => s + ws(m), 0),
    cpuPercent: metrics.reduce((s, m) => s + m.cpu.percentCPUUsage, 0),
    gpuCpuPercent: metrics.filter(m => m.type === 'GPU').reduce((s, m) => s + m.cpu.percentCPUUsage, 0),
    processCount: metrics.length, byType, pids: metrics.map(m => m.pid),
  }
}

global.__wcv = {
  mode,
  snapshot: () => ({ mode, versions: process.versions, focused: win.isFocused(), contentBounds: win.getContentBounds(),
    views: views.map(e => ({ bounds: e.view.getBounds(), visible: e.visible, zoom: e.zoom, focused: e.view.webContents.isFocused() })),
    guestCount: guests.length, response: response.info }),
  samplesSince: since => samples.filter(s => s.at >= since),
  capturesSince: since => captures.filter(c => c.startedAt >= since),
  lagsSince: since => lags.filter(l => l.at >= since),
  layoutCallsSince: since => layoutCalls.filter(c => c.receivedAt >= since),
  allPids: () => [...new Set(samples.flatMap(s => s.pids))],
  focusWindow: () => { app.show(); win.show(); app.focus({ steal: true }); win.focus(); return win.isFocused() },
  inspect: async (i = 0) => {
    const wc = target(i)
    let timer
    try {
      return await Promise.race([wc.executeJavaScript(`({ url: location.href, title: document.title, readyState: document.readyState,
        visibilityState: document.visibilityState, hasFocus: document.hasFocus(), innerWidth, innerHeight, dpr: devicePixelRatio,
        textLength: document.body ? document.body.innerText.length : 0, drawnFrames: window.drawnFrames ?? null, keys: window.keys ?? null,
        activeId: document.activeElement && document.activeElement.id })`).then(v => ({ ...v, focusedWc: wc.isFocused(), zoomFactor: wc.getZoomFactor() })),
        new Promise((_r, reject) => { timer = setTimeout(() => reject(new Error('inspect exceeded 8s')), 8000) })])
    } finally { clearTimeout(timer) }
  },
  focusInput: async (i = 0) => {
    const wc = target(i)
    wc.focus()
    await wc.executeJavaScript('document.getElementById("i").focus(); true')
    return wc.isFocused()
  },
  typeKey: (ch, i = 0) => {
    const wc = target(i)
    wc.sendInputEvent({ type: 'keyDown', keyCode: ch })
    wc.sendInputEvent({ type: 'char', keyCode: ch })
    wc.sendInputEvent({ type: 'keyUp', keyCode: ch })
  },
  navigate: (url, i = 0) => {
    const wc = target(i)
    response.info = { url, requestedAt: wall(), webContentsId: wc.id }
    session.fromPartition(PARTITION).webRequest.onHeadersReceived({ urls: ['https://github.com/*'] }, (details, callback) => {
      if (details.webContentsId === wc.id && details.resourceType === 'mainFrame' && details.statusCode === 200 && !response.info.responseAt) {
        response.info.responseAt = wall()
        response.held = callback
        response.timer = setTimeout(() => { response.info.failure = 'release handshake exceeded 5s'; response.held?.({}); response.held = null }, 5000)
        send('wcv:response', { ...response.info })
      } else {
        if (details.resourceType === 'mainFrame' && details.statusCode >= 400) {
          response.info.failure = `HTTP ${details.statusCode}`
          send('wcv:response', { ...response.info, error: response.info.failure })
        }
        callback({})
      }
    })
    wc.once('did-finish-load', () => { response.info.finishedAt = wall() })
    wc.once('did-fail-load', (_e, code, desc, _url, mainFrame) => { if (mainFrame && code !== -3) response.info.failure = `${code} ${desc}` })
    void wc.loadURL(url).catch(error => { response.info.failure = String(error) })
  },
  shutdown: () => { clearInterval(sampler); destroyViews() },
}

let sampler = null
app.whenReady().then(async () => {
  win = new BrowserWindow({ width: 1400, height: 820, useContentSize: true, show: true, backgroundColor: '#1e1e1e', webPreferences: {
    preload: path.join(__dirname, 'preload.cjs'), sandbox: true, contextIsolation: true, nodeIntegration: false,
    webviewTag: mode === 'webview', backgroundThrottling: false,
  } })
  sampler = setInterval(() => samples.push(summarizeMetrics()), 250)
  let lastTick = performance.now()
  setInterval(() => { const now = performance.now(); if (now - lastTick > 20) lags.push({ at: Date.now(), gapMs: now - lastTick }); lastTick = now }, 5)
  await win.loadFile(path.join(__dirname, 'host.html'), { query: { mode, fixture: FIXTURE } })
  app.show(); win.show(); app.focus({ steal: true }); win.focus()
})
app.on('window-all-closed', () => app.quit())
