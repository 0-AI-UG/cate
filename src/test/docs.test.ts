// docs/architecture.md is the only document about how Cate is built, and it
// stays short: behaviour is pinned by tests, not described (its sections
// "Tests define behaviour" and "Changing this document").

import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { describe, expect, it } from 'vitest'

const root = path.resolve(__dirname, '../..')
const MAX_LINES = 400

/** Every tracked file, deleted ones left out: a person's own notes and reports
 *  in the checkout are no business of this test. */
const files = execFileSync('git', ['ls-files'], { cwd: root, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 })
  .split('\n')
  .filter((file) => file && fs.existsSync(path.join(root, file)))

const read = (file: string) => fs.readFileSync(path.join(root, file), 'utf8')

/** Documents for people who use or contribute to Cate, and the skills it ships. */
const ALLOWED = [/^README(\.[\w-]+)?\.md$/, /^(AGENTS|CHANGELOG|CLAUDE|CONTRIBUTING)\.md$/, /^ios\/README\.md$/, /^skills\//, /^docs\/architecture\.md$/]

describe('documentation', () => {
  it(`the architecture stays under ${MAX_LINES} lines`, () => {
    expect(read('docs/architecture.md').split('\n').length).toBeLessThan(MAX_LINES)
  })

  it('there is no other document: pin behaviour with a test instead', () => {
    const documents = files.filter((file) => /\.mdx?$/.test(file) || file.startsWith('docs/'))
    expect(documents.filter((file) => !ALLOWED.some((allowed) => allowed.test(file)))).toEqual([])
  })

  it('CLAUDE.md and AGENTS.md only point to the architecture', () => {
    for (const file of ['CLAUDE.md', 'AGENTS.md']) {
      const lines = read(file).trim().split('\n')
      expect(lines).toHaveLength(1)
      expect(lines[0]).toContain('docs/architecture.md')
    }
  })

  it('code never cites a section number of the architecture', () => {
    const code = files.filter((file) => /\.(tsx?|[cm]?js|swift|sh|ya?ml)$/.test(file))
    expect(code.filter((file) => /architecture(\.md)?,? (sections? )?D?\d/i.test(read(file)))).toEqual([])
  })

  it('the architecture names every module there is, and none that is gone', () => {
    const folders = (dir: string) => fs.readdirSync(path.join(root, dir), { withFileTypes: true }).filter((entry) => entry.isDirectory()).map((entry) => entry.name).sort()
    const text = read('docs/architecture.md')
    const table = text.slice(text.indexOf('| Layer | Contains |'), text.indexOf('Every module has the same shape'))
    const layers = Object.fromEntries([...table.matchAll(/^\| `(\w+)` \| (.+) \|$/gm)].map(([, layer, modules]) => [layer!, modules!.split(', ').sort()]))
    expect(layers).toEqual(Object.fromEntries(Object.keys(layers).map((layer) => [layer, folders(`src/${layer}`)])))
    const beside = folders('src').filter((folder) => !(folder in layers))
    expect(beside.filter((folder) => !text.includes(`\`src/${folder}/\``))).toEqual([])
  })

  it('each function the architecture calls the home of a concern is exported there', () => {
    const homes = [...read('docs/architecture.md').matchAll(/((?:`\w+`, )*`\w+`) \(`(\w+\/\w+)`\)/g)]
      .flatMap(([, names, module]) => [...names!.matchAll(/\w+/g)].map(([name]) => ({ name, module: module! })))
    expect(homes.length).toBeGreaterThan(10)
    const exported = ({ name, module }: { name: string; module: string }) => files.some((file) =>
      file.startsWith(`src/${module}`) && /\.tsx?$/.test(file) && new RegExp(`^export (async )?(function|const|class|interface|type) ${name}\\b`, 'm').test(read(file)))
    expect(homes.filter((home) => !exported(home))).toEqual([])
  })
})
