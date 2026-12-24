import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import type { SkillRepoPreview } from '@workspace/skills/contract'
import { entry, installFakeSkills, workspaceSkill } from '../../../../../test/skillsRuntime'
import { installMockClientUi } from '../../../../../test/clientUi'
import { ActionBar, ActionBarFlyout, ContextMenuHost, useActionBarFlyout } from '../../kernel/interaction'
import { applyOp, createDocument, MAIN_WINDOW, type DocChange } from '@workspace/document/contract'
import { attachTestWorkspace } from '../../../../../test/clientWorkspace'
import { SkillsMenu } from './SkillsMenu'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let root: Root
let host: HTMLDivElement
let fake: ReturnType<typeof installFakeSkills>
let ui: ReturnType<typeof installMockClientUi>
const onOpenFile = vi.fn()
const onDragSkill = vi.fn()

function Popup(): JSX.Element {
  const flyout = useActionBarFlyout()
  return (
    <div {...flyout.trigger}>
      <button onClick={flyout.show}>Skills</button>
      <ActionBarFlyout flyout={flyout}><SkillsMenu workspaceId="ws" onOpenFile={onOpenFile} onDragSkill={onDragSkill} onPin={flyout.pin} /></ActionBarFlyout>
    </div>
  )
}

async function open(init: Parameters<typeof installFakeSkills>[1]): Promise<void> {
  fake = installFakeSkills('ws', init)
  await act(async () => root.render(
    <>
      <ActionBar><Popup /></ActionBar>
      <ContextMenuHost />
    </>,
  ))
  trigger().focus()
  await act(async () => trigger().click())
  await act(async () => {})
}

const trigger = () => [...host.querySelectorAll('button')].find((b) => b.textContent === 'Skills')!
const menu = () => document.body.querySelector<HTMLElement>('[data-skills-menu]')
const list = () => menu()!.querySelector<HTMLElement>('[role=listbox]')!
const rows = () => [...menu()!.querySelectorAll<HTMLElement>('[role=option]:not([aria-expanded])')]
const row = (name: string) => rows().find((r) => r.querySelector('span')?.textContent === name)!
const names = () => rows().map((r) => r.querySelector('span')!.textContent)
const key = (value: string, target: HTMLElement = list()) => act(async () => { target.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true })) })
const closed = () => act(() => new Promise<void>((done) => { setTimeout(done, 300) }))

beforeEach(() => {
  onOpenFile.mockClear()
  onDragSkill.mockClear()
  ui = installMockClientUi()
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
})
afterEach(() => { act(() => root.unmount()); fake.remove(); document.body.innerHTML = '' })

it('lists only the workspace\'s skills, saying when one is off, and a way to add more', async () => {
  await open({ installed: [workspaceSkill('pdf'), workspaceSkill('old', { state: 'missing' }), workspaceSkill('new', { state: 'installing' })] })
  expect(names()).toEqual(['pdf', 'old', 'new', 'Add skill…'])
  expect(row('pdf').textContent).toBe('pdfowner/repo')
  expect(row('old').textContent).toContain('Not installed')
  expect(row('new').getAttribute('aria-busy')).toBe('true')
  expect(fake.skills.rescan).toHaveBeenCalled()
  expect(fake.skills.index).not.toHaveBeenCalled()
})

it('takes keys as soon as it opens; they open a row\'s menu, a click on it does nothing', async () => {
  await open({ installed: [workspaceSkill('pdf')] })
  expect(document.activeElement).toBe(list())
  await act(async () => row('pdf').click())
  expect(menuRows()).toEqual([])
  await key('1')
  expect(menuRows()).toEqual(['Open on GitHub', 'Copy Path', 'Update', 'Uninstall…'])
  expect(onDragSkill).not.toHaveBeenCalled()
  await key('Escape', document.body)
  await key('Escape', document.body)
  await closed()
  expect(menu()).toBeNull()
  expect(document.activeElement).toBe(trigger())
})

const menuRows = () => [...document.body.querySelectorAll('[data-context-menu] [role^=menuitem]')].map((r) => r.textContent)
const group = (repo: string) => [...menu()!.querySelectorAll<HTMLElement>('[aria-expanded]')].find((b) => b.textContent!.startsWith(repo))!

it('says which repository a skill comes from, in one flat list', async () => {
  await open({ installed: [workspaceSkill('a', { source: { repo: 'o/one', ref: 'main', path: '' } }), workspaceSkill('mine', { id: undefined, source: undefined })] })
  expect(names()).toEqual(['a', 'mine', 'Add skill…'])
  expect(row('a').textContent).toBe('ao/one')
  expect(row('mine').textContent).toBe('mine')
  expect(menu()!.querySelector('[aria-expanded="true"]')).toBeNull()
})

it('opens a skill\'s file from its row, and its page from its menu', async () => {
  await open({ installed: [workspaceSkill('pdf')] })
  await act(async () => { row('pdf').dispatchEvent(new MouseEvent('mousemove', { bubbles: true })) })
  await action('pdf', 'Open on GitHub')
  expect(ui.openExternal).toHaveBeenCalledWith('https://github.com/owner/repo/tree/main/pdf')
  await act(async () => { row('pdf').dispatchEvent(new MouseEvent('mousemove', { bubbles: true })) })
  await act(async () => row('pdf').querySelector<HTMLButtonElement>('[aria-label="Open SKILL.md"]')!.click())
  expect(onOpenFile).toHaveBeenCalledWith('/w/.cate/skills/pdf/SKILL.md')
})

const type = (text: string) => act(async () => {
  const input = menu()!.querySelector('input')!
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text)
  input.dispatchEvent(new Event('input', { bubbles: true }))
})
const action = async (skill: string, label: string) => {
  await act(async () => { row(skill).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
  await act(async () => [...document.body.querySelectorAll<HTMLButtonElement>('[data-context-menu] [role=menuitem]')].find((r) => r.textContent === label)!.click())
}
const add = () => act(async () => row('Add skill…').click())

it('finds a skill in the catalog, adds it and stays, placing nothing', async () => {
  await open({ installed: [workspaceSkill('pdf')], index: [entry('cat/pdf', 'o/r', { name: 'pdf' }), entry('cat/docx', 'o/r', { name: 'docx', description: 'Word files' }), entry('cat/zip', 'o/r', { name: 'zip' })] })
  await add()
  expect(names()).toEqual(['docx', 'pdf', 'zip', 'Add repository…', 'Back'])
  expect(row('pdf').textContent).toContain('Added')
  await type('word')
  expect(names()).toEqual(['docx', 'Add repository…', 'Back'])
  await act(async () => row('docx').click())
  expect(fake.skills.install).toHaveBeenCalledWith({ skill: expect.objectContaining({ id: 'cat/docx' }) })
  await act(async () => fake.emit([workspaceSkill('pdf'), workspaceSkill('docx')]))
  expect(row('docx').textContent).toContain('Added')
  expect(onDragSkill).not.toHaveBeenCalled()
})

it('drags a catalog skill out, and shows that rows can be dragged', async () => {
  await open({ installed: [workspaceSkill('pdf')], index: [entry('cat/docx', 'o/r', { name: 'docx' })] })
  expect(row('pdf').querySelector('[data-drag-grip]')).not.toBeNull()
  expect(row('Add skill…').querySelector('[data-drag-grip]')).toBeNull()
  await add()
  expect(row('docx').querySelector('[data-drag-grip]')).not.toBeNull()
  await act(async () => { row('docx').dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 })) })
  expect(onDragSkill).toHaveBeenCalledWith(expect.anything(), { name: 'docx', install: expect.objectContaining({ id: 'cat/docx' }) })
})

it('lists the catalog by repository, closed until opened, and orders and narrows it from one menu', async () => {
  await open({ index: [entry('cat/a', 'o/low', { name: 'a', stars: 1 }), entry('cat/b', 'o/high', { name: 'b', stars: 9 })] })
  await add()
  const repos = () => [...menu()!.querySelectorAll('[aria-expanded]')].map((b) => b.textContent).filter((text) => text?.startsWith('o/'))
  expect([repos(), names()]).toEqual([['o/high1', 'o/low1'], ['Add repository…', 'Back']])
  await act(async () => group('o/low').click())
  expect(names()).toEqual(['a', 'Add repository…', 'Back'])
  const filter = async (label: string) => {
    await act(async () => menu()!.querySelector<HTMLButtonElement>('[aria-label="Filter and order"]')!.click())
    await act(async () => [...document.body.querySelectorAll<HTMLButtonElement>('[data-context-menu] [role^=menuitem]')].find((r) => r.textContent === label)!.click())
  }
  await filter('Name')
  expect(repos()).toEqual(['o/high1', 'o/low1'])
  await filter('Updated in the Last 30 Days')
  expect(menu()!.textContent).toContain('No skills found')
  expect(menu()!.querySelector('[aria-label="Filter and order"]')!.getAttribute('aria-pressed')).toBe('true')
})

it('numbers the repositories: a digit opens and closes one, → and ← too, and it stays the active row', async () => {
  await open({ index: [entry('cat/a', 'o/one', { name: 'a', stars: 9 }), entry('cat/b', 'o/two', { name: 'b' })] })
  await add()
  const numbered = () => [...menu()!.querySelectorAll<HTMLElement>('[role=option]')].map((r) => `${r.dataset.key} ${r.querySelector('span')!.textContent}`)
  const activeRow = () => menu()!.querySelector('[aria-selected=true]')
  expect(numbered()).toEqual(['1 o/one', '2 o/two', '3 Add repository…', '4 Back'])
  await key('2')
  expect(numbered()).toEqual(['1 o/one', '2 o/two', '3 b', '4 Add repository…', '5 Back'])
  expect(activeRow()).toBe(group('o/two'))
  await key('ArrowLeft')
  expect(numbered()).toHaveLength(4)
  await key('ArrowRight')
  expect(names()).toContain('b')
  // A search has its repositories open, and Enter takes its first skill.
  await type('a')
  await enter()
  expect(fake.skills.install).toHaveBeenCalledWith({ skill: expect.objectContaining({ id: 'cat/a' }) })
  await act(async () => group('o/one').click())
  expect(names()).not.toContain('a')
})

it('draws a part of a large catalog, and goes back to the skills', async () => {
  await open({ index: Array.from({ length: 60 }, (_, i) => entry(`cat/s${i}`, 'o/r', { name: `s${i}` })) })
  await add()
  // One repository is open; a search draws its first rows.
  expect(rows()).toHaveLength(62)
  await type('s')
  expect(rows()).toHaveLength(52)
  expect(menu()!.textContent).toContain('10 more, type to find one')
  await act(async () => row('Back').click())
  expect(names()).toEqual(['Add skill…'])
})

const repoAction = async (repo: string, label: string) => {
  await act(async () => menu()!.querySelector<HTMLButtonElement>(`[aria-label="${repo} actions"]`)!.click())
  await act(async () => [...document.body.querySelectorAll<HTMLButtonElement>('[data-context-menu] [role=menuitem]')].find((r) => r.textContent === label)!.click())
}
const found = (...skills: [string, boolean][]): SkillRepoPreview => ({
  repo: 'o/new', skills: skills.map(([name, inCatalog]) => ({ name, description: '', source: { repo: 'o/new', ref: 'main', path: name }, inCatalog })),
})
const alert = () => menu()!.querySelector('[role=alert]')?.textContent
const enter = () => key('Enter', menu()!.querySelector('input')!)

it('removes any repository of the catalog, after asking', async () => {
  ui.confirm.mockResolvedValueOnce(false).mockResolvedValue(true)
  await open({ index: [entry('cur/a', 'o/curated', { provenance: 'curated' })] })
  await add()
  await repoAction('o/curated', 'Remove…')
  expect(fake.skills.removeSource).not.toHaveBeenCalled()
  await repoAction('o/curated', 'Remove…')
  expect(fake.skills.removeSource).toHaveBeenCalledWith({ repo: 'o/curated' })
  expect(fake.skills.index).toHaveBeenCalledTimes(2)
})

it('lists a repository that could not be read, saying why', async () => {
  await open({ index: [entry('cat/a', 'o/r')], sources: [{ id: 's', repo: 'me/gone', error: 'GitHub has no me/gone' }] })
  await add()
  expect(group('me/gone').textContent).toBe('me/goneFailed')
  await act(async () => group('me/gone').click())
  expect(menu()!.textContent).toContain('GitHub has no me/gone')
  await repoAction('me/gone', 'Try Again')
  expect(fake.skills.index).toHaveBeenLastCalledWith({ refresh: true })
})

it('says what a repository has before adding it, then shows it open', async () => {
  await open({ index: [entry('s/x', 'o/new', { name: 'x' }), entry('cat/a', 'o/r', { name: 'a' })], preview: found(['x', false], ['y', true]) })
  await add()
  await act(async () => row('Add repository…').click())
  // As in every list: it has the focus, and a paste goes to the field.
  expect(document.activeElement).toBe(list())
  await act(async () => { list().dispatchEvent(new KeyboardEvent('keydown', { key: 'v', metaKey: true, bubbles: true })) })
  expect(document.activeElement).toBe(menu()!.querySelector('input'))
  await type('https://github.com/o/new/tree/main/skills')
  await enter()
  expect(fake.skills.previewSource).toHaveBeenCalledWith({ repo: 'o/new', ref: 'main', path: 'skills' })
  expect(fake.skills.addSource).not.toHaveBeenCalled()
  expect(row('Add o/new').textContent).toContain('1 skill')
  expect(rows().map((r) => r.dataset.key)).toEqual(['1', '2'])
  await key('1')
  expect(fake.skills.addSource).toHaveBeenCalledWith({ repo: 'o/new', ref: 'main', path: 'skills' })
  expect(names()).toEqual(['x', 'Add repository…', 'Back'])
})

it('adds nothing when a repository has nothing new, and says what is wrong', async () => {
  await open({ preview: found(['y', true]) })
  await add()
  await act(async () => row('Add repository…').click())
  await type('nonsense')
  expect(names()).toEqual(['Back'])
  await enter()
  expect(alert()).toContain('owner/repo')
  await type('o/new')
  await enter()
  expect(alert()).toBe('The catalog has o/new already.')
  fake.skills.previewSource.mockRejectedValueOnce(new Error('GitHub has no o/no'))
  await type('o/no')
  await enter()
  expect(alert()).toBe('GitHub has no o/no')
  expect(names()).toEqual(['Look up o/no', 'Back'])
  await key('Escape', document.body)
  expect(names()).toEqual(['Add repository…', 'Back'])
})

it('puts removed repositories back', async () => {
  await open({ removed: ['o/a', 'o/b'] })
  await add()
  await act(async () => row('Add repository…').click())
  await act(async () => row('Restore 2 removed').click())
  expect(fake.skills.restoreSources).toHaveBeenCalled()
  expect(names()).toEqual(['Add repository…', 'Back'])
})

it('offers to try again when the catalog cannot be loaded', async () => {
  await open({ index: [entry('cat/docx', 'o/r', { name: 'docx' })] })
  fake.skills.index.mockRejectedValueOnce(new Error('offline'))
  await add()
  expect(menu()!.querySelector('[role=alert]')!.textContent).toBe('offline')
  await act(async () => row('Try again').click())
  expect(fake.skills.index).toHaveBeenLastCalledWith({ refresh: true })
  expect(names()).toEqual(['docx', 'Add repository…', 'Back'])
})

it('updates and, after asking, uninstalls a skill from its row', async () => {
  ui.confirm.mockResolvedValue(true)
  await open({ installed: [workspaceSkill('pdf')] })
  await action('pdf', 'Update')
  expect(fake.skills.install).toHaveBeenCalledWith({ skill: expect.objectContaining({ id: 'cat/pdf' }) })
  await action('pdf', 'Uninstall…')
  expect(fake.skills.uninstall).toHaveBeenCalledWith({ name: 'pdf' })
})

it('says where else an uninstall takes the skill from', async () => {
  let doc = createDocument()
  const rect = { origin: { x: 0, y: 0 }, size: { width: 240, height: 40 } }
  const changes: DocChange[] = [
    { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: 'c', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
    ...['one', 'two'].map((id): DocChange => ({ kind: 'addSkill', canvasId: 'c', skill: { id, names: ['pdf'], rect } })),
  ]
  for (const change of changes) doc = applyOp(doc, change).doc
  const { detach } = attachTestWorkspace('ws', doc)
  try {
    await open({ installed: [workspaceSkill('pdf')] })
    await action('pdf', 'Uninstall…')
    expect(ui.confirm).toHaveBeenCalledWith('Uninstall pdf? This deletes .cate/skills/pdf and removes it from the canvas (2 places).')
    expect(fake.skills.uninstall).not.toHaveBeenCalled()
  } finally { detach() }
})

it('starts dragging the skill from a press on its row', async () => {
  await open({ installed: [workspaceSkill('pdf')] })
  await act(async () => { row('pdf').dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 })) })
  expect(onDragSkill).toHaveBeenCalledWith(expect.anything(), { name: 'pdf' })
})

it('says when the workspace is not trusted', async () => {
  await open({ trusted: false })
  expect(menu()!.textContent).toContain('need a trusted workspace')
})
