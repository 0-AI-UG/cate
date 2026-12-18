// The wallpaper behind the grid and panels (`canvasBackgroundImagePath`). It
// is a composited layer that follows the canvas view like a far-away plane
// (parallax.ts), moved by transform only, so pan and zoom never repaint or
// re-decode it. The image is
// decoded before it shows, and an oversized upload is scaled down once.
//
// A wash of the theme's canvas colour sits on top, dimming on dark themes and
// lightening on light ones, so titles over it stay readable.

import React, { useEffect, useRef, useState } from 'react'
import { useCanvasViewStore } from '../context'
import { useCanvasSetting } from '../settingsHooks'
import { fitShift, followView, WALLPAPER_OVERSIZE, wallpaperTransform, type WallpaperShift } from './parallax'
import { builtinWallpaper, canvasBackgroundPort } from './wallpapers'

/** Longest edge kept from an upload: enough for a 4K viewport. */
const MAX_EDGE = 4096

const LAYER_INSET = `${(-(WALLPAPER_OVERSIZE - 1) / 2) * 100}%`
const LAYER_SIZE = `${WALLPAPER_OVERSIZE * 100}%`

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
  const store = useCanvasViewStore()
  const layerRef = useRef<HTMLImageElement>(null)

  useEffect(() => {
    if (!url) return
    let shift: WallpaperShift = { x: 0, y: 0 }
    const apply = (zoom: number) => {
      if (layerRef.current) layerRef.current.style.transform = wallpaperTransform(shift, zoom)
    }
    const initial = store.getState()
    shift = fitShift(shift, initial.zoomLevel, initial.containerSize)
    apply(initial.zoomLevel)
    return store.subscribe((state, prev) => {
      // Off screen nothing moves; a camera that lands as the canvas shows
      // did not move on screen either.
      if (!(state.containerSize.width > 0 && state.containerSize.height > 0)) return
      const wasShown = prev.containerSize.width > 0 && prev.containerSize.height > 0
      if (wasShown && (state.zoomLevel !== prev.zoomLevel || state.viewportOffset !== prev.viewportOffset)) {
        shift = followView(
          shift,
          { zoom: prev.zoomLevel, offset: prev.viewportOffset },
          { zoom: state.zoomLevel, offset: state.viewportOffset },
          state.containerSize,
        )
      } else if (state.containerSize !== prev.containerSize) {
        shift = fitShift(shift, state.zoomLevel, state.containerSize)
      } else {
        return
      }
      apply(state.zoomLevel)
    })
  }, [store, url])

  if (!url) return null
  return (
    <div aria-hidden style={{ position: 'absolute', inset: 0, zIndex: 0, pointerEvents: 'none', overflow: 'hidden' }}>
      <img
        ref={layerRef}
        data-canvas-wallpaper
        src={url}
        alt=""
        draggable={false}
        style={{
          position: 'absolute',
          left: LAYER_INSET,
          top: LAYER_INSET,
          width: LAYER_SIZE,
          height: LAYER_SIZE,
          maxWidth: 'none',
          objectFit: 'cover',
          transformOrigin: '50% 50%',
          willChange: 'transform',
        }}
      />
      <div style={{ position: 'absolute', inset: 0, backgroundColor: 'color-mix(in srgb, var(--canvas-bg) 55%, transparent)' }} />
    </div>
  )
}

export default React.memo(CanvasWallpaper)
