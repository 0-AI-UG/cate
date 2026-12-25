// The in-memory authority behind every JSON state file. Filesystem concerns
// stay in a small backend (kernel/state/node supplies atomic I/O and a
// watcher); debouncing, serialized writes, echo suppression, external reloads
// and subscriber delivery live here once.

import { serializeJson } from './json'

export type JsonStateChangeOrigin = 'local' | 'external'

export interface JsonStateBackend<T> {
  read?(): Promise<string | null>
  readSync?(): string | null
  write(value: T, content: string): Promise<void>
  writeSync?(value: T, content: string): void
  watch?(onChange: () => void): (() => void) | Promise<() => void>
}

export interface JsonStateStoreOptions<T> {
  defaults: T
  normalize(parsed: unknown, defaults: T): T
  backend: JsonStateBackend<T>
  debounceMs?: number
  /** `false` at load: the invalid file could not be set aside, so the store
   *  must not write over it. */
  onInvalid?(phase: 'load' | 'external'): boolean | void
  onError?(operation: 'read' | 'write' | 'watch' | 'writeSync', error: unknown): void
  /** A value reached the backend (the file is on disk). */
  onWritten?(value: T): void
}

export interface JsonStateStore<T> {
  load(): Promise<T>
  loadSync(): T
  get(): T
  set(next: T): void
  update(fn: (current: T) => T): void
  subscribe(cb: (next: T, origin: JsonStateChangeOrigin) => void): () => void
  flush(force?: boolean): Promise<void>
  /** Await the latest revision and reject if publication failed. */
  flushDurable(): Promise<void>
  flushSync(): void
  stopWatching(): void
  dispose(): void
}

const DEFAULT_DEBOUNCE_MS = 150
const ECHO_LIMIT = 16
const ECHO_TTL_MS = 2_000

export function createJsonStateStore<T>(options: JsonStateStoreOptions<T>): JsonStateStore<T> {
  const { defaults, normalize, backend } = options
  const subscribers = new Set<(next: T, origin: JsonStateChangeOrigin) => void>()
  let current = defaults
  let loaded = false
  let loading: Promise<T> | null = null
  let lastWrittenContent = ''
  // The file exists but could not be read (or set aside when corrupt): the
  // store runs on defaults and never writes over it, until a valid external
  // edit arrives.
  let unwritable: Error | null = null
  // Contents this store wrote whose watcher events may still arrive: a late
  // event for an older write is an echo, not an external edit.
  const echoes = new Map<string, number>()
  const wrote = (content: string): void => {
    lastWrittenContent = content
    const now = Date.now()
    echoes.delete(content)
    echoes.set(content, now)
    for (const [key, at] of echoes) {
      if (echoes.size <= ECHO_LIMIT && now - at <= ECHO_TTL_MS) break
      echoes.delete(key)
    }
  }
  const isEcho = (raw: string): boolean => {
    const at = echoes.get(raw)
    return raw === lastWrittenContent || (at !== undefined && Date.now() - at <= ECHO_TTL_MS)
  }
  let revision = 0
  let disposed = false
  let durableRevision = 0
  let lastWriteError: unknown
  let writeTimer: ReturnType<typeof setTimeout> | null = null
  let flushChain: Promise<void> = Promise.resolve()
  let flushInFlight = false
  let queuedWrites = 0
  let writingRevision: number | null = null
  let unwatch: (() => void) | null = null
  let watchArming = false
  let watchGeneration = 0
  let externalReadGeneration = 0

  const serialize = (value: T): string => serializeJson(value)

  const report = (
    operation: 'read' | 'write' | 'watch' | 'writeSync',
    error: unknown,
  ): void => {
    options.onError?.(operation, error)
  }

  const written = (value: T): void => {
    try { options.onWritten?.(value) } catch { /* isolate the callback */ }
  }

  const parse = (raw: string, phase: 'load' | 'external'): T | null => {
    try {
      return normalize(JSON.parse(raw) as unknown, defaults)
    } catch {
      if (options.onInvalid?.(phase) === false && phase === 'load') unwritable = new Error('state file is corrupt and could not be set aside; not overwriting it')
      return null
    }
  }

  const initialize = (raw: string | null): T => {
    if (raw != null) {
      const next = parse(raw, 'load')
      if (next != null) {
        current = next
        lastWrittenContent = raw
      }
    }
    loaded = true
    return current
  }

  const load = async (): Promise<T> => {
    if (loaded) return current
    if (loading) return loading
    loading = (async () => {
      let raw: string | null = null
      try {
        raw = backend.read ? await backend.read() : backend.readSync?.() ?? null
      } catch (error) {
        report('read', error)
        unwritable = new Error('state file could not be read; not overwriting it')
      }
      return initialize(raw)
    })()
    try {
      return await loading
    } finally {
      loading = null
    }
  }

  const loadSync = (): T => {
    if (loaded) return current
    if (!backend.readSync) {
      throw new Error('This JSON state backend does not support synchronous loading')
    }
    let raw: string | null = null
    try {
      raw = backend.readSync()
    } catch (error) {
      report('read', error)
      unwritable = new Error('state file could not be read; not overwriting it')
    }
    return initialize(raw)
  }

  const notify = (origin: JsonStateChangeOrigin): void => {
    for (const cb of subscribers) {
      try { cb(current, origin) } catch { /* isolate subscribers */ }
    }
  }

  const flushWrite = (): Promise<void> => {
    writeTimer = null
    flushInFlight = true
    queuedWrites++
    flushChain = flushChain.then(async () => {
      queuedWrites--
      if (unwritable) {
        lastWriteError = unwritable
        return
      }
      const value = current
      const content = serialize(value)
      const revisionAtWrite = revision
      writingRevision = revisionAtWrite
      // Record before writing so an eager watcher event still matches.
      wrote(content)
      try {
        lastWriteError = undefined
        await backend.write(value, content)
        if (revisionAtWrite < durableRevision) {
          // A newer synchronous flush landed while this older async write was
          // in flight. The async backend may have published its stale snapshot
          // after that sync write, so immediately restore the latest authority
          // before allowing the serialized chain to continue.
          const correctionValue = current
          const correctionContent = serialize(correctionValue)
          const correctionRevision = revision
          wrote(correctionContent)
          try {
            await backend.write(correctionValue, correctionContent)
            durableRevision = Math.max(durableRevision, correctionRevision)
            written(correctionValue)
          } catch (error) {
            // The stale write succeeded but its corrective write failed. Mark
            // the state non-durable so a later flush retries it.
            durableRevision = Math.min(durableRevision, revisionAtWrite)
            throw error
          }
        } else {
          durableRevision = Math.max(durableRevision, revisionAtWrite)
          written(value)
        }
      } catch (error) {
        lastWriteError = error ?? new Error('JSON state publication failed')
        report('write', error)
      } finally {
        writingRevision = null
      }
    })
    const settled = flushChain
    void settled.finally(() => {
      if (flushChain === settled) flushInFlight = false
    })
    return settled
  }

  const scheduleWrite = (): void => {
    if (writeTimer) return
    writeTimer = setTimeout(() => { void flushWrite() }, options.debounceMs ?? DEFAULT_DEBOUNCE_MS)
    writeTimer.unref?.()
  }

  const set = (next: T): void => {
    if (disposed) return
    const changed = serialize(next) !== serialize(current)
    current = next
    revision++
    scheduleWrite()
    if (changed) notify('local')
  }

  const update = (fn: (value: T) => T): void => set(fn(current))

  const reloadExternal = async (): Promise<void> => {
    if (!backend.read) return
    const readRevision = revision
    const readGeneration = ++externalReadGeneration
    const ownerGeneration = watchGeneration
    let raw: string | null
    try {
      raw = await backend.read()
    } catch (error) {
      report('read', error)
      return
    }
    if (readRevision !== revision || readGeneration !== externalReadGeneration || ownerGeneration !== watchGeneration) return
    if (raw == null || isEcho(raw)) return
    const next = parse(raw, 'external')
    if (next == null) return
    unwritable = null
    if (serialize(next) === serialize(current)) return
    current = next
    revision++
    if (flushInFlight || queuedWrites > 0 || writeTimer) {
      // An older publication can still land over this accepted edit. Preserve
      // its echo identity and queue the newer authority through the same writer.
      scheduleWrite()
    } else {
      lastWrittenContent = raw
      durableRevision = revision // this revision was read from durable storage
    }
    notify('external')
  }

  const stopWatching = (): void => {
    watchGeneration++
    if (!unwatch) return
    try { unwatch() } catch { /* teardown is best-effort */ }
    unwatch = null
  }

  const ensureWatching = (): void => {
    if (!backend.watch || unwatch || watchArming) return
    watchArming = true
    const generation = ++watchGeneration
    void Promise.resolve(backend.watch(() => { void reloadExternal() }))
      .then((disposeWatch) => {
        if (generation !== watchGeneration || subscribers.size === 0) {
          disposeWatch()
          return
        }
        unwatch = disposeWatch
      })
      .catch((error) => report('watch', error))
      .finally(() => {
        watchArming = false
        // Subscribers may have changed while an async backend was arming.
        if (!unwatch && subscribers.size > 0 && generation !== watchGeneration) ensureWatching()
      })
  }

  const subscribe = (cb: (next: T, origin: JsonStateChangeOrigin) => void): (() => void) => {
    subscribers.add(cb)
    ensureWatching()
    return () => {
      subscribers.delete(cb)
      if (subscribers.size === 0) stopWatching()
    }
  }

  const flush = (force = false): Promise<void> => {
    if (writeTimer) {
      clearTimeout(writeTimer)
      writeTimer = null
      return flushWrite()
    }
    if (force) return flushWrite()
    if (revision !== durableRevision) {
      // A queued write snapshots `current` when it starts, so it already covers
      // every revision currently visible. Likewise, an active write for this
      // exact revision is sufficient. Only append when the active snapshot is
      // older than the current state (or a previous write failed and settled).
      if (queuedWrites > 0 || writingRevision === revision) return flushChain
      return flushWrite()
    }
    return flushChain
  }

  const flushDurable = async (): Promise<void> => {
    // A mutation may arrive while the prior revision is publishing. Keep using
    // the existing queue until the latest authority is durable; failures remain
    // dirty and are retried by the next explicit/background flush.
    do {
      await flush()
      if (lastWriteError !== undefined) throw lastWriteError
    } while (durableRevision < revision)
  }

  const flushSync = (): void => {
    const hadTimer = writeTimer != null
    if (writeTimer) {
      clearTimeout(writeTimer)
      writeTimer = null
    }
    if (!backend.writeSync || unwritable) return
    const content = serialize(current)
    if (!hadTimer && !flushInFlight && revision === durableRevision) return
    try {
      backend.writeSync(current, content)
      wrote(content)
      durableRevision = revision
      lastWriteError = undefined
      written(current)
    } catch (error) {
      report('writeSync', error)
    }
  }

  const dispose = (): void => {
    flushSync()
    disposed = true
    if (writeTimer) {
      clearTimeout(writeTimer)
      writeTimer = null
    }
    subscribers.clear()
    stopWatching()
  }

  return {
    load,
    loadSync,
    get: () => current,
    set,
    update,
    subscribe,
    flush,
    flushDurable,
    flushSync,
    stopWatching,
    dispose,
  }
}
