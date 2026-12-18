import { afterEach, beforeEach, expect, it } from 'vitest'
import { entry, installFakeSkills, workspaceSkill } from '../../../test/skillsRuntime'
import { installMockClientUi } from '../../../test/clientUi'
import { droppedSkill, ensureSkill, installSkill, pickedFromCatalog, pickedFromWorkspace, skillDragData, subscribeWorkspaceSkills, workspaceSkills } from '.'

let fake: ReturnType<typeof installFakeSkills>
let ui: ReturnType<typeof installMockClientUi>
let stops: (() => void)[]
const settle = () => new Promise<void>((done) => { setTimeout(done) })

beforeEach(async () => {
  ui = installMockClientUi()
  fake = installFakeSkills('ws', { installed: [workspaceSkill('pdf')] })
  stops = [subscribeWorkspaceSkills('ws', () => {})]
  await settle()
})
afterEach(() => { for (const stop of stops) stop(); fake.remove() })

it('shares one subscription per workspace and forgets it with the last one', () => {
  stops.push(subscribeWorkspaceSkills('ws', () => {}))
  expect(fake.skills.installed).toHaveBeenCalledTimes(1)
  expect(workspaceSkills('ws')!.skills.map((skill) => skill.name)).toEqual(['pdf'])
  for (const stop of stops.splice(0)) stop()
  expect(workspaceSkills('ws')).toBeNull()
})

it('installs a picked skill only when it is not there', () => {
  expect(ensureSkill('ws', pickedFromWorkspace(workspaceSkill('pdf')))).toBe(true)
  expect(ensureSkill('ws', pickedFromCatalog(entry('cat/pdf', 'owner/repo', { name: 'pdf' })))).toBe(true)
  expect(fake.skills.install).not.toHaveBeenCalled()
  expect(ensureSkill('ws', pickedFromCatalog(entry('cat/docx', 'owner/repo', { name: 'Docx Files' })))).toBe(true)
  expect(fake.skills.install).toHaveBeenCalledWith({ skill: expect.objectContaining({ id: 'cat/docx' }) })
})

it('refuses another skill of the same name', () => {
  expect(ensureSkill('ws', pickedFromCatalog(entry('other/pdf', 'other/repo', { name: 'pdf' })))).toBe(false)
  expect(ui.showError).toHaveBeenCalledWith('Another skill named pdf is already in this workspace.')
})

it('says why an update failed; a failed install shows on the skill', async () => {
  const { id, name, description, source } = workspaceSkill('pdf')
  fake.skills.install.mockRejectedValue(new Error('offline'))
  installSkill('ws', { id: id!, name, description, source: source! })
  await settle()
  expect(ui.showError).toHaveBeenCalledWith('offline')
  ui.showError.mockClear()
  fake.emit([workspaceSkill('pdf', { state: 'failed', error: 'offline' })])
  installSkill('ws', { id: id!, name, description, source: source! })
  await settle()
  expect(ui.showError).not.toHaveBeenCalled()
})

it('carries a skill through a drag within its workspace', () => {
  const picked = pickedFromCatalog(entry('cat/pdf', 'owner/repo', { name: 'PDF' }))
  expect(droppedSkill('ws', skillDragData('ws', picked))).toEqual(picked)
  expect(droppedSkill('other', skillDragData('ws', picked))).toBeNull()
  expect(droppedSkill('ws', 'nonsense')).toBeNull()
})
