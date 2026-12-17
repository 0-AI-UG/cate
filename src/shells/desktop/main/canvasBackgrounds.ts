// The canvas wallpaper as managed device data: a picked image is copied into
// `<userData>/canvas-backgrounds/`, named by a hash of its contents, and the
// managed path is stored in the client settings. It survives the source moving.

import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { createLogger } from '@kernel/log/contract'
import { writeFileAtomic } from '@kernel/state/node'
import { CANVAS_WALLPAPER_MAX_BYTES, canvasWallpaperExtension, canvasWallpaperMime, type CanvasBackgroundData } from '../contract'

const log = createLogger('canvas-backgrounds')

export interface CanvasBackgrounds {
  readonly dir: string
  /** The managed copy's path, or null (wrong type, too large, unreadable). */
  importImage(source: string): Promise<string | null>
  /** Deletes every managed copy but `keepPath` (empty: all). Never throws. */
  prune(keepPath: string): void
  /** A managed wallpaper as bytes and MIME type, or null for anything else. */
  read(filePath: string): Promise<CanvasBackgroundData | null>
}

export function createCanvasBackgrounds(dir: string): CanvasBackgrounds {
  const managed = (filePath: string) => path.dirname(path.resolve(filePath)) === path.resolve(dir)
  return {
    dir,
    async importImage(source) {
      try {
        if (!canvasWallpaperMime(source)) return null
        const stat = await fs.promises.stat(source)
        if (!stat.isFile() || stat.size > CANVAS_WALLPAPER_MAX_BYTES) return null
        const bytes = await fs.promises.readFile(source)
        const hash = crypto.createHash('sha256').update(bytes).digest('hex').slice(0, 16)
        const dest = path.join(dir, `${hash}${canvasWallpaperExtension(source)}`)
        if (!fs.existsSync(dest)) await writeFileAtomic(dest, bytes)
        return dest
      } catch (error) {
        log.warn('import of %s failed: %O', source, error)
        return null
      }
    },
    prune(keepPath) {
      let entries: string[]
      try { entries = fs.readdirSync(dir) } catch { return }
      const keep = keepPath ? path.resolve(keepPath) : ''
      for (const name of entries) {
        const full = path.join(dir, name)
        if (path.resolve(full) === keep) continue
        try { fs.unlinkSync(full) } catch (error) { log.warn('prune of %s failed: %O', full, error) }
      }
    },
    async read(filePath) {
      // Only managed copies: a hand-edited setting must not turn this into an
      // arbitrary file reader.
      if (typeof filePath !== 'string' || !filePath || !managed(filePath)) return null
      const mime = canvasWallpaperMime(filePath)
      if (!mime) return null
      try {
        const stat = await fs.promises.stat(filePath)
        if (!stat.isFile() || stat.size > CANVAS_WALLPAPER_MAX_BYTES) return null
        return { bytes: await fs.promises.readFile(filePath), mimeType: mime }
      } catch (error) {
        log.warn('read of %s failed: %O', filePath, error)
        return null
      }
    },
  }
}
