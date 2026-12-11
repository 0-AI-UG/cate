import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentCursorEvent } from '@services/browser/contract'
import { AgentCursorOverlay } from './AgentCursorOverlay'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
let serial = 0
let scale = 1

function show(event: AgentCursorEvent): void {
  const normalized = { kind: event.kind, label: event.label, x: event.x ?? null, y: event.y ?? null, toX: event.toX ?? null, toY: event.toY ?? null }
  root.render(<AgentCursorOverlay cursor={{ event: normalized, serial: ++serial }} scale={scale} />)
}

function renderedText(): string {
  const clone = host.cloneNode(true) as HTMLDivElement
  clone.querySelectorAll('style').forEach((style) => style.remove())
  return clone.textContent ?? ''
}

beforeEach(() => {
  vi.useFakeTimers()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  scale = 1
  act(() => root.render(<AgentCursorOverlay cursor={null} />))
})

afterEach(() => {
  act(() => {
    vi.runAllTimers()
    root.unmount()
  })
  vi.useRealTimers()
  host.remove()
})

describe('AgentCursorOverlay', () => {
  it('unmounts once it has faded out after the agent is done', () => {
    act(() => show({ kind: 'click', x: 40, y: 30, label: 'click' }))
    act(() => show({ kind: 'done', x: 40, y: 30, label: 'done' }))
    expect(host.querySelector('[data-agent-cursor-overlay]')).not.toBeNull()
    act(() => { vi.advanceTimersByTime(400) })
    expect(host.querySelector('[data-agent-cursor-overlay]')).toBeNull()
    act(() => show({ kind: 'move', x: 10, y: 10, label: 'move' }))
    expect(host.querySelector('[data-agent-cursor-overlay]')).not.toBeNull()
  })

  it('maps the guest cursor through the same display scale without a target box', () => {
    act(() => {
      scale = 0.5
      show({
        kind: 'click',
        x: 80,
        y: 60,
        label: 'click',
      })
    })

    const cursor = host.querySelector<HTMLElement>('[data-agent-cursor]')!
    expect(cursor.style.left).toBe('40px')
    expect(cursor.style.top).toBe('30px')
    expect(Array.from(host.querySelectorAll<HTMLElement>('div')).some((element) => (
      element.style.left === '10px'
      && element.style.top === '15px'
      && element.style.width === '50px'
      && element.style.height === '20px'
    ))).toBe(false)
  })

  it('renders click feedback without exposing the command label or ref', () => {
    act(() => {
      show({
        kind: 'click',
        x: 40,
        y: 30,
        label: 'click @s2e5',
      })
    })

    expect(host.querySelector('[data-agent-cursor]')).not.toBeNull()
    const ripple = host.querySelector<HTMLElement>('[data-agent-effect="click"]')!
    expect(ripple.style.animation).toContain('cate-agent-ripple')
    expect(renderedText()).not.toContain('click')
    expect(renderedText()).not.toContain('@s2e5')
    expect(renderedText()).not.toContain('Agent')
  })

  it('keeps the pointer animation for typing without rendering a target box or entered text', () => {
    act(() => {
      show({
        kind: 'type',
        x: 60,
        y: 50,
        label: 'type "private value"',
      })
    })

    const cursorSvg = host.querySelector<SVGElement>('[data-agent-cursor] svg')!
    expect(cursorSvg.style.animation).toContain('cate-agent-pointer-type')
    expect(host.querySelector('[data-agent-effect="type"]')).toBeNull()
    expect(renderedText()).not.toContain('private value')
  })
})
