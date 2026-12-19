export interface RevisionWriter {
  markDirty(): void
  flush(): Promise<void>
}

/** One publication owner. `flush` resolves once everything marked dirty before
 *  it is written, whatever is marked after; a mutation during a write needs
 *  another one. Failures leave the revision pending for a later retry. */
export function createRevisionWriter(write: () => Promise<void>): RevisionWriter {
  let revision = 0
  let durableRevision = 0
  let pending: Promise<void> | null = null
  const writeOnce = (): Promise<void> => pending ??= (async () => {
    const capturedRevision = revision
    try {
      await write()
      durableRevision = capturedRevision
    } finally { pending = null }
  })()
  return {
    markDirty(): void { revision++ },
    async flush(): Promise<void> {
      const wanted = revision
      while (durableRevision < wanted) await writeOnce()
    },
  }
}
