import { expect, it, vi } from 'vitest'

const showMessage = vi.hoisted(() => vi.fn())
vi.mock('../ui/app', () => ({ useUIStore: { getState: () => ({}) } }))
vi.mock('../ui/workspace/files', () => ({ showSavePathDialog: vi.fn() }))
vi.mock('../ui/kernel/interaction', () => ({ showContextMenu: vi.fn(), showMessage }))
import { createDesktopClientUi } from './clientUi'

it('deleting an area says what it holds, and only the button for everything takes that along', async () => {
  const ui = createDesktopClientUi({} as never, [])
  const request = { title: 'API', panels: 1, items: 2 }
  const answers: Record<string, string> = {}
  for (const button of ['Delete Area Only', 'Delete Area and Everything in It', 'Cancel']) {
    showMessage.mockImplementationOnce(async ({ buttons }: { buttons: string[] }) => buttons.indexOf(button))
    answers[button] = await ui.confirmRemoveArea!(request)
  }
  expect(answers).toEqual({ 'Delete Area Only': 'area', 'Delete Area and Everything in It': 'contents', Cancel: 'cancel' })
  const asked = showMessage.mock.calls[0][0] as { message: string; detail: string; buttons: string[]; defaultId: number; cancelId: number }
  expect(asked.message).toContain('API')
  expect(asked.detail).toBe('It holds 1 panel and 2 notes, skills and areas.')
  // Enter keeps what the area holds; Escape deletes nothing.
  expect(asked.buttons[asked.defaultId]).toBe('Delete Area Only')
  expect(asked.buttons[asked.cancelId]).toBe('Cancel')
})

it('a close that loses work offers saving only where something can be saved; Escape keeps everything', async () => {
  const ui = createDesktopClientUi({} as never, [])
  const answers = async (canSave: boolean) => {
    const out: Record<string, string> = {}
    showMessage.mockReset()
    await ui.confirmCloseWork!({ message: 'm', detail: 'd', canSave })
    const { buttons, cancelId } = showMessage.mock.calls[0][0] as { buttons: string[]; cancelId: number }
    for (const [i, button] of buttons.entries()) {
      showMessage.mockResolvedValueOnce(i)
      out[button] = await ui.confirmCloseWork!({ message: 'm', detail: 'd', canSave })
    }
    expect(out[buttons[cancelId]]).toBe('cancel')
    return out
  }
  expect(await answers(true)).toEqual({ 'Save and Close': 'save', 'Close Without Saving': 'discard', Cancel: 'cancel' })
  expect(await answers(false)).toEqual({ Close: 'discard', Cancel: 'cancel' })
})
