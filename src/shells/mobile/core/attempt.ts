import { errorMessage } from '@kernel/interaction'
import type { MobileActionResult } from '../contract'

/** Runs what the person asked for; a failure comes back as words. */
export async function attempt(work: () => Promise<unknown>, words: (error: unknown) => string = errorMessage): Promise<MobileActionResult> {
  try {
    await work()
    return { ok: true }
  } catch (error) {
    return { ok: false, message: words(error) }
  }
}
