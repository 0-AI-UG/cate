import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { entry, installFakeSkills, workspaceSkill } from '../../../../../test/skillsRuntime'
import { installMockClientUi } from '../../../../../test/clientUi'
import { ContextMenuHost } from '../../kernel/interaction'
import { SKILL_DRAG_TYPE } from '@workspace/skills/client'
import { SkillsToolbarMenu } from './SkillsToolbarMenu'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let root: Root
let host: HTMLDivElement
let fake: ReturnType<typeof installFakeSkills>
let ui: ReturnType<typeof installMockClientUi>
const onPlace = vi.fn()

const CATALOG = [entry('cat/docx', 'anthropics/skills', { name: 'docx', description: 'Word files', stars: 12_000 }), entry('cat/theme', 'cate/cate', { name: 'cate-theme', firstParty: true })]

async function open(init: Parameters<typeof installFakeSkills>[1]): Promise<void> {
  fake = installFakeSkills('ws', init)
  await act(async () => root.render(<>
    <SkillsToolbarMenu workspaceId="ws" onPlace={onPlace} renderTrigger={({ ref, onClick }) => <button ref={ref} onClick={onClick}>Skills</button>} />
    <ContextMenuHost />
  </>))
  trigger().focus()
  await act(async () => trigger().click())
  await act(async () => {})
}

const trigger = () => [...host.querySelectorAll('button')].find((b) => b.textContent === 'Skills')!
const menu = () => document.body.querySelector<HTMLElement>('[data-skills-menu]')
const list = () => menu()!.querySelector<HTMLElement>('[role=listbox]')!
const rows = () => [...menu()!.querySelectorAll<HTMLElement>('[role=option]')]
const row = (name: string) => rows().find((r) => r.querySelector('span')?.textContent === name)!
const names = () => rows().map((r) => r.querySelector('span')!.textContent)
const key = (value: string, target: HTMLElement = list()) => act(async () => { target.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true })) })
const point = (el: HTMLElement) => act(async () => { el.dispatchEvent(new MouseEvent('mousemove', { bubbles: true })) })
const inRow = (name: string, label: string) => row(name).querySelector<HTMLButtonElement>(`[aria-label="${label}"]`)!
const menuRows = () => [...document.body.querySelectorAll<HTMLButtonElement>('[data-context-menu] [role=menuitem]')]
const search = (text: string) => act(async () => {
  const input = menu()!.querySelector('input')!
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text)
  input.dispatchEvent(new Event('input', { bubbles: true }))
})

beforeEach(() => {
  onPlace.mockClear()
  ui = installMockClientUi()
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
})
afterEach(() => { act(() => root.unmount()); fake.remove(); document.body.innerHTML = '' })

it('lists the workspace and the catalog, with what matters about each', async () => {
  await open({ installed: [workspaceSkill('pdf'), workspaceSkill('mine', { id: undefined, source: undefined }), workspaceSkill('old', { state: 'missing' })], index: CATALOG })
  expect(names()).toEqual(['pdf', 'mine', 'old', 'cate-theme', 'docx'])
  expect(row('mine').textContent).toContain('Local')
  expect(row('old').textContent).toContain('Not installed')
  expect(row('docx').textContent).toContain('★ 12k')
  expect(fake.skills.rescan).toHaveBeenCalled()
})

it('takes keys as soon as it opens, places an installed skill and closes, giving focus back', async () => {
  await open({ installed: [workspaceSkill('pdf')], index: CATALOG })
  expect(document.activeElement).toBe(list())
  await key('1')
  expect(onPlace).toHaveBeenCalledWith({ name: 'pdf' })
  await act(() => new Promise<void>((done) => { setTimeout(done, 300) }))
  expect(menu()).toBeNull()
  expect(document.activeElement).toBe(trigger())
})

it('places a catalog skill and stays open while it installs', async () => {
  await open({ index: CATALOG })
  await key('ArrowDown'); await key('ArrowDown'); await key('Enter')
  expect(onPlace).toHaveBeenCalledWith({ name: 'docx', install: expect.objectContaining({ id: 'cat/docx' }) })
  await act(async () => fake.emit([workspaceSkill('docx', { id: 'cat/docx', state: 'installing' })]))
  expect(names()).toEqual(['docx', 'cate-theme'])
  expect(row('docx').getAttribute('aria-busy')).toBe('true')
})

it('installs without placing from the row button', async () => {
  await open({ index: CATALOG })
  await point(row('docx'))
  await act(async () => inRow('docx', 'Install').click())
  expect(fake.skills.install).toHaveBeenCalledWith({ skill: expect.objectContaining({ id: 'cat/docx' }) })
  expect(onPlace).not.toHaveBeenCalled()
  expect(menu()).not.toBeNull()
})

it('searches both groups, closed ones too', async () => {
  await open({ installed: [workspaceSkill('pdf')], index: CATALOG })
  await act(async () => [...menu()!.querySelectorAll<HTMLButtonElement>('[aria-expanded]')].find((b) => b.textContent?.startsWith('Catalog'))!.click())
  expect(names()).toEqual(['pdf'])
  await search('word')
  expect(names()).toEqual(['docx'])
  await key('Enter', menu()!.querySelector('input')!)
  expect(onPlace).toHaveBeenCalledWith(expect.objectContaining({ name: 'docx' }))
  await search('nothing like it')
  expect(menu()!.textContent).toContain('No skills found')
})

it('offers in the menu only what applies, and uninstalls after asking', async () => {
  ui.confirm.mockResolvedValue(true)
  await open({ installed: [workspaceSkill('pdf'), workspaceSkill('mine', { id: undefined, source: undefined })], index: CATALOG })
  const openMenu = (name: string) => act(async () => { row(name).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
  await openMenu('docx')
  expect(menuRows().map((r) => r.textContent)).toEqual(['Place on Canvas', 'Install', 'Open on GitHub'])
  await act(async () => menuRows()[2].click())
  expect(ui.openExternal).toHaveBeenCalledWith('https://github.com/anthropics/skills/tree/main/cat/docx')
  await openMenu('mine')
  expect(menuRows().map((r) => r.textContent)).toEqual(['Place on Canvas', 'Uninstall…'])
  await key('Escape', document.activeElement as HTMLElement)
  await openMenu('pdf')
  expect(menuRows().map((r) => r.textContent)).toEqual(['Place on Canvas', 'Update', 'Open on GitHub', 'Uninstall…'])
  await act(async () => menuRows()[3].click())
  expect(fake.skills.uninstall).toHaveBeenCalledWith({ name: 'pdf' })
})

it('carries the skill when a row is dragged out', async () => {
  await open({ installed: [workspaceSkill('pdf')] })
  const setData = vi.fn()
  const drag = new Event('dragstart', { bubbles: true })
  Object.defineProperty(drag, 'dataTransfer', { value: { setData, effectAllowed: '' } })
  await act(async () => { row('pdf').dispatchEvent(drag) })
  expect(setData).toHaveBeenCalledWith(SKILL_DRAG_TYPE, JSON.stringify({ workspaceId: 'ws', name: 'pdf' }))
})

it('draws a large catalog in steps', async () => {
  await open({ index: Array.from({ length: 1000 }, (_, i) => entry(`cat/s${i}`, 'o/r', { name: `s${String(i).padStart(4, '0')}` })) })
  expect(rows()).toHaveLength(60)
  expect(menu()!.textContent).toContain('1000')
  await key('End')
  expect(rows()).toHaveLength(120)
})

it('says when the workspace is not trusted or the catalog cannot be loaded', async () => {
  await open({ trusted: false })
  expect(menu()!.textContent).toContain('isn’t trusted')
  expect(fake.skills.index).not.toHaveBeenCalled()
  act(() => root.unmount()); fake.remove()
  root = createRoot(host)
  fake = installFakeSkills('ws', {})
  const failing = fake
  failing.skills.index.mockRejectedValueOnce(new Error('offline'))
  await act(async () => root.render(<SkillsToolbarMenu workspaceId="ws" onPlace={onPlace} renderTrigger={({ ref, onClick }) => <button ref={ref} onClick={onClick}>Skills</button>} />))
  await act(async () => trigger().click())
  await act(async () => {})
  expect(menu()!.textContent).toContain('Couldn’t load the catalog')
  await act(async () => [...menu()!.querySelectorAll('button')].find((b) => b.textContent === 'Retry')!.click())
  expect(failing.skills.index).toHaveBeenLastCalledWith({ refresh: true })
  expect(menu()!.textContent).not.toContain('Couldn’t load the catalog')
})
