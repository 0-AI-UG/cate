// A shortcut recorder is listening: the window's keyboard runs no action and
// the native menu answers no key, so the chord being recorded only records.

let recording = false
const listeners = new Set<() => void>()

export function shortcutRecording(): boolean {
  return recording
}

export function setShortcutRecording(on: boolean): void {
  if (recording === on) return
  recording = on
  for (const listener of [...listeners]) listener()
}

export function subscribeShortcutRecording(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}
