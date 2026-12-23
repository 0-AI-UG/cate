import { parseFrontmatter } from './skillFrontmatter.mjs'
// =============================================================================
// build-skills-index.mjs - crawl registry/sources.json and emit the curated
// skills-index.json that the Cate app fetches. Run by the skills-index GitHub
// Action (with GITHUB_TOKEN for a 5000/hr rate limit). Mirrors the discovery
// logic in src/workspace/skills/runtime/githubCrawl.ts (kept standalone so it runs as plain
// node with no build step).
// =============================================================================

import { readFile, writeFile, readdir } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
import path from 'node:path'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(__dirname, '..')
const SOURCES_PATH = path.join(REPO_ROOT, 'registry', 'sources.json')
const INDEX_PATH = path.join(REPO_ROOT, 'registry', 'skills-index.json')

const TOKEN = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || ''

function authHeaders() {
  const h = { Accept: 'application/vnd.github+json', 'User-Agent': 'Cate-skills-index' }
  if (TOKEN) h.Authorization = `Bearer ${TOKEN}`
  return h
}

function slugify(name) {
  return (
    name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 64).replace(/-+$/g, '') || 'skill'
  )
}

function parseRepo(repo) {
  const cleaned = repo.trim().replace(/^(https?:\/\/)?(www\.)?github\.com\//, '').replace(/\.git$/, '').replace(/\/+$/, '')
  const [owner, name] = cleaned.split('/')
  if (!owner || !name) throw new Error(`Invalid repo: ${repo}`)
  return { owner, name }
}

/** A few tries: one lost answer among thousands must not cost a skill. */
async function fetchAgain(url, headers) {
  for (let tries = 1; ; tries++) {
    const res = await fetch(url, { headers, signal: AbortSignal.timeout(20_000) }).catch((err) => { if (tries === 3) throw err })
    if (res && (tries === 3 || (res.status !== 429 && res.status < 500))) return res
    await new Promise((done) => setTimeout(done, tries * 1000))
  }
}

async function ghJson(url) {
  const res = await fetchAgain(url, authHeaders())
  if (!res.ok) throw new Error(`GitHub ${res.status} for ${url}`)
  return res.json()
}

async function rawText(owner, name, ref, p) {
  const segs = p.split('/').map(encodeURIComponent).join('/')
  const res = await fetchAgain(
    `https://raw.githubusercontent.com/${owner}/${name}/${encodeURIComponent(ref)}/${segs}`,
    TOKEN ? { Authorization: `Bearer ${TOKEN}`, 'User-Agent': 'Cate-skills-index' } : { 'User-Agent': 'Cate-skills-index' },
  )
  if (!res.ok) throw new Error(`raw ${res.status} for ${p}`)
  return res.text()
}

/** Whether a file is a skill of the source: under its path, and in no hidden
 *  folder or test fixture there (a repo's own tooling, copies for one agent,
 *  retired skills). */
export function isSourceSkill(p, base) {
  if (p.split('/').pop() !== 'SKILL.md' || (base && !p.startsWith(`${base}/`))) return false
  return !p.slice(base ? base.length + 1 : 0).split('/').slice(0, -1).some((dir) => /^(\..*|tests?|fixtures|node_modules|deprecated)$/.test(dir))
}

/** SKILL.md files of a repo read at once. */
const READS_AT_ONCE = 8
const SOURCES_AT_ONCE = 6

async function crawlSource(src) {
  const { owner, name } = parseRepo(src.repo)
  const meta = await ghJson(`https://api.github.com/repos/${owner}/${name}`).catch(() => null)
  const ref = src.ref || meta?.default_branch || 'main'
  const base = (src.path ?? '').replace(/^\/+|\/+$/g, '')
  const tree = await ghJson(
    `https://api.github.com/repos/${owner}/${name}/git/trees/${encodeURIComponent(ref)}?recursive=1`,
  )
  const skillMds = (tree.tree ?? []).filter(
    (t) => t.type === 'blob' && isSourceSkill(t.path, base),
  )
  const read = async (t) => {
    const dir = t.path.includes('/') ? t.path.slice(0, t.path.lastIndexOf('/')) : ''
    let skillName = dir.split('/').pop() || name
    let description = ''
    let tags = []
    try {
      const { fm, tags: tg } = parseFrontmatter(await rawText(owner, name, ref, t.path))
      if (fm.name) skillName = fm.name
      // Collapse block-scalar newlines so the catalog blurb is one clean line.
      if (fm.description) description = fm.description.replace(/\s+/g, ' ').trim()
      tags = tg
    } catch {
      /* keep dir-derived name */
    }
    return {
      id: `${src.id}/${slugify(skillName)}`,
      name: skillName,
      description,
      tags,
      format: 'skill-md',
      source: { repo: `${owner}/${name}`, ref, path: dir },
      stars: meta?.stargazers_count,
      updatedAt: meta?.pushed_at,
      provenance: 'curated',
      sourceId: src.id,
    }
  }
  const out = []
  for (let i = 0; i < skillMds.length; i += READS_AT_ONCE) {
    out.push(...(await Promise.all(skillMds.slice(i, i + READS_AT_ONCE).map(read))))
  }
  return out
}

// First-party skills live in THIS repo. GitHub's recursive tree API truncates
// large repos (Cate is one), so a remote crawl can silently miss them - read
// them straight off disk instead, so Cate's own skills are always indexed.
async function walkSkillMds(dir) {
  const out = []
  let dirents
  try {
    dirents = await readdir(dir, { withFileTypes: true })
  } catch {
    return out
  }
  for (const d of dirents) {
    const full = path.join(dir, d.name)
    if (d.isDirectory()) out.push(...(await walkSkillMds(full)))
    else if (d.name === 'SKILL.md') out.push(full)
  }
  return out
}

async function localSkills(src) {
  const { owner, name } = parseRepo(src.repo)
  const base = (src.path ?? '').replace(/^\/+|\/+$/g, '')
  const root = base ? path.join(REPO_ROOT, base) : REPO_ROOT
  const out = []
  for (const full of await walkSkillMds(root)) {
    const dir = path.relative(REPO_ROOT, path.dirname(full)).split(path.sep).join('/')
    let skillName = dir.split('/').pop() || name
    let description = ''
    let tags = []
    try {
      const { fm, tags: tg } = parseFrontmatter(await readFile(full, 'utf-8'))
      if (fm.name) skillName = fm.name
      if (fm.description) description = fm.description.replace(/\s+/g, ' ').trim()
      tags = tg
    } catch {
      /* keep dir-derived name */
    }
    out.push({
      id: `${src.id}/${slugify(skillName)}`,
      name: skillName,
      description,
      tags,
      format: 'skill-md',
      source: { repo: `${owner}/${name}`, ref: src.ref || 'main', path: dir },
      provenance: 'curated',
      sourceId: src.id,
    })
  }
  return out
}

/** What a source gives the index: what was found, else what the last index had
 *  of it, so a repo that failed, moved or changed its layout does not drop out
 *  unseen. The warning shows on the workflow run. */
export function foundOrKept(src, found, previous, error) {
  if (found.length) return found
  const kept = previous.filter((s) => s.sourceId === src.id)
  console.log(`::warning title=Skill source ${src.repo}::${error ?? `no SKILL.md under "${src.path ?? ''}"`}; kept ${kept.length} skill(s) of the last index`)
  return kept
}

const MIN_STARS = 10_000

// Dedupe by id, apply the quality floors, and stamp first-party entries. Pure so
// it can be unit-tested against the exact filter logic the index ships with.
export function curateSkills(skills, firstPartyIds, trustedIds = new Set()) {
  const isFirstParty = (s) => firstPartyIds.has(s.sourceId)
  // The same skill can appear at two paths in a repo (e.g. a second copy whose
  // SKILL.md has empty frontmatter), and since the id is repo+name it collides.
  // Keep one entry per id - prefer the one that actually carries a description -
  // so the catalog has no duplicate ids (which otherwise break list rendering).
  const byId = new Map()
  for (const s of skills) {
    const prev = byId.get(s.id)
    if (!prev || (!prev.description && s.description)) byId.set(s.id, s)
  }
  const deduped = [...byId.values()]
  if (deduped.length !== skills.length) {
    console.log(`Deduped ${skills.length - deduped.length} duplicate id(s)`)
  }
  // Quality floor: drop entries with no frontmatter description (no search
  // signal, render as broken rows) and from repos under MIN_STARS. Keeps the
  // catalog selective - only well-adopted, documented skills ship. First-party
  // sources (Cate's own) and `trusted` ones (the maker of a tool publishes the
  // skills for it) skip the star floor, but NOT the description floor: a
  // descriptionless skill renders as a broken row no matter who authored it.
  const described = deduped.filter((s) => s.description && s.description.trim())
  if (described.length !== deduped.length) {
    console.log(`Dropped ${deduped.length - described.length} entr(ies) with no description`)
  }
  const curated = described.filter((s) => isFirstParty(s) || trustedIds.has(s.sourceId) || (s.stars ?? 0) >= MIN_STARS)
  if (curated.length !== described.length) {
    console.log(`Dropped ${described.length - curated.length} entr(ies) under ${MIN_STARS} stars`)
  }
  // Stamp first-party entries so the UI can pin them without hardcoding a
  // source id - the `firstParty` flag on the source flows through to the entry.
  const stamped = curated.map((s) => (isFirstParty(s) ? { ...s, firstParty: true } : s))
  // Stable order so the committed index has minimal diffs.
  stamped.sort((a, b) => a.id.localeCompare(b.id))
  return stamped
}

async function main() {
  const { sources } = JSON.parse(await readFile(SOURCES_PATH, 'utf-8'))
  const previous = await readFile(INDEX_PATH, 'utf-8').then((text) => JSON.parse(text).skills ?? [], () => [])
  // `build-skills-index.mjs <source id>…` reads only those again.
  const only = process.argv.slice(2)
  const crawl = async (src) => {
    if (only.length && !only.includes(src.id)) return previous.filter((s) => s.sourceId === src.id)
    try {
      const found = src.firstParty ? await localSkills(src) : await crawlSource(src)
      console.log(`${src.repo}: ${found.length} skill(s)${src.firstParty ? ' (local)' : ''}`)
      return foundOrKept(src, found, previous)
    } catch (err) {
      return foundOrKept(src, [], previous, err.message)
    }
  }
  const bySource = new Map()
  const queue = [...sources]
  await Promise.all(Array.from({ length: SOURCES_AT_ONCE }, async () => {
    for (let src = queue.shift(); src; src = queue.shift()) bySource.set(src.id, await crawl(src))
  }))
  const skills = sources.flatMap((src) => bySource.get(src.id))
  const firstPartyIds = new Set(sources.filter((s) => s.firstParty).map((s) => s.id))
  const trustedIds = new Set(sources.filter((s) => s.trusted).map((s) => s.id))
  const stamped = curateSkills(skills, firstPartyIds, trustedIds)
  const index = { generatedAt: new Date().toISOString(), skills: stamped }
  // A line a skill: small to fetch, and a diff shows what changed.
  await writeFile(INDEX_PATH, `{"generatedAt":${JSON.stringify(index.generatedAt)},"skills":[\n${index.skills.map((s) => JSON.stringify(s)).join(',\n')}\n]}\n`)
  console.log(`Wrote ${stamped.length} skill(s) to ${INDEX_PATH}`)
}

// Only run the crawl when invoked as a script, not when imported by a test.
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((err) => {
    console.error(err)
    process.exit(1)
  })
}
