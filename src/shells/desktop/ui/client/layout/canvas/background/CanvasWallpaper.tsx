// The wallpaper behind the grid and panels (`canvasBackgroundImagePath`). It
// stays still while the canvas pans and zooms in front of it, on its own
// composited layer, so neither repaints or re-decodes it. The image is decoded
// before it shows, and an oversized upload is scaled down once.

import React, { useEffect, useState } from 'react'
import { useCanvasSetting } from '../settingsHooks'
import { builtinWallpaper, canvasBackgroundPort } from './wallpapers'

/** Longest edge kept from an upload: enough for a 4K viewport. */
const MAX_EDGE = 4096

/** An object URL for an upload, scaled down when larger than MAX_EDGE. */
async function uploadUrl(bytes: Uint8Array, mimeType: string): Promise<string> {
  const blob = new Blob([new Uint8Array(bytes)], { type: mimeType })
  if (typeof createImageBitmap !== 'function' || typeof OffscreenCanvas === 'undefined') return URL.createObjectURL(blob)
  const bitmap = await createImageBitmap(blob)
  const ratio = MAX_EDGE / Math.max(bitmap.width, bitmap.height)
  if (ratio >= 1) {
    bitmap.close()
    return URL.createObjectURL(blob)
  }
  const width = Math.round(bitmap.width * ratio)
  const height = Math.round(bitmap.height * ratio)
  const canvas = new OffscreenCanvas(width, height)
  canvas.getContext('2d')?.drawImage(bitmap, 0, 0, width, height)
  bitmap.close()
  return URL.createObjectURL(await canvas.convertToBlob({ type: 'image/webp', quality: 0.9 }))
}

/** The decoded image URL for a setting value, or null while loading or none. */
function useWallpaperUrl(path: string): string | null {
  const builtinUrl = builtinWallpaper(path)?.url
  const [url, setUrl] = useState<string | null>(null)
  useEffect(() => {
    setUrl(null)
    if (!path) return
    let cancelled = false
    let objectUrl: string | undefined
    const show = async (src: string) => {
      const img = new Image()
      img.src = src
      await img.decode()
      if (!cancelled) setUrl(src)
    }
    const load = builtinUrl
      ? show(builtinUrl)
      : (async () => {
          const image = await canvasBackgroundPort()?.readImage(path)
          if (!image || cancelled) return
          objectUrl = await uploadUrl(image.bytes, image.mimeType)
          if (cancelled) return URL.revokeObjectURL(objectUrl)
          await show(objectUrl)
        })()
    load.catch(() => { if (!cancelled) setUrl(null) })
    return () => {
      cancelled = true
      if (objectUrl) URL.revokeObjectURL(objectUrl)
    }
  }, [path, builtinUrl])
  return url
}

function CanvasWallpaper() {
  const path = useCanvasSetting('canvasBackgroundImagePath')
  const url = useWallpaperUrl(path)
  if (!url) return null
  return (
    <img
      data-canvas-wallpaper
      src={url}
      alt=""
      draggable={false}
      style={{
        position: 'absolute',
        inset: 0,
        width: '100%',
        height: '100%',
        objectFit: 'cover',
        zIndex: 0,
        pointerEvents: 'none',
        willChange: 'transform',
      }}
    />
  )
}

export default React.memo(CanvasWallpaper)
