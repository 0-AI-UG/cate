// Running with the lid closed, for as long as a keep-awake request lasts. How is
// the platform's keeper (`lidKeepers.ts`); this is its state.

import { RpcError } from '@kernel/rpc/contract'
import type { LidState } from '../contract'
import { lidKeeper, type Grip, type LidKeeper } from './lidKeepers'

export interface Lid {
  /** Null while the machine is not known to have a lid. */
  state(): LidState | null
  /** Keeps the machine running with its lid closed; false when the person said
   *  no or `release` came first. */
  hold(): Promise<boolean>
  /** Lets the machine sleep again; asks nothing. */
  release(): void
  /** Turns sleep on again after a restart left it off. */
  restore(): Promise<void>
}

interface Holding { asking: AbortController; grip: Grip | null }

export function createLid({ changed, keeper = lidKeeper() }: { changed: () => void; keeper?: LidKeeper | null }): Lid {
  let current: LidState | null = null
  let holding: Holding | null = null

  const become = (next: LidState): void => {
    if (current === next) return
    current = next
    changed()
  }
  const release = (): void => {
    const held = holding
    if (!held) return
    holding = null
    held.asking.abort()
    held.grip?.release()
    become('off')
  }
  keeper?.detect().then((found) => { if (found) become(found) }, () => { /* no switch is shown */ })

  return {
    state: () => current,
    async hold() {
      if (!keeper || current === null) throw new RpcError('rejected', 'This machine has no lid')
      if (holding) return current === 'on'
      const mine: Holding = { asking: new AbortController(), grip: null }
      holding = mine
      const held = (): boolean => holding === mine
      become('asking')
      try {
        const grip = await keeper.start(mine.asking.signal)
        if (!held()) { grip?.release(); return false }
        if (!grip) { release(); return false }
        mine.grip = grip
        void grip.gone.then(() => { if (held()) release() })
        become('on')
        return true
      } catch (err) {
        if (!held()) return false
        release()
        throw err
      }
    },
    release,
    async restore() {
      if (current === 'left' && await keeper?.restore?.()) become('off')
    },
  }
}
