// The canvas container carries its identity as data attributes, so it can be
// found from outside its view.

const CANVAS_CONTAINER_ATTR = 'data-canvas-container'

export function canvasContainerFor(canvasId: string): HTMLElement | null {
  return Array.from(document.querySelectorAll<HTMLElement>(`[${CANVAS_CONTAINER_ATTR}]`)).find((el) => el.dataset.canvasId === canvasId) ?? null
}
