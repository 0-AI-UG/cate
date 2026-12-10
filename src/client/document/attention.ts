// Whether this client has the person's attention: its app is in front (the
// desktop app has OS focus in any of its windows, the iOS app is active). The
// shell sets it; presence reports it to the runtimes, the notification gate
// asks it before showing, and views that poll while looked at read it. Nothing
// else answers this question.

let attentive = true
const listeners = new Set<() => void>()

/** The shell reports whether the client has the person's attention; true
 *  until it says otherwise. */
export function setClientAttentive(next: boolean): void {
  if (next === attentive) return
  attentive = next
  for (const listener of [...listeners]) listener()
}

export function isClientAttentive(): boolean {
  return attentive
}

/** Calls `listener` whenever the attention changes. */
export function onClientAttention(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}
