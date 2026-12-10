/* global window, document, location, performance, requestAnimationFrame, cancelAnimationFrame, setTimeout, clearTimeout, setInterval, clearInterval, URL, Blob, Image, URLSearchParams */
// Canvas host for the WebContentsView testbed. A DOM world moved by a CSS
// transform holds N browser panels; each panel's content area is a <webview>
// (mode "webview") or an empty slot over which main positions a native
// WebContentsView ("follow": every frame; "swap": only at rest, with a
// capturePage() placeholder <img> underneath).
const params = new URLSearchParams(location.search)
const mode = params.get('mode')
const FIXTURE = params.get('fixture')
const ipc = window.bedIpc
const world = document.getElementById('world')
const menu = document.getElementById('menu')
const POS = [[70, 60], [710, 60], [70, 440], [710, 440]]
const W = 560, H = 320, RING = 24, SETTLE_MS = 150
const VIEWPORT = { x: 0, y: 0, width: 1400, height: 820 }
const wall = () => performance.timeOrigin + performance.now()

let panels = []
let tx = 0, ty = 0, s = 1

function rectOf(el) {
  const r = el.getBoundingClientRect()
  return { x: r.x, y: r.y, width: r.width, height: r.height }
}
const rectsNow = () => panels.map(p => rectOf(p.content))
const intersects = (a, b) => a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
const inside = r => r.x >= VIEWPORT.x && r.y >= VIEWPORT.y && r.x + r.width <= VIEWPORT.width && r.y + r.height <= VIEWPORT.height

function setTransform(motion) {
  world.style.transform = `translate(${tx}px,${ty}px) scale(${s})`
  if (motion) onMotion()
}

// ---- follow mode: setBounds every frame the rect changes ----
const follow = { seq: 0, sent: new Map(), acks: [], last: '', frames: null }
function followFrame() {
  if (panels.length && mode === 'follow') {
    const rects = rectsNow()
    const key = JSON.stringify(rects) + s
    if (key !== follow.last) {
      follow.last = key
      const seq = ++follow.seq
      follow.sent.set(seq, rects)
      ipc.send('wcv:layout', { seq, sentAt: wall(), rects, zoom: s, show: true })
    }
    if (follow.frames) follow.frames.push({ at: wall(), seq: follow.seq })
  }
  requestAnimationFrame(followFrame)
}
if (mode === 'follow') requestAnimationFrame(followFrame)

// ---- swap mode: live view at rest, placeholder in motion ----
const swap = { visible: false, moving: false, settle: null, seq: 0, events: [], captureOnHide: true }
const shots = []
function overlapped() {
  if (menu.style.display !== 'block') return false
  const m = rectOf(menu)
  return rectsNow().some(r => intersects(r, m))
}
function shouldShow() {
  return panels.length > 0 && !swap.moving && s >= 0.25 && !overlapped() && rectsNow().every(inside)
}
function onMotion() {
  if (mode !== 'swap') return
  if (!swap.moving) { swap.moving = true; reconcile() }
  clearTimeout(swap.settle)
  swap.settle = setTimeout(() => { swap.moving = false; reconcile() }, SETTLE_MS)
}
function reconcile() {
  if (mode !== 'swap') return
  const want = shouldShow()
  if (want === swap.visible) return
  swap.visible = want
  const seq = ++swap.seq
  const ev = { kind: want ? 'show' : 'hide', seq, reqAt: performance.now(), reqWall: wall(), zoom: s }
  if (!want) ev.placeholderAgeMs = panels.map(p => p.shotCapturedAt ? ev.reqWall - p.shotCapturedAt : null)
  swap.events.push(ev)
  if (want) ipc.send('wcv:show', { seq, rects: rectsNow(), zoom: s })
  else ipc.send('wcv:hide', { seq, captureOnHide: swap.captureOnHide })
}

ipc.on('wcv:ack', ack => {
  const now = performance.now()
  if (ack.kind === 'layout') follow.acks.push({ seq: ack.seq, appliedAt: ack.appliedAt, ackAt: now, boundsMs: ack.boundsMs, zoomMs: ack.zoomMs })
  else {
    const ev = swap.events.find(e => e.seq === ack.seq)
    if (ev) Object.assign(ev, { ackAt: now, mainReceivedWall: ack.receivedAt, mainAppliedWall: ack.appliedAt, boundsMs: ack.boundsMs, zoomMs: ack.zoomMs })
  }
})

ipc.on('wcv:shot', async shot => {
  const receivedAt = performance.now()
  const url = URL.createObjectURL(new Blob([shot.jpeg], { type: 'image/jpeg' }))
  const probe = new Image()
  probe.src = url
  try { await probe.decode() } catch { URL.revokeObjectURL(url); return }
  const p = panels[shot.i]
  if (!p || !p.img) { URL.revokeObjectURL(url); return }
  p.img.src = url
  if (p.shotUrl) URL.revokeObjectURL(p.shotUrl)
  p.shotUrl = url
  p.shotCapturedAt = shot.capturedAt
  shots.push({ i: shot.i, reason: shot.reason, capturedAt: shot.capturedAt, receivedAt, decodedAt: performance.now(), decodeMs: performance.now() - receivedAt, bytes: shot.jpeg.byteLength, size: [probe.naturalWidth, probe.naturalHeight] })
})

let responseWaiter = null
ipc.on('wcv:response', message => { responseWaiter?.(message) })

// ---- setup ----
async function setup(count) {
  world.innerHTML = ''
  panels.forEach(p => p.shotUrl && URL.revokeObjectURL(p.shotUrl))
  panels = []
  tx = 0; ty = 0; s = 1; setTransform(false)
  swap.visible = false; swap.moving = false; follow.last = ''
  for (let i = 0; i < count; i++) {
    const [x, y] = POS[i]
    const ring = document.createElement('div')
    ring.className = 'ring'
    Object.assign(ring.style, { left: `${x - RING}px`, top: `${y - RING}px`, width: `${W + 2 * RING}px`, height: `${H + 2 * RING}px` })
    const content = document.createElement('div')
    content.className = 'content'
    content.dataset.panel = String(i)
    Object.assign(content.style, { left: `${x}px`, top: `${y}px`, width: `${W}px`, height: `${H}px` })
    world.append(ring, content)
    const panel = { content, img: null, webview: null, shotUrl: null, shotCapturedAt: null }
    if (mode === 'webview') {
      const webview = document.createElement('webview')
      webview.setAttribute('partition', 'persist:page')
      webview.setAttribute('webpreferences', 'backgroundThrottling=no')
      webview.setAttribute('src', FIXTURE)
      content.append(webview)
      panel.webview = webview
      panel.loaded = new Promise(resolve => webview.addEventListener('did-finish-load', resolve, { once: true }))
    } else if (mode === 'swap') {
      panel.img = document.createElement('img')
      panel.img.alt = ''
      content.append(panel.img)
    }
    panels.push(panel)
  }
  if (mode === 'webview') await Promise.all(panels.map(p => p.loaded))
  else {
    await ipc.invoke('wcv:create', count)
    follow.last = '' // resend layout now that the views exist
    if (mode === 'swap') reconcile()
  }
  return { count, rects: rectsNow() }
}

function setMenu(visible) {
  menu.style.display = visible ? 'block' : 'none'
  reconcile()
  return rectOf(menu)
}

function summarize(values) {
  const sorted = [...values].sort((a, b) => a - b)
  const at = q => sorted.length ? sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))] : null
  return { count: sorted.length, p50: at(0.5), p95: at(0.95), p99: at(0.99), max: sorted.at(-1) ?? null, over25: sorted.filter(v => v > 25).length, over50: sorted.filter(v => v > 50).length }
}

function rectError(a, b) {
  return Math.max(Math.abs(a.x - b.x), Math.abs(a.y - b.y), Math.abs(a.width - b.width), Math.abs(a.height - b.height))
}

// ---- gesture: 16 ms input timer independent of rAF, rAF collector ----
async function runGesture({ action, durationMs = 4000, recoveryMs = 2000, waitResponse = false, captureOnHide = true }) {
  swap.captureOnHide = captureOnHide
  let response = null
  if (waitResponse) {
    response = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('GitHub 200 response exceeded 30s')), 30000)
      responseWaiter = message => { clearTimeout(timer); responseWaiter = null; if (message.error) reject(new Error(message.error)); else resolve(message) }
    })
  }
  const frames = []
  const eventsBefore = swap.events.length
  const shotsBefore = shots.length
  follow.frames = []
  const ackBase = follow.acks.length
  const startedWall = Date.now()
  const started = performance.now()
  let previous = started, active = true, raf = 0, inputs = 0
  const frame = now => {
    frames.push({ t: now - started, dt: now - previous, active })
    previous = now
    raf = requestAnimationFrame(frame)
  }
  raf = requestAnimationFrame(frame)
  const x0 = tx
  const timer = setInterval(() => {
    inputs++
    const t = Math.min(performance.now() - started, durationMs)
    if (action === 'pan') tx = x0 + 50 * Math.sin(2 * Math.PI * t / 1000) + 30 * t / durationMs
    else s = 1 - 0.2 * t / durationMs - 0.15 * Math.sin(2 * Math.PI * t / 1000)
    setTransform(true)
  }, 16)
  if (waitResponse) ipc.send('wcv:release')
  await new Promise(resolve => setTimeout(resolve, durationMs))
  clearInterval(timer)
  if (action === 'pan') tx = x0 + 30; else s = 0.8
  setTransform(true)
  active = false
  const activeEndedAt = performance.now() - started
  await new Promise(resolve => setTimeout(resolve, recoveryMs))
  cancelAnimationFrame(raf)
  const followFrames = follow.frames
  follow.frames = null

  const gaps = frames.filter(f => f.active).map(f => f.dt)
  const recovery = frames.filter(f => !f.active).map(f => f.dt)
  const events = swap.events.slice(eventsBefore).map(e => {
    const from = e.reqAt - started, to = (e.ackAt ?? e.reqAt) - started + 250
    const span = frames.filter(f => f.t >= from && f.t <= to + 0).map(f => f.dt)
    return { ...e, reqT: from, ackLatencyMs: e.ackAt != null ? e.ackAt - e.reqAt : null, hitchMaxMs: span.length ? Math.max(...span) : null, hitchFrames: span.length }
  })
  let followStats = null
  if (mode === 'follow') {
    const acks = follow.acks.slice(ackBase)
    const errors = [], behind = []
    for (const f of followFrames) {
      let applied = null
      for (const a of acks) if (a.appliedAt <= f.at) applied = a; else break
      if (!applied) continue
      const want = follow.sent.get(f.seq), have = follow.sent.get(applied.seq)
      if (!want || !have) continue
      errors.push(Math.max(...want.map((r, i) => rectError(r, have[i]))))
      behind.push(f.seq - applied.seq)
    }
    followStats = {
      layoutsSent: acks.length,
      boundsMs: summarize(acks.map(a => a.boundsMs)),
      zoomMs: summarize(acks.map(a => a.zoomMs)),
      rectErrorPx: summarize(errors),
      seqBehind: summarize(behind),
      framesCompared: errors.length,
    }
  }
  return {
    action, startedWall, endedWall: Date.now(), activeEndedAt, durationMs, recoveryMs, inputs,
    frameTime: summarize(gaps), recoveryTime: summarize(recovery), rafPerSec: gaps.length / (durationMs / 1000),
    frames, events, shots: shots.slice(shotsBefore), followStats, response,
    final: { tx, ty, s }, dpr: window.devicePixelRatio, innerWidth: window.innerWidth, innerHeight: window.innerHeight,
  }
}

async function collectRest(ms) {
  const shotsBefore = shots.length
  const gaps = []
  const started = performance.now()
  let previous = started, raf = 0
  const frame = now => { gaps.push(now - previous); previous = now; raf = requestAnimationFrame(frame) }
  raf = requestAnimationFrame(frame)
  await new Promise(resolve => setTimeout(resolve, ms))
  cancelAnimationFrame(raf)
  return { frameTime: summarize(gaps), rafPerSec: gaps.length / (ms / 1000), shots: shots.slice(shotsBefore) }
}

function resetView() {
  tx = 0; ty = 0; s = 1
  setTransform(true)
}

window.__bed = {
  mode, setup, setMenu, runGesture, collectRest, resetView,
  rects: rectsNow,
  state: () => ({ visible: swap.visible, moving: swap.moving, tx, ty, s, panels: panels.map(p => ({ hasShot: !!p.shotUrl, shotCapturedAt: p.shotCapturedAt })), shotsTotal: shots.length }),
  ring: RING,
}
