// createWatchPool: all workspace-tree watching goes through here. Backed by
// @parcel/watcher (FSEvents, ReadDirectoryChangesW, inotify) with one handle
// per watched tree, independent of directory count. Parcel emits explicit
// create/update/delete and prunes exclusions natively through `ignore`, so no
// stat() and no JS ignore predicate are needed.
//
// Pooling: a new subscribe(prefix) reuses a subscription whose root is an
// ancestor of `prefix`, and events fan out only to subscribers whose prefix
// covers the changed path.

import type nativeWatcher from '@parcel/watcher'
import { pathHasPrefix, type FsChangeType } from '../contract'

// @parcel/watcher ships as a CJS `export =` namespace, so its types are
// reached through the default import rather than named imports.
type AsyncSubscription = nativeWatcher.AsyncSubscription
type ParcelOptions = nativeWatcher.Options

/** A pool subscriber's callback. `type` is parcel's event type verbatim:
 *  `FsChangeType` is defined as exactly `'create' | 'update' | 'delete'`, so no
 *  mapping is needed: consumers can prune removed entries directly. */
export type FsWatchListener = (changedPath: string, type: FsChangeType) => void

/** Injectable seam so tests drive the pool without a real OS watcher. Defaults
 *  to the real @parcel/watcher.subscribe. */
export interface WatchPoolDeps {
  subscribe?: (
    dir: string,
    fn: (err: Error | null, events: Array<{ path: string; type: FsChangeType }>) => void,
    opts?: ParcelOptions,
  ) => Promise<AsyncSubscription>
  /** First wait before rewatching a failed tree; doubles up to 30 s. */
  retryMs?: number
}

export interface WatchPool {
  /** Watch `prefix` (an absolute, already-validated directory path). The
   *  listener fires once per event whose path is `prefix` itself or lives under
   *  it. Returns an unsubscribe fn; the underlying OS watcher is torn down once
   *  its last subscriber leaves. */
  subscribe(prefix: string, onChange: FsWatchListener): () => void
  /** Rebuild every live subscription against the CURRENT exclusion set (call
   *  when the runtime exclusion set changes). */
  refresh(): Promise<void>
  /** Tear down every subscription (teardown / tests). */
  closeAll(): Promise<void>
}

/**
 * Translate the exclusion set into parcel `ignore` globs. parcel matches globs
 * (picomatch) against paths RELATIVE to the watched root, and: crucially:
 * does not descend into a matched directory, so excluded trees cost nothing.
 *
 *   `**\/.*\/**`   prunes the CONTENTS of any hidden directory (.git, .cache,
 *                  .cate, …) at any depth while leaving hidden FILES (.env,
 *                  .eslintrc) watched.
 *   `**\/<name>`     + `**\/<name>/**`  prune each user-excluded basename (a file
 *                  like .DS_Store, or a directory like node_modules and all its
 *                  contents) at any depth.
 */
const MAX_RETRY_MS = 30_000

export function buildIgnorePatterns(exclusions: Iterable<string>): string[] {
  const patterns = ['**/.*/**']
  for (const name of exclusions) patterns.push(`**/${name}`, `**/${name}/**`)
  return patterns
}

interface Subscriber {
  prefix: string
  onChange: FsWatchListener
}

interface SharedTree {
  /** The watched root: an ancestor of (or equal to) every subscriber prefix. */
  root: string
  subscribers: Set<Subscriber>
  /** The resolved parcel subscription, once its async subscribe settles. */
  subscription: AsyncSubscription | null
  /** Set when the tree is torn down before its subscribe resolves, so the
   *  resolution can immediately unsubscribe instead of leaking a live watcher. */
  closed: boolean
  /** Bumped on refresh so a slow in-flight subscribe can't overwrite a newer
   *  one (or revive a torn-down tree). */
  generation: number
  /** The wait before the next rewatch after a failure; reset once one works. */
  retryMs: number
  retryTimer: ReturnType<typeof setTimeout> | null
  /** The watcher failed: tell every subscriber to rescan once it is back. */
  broken: boolean
}

export function createWatchPool(
  /** Read the CURRENT exclusion set; called fresh on every (re)subscribe so
   *  refresh() picks up live edits. */
  getExclusions: () => Iterable<string>,
  /** Surface watcher errors (logging/metrics). The pool already contains them:
   *  a failed tree keeps its subscribers and is rewatched with backoff, and
   *  each subscriber then gets an `update` of its own prefix (rescan it, as
   *  changes in between were missed). */
  onError?: (root: string, err: unknown) => void,
  deps: WatchPoolDeps = {},
): WatchPool {
  // Loading a native ESM dependency at module scope would run it before
  // main's loadPty side effect, reversing the required macOS addon order.
  const subscribe: NonNullable<WatchPoolDeps['subscribe']> = deps.subscribe ?? (async (dir, fn, opts) => {
    const { default: watcher } = await import('@parcel/watcher')
    // Parcel's default backend on Windows first probes for watchman through
    // cmd.exe, which flashes a console window (#882).
    return watcher.subscribe(dir, fn, process.platform === 'win32' ? { ...opts, backend: 'windows' } : opts)
  })
  const pool = new Map<string, SharedTree>()
  const firstRetryMs = deps.retryMs ?? 1_000

  // True iff a tree rooted at `root` can never deliver events under `prefix`:
  // its native ignore globs (buildIgnorePatterns) prune any path that crosses a
  // hidden or excluded segment below the root. Such a tree must not be reused
  // as a covering root: the subscriber would attach and silently get nothing
  // (e.g. a `.cate/cateApi/<id>` subscriber under a workspace-root tree).
  const prunedUnder = (root: string, prefix: string): boolean => {
    if (prefix === root) return false
    const excluded = new Set(getExclusions())
    for (const segment of prefix.slice(root.length + 1).split(/[/\\]/)) {
      if (segment.charCodeAt(0) === 46 /* '.' */ || excluded.has(segment)) return true
    }
    return false
  }

  // Find the longest existing root that covers `prefix` AND can actually emit
  // events under it, so nested subscribers share one OS watcher. (We only reuse
  // ANCESTOR trees, never widen an existing one: a parent subscribe after a
  // child simply opens its own.)
  const findCovering = (prefix: string): SharedTree | null => {
    let best: SharedTree | null = null
    for (const tree of pool.values()) {
      if (!pathHasPrefix(prefix, tree.root)) continue
      if (prunedUnder(tree.root, prefix)) continue
      if (!best || tree.root.length > best.root.length) best = tree
    }
    return best
  }

  // Drop a broken/closed tree from the pool (only if it's still the current
  // entry for its root: a refresh may have swapped in a newer one).
  const drop = (tree: SharedTree): void => {
    if (pool.get(tree.root) === tree) pool.delete(tree.root)
    tree.closed = true
    tree.subscribers.clear()
    if (tree.retryTimer) clearTimeout(tree.retryTimer)
    tree.retryTimer = null
    void tree.subscription?.unsubscribe()
  }

  // The watcher of `tree` failed: drop it and watch again later, keeping the
  // subscribers.
  const fail = (tree: SharedTree, err: unknown): void => {
    onError?.(tree.root, err)
    const old = tree.subscription
    tree.subscription = null
    tree.generation++
    tree.broken = true
    void old?.unsubscribe()
    if (tree.closed || tree.retryTimer) return
    const wait = tree.retryMs
    tree.retryMs = Math.min(wait * 2, MAX_RETRY_MS)
    tree.retryTimer = setTimeout(() => {
      tree.retryTimer = null
      if (!tree.closed && pool.get(tree.root) === tree) start(tree)
    }, wait)
    tree.retryTimer.unref?.()
  }

  const fanOut = (tree: SharedTree, events: Array<{ path: string; type: FsChangeType }>): void => {
    for (const event of events) {
      // parcel emits the root's own create/delete on some backends; no
      // subscriber cares about an event ON its watch root (only paths beneath).
      if (event.path === tree.root) continue
      for (const sub of tree.subscribers) {
        if (pathHasPrefix(event.path, sub.prefix)) sub.onChange(event.path, event.type)
      }
    }
  }

  // Start (or restart) the native subscription for `tree` with the CURRENT
  // exclusions. parcel.subscribe is async; we hold the tree synchronously and
  // wire events once it resolves. A failure (EMFILE, gone path, …) is contained
  // here: it can never surface as an unhandled rejection.
  const start = (tree: SharedTree): void => {
    const generation = tree.generation
    const ignore = buildIgnorePatterns(getExclusions())
    subscribe(tree.root, (err, events) => {
      if (tree.closed || tree.generation !== generation) return
      if (err) {
        fail(tree, err)
        return
      }
      fanOut(tree, events)
    }, { ignore })
      .then((subscription) => {
        // Torn down or superseded while subscribing → don't leak the handle.
        if (tree.closed || tree.generation !== generation || pool.get(tree.root) !== tree) {
          void subscription.unsubscribe()
          return
        }
        tree.subscription = subscription
        tree.retryMs = firstRetryMs
        if (tree.broken) {
          tree.broken = false
          for (const sub of [...tree.subscribers]) sub.onChange(sub.prefix, 'update')
        }
      })
      .catch((err) => {
        if (tree.closed || tree.generation !== generation) return
        fail(tree, err)
      })
  }

  return {
    subscribe(prefix, onChange) {
      let tree = findCovering(prefix)
      if (!tree) {
        tree = { root: prefix, subscribers: new Set(), subscription: null, closed: false, generation: 0, retryMs: firstRetryMs, retryTimer: null, broken: false }
        pool.set(prefix, tree)
        start(tree)
      }
      const sub: Subscriber = { prefix, onChange }
      tree.subscribers.add(sub)

      return () => {
        sub.onChange = () => { /* unsubscribed, swallow any in-flight event */ }
        tree.subscribers.delete(sub)
        if (tree.subscribers.size === 0) drop(tree)
      }
    },

    async refresh() {
      // Snapshot first: re-subscribing mutates the tree, and an unsubscribe
      // during the loop may drop entries: iterate a snapshot and re-check
      // identity. Start the new subscription, then unsubscribe the old, so the
      // tree is never momentarily unwatched. The generation bump invalidates the
      // OLD subscription's callback the instant it's superseded.
      await Promise.all(
        [...pool.values()].map(async (tree) => {
          if (pool.get(tree.root) !== tree) return
          const old = tree.subscription
          tree.subscription = null
          tree.generation++
          start(tree)
          if (old) await old.unsubscribe()
        }),
      )
    },

    async closeAll() {
      const trees = [...pool.values()]
      pool.clear()
      await Promise.all(
        trees.map(async (tree) => {
          tree.closed = true
          tree.generation++
          tree.subscribers.clear()
          if (tree.retryTimer) clearTimeout(tree.retryTimer)
          if (tree.subscription) await tree.subscription.unsubscribe()
        }),
      )
    },
  }
}
