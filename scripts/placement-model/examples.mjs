// The learning set: canvases laid out the way we find good. The placement model
// and the suggestions (connections, areas) are trained on nothing else, so this
// file is where their taste is changed. Then: npm run train:placement
//
// A canvas is a list of things in the order a person adds them:
//   { id, is, at: [x, y, width, height], for?, linked? }
// `is` is a panel type, 'note', 'skill' or 'area'; `for` is what was selected
// when it was added; `linked` what it is connected to. An area comes before what
// is put in it; `groups` lists what an area added later goes around.
//
// Each family is a function of `v`, which varies sizes and spacing.

const sizes = { terminal: [640, 400], browser: [640, 500], review: [640, 500], editor: [600, 500], note: [240, 160], skill: [240, 40] }

/** Deterministic random numbers, so training gives the same weights again. */
export function random(seed) {
  let a = seed
  return () => {
    a = (a + 0x6d2b79f5) | 0
    let t = Math.imul(a ^ (a >>> 15), 1 | a)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

const OUTPUTS = ['browser', 'review', 'editor']

function variation(seed) {
  const next = random(seed)
  const int = (lo, hi) => lo + Math.floor(next() * (hi - lo + 1))
  const panel = [int(24, 40) * 20, int(16, 30) * 20]
  return {
    int, pick: (list) => list[int(0, list.length - 1)], chance: (p) => next() < p,
    /** The size panels have on this canvas: they are kept alike. */
    panel, gap: 40,
    size: (is) => (is === 'note' || is === 'skill' ? sizes[is] : panel),
  }
}

const thing = (id, is, x, y, [w, h], more = {}) => ({ id, is, at: [x, y, w, h], ...more })

/** Things under each other from (x, y), each connected to `to`. */
function column(v, prefix, kinds, x, y, to, source = to) {
  return kinds.map((is, i) => {
    const size = v.size(is)
    const out = thing(`${prefix}${i}`, is, x, y, size, { for: i && v.chance(0.4) && (is === 'note' || is === 'skill') ? `${prefix}${i - 1}` : source, linked: [to] })
    y += size[1] + v.gap
    return out
  })
}

const many = (v, lo, hi, make) => Array.from({ length: v.int(lo, hi) }, make)

export const families = {
  /** What an agent works on is on its right, in a column. */
  outputs(v) {
    const [w] = v.panel
    return [thing('agent', 'terminal', 0, 0, v.panel), ...column(v, 'out', many(v, 1, 4, () => v.pick(OUTPUTS)), w + v.gap, 0, 'agent')]
  },
  /** What an agent is told is on its left, in a column, level with it. */
  briefing(v) {
    const [w] = v.panel
    return [
      thing('agent', 'terminal', 0, 0, v.panel),
      ...column(v, 'in', many(v, 1, 4, () => v.pick(['note', 'skill', 'note'])), -240 - v.gap, 0, 'agent'),
      ...column(v, 'out', many(v, 0, 2, () => v.pick(OUTPUTS)), w + v.gap, 0, 'agent'),
    ]
  },
  /** A canvas that runs down: what an agent works on is in a row below it. */
  downward(v) {
    const [w, h] = v.panel
    return [
      thing('agent', 'terminal', 0, 0, v.panel),
      ...many(v, 2, 3, () => v.pick(OUTPUTS)).map((is, i) => thing(`out${i}`, is, i * (w + v.gap), h + v.gap, v.panel, { ...(i ? { for: 'agent' } : {}), linked: ['agent'] })),
    ]
  },
  /** Terminals side by side, nothing to do with each other: rows of two or
   *  three. */
  terminals(v) {
    const [w, h] = v.panel
    const across = v.int(2, 3)
    return Array.from({ length: across * 2 }, (_, i) => thing(`t${i}`, 'terminal', (i % across) * (w + v.gap), Math.floor(i / across) * (h + v.gap), v.panel,
      i ? { for: `t${i % across ? i - 1 : i - across}` } : {}))
  },
  /** One area per task, each with its agent, what that works on and its notes. */
  tasks(v) {
    const [w, h] = v.panel
    const wide = w * 2 + 240 + v.gap * 4
    const tall = h * 2 + v.gap * 3
    return Array.from({ length: v.int(2, 3) }, (_, i) => {
      const x = i * (wide + v.gap)
      const left = x + 240 + v.gap * 2
      return [
        thing(`area${i}`, 'area', x, 0, [wide, tall], i ? { for: `area${i - 1}` } : {}),
        thing(`agent${i}`, 'terminal', left, v.gap, v.panel),
        ...column(v, `out${i}-`, many(v, 1, 2, () => v.pick(OUTPUTS)), left + w + v.gap, v.gap, `agent${i}`),
        ...column(v, `in${i}-`, many(v, 1, 2, () => v.pick(['note', 'skill'])), x + v.gap, v.gap, `agent${i}`),
      ]
    }).flat()
  },
  /** Groups that each get an area once they hold an agent and what it needs. */
  grouped(v) {
    const [w, h] = v.panel
    return Array.from({ length: v.int(2, 4) }, (_, i) => {
      const y = i * (h + 240)
      const members = [
        thing(`agent${i}`, 'terminal', 0, y, v.panel),
        ...column(v, `in${i}-`, [v.pick(['note', 'skill'])], -240 - v.gap, y, `agent${i}`),
        ...column(v, `out${i}-`, [v.pick(OUTPUTS)], w + v.gap, y, `agent${i}`),
      ]
      return [...members, { id: `area${i}`, is: 'area', groups: members.map((m) => m.id) }]
    }).flat()
  },
  /** Agents that hand on to each other, from left to right. */
  handover(v) {
    const [w] = v.panel
    return Array.from({ length: v.int(2, 4) }, (_, i) => thing(`agent${i}`, 'terminal', i * (w + v.gap), 0, v.panel, i ? { for: `agent${i - 1}`, linked: [`agent${i - 1}`] } : {}))
  },
  /** Several agents under each other, each with what it works on in its row. */
  rows(v) {
    const [w, h] = v.panel
    return Array.from({ length: v.int(2, 4) }, (_, i) => [
      thing(`agent${i}`, 'terminal', 0, i * (h + v.gap), v.panel, i ? { for: `agent${i - 1}` } : {}),
      thing(`out${i}`, v.pick(OUTPUTS), w + v.gap, i * (h + v.gap), v.panel, { for: `agent${i}`, linked: [`agent${i}`] }),
    ]).flat()
  },
  /** Something foreign is where it would go: right below instead, never behind
   *  what is in the way. */
  crowded(v) {
    const [w, h] = v.panel
    return [
      thing('other', v.pick(['terminal', ...OUTPUTS]), w + v.gap, 0, v.panel),
      thing('agent', 'terminal', 0, 0, v.panel),
      thing('out', v.pick(OUTPUTS), 0, h + v.gap, v.panel, { for: 'agent', linked: ['agent'] }),
    ]
  },
  /** A line runs where it would go: beside the line, not on it. */
  crossed(v) {
    const [w, h] = v.panel
    return [
      thing('agent0', 'terminal', 0, 0, v.panel),
      thing('agent1', 'terminal', (w + v.gap) * 2, 0, v.panel, { linked: ['agent0'] }),
      thing('out', v.pick(OUTPUTS), 0, h + v.gap, v.panel, { for: 'agent0', linked: ['agent0'] }),
    ]
  },
  /** Notes that belong together, under each other. */
  notes(v) {
    return Array.from({ length: v.int(2, 5) }, (_, i) => thing(`note${i}`, 'note', 0, i * (160 + v.gap), sizes.note, i ? { for: `note${i - 1}` } : {}))
  },
  /** One briefing for two agents: the next note joins it, for both. */
  shared(v) {
    const [, h] = v.panel
    return [
      thing('agent0', 'terminal', 0, 0, v.panel),
      thing('agent1', 'terminal', 0, h + v.gap, v.panel),
      ...Array.from({ length: v.int(2, 3) }, (_, i) => thing(`note${i}`, 'note', -240 - v.gap, i * (160 + v.gap), sizes.note, { for: i ? `note${i - 1}` : 'agent0', linked: ['agent0', 'agent1'] })),
    ]
  },
}

/** The same canvas running to the left: people do both, and what is there
 *  already says which. */
const mirrored = (things) => things.map((t) => (t.at ? { ...t, at: [-t.at[0] - t.at[2], ...t.at.slice(1)] } : t))
/** Families in which the first connected thing shows the side. */
const EITHER_WAY = new Set(['outputs', 'briefing'])

/** `count` variations of every family. */
export function examples(count, seed = 1) {
  return Object.entries(families).flatMap(([family, make], f) => Array.from({ length: count }, (_, i) => {
    const things = make(variation(seed * 7919 + f * 1009 + i))
    // Mirrored, the side is known only from the second thing on.
    const flip = EITHER_WAY.has(family) && i % 3 === 2
    const shown = new Set()
    return {
      family,
      things: (flip ? mirrored(things) : things).map((t) => {
        if (!flip || !t.for) return t
        const side = t.is === 'note' || t.is === 'skill' ? 'items' : 'panels'
        if (shown.has(side)) return t
        shown.add(side)
        const { for: _, ...first } = t
        return first
      }),
    }
  }))
}
