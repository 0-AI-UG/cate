import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { FileEntry } from '@workspace/files/contract'

const fs = vi.hoisted(() => ({
  dirs: {} as Record<string, Array<{ name: string; isDirectory: boolean }>>,
  readDir: vi.fn(),
  stat: vi.fn(),
  mkdir: vi.fn(),
  workspaces: [] as string[],
}))
vi.mock('@workspace/files/client', () => ({
  fsClient: (workspaceId: string) => {
    fs.workspaces.push(workspaceId)
    return { readDir: fs.readDir, stat: fs.stat, mkdir: fs.mkdir }
  },
}))

import { parentDir, showSavePathDialog } from './SavePathDialog'

const entry = (dir: string, name: string, isDirectory: boolean): FileEntry =>
  ({ name, path: `${dir === '/' ? '' : dir}/${name}`, isDirectory, extension: isDirectory ? '' : name.split('.').pop() ?? '' })

const dialog = () => document.querySelector('[role="dialog"]') as HTMLElement | null
const button = (label: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent === label || b.getAttribute('aria-label') === label) as HTMLButtonElement
/** A row by its label (a detail may follow it). */
const option = (name: string) =>
  [...document.querySelectorAll('[role="option"]')].find((b) => b.textContent?.startsWith(name)) as HTMLButtonElement
const input = (label: string) => document.querySelector(`input[aria-label="${label}"]`) as HTMLInputElement
const flush = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)) })

async function type(element: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(element, value)
    element.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

/** A key pressed where focus is (the name field, mostly). */
async function press(key: string, target: Element = document.activeElement ?? document.body) {
  await act(async () => { target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })) })
  await flush()
}

async function escape() {
  await act(async () => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  await flush()
}

async function submit(element: HTMLInputElement) {
  await act(async () => { element.form!.requestSubmit() })
  await flush()
}

async function open(defaultPath = '/work/notes.md', rootPath = '/work') {
  let result: Promise<string | null> = Promise.resolve(null)
  await act(async () => { result = showSavePathDialog({ workspaceId: 'ws', defaultPath, rootPath }) })
  await flush()
  // Wrapped: returning the promise itself would wait for the dialog to close.
  return { result }
}

beforeEach(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  fs.dirs = {
    '/': [{ name: 'work', isDirectory: true }],
    '/work': [{ name: 'readme.md', isDirectory: false }, { name: 'src', isDirectory: true }],
    '/work/src': [{ name: 'a.ts', isDirectory: false }],
  }
  fs.workspaces = []
  fs.readDir.mockReset().mockImplementation(async (dir: string) => {
    const list = fs.dirs[dir]
    if (!list) throw new Error(`ENOENT: ${dir}`)
    return list.map((e) => entry(dir, e.name, e.isDirectory))
  })
  fs.stat.mockReset().mockImplementation(async (path: string) => {
    const dir = parentDir(path)
    const found = fs.dirs[dir]?.find((e) => `${dir === '/' ? '' : dir}/${e.name}` === path)
    if (!found) throw new Error('ENOENT')
    return { isDirectory: found.isDirectory, isFile: !found.isDirectory, size: 1, mtimeMs: 1 }
  })
  fs.mkdir.mockReset().mockImplementation(async (path: string) => { fs.dirs[path] = [] })
})

afterEach(async () => {
  if (dialog()) await escape()
})

describe('parentDir', () => {
  it('walks up posix and windows paths and stops at the root', () => {
    expect(parentDir('/work/src')).toBe('/work')
    expect(parentDir('/work')).toBe('/')
    expect(parentDir('/')).toBe('/')
    expect(parentDir('C:\\work\\src')).toBe('C:\\work')
    expect(parentDir('C:\\work')).toBe('C:\\')
    expect(parentDir('C:\\')).toBe('C:\\')
  })
})

describe('showSavePathDialog', () => {
  it('opens in the default folder of the workspace, folders then files in one list, and saves a new name on Enter', async () => {
    const { result } = await open()
    expect(fs.workspaces).toContain('ws')
    expect(fs.readDir).toHaveBeenCalledWith('/work')
    expect([...document.querySelectorAll('[data-list-row]')].map((o) => o.textContent)).toEqual(['src', 'readme.md', 'New folder…'])
    expect(document.body.textContent).not.toContain('Files here')
    // Focus is on the list, the name its current row: the rows are numbered from the start.
    expect(document.activeElement).toBe(document.querySelector('[role="listbox"]'))
    expect([...document.querySelectorAll('[data-key]')].map((o) => o.getAttribute('data-key'))).toEqual(['1', '2', '3'])
    expect(document.body.textContent).toContain('1–3Pick')
    expect(document.body.textContent).toContain('EnterSave')
    expect(input('File name').value).toBe('notes.md')
    expect(input('File name').selectionEnd).toBe('notes'.length)
    await press('Enter')
    expect(await result).toBe('/work/notes.md')
    expect(dialog()).toBeNull()
  })

  it('picks a row by its digit; typing goes to the name, and the arrows from it bring the digits back', async () => {
    await open()
    await press('2')
    expect(input('File name').value).toBe('readme.md')
    expect(input('File name').selectionEnd).toBe('readme'.length)
    await press('x')
    expect(document.activeElement).toBe(input('File name'))
    // In the name the digits are typed: no chips.
    expect(document.querySelector('[data-key]')).toBeNull()
    await press('ArrowDown', input('File name'))
    expect(option('src').getAttribute('aria-selected')).toBe('true')
    expect(document.querySelector('[data-key]')).not.toBeNull()
    // ↑ from the first row is back on the name, where Enter saves.
    await press('ArrowUp')
    expect(document.querySelector('[aria-selected="true"]')).toBeNull()
    expect(document.body.textContent).toContain('EnterSave')
  })

  it('enters a folder by click or with the arrows, and goes up with Backspace and through the breadcrumb', async () => {
    const { result } = await open()
    await act(async () => option('src').click())
    await flush()
    expect(fs.readDir).toHaveBeenLastCalledWith('/work/src')
    expect(option('a.ts')).toBeTruthy()
    // Backspace on the list goes up.
    await press('Backspace')
    expect(fs.readDir).toHaveBeenLastCalledWith('/work')
    // Backspace in an empty name goes up too; typing stays in the name.
    await act(async () => option('src').click())
    await flush()
    const name = input('File name')
    await type(name, '')
    await press('Backspace', name)
    expect(fs.readDir).toHaveBeenLastCalledWith('/work')
    await type(input('File name'), 'notes.md')
    await press('ArrowDown', input('File name'))
    expect(option('src').getAttribute('aria-selected')).toBe('true')
    await press('ArrowRight')
    expect(fs.readDir).toHaveBeenLastCalledWith('/work/src')
    await act(async () => button('work').click())
    await flush()
    expect(fs.readDir).toHaveBeenLastCalledWith('/work')
    await press('ArrowDown', input('File name'))
    await press('Enter')
    expect(fs.readDir).toHaveBeenLastCalledWith('/work/src')
    expect(document.body.textContent).toContain('src/notes.md')
    await press('Enter', input('File name'))
    expect(await result).toBe('/work/src/notes.md')
  })

  it('never leaves the root: the breadcrumb starts at it and Backspace stops there', async () => {
    await open('/work/src/notes.md')
    expect([...document.querySelectorAll('nav[aria-label="Folder"] button')].map((b) => b.textContent)).toEqual(['work', 'src'])
    expect(document.body.textContent).toContain('up')
    await type(input('File name'), '')
    await press('Backspace', input('File name'))
    expect(fs.readDir).toHaveBeenLastCalledWith('/work')
    await press('Backspace', input('File name'))
    expect(fs.readDir).toHaveBeenCalledTimes(2)
    expect(fs.readDir).not.toHaveBeenCalledWith('/')
  })

  it('keeps the listing when the current folder is opened again', async () => {
    await open()
    await act(async () => button('work').click())
    await flush()
    expect(option('readme.md')).toBeTruthy()
  })

  it('opens at the root when the default folder lies outside it', async () => {
    await open('/elsewhere/notes.md')
    expect(fs.readDir).toHaveBeenCalledWith('/work')
    expect(fs.readDir).not.toHaveBeenCalledWith('/elsewhere')
  })

  it('creates a folder in place and opens it; Escape leaves the field first', async () => {
    const { result } = await open()
    await act(async () => option('New folder…').click())
    await escape()
    expect(input('New folder name')).toBeNull()
    expect(dialog()).not.toBeNull()
    await act(async () => option('New folder…').click())
    await type(input('New folder name'), 'docs')
    await submit(input('New folder name'))
    expect(fs.mkdir).toHaveBeenCalledWith('/work/docs')
    expect(fs.readDir).toHaveBeenLastCalledWith('/work/docs')
    expect(document.body.textContent).toContain('This folder is empty.')
    await press('Enter', input('File name'))
    expect(await result).toBe('/work/docs/notes.md')
  })

  it('fills the name from a file, marks it, and asks before replacing it', async () => {
    const { result } = await open()
    await act(async () => option('readme.md').click())
    expect(input('File name').value).toBe('readme.md')
    expect(option('readme.md').textContent).toBe('readme.mdsame name')
    await press('Enter', input('File name'))
    expect(dialog()?.textContent).toContain('Replace “readme.md”?')
    expect(dialog()?.textContent).toContain('It already exists in work')
    expect(option('Choose another name').getAttribute('aria-selected')).toBe('true')
    // Choosing another name goes back to the name, its stem selected.
    await press('Enter')
    expect(input('File name').value).toBe('readme.md')
    expect(input('File name').selectionEnd).toBe('readme'.length)
    await press('Enter', input('File name'))
    // Escape goes back too.
    await escape()
    expect(input('File name')).not.toBeNull()
    await press('Enter', input('File name'))
    await press('2')
    expect(await result).toBe('/work/readme.md')
  })

  it('refuses a folder name and a name with a separator', async () => {
    await open()
    await type(input('File name'), 'src')
    await press('Enter', input('File name'))
    expect(document.body.textContent).toContain('“src” is a folder.')
    await type(input('File name'), 'a/b.md')
    await press('Enter', input('File name'))
    expect(document.body.textContent).toContain('can’t contain')
  })

  it('resolves null when cancelled', async () => {
    const { result } = await open()
    await escape()
    expect(await result).toBeNull()
    expect(dialog()).toBeNull()
  })
})
