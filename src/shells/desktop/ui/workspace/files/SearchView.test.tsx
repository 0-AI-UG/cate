import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { Simulate } from 'react-dom/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { readFileRefDrag, type SearchFileResult, type SearchOptions } from '@workspace/files/contract'
import { createSearchRunner, type FsClient } from '@workspace/files/client'
import { createSearchStore } from './searchStore'
import { SearchView } from './SearchView'

vi.mock('./gitTree', () => ({ useGitTree: () => undefined }))
vi.mock('./FileTreeNode', () => ({ getFileIcon: () => ({ icon: null, color: 'inherit' }) }))

type Search = ReturnType<FsClient['searchContent']>
interface Run {
  options: SearchOptions
  batch(files: SearchFileResult[]): void
  finish(result: Awaited<Search['done']>): void
}

const file = (path: string, lines: number[]): SearchFileResult => ({
  path: `/repo/${path}`, relativePath: path, matchCount: lines.length,
  lines: lines.map((line) => ({ line, text: 'const needle = 1', ranges: [{ start: 6, end: 12 }] })),
})

let host: HTMLDivElement
let root: Root
let runs: Run[]
let runner: ReturnType<typeof createSearchRunner>
const onOpenMatch = vi.fn()

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  onOpenMatch.mockClear()
  runs = []
  const store = createSearchStore()
  runner = createSearchRunner(store, '/repo', 'w', {
    fs: () => ({
      searchContent(options, onBatch) {
        let finish!: Run['finish']
        const done: Search['done'] = new Promise((resolve) => { finish = resolve })
        runs.push({ options, batch: onBatch, finish })
        return { done, cancel: vi.fn() }
      },
    }),
  })
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => root.render(<SearchView workspaceId="w" rootPath="/repo" store={store} onOpenMatch={onOpenMatch} />))
})

afterEach(async () => {
  await act(async () => root.unmount())
  runner.dispose()
  host.remove()
  vi.unstubAllGlobals()
})

const labelled = <T extends HTMLElement = HTMLElement>(label: string) => host.querySelector<T>(`[aria-label="${label}"]`)!
const click = (label: string) => act(async () => labelled(label).click())
const type = (label: string, value: string) => act(async () => {
  const input = labelled<HTMLInputElement>(label)
  input.value = value
  Simulate.change(input)
})
/** The options of the next search to start. */
const nextRun = async (count: number) => {
  await act(async () => { await vi.waitFor(() => expect(runs).toHaveLength(count), { timeout: 3_000 }) })
  return runs[count - 1]!
}
const rows = (kind: 'file' | 'line') => [...host.querySelectorAll<HTMLElement>(`[data-testid="search-${kind}"]`)]
const lines = () => rows('line').map((row) => `${row.dataset.path}:${row.dataset.line}`)

describe('the search view', () => {
  it('searches again with each match mode, glob and ignore rule the person picks', async () => {
    await type('Search', 'needle')
    expect((await nextRun(1)).options).toEqual({
      query: 'needle', isRegex: false, matchCase: false, wholeWord: false, includes: [], excludes: [], respectIgnore: true,
    })

    await click('Match Case')
    expect((await nextRun(2)).options).toMatchObject({ matchCase: true, wholeWord: false, isRegex: false })
    await click('Match Whole Word')
    expect((await nextRun(3)).options).toMatchObject({ matchCase: true, wholeWord: true, isRegex: false })
    await click('Use Regular Expression')
    expect((await nextRun(4)).options).toMatchObject({ matchCase: true, wholeWord: true, isRegex: true })

    await click('Toggle search details')
    await type('files to include', 'src/**, *.ts')
    await type('files to exclude', 'dist/**')
    expect((await nextRun(5)).options).toMatchObject({ includes: ['src/**', '*.ts'], excludes: ['dist/**'], respectIgnore: true })
    await act(async () => host.querySelector<HTMLButtonElement>('[role="switch"][aria-label="Use ignore files"]')!.click())
    expect((await nextRun(6)).options).toMatchObject({ respectIgnore: false })
  })

  it('counts the matches, and leaves out those dismissed one by one or by file', async () => {
    await type('Search', 'needle')
    const run = await nextRun(1)
    await act(async () => {
      run.batch([file('a.ts', [1, 5]), file('b.ts', [3])])
      run.finish({ stats: { files: 2, matches: 3, truncated: false } })
    })
    expect(host.textContent).toContain('3 results in 2 files')

    await act(async () => rows('line')[0]!.querySelector<HTMLElement>('[aria-label="Dismiss match"]')!.click())
    expect(lines()).toEqual(['/repo/a.ts:5', '/repo/b.ts:3'])
    expect(host.textContent).toContain('2 results in 2 files')

    await act(async () => rows('file')[0]!.querySelector<HTMLElement>('[aria-label="Dismiss file"]')!.click())
    expect(lines()).toEqual(['/repo/b.ts:3'])
    expect(host.textContent).toContain('1 result in 1 file')
  })

  it('moves through the results with the arrow keys and opens a match with Enter', async () => {
    await type('Search', 'needle')
    const run = await nextRun(1)
    await act(async () => run.batch([file('a.ts', [1, 5])]))
    const results = host.querySelector<HTMLElement>('[data-testid="search-results"]')!
    const press = (key: string) => act(async () => { results.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true })) })
    await press('ArrowDown')
    await press('ArrowDown')
    await press('Enter')
    expect(onOpenMatch).toHaveBeenCalledWith('/repo/a.ts', 5, 7)

    // Left on the file's row folds its matches away.
    await press('ArrowUp')
    await press('ArrowUp')
    await press('ArrowLeft')
    expect(lines()).toEqual([])
  })

  it('a dragged match carries its file and the place to open it at', async () => {
    await type('Search', 'needle')
    const run = await nextRun(1)
    await act(async () => run.batch([file('a.ts', [5])]))
    const data = new Map<string, string>()
    const transfer = {
      setData: (format: string, value: string) => { data.set(format, value) },
      getData: (format: string) => data.get(format) ?? '',
      get types() { return [...data.keys()] },
    }
    const drag = new Event('dragstart', { bubbles: true })
    Object.defineProperty(drag, 'dataTransfer', { value: transfer })
    await act(async () => { rows('line')[0]!.dispatchEvent(drag) })
    expect(readFileRefDrag(transfer as unknown as DataTransfer)).toMatchObject({
      refs: [{ workspaceId: 'w', path: '/repo/a.ts' }], location: { path: '/repo/a.ts', line: 5, column: 7 },
    })
  })

  it('says when nothing matches and why a search failed', async () => {
    await type('Search', 'absent')
    const first = await nextRun(1)
    await act(async () => first.finish({ stats: { files: 0, matches: 0, truncated: false } }))
    expect(host.textContent).toContain('No results')

    await type('Search', '(')
    const second = await nextRun(2)
    await act(async () => second.finish({ stats: { files: 0, matches: 0, truncated: false }, error: 'regex parse error' }))
    expect(host.textContent).toContain('regex parse error')
    expect(host.textContent).not.toContain('No results')
  })
})
