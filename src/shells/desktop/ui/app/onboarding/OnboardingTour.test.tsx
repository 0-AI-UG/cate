import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { OnboardingTour } from './OnboardingTour'
import { ONBOARDING_STEPS } from './steps'
import { useCanvasUi } from '../../client/layout/canvas'
import { DIALOG_TOP } from '../../kernel/interaction'
import { TELEMETRY_NOTICE_VERSION, UI_STATE_DOCUMENT, createUiStateStore, installUiState, type UiStateStore } from '../../kernel/state'
import { useUIStore, INITIAL_UI_STATE } from '../state/uiStore'

vi.mock('../palette/CommandPalette', () => ({
  CommandPalettePreview: () => <div data-onboarding="command-palette" aria-hidden="true" />,
}))

let host: HTMLDivElement
let root: Root
let store: UiStateStore
let device: ReturnType<typeof createMemoryDeviceStore>

function clickButton(match: (b: HTMLButtonElement) => boolean): void {
  const btn = [...host.querySelectorAll('button')].find(match)
  if (!btn) throw new Error('button not found')
  act(() => { btn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
}

beforeEach(async () => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  device = createMemoryDeviceStore({ [UI_STATE_DOCUMENT]: { telemetryNoticeAcknowledgedVersion: TELEMETRY_NOTICE_VERSION } })
  store = createUiStateStore(device)
  await store.load()
  installUiState(store)
  useUIStore.setState(INITIAL_UI_STATE)
  useCanvasUi.setState({ shown: 1 })
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  installUiState(null)
})

describe('OnboardingTour', () => {
  it('stays hidden until the welcome notice is acknowledged', () => {
    act(() => store.set('telemetryNoticeAcknowledgedVersion', 0))
    act(() => root.render(<OnboardingTour />))
    expect(host.textContent).toBe('')
  })

  it('waits for a canvas on screen, not for a workspace to be opened', () => {
    act(() => useCanvasUi.setState({ shown: 0 }))
    act(() => root.render(<OnboardingTour />))
    expect(host.textContent).toBe('')
    act(() => useCanvasUi.setState({ shown: 1 }))
    expect(host.textContent).toContain(ONBOARDING_STEPS[0].title)
  })

  it('stays hidden until the ui state is loaded', () => {
    installUiState(createUiStateStore(createMemoryDeviceStore()))
    act(() => root.render(<OnboardingTour />))
    expect(host.textContent).toBe('')
  })

  it('shows the first step, then advances on Next', () => {
    act(() => root.render(<OnboardingTour />))
    expect(host.textContent).toContain(ONBOARDING_STEPS[0].title)
    clickButton((b) => b.textContent?.includes('Next') ?? false)
    expect(host.textContent).toContain(ONBOARDING_STEPS[1].title)
  })

  it('persists completion to the device and dismisses on the final step', async () => {
    act(() => root.render(<OnboardingTour />))
    for (let i = 0; i < ONBOARDING_STEPS.length - 1; i++) clickButton((b) => b.textContent?.includes('Next') ?? false)
    clickButton((b) => b.textContent?.includes('Get started') ?? false)
    expect(store.getSnapshot().onboardingCompleted).toBe(true)
    expect(host.textContent).toBe('')
    await Promise.resolve()
    expect(await device.get(UI_STATE_DOCUMENT)).toMatchObject({ onboardingCompleted: true })
  })

  it('skipping persists completion and dismisses', () => {
    act(() => root.render(<OnboardingTour />))
    clickButton((b) => b.getAttribute('aria-label') === 'Skip tour')
    expect(store.getSnapshot().onboardingCompleted).toBe(true)
    expect(host.textContent).toBe('')
  })

  it('shows the palette as a preview inside the tour and removes it when advancing', () => {
    act(() => root.render(<OnboardingTour />))
    const paletteStep = ONBOARDING_STEPS.findIndex((s) => s.previewCommandPalette)
    for (let i = 0; i < paletteStep; i++) clickButton((b) => b.textContent?.includes('Next') ?? false)
    const tour = host.querySelector('[role="dialog"]')!
    expect(tour.querySelector('[data-onboarding="command-palette"]')).not.toBeNull()
    // Where the palette itself opens.
    expect(tour.querySelector('[data-onboarding="command-palette"]')!.parentElement!.className).toContain(DIALOG_TOP)
    expect(useUIStore.getState().commandPaletteOpen).toBe(false)
    act(() => tour.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })))
    expect(tour.querySelector('[data-onboarding="command-palette"]')).toBeNull()
    expect(tour.textContent).toContain(ONBOARDING_STEPS[paletteStep + 1].title)
  })

  it('puts a card that points at nothing where every dialog sits', () => {
    act(() => root.render(<OnboardingTour />))
    const card = host.querySelector<HTMLElement>('[role="dialog"] > div:last-child')!
    expect(`pt-[${Math.round(parseFloat(card.style.top) / window.innerHeight * 100)}vh]`).toBe(DIALOG_TOP)
  })

  it('puts the card under the palette it describes, not over it', () => {
    const box = { x: 200, y: 90, width: window.innerWidth - 400, height: 360 }
    const measured = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      const shown = this.dataset.onboarding === 'command-palette' ? box : { x: 0, y: 0, width: 0, height: 0 }
      return { ...shown, left: shown.x, top: shown.y, right: shown.x + shown.width, bottom: shown.y + shown.height } as DOMRect
    })
    try {
      act(() => root.render(<OnboardingTour />))
      const paletteStep = ONBOARDING_STEPS.findIndex((s) => s.previewCommandPalette)
      for (let i = 0; i < paletteStep; i++) clickButton((b) => b.textContent?.includes('Next') ?? false)
      const card = host.querySelector<HTMLElement>('[role="dialog"] > div:last-child')!
      expect(parseFloat(card.style.top)).toBeGreaterThan(box.y + box.height)
      expect(parseFloat(card.style.left) + parseFloat(card.style.width) / 2).toBe(window.innerWidth / 2)
    } finally { measured.mockRestore() }
  })

  it('clips the canvas spotlight to the area right of the sidebar', () => {
    const canvas = document.createElement('div')
    canvas.setAttribute('data-canvas-container', '')
    canvas.getBoundingClientRect = () => ({ x: 0, y: 40, width: 1000, height: 800, top: 40, left: 0, right: 1000, bottom: 840 }) as DOMRect
    const sidebar = document.createElement('div')
    sidebar.setAttribute('data-app-sidebar', 'left')
    sidebar.getBoundingClientRect = () => ({ x: 0, y: 40, width: 240, height: 800, top: 40, left: 0, right: 240, bottom: 840 }) as DOMRect
    document.body.append(canvas, sidebar)
    act(() => root.render(<OnboardingTour />))
    const spotlight = host.querySelector('.pointer-events-none') as HTMLElement
    expect(spotlight.style.left).toBe('240px')
    canvas.remove()
    sidebar.remove()
  })
})
