// The renderer's own scheme. Chromium keeps V8 code cache only for http(s)
// and for schemes registered with `codeCache`; pages loaded from file:// get
// none, so every launch and every new window compiled the whole bundle
// again. VS Code serves its workbench the same way (`vscode-file`).

import path from 'node:path'
import { pathToFileURL } from 'node:url'
import { net, protocol } from 'electron'

export const APP_SCHEME = 'cate-app'
export const APP_ORIGIN = `${APP_SCHEME}://app`
export const APP_INDEX_URL = `${APP_ORIGIN}/index.html`

/** Before app ready. */
export function registerAppScheme(): void {
  protocol.registerSchemesAsPrivileged([{
    scheme: APP_SCHEME,
    privileges: { standard: true, secure: true, supportFetchAPI: true, corsEnabled: true, codeCache: true },
  }])
}

/** The file under `root` a request names, or null when it leaves `root`. */
export function appFileFor(root: string, url: string): string | null {
  let pathname: string
  try {
    const parsed = new URL(url)
    // Node gives schemes it does not know the origin "null"; compare parts.
    if (parsed.protocol !== `${APP_SCHEME}:` || parsed.host !== 'app') return null
    pathname = decodeURIComponent(parsed.pathname)
  } catch {
    return null
  }
  const file = path.resolve(root, `.${pathname}`)
  return file.startsWith(root + path.sep) ? file : null
}

/** After app ready: serves `rendererDir`; documents get `csp`. */
export function serveAppScheme(rendererDir: string, csp: string): void {
  const root = path.resolve(rendererDir)
  protocol.handle(APP_SCHEME, async (request) => {
    const file = appFileFor(root, request.url)
    if (!file) return new Response(null, { status: 404 })
    const response = await net.fetch(pathToFileURL(file).toString())
    if (!file.endsWith('.html')) return response
    const headers = new Headers(response.headers)
    headers.set('Content-Security-Policy', csp)
    return new Response(response.body, { status: response.status, headers })
  })
}
