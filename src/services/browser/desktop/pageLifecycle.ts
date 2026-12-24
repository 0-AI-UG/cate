// Native guest lifetime checks. Protection from discard survives navigation
// and gaps between automation calls; editable pages are never discarded after
// an input event.
import type { WebContents } from 'electron'

/** How long an automated page keeps running at full speed while out of sight
 *  after its last automation call. A page without background throttling never
 *  turns hidden: parked or in a minimized window it keeps drawing every frame. */
export const AUTOMATION_IDLE_MS = 2 * 60_000

const idleTimers = new WeakMap<WebContents, ReturnType<typeof setTimeout>>()

/** Runs `contents` at full speed, out of sight too, until AUTOMATION_IDLE_MS
 *  after the last call. */
export function runUnthrottled(contents: WebContents): void {
  contents.setBackgroundThrottling(false)
  clearTimeout(idleTimers.get(contents))
  idleTimers.set(contents, setTimeout(() => {
    idleTimers.delete(contents)
    if (!contents.isDestroyed()) contents.setBackgroundThrottling(true)
  }, AUTOMATION_IDLE_MS))
}

export function createPageLifecycle(deps: { busy(id: number): boolean }) {
  const automated = new WeakSet<WebContents>()
  const dirty = new WeakSet<WebContents>()
  const watched = new WeakSet<WebContents>()
  const watch = (page: WebContents) => {
    if (watched.has(page)) return
    watched.add(page)
    page.on('did-start-navigation', (_event, _url, inPage, mainFrame) => {
      if (mainFrame && !inPage) dirty.delete(page)
    })
  }
  return {
    watch,
    noteInput(page: WebContents) { watch(page); dirty.add(page) },
    /** Each automation call: the page runs unthrottled until it has been
     *  idle for AUTOMATION_IDLE_MS, and is never discarded. */
    protect(page: WebContents) {
      automated.add(page)
      runUnthrottled(page)
    },
    async prepareDiscard(page: WebContents): Promise<boolean> {
      const blocked = () => page.isDestroyed() || automated.has(page) || dirty.has(page) || page.isLoading() || page.isCurrentlyAudible() || deps.busy(page.id)
      if (blocked()) return false
      // Check every frame, including silent video and programmatically changed
      // form fields. An unresponsive or inaccessible frame fails closed.
      let timer: ReturnType<typeof setTimeout> | undefined
      try {
        const safe = await Promise.race([
          Promise.all(page.mainFrame.framesInSubtree.map(frame => frame.executeJavaScript(`(() => {
            const roots = [document];
            for (let i = 0; i < roots.length; i++) {
              const root = roots[i];
              if ([...root.querySelectorAll('audio,video')].some(e => !e.paused && !e.ended)) return false;
              if (root.querySelector('[contenteditable]:not([contenteditable="false"])')) return false;
              if (![...root.querySelectorAll('input,textarea,select')].every(e => {
                if (e.tagName === 'SELECT') return [...e.options].every(o => o.selected === o.defaultSelected);
                return e.value === e.defaultValue && (!('checked' in e) || e.checked === e.defaultChecked);
              })) return false;
              for (const element of root.querySelectorAll('*')) {
                if (element.shadowRoot) roots.push(element.shadowRoot);
              }
            }
            return true;
          })()`))).then(values => values.every(Boolean)),
          new Promise<boolean>(resolve => { timer = setTimeout(() => { dirty.add(page); resolve(false) }, 500) }),
        ])
        if (!safe || blocked()) return false
        // A webview cannot restore Chromium history after its initial load.
        // Keep multi-entry pages alive rather than losing back/forward state.
        return page.navigationHistory.getAllEntries().length <= 1
      } catch { return false } finally { clearTimeout(timer) }
    },
  }
}
