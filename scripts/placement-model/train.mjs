// Trains the placement model and the suggestions on the example canvases
// (examples.mjs) and writes their weights:
//   npm run train:placement
// Each canvas is played back one thing at a time, through the code that places
// things in the app: where the person put it should rank above every other spot
// Cate could offer, what they connected it to above what they did not. The
// report says how it does on families of canvases left out of the training.

import { build } from 'esbuild'
import { writeFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { examples, families } from './examples.mjs'

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..')

/** The app's own code. */
export async function loadCate() {
  const { outputFiles } = await build({
    stdin: {
      contents: `export * from '@workspace/canvas/contract'; export * from '@workspace/document/contract'; export * from '@workspace/relations/contract'; export { PANEL_DEFINITIONS } from '@panels/definitions'`,
      resolveDir: repo, loader: 'ts',
    },
    tsconfig: path.join(repo, 'tsconfig.json'), bundle: true, write: false, format: 'esm', platform: 'node', logLevel: 'error',
  })
  return import(`data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`)
}

const rectOf = ([x, y, width, height]) => ({ origin: { x, y }, size: { width, height } })
const overlap = (a, b) => {
  const w = Math.min(a.origin.x + a.size.width, b.origin.x + b.size.width) - Math.max(a.origin.x, b.origin.x)
  const h = Math.min(a.origin.y + a.size.height, b.origin.y + b.size.height) - Math.max(a.origin.y, b.origin.y)
  const both = Math.max(0, w) * Math.max(0, h)
  return both / (a.size.width * a.size.height + b.size.width * b.size.height - both)
}
/** A spot is the one the person chose when they mostly cover each other. */
const SAME = 0.5

/** Plays a canvas back. Each thing added for another gives the spots, the
 *  connections and the area to choose from, and what was chosen. */
export function decisions(cate, { family, things }) {
  const C = 'c'
  const roleOf = (type) => cate.PANEL_DEFINITIONS.find((d) => d.type === type)?.relation
  let doc = cate.createDocument()
  const apply = (change) => {
    const { doc: next, error } = cate.applyOp(doc, change)
    if (error) throw new Error(`${family}: ${error.message}`)
    doc = next
  }
  apply({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: '', canvasId: C, fields: {} }, at: { to: 'window', windowId: 'main' } })
  const kinds = new Map()
  const endOf = (id) => ({ kind: kinds.get(id), id })
  const out = { spots: [], links: [], areas: [] }
  for (const [index, t] of things.entries()) {
    const canvas = doc.canvases[C]
    const isItem = ['note', 'skill', 'area'].includes(t.is)
    const kind = isItem ? t.is : 'panel'
    const at = t.at ? rectOf(t.at) : cate.newAreaRect({ x: 0, y: 0 }, t.groups.map((id) => rectOf(things.find((o) => o.id === id).at)))
    const origins = t.for ? [endOf(t.for)] : []
    if (t.for) {
      const { space, hints } = cate.placementContext(doc, canvas, kind === 'panel' ? { kind, type: t.is } : { kind }, origins)
      if (hints.from) {
        const scene = { from: hints.from, things: [...Object.values(space.nodes).map((n) => n.rect), ...space.solids], lines: space.lines ?? [] }
        const view = cate.inflateRect(hints.from.rect, 3000)
        const offered = cate.recommendPlacements(space, null, at.size, { zoom: 1, offset: { x: -view.origin.x, y: -view.origin.y }, containerSize: view.size }, null, 16, isItem, { ...hints, grow: false })
          .map((c) => ({ origin: c.point, size: c.size }))
        const chosen = offered.findIndex((r) => overlap(r, at) > SAME)
        const rects = chosen < 0 ? [at, ...offered] : [offered[chosen], ...offered.filter((_, i) => i !== chosen)]
        out.spots.push({ family, choices: rects.map((r) => cate.spotFeatures(r, scene)), space, hints, size: at.size, fixedSize: isItem, at })
      }
    }
    if (kind !== 'area') {
      const linked = (t.linked ?? [])
      const thing = kind === 'panel' ? { kind, type: t.is } : { kind }
      if (index > 0) for (const { end, features } of cate.linkChoices(doc, canvas, roleOf, thing, at, origins)) out.links.push({ family, features, yes: linked.includes(end.id) })
      const area = cate.areaChoice(doc, canvas, roleOf, at, linked.map(endOf))
      // Whether the person put an area around it next.
      if (area) out.areas.push({ family, features: area.features, yes: things[index + 1]?.groups?.includes(t.id) ?? false })
    }
    kinds.set(t.id, kind)
    if (kind === 'area') apply({ kind: 'addArea', canvasId: C, area: { id: t.id, rect: at, title: t.id } })
    else if (kind === 'note') apply({ kind: 'addNote', canvasId: C, note: { id: t.id, rect: at, text: '' } })
    else if (kind === 'skill') apply({ kind: 'addSkill', canvasId: C, skill: { id: t.id, rect: at, names: [t.id] } })
    else apply({ kind: 'addPanel', record: { id: t.id, type: t.is, title: '', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: `n-${t.id}`, stackId: `s-${t.id}`, rect: at } })
    for (const to of t.linked ?? []) {
      const ends = cate.relationBetween(doc, roleOf, endOf(to), endOf(t.id))
      if (ends) apply({ kind: 'addRelation', relation: { id: `${t.id}-${to}`, ...ends } })
    }
  }
  return out
}

const dot = (a, w) => a.reduce((sum, value, i) => sum + value * w[i], 0)

/** Gradient descent on a convex loss, with a little decay: the same weights on
 *  every run. */
function descend(length, gradient, { steps = 600, rate = 0.5, decay = 1e-3 } = {}) {
  const w = new Float64Array(length)
  const speed = new Float64Array(length).fill(1e-8)
  const g = new Float64Array(length)
  for (let step = 0; step < steps; step++) {
    g.fill(0)
    gradient(w, g)
    for (let i = 0; i < length; i++) {
      const d = g[i] + decay * w[i]
      speed[i] += d * d
      w[i] -= (rate / Math.sqrt(speed[i])) * d
    }
  }
  return [...w]
}

/** Decisions that look the same count once, with how often they came. */
function counted(data, key) {
  const seen = new Map()
  for (const d of data) {
    const k = JSON.stringify(key(d))
    const known = seen.get(k)
    if (known) known.times++
    else seen.set(k, { ...d, times: 1 })
  }
  return [...seen.values()]
}

/** The chosen spot over the others. */
export function trainSpots(data) {
  const length = data[0].choices[0].length
  // How each other spot differs from the chosen one is all that counts.
  const rows = counted(data, (d) => d.choices).map(({ choices: [chosen, ...others], times }) => ({
    times, count: others.length, diff: Float64Array.from(others.flatMap((c) => c.map((value, i) => value - chosen[i]))),
  }))
  return descend(length, (w, g) => {
    for (const { times, count, diff } of rows) {
      const odds = new Float64Array(count)
      let sum = 1
      for (let k = 0; k < count; k++) {
        let score = 0
        for (let i = 0; i < length; i++) score += diff[k * length + i] * w[i]
        sum += odds[k] = Math.exp(Math.min(50, score))
      }
      for (let k = 0; k < count; k++) for (let i = 0; i < length; i++) g[i] += (diff[k * length + i] * odds[k] * times) / sum / data.length
    }
  })
}

/** Yes or no; the last weight is the bias. */
export function trainYesNo(data) {
  const rows = counted(data, (d) => [d.features, d.yes])
  return descend(data[0].features.length + 1, (w, g) => {
    for (const { features, yes, times } of rows) {
      const x = [...features, 1]
      const off = (times * (1 / (1 + Math.exp(-dot(x, w))) - (yes ? 1 : 0))) / data.length
      for (let i = 0; i < x.length; i++) g[i] += x[i] * off
    }
  })
}

const share = (list, test) => (list.length ? list.filter(test).length / list.length : NaN)
const spotRight = (w) => ({ choices }) => choices.every((c, i) => i === 0 || dot(choices[0], w) >= dot(c, w))
const answerRight = (w) => ({ features, yes }) => (dot([...features, 1], w) > 0) === yes
const percent = (n) => (Number.isNaN(n) ? '   -' : `${Math.round(n * 100)}%`.padStart(4))

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const cate = await loadCate()
  const collect = (list) => list.map((e) => decisions(cate, e)).reduce((all, d) => ({ spots: [...all.spots, ...d.spots], links: [...all.links, ...d.links], areas: [...all.areas, ...d.areas] }), { spots: [], links: [], areas: [] })
  const all = collect(examples(15))

  console.log('Right on a family of canvases it was not trained on:\n  family       spot  link  area')
  for (const family of Object.keys(families)) {
    const rest = (list) => list.filter((d) => d.family !== family)
    const own = (list) => list.filter((d) => d.family === family)
    console.log(`  ${family.padEnd(12)}${percent(share(own(all.spots), spotRight(trainSpots(rest(all.spots)))))}  ${percent(share(own(all.links), answerRight(trainYesNo(rest(all.links)))))}  ${percent(share(own(all.areas), answerRight(trainYesNo(rest(all.areas)))))}`)
  }

  const spots = trainSpots(all.spots)
  const links = trainYesNo(all.links)
  const areas = trainYesNo(all.areas)
  const fresh = collect(examples(8, 2))
  console.log(`New variations of all families: spot ${percent(share(fresh.spots, spotRight(spots)))}, link ${percent(share(fresh.links, answerRight(links)))}, area ${percent(share(fresh.areas, answerRight(areas)))} (${all.spots.length} spots, ${all.links.length} links, ${all.areas.length} areas trained on)`)

  const list = (w) => `[${w.map((n) => Number(n.toFixed(3))).join(', ')}]`
  const note = '// Written by `npm run train:placement` from scripts/placement-model/examples.mjs.\n// Do not edit: change an example and train again.\n\n'
  writeFileSync(path.join(repo, 'src/workspace/canvas/contract/placementWeights.ts'), `${note}/** One per \`SPOT_FEATURES\`. */\nexport const SPOT_WEIGHTS: readonly number[] = ${list(spots)}\n`)
  writeFileSync(path.join(repo, 'src/workspace/relations/contract/suggestWeights.ts'), `${note}/** One per feature of \`linkChoices\` and \`areaChoice\`, then the bias. */\nexport const LINK_WEIGHTS: readonly number[] = ${list(links)}\nexport const AREA_WEIGHTS: readonly number[] = ${list(areas)}\n`)
  console.log('spot weights:', cate.SPOT_FEATURES.map((name, i) => `${name} ${spots[i].toFixed(1)}`).join(', '))
  console.log('links', list(links), 'areas', list(areas))
}
