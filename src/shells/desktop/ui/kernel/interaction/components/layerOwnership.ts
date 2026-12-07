// Which floating layer belongs to which. A menu or selector opened from inside
// a popover or flyout is portaled elsewhere in the DOM, yet it is part of that
// popover: a press in it is not "outside", and moving the pointer into it is
// not leaving. A child names its owner, the element it was opened from, either
// with `data-popover-owner="<owner id>"` or with `ownLayer(layer, owner)`; the
// chain is followed back through any number of nested layers.

const owners = new WeakMap<Element, Element>()
const owned = new Set<Element>()

/** Marks `layer` as opened from `owner` until the returned cleanup runs. */
export function ownLayer(layer: Element, owner: Element): () => void {
  owners.set(layer, owner)
  owned.add(layer)
  return () => {
    owned.delete(layer)
    if (owners.get(layer) === owner) owners.delete(layer)
  }
}

function ownerOf(layer: Element): Element | null {
  return owners.get(layer)
    ?? document.getElementById(layer.getAttribute('data-popover-owner') ?? '')
}

/** The child layer `node` is in, if any. */
function layerOf(node: Element): Element | null {
  for (let el: Element | null = node; el; el = el.parentElement) {
    if (owners.has(el) || el.hasAttribute('data-popover-owner')) return el
  }
  return null
}

/** `target` is inside `content`, or inside a layer opened (at any depth) from
 *  inside `content`. */
export function withinLayer(content: Element | null, target: Node | null): boolean {
  if (!content || !target) return false
  let node: Element | null = target instanceof Element ? target : target.parentElement
  const visited = new Set<Element>()
  while (node && !visited.has(node)) {
    if (content.contains(node)) return true
    const layer = layerOf(node)
    if (!layer) return false
    visited.add(node)
    node = ownerOf(layer)
  }
  return false
}

/** A layer opened from inside `content` is open now. */
export function ownsOpenLayer(content: Element): boolean {
  const layers = [...owned, ...document.querySelectorAll('[data-popover-owner]')]
  return layers.some((layer) => layer.isConnected && withinLayer(content, ownerOf(layer)))
}
