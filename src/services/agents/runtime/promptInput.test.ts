import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { typePrompt } from './promptInput'

beforeEach(() => { vi.useFakeTimers() })
afterEach(() => { vi.useRealTimers() })

function terminal() {
  const written: string[] = []
  const listeners = new Set<() => void>()
  return {
    written,
    output: () => { for (const listener of [...listeners]) listener() },
    port: {
      write: (data: string) => { written.push(data) },
      onOutput: (listener: () => void) => {
        listeners.add(listener)
        return () => { listeners.delete(listener) }
      },
    },
  }
}

it('holds the Enter while the program still draws, until its output rests', async () => {
  const { written, output, port } = terminal()
  const typed = typePrompt(port, 'hi', true)
  // The start screen, drawn before the program reads the paste.
  output()
  await vi.advanceTimersByTimeAsync(60)
  // The paste's echo.
  output()
  await vi.advanceTimersByTimeAsync(60)
  expect(written).toEqual(['\x1b[200~hi\x1b[201~'])
  await vi.advanceTimersByTimeAsync(60)
  await typed
  expect(written).toEqual(['\x1b[200~hi\x1b[201~', '\r'])
  expect(vi.getTimerCount()).toBe(0)
})

it('sends the Enter after two seconds to a program that never rests', async () => {
  const { written, output, port } = terminal()
  const typed = typePrompt(port, 'hi', true)
  const drawing = setInterval(output, 50)
  await vi.advanceTimersByTimeAsync(1_990)
  expect(written).toHaveLength(1)
  await vi.advanceTimersByTimeAsync(20)
  await typed
  clearInterval(drawing)
  expect(written.at(-1)).toBe('\r')
})
