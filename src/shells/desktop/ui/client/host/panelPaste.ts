// Pasting text into a mounted panel view of this client. A view that takes
// typed text registers itself; generic code (a panel reference pasted from a
// connection) reaches it by panel id without knowing its type.

type Paste = (text: string) => void

const views = new Map<string, Paste>()
const keyOf = (workspaceId: string, panelId: string) => `${workspaceId}:${panelId}`

export function registerPanelPaste(workspaceId: string, panelId: string, paste: Paste): () => void {
  const key = keyOf(workspaceId, panelId)
  views.set(key, paste)
  return () => { if (views.get(key) === paste) views.delete(key) }
}

/** Pastes into the panel's mounted view; nothing when none takes text. */
export function pasteIntoPanel(workspaceId: string, panelId: string, text: string): void {
  views.get(keyOf(workspaceId, panelId))?.(text)
}
