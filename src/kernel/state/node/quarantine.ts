import fs from 'node:fs'

export interface Quarantined {
  file: string
  backup: string
}

/** Takes an entry that is its business; false leaves it for another. The
 *  first one that takes it is the only one. */
type Taker = (entry: Quarantined) => boolean

const untaken: Quarantined[] = []
const takers = new Set<Taker>()

/** Copy an unparseable state file aside as `<file>.corrupt-<ts>` so a broken
 *  hand edit or crash mid-write stays recoverable. Returns the backup path, or
 *  null when the copy failed. Never throws. Whoever the file belongs
 *  to learns of it (`onQuarantine`) and warns the person. */
export function quarantineCorruptFile(file: string): string | null {
  let backup: string
  try {
    backup = `${file}.corrupt-${Date.now()}`
    fs.copyFileSync(file, backup)
  } catch {
    return null
  }
  const entry = { file, backup }
  if (![...takers].some((take) => tries(take, entry))) untaken.push(entry)
  return backup
}

// A taker must not break loading.
function tries(take: Taker, entry: Quarantined): boolean {
  try { return take(entry) } catch { return false }
}

/** Offers `take` every file quarantined from now on, and first those nobody
 *  took yet. */
export function onQuarantine(take: Taker): () => void {
  for (const entry of untaken.splice(0)) if (!tries(take, entry)) untaken.push(entry)
  takers.add(take)
  return () => { takers.delete(take) }
}
