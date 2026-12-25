// A caller's token names the workspace it belongs to, so the CLI knows which
// one to open on the machine's socket.

export function callerToken(workspaceId: string, secret: string): string {
  return `${workspaceId}.${secret}`
}

/** The workspace a token is for, or null when it is no token. */
export function workspaceOfToken(token: string): string | null {
  const dot = token.indexOf('.')
  return dot > 0 && dot < token.length - 1 ? token.slice(0, dot) : null
}
