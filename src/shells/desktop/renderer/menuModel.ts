// The native menu bar, generated from the declared actions: each action with
// a `menu` placement goes into its menu's group (the shared skeleton orders
// groups and roles), with its current key. Rebuilt and sent to main whenever
// actions or bindings change.
//
// One dispatch rule: an action with a key policy, or one a panel type
// claims, registers no native accelerator (the item still shows its key), so
// only the window's keyboard runs its key and its policy and claims apply. A
// web page gets such a key unless the action runs `fromGuests` (main then
// forwards it). While a recorder listens, no item answers a key.

import { declaredActions, shortcutRegistry, subscribeShortcuts, type DeclaredAction } from '@kernel/interaction'
import { MENU_BAR, hasKeyPolicy, type ActionId, type StoredShortcut } from '@kernel/interaction/contract'
import { actionSupported, panelDefinitions, subscribeActions } from '@client/host'
import { shortcutRecording, subscribeShortcutRecording } from '../ui/kernel/interaction'
import { MENU_SKELETON, type DesktopApi, type MenuModel, type MenuModelItem, type MenuModelMenu } from '../contract'

/** Actions whose key only the window's keyboard runs. */
function windowKeyed(): (action: DeclaredAction) => boolean {
  if (shortcutRecording()) return () => true
  const claimed = new Set(panelDefinitions().flatMap((definition) => definition.claimsShortcuts ?? []))
  return ({ id, spec }) => hasKeyPolicy(spec) || claimed.has(id)
}

function actionItem(action: DeclaredAction, shortcut: StoredShortcut | undefined, windowOnly: (action: DeclaredAction) => boolean): MenuModelItem {
  return {
    type: 'action',
    action: action.id,
    label: action.spec.title,
    ...(shortcut?.key ? { shortcut } : {}),
    registerShortcut: !windowOnly(action),
  }
}

/** One group's items in order; items naming a submenu are gathered into it. */
function groupItems(actions: DeclaredAction[], shortcuts: Readonly<Record<ActionId, StoredShortcut>>, windowOnly: (action: DeclaredAction) => boolean): MenuModelItem[] {
  const sorted = [...actions].sort((a, b) => (a.spec.menu!.order ?? 0) - (b.spec.menu!.order ?? 0))
  const items: MenuModelItem[] = []
  const submenus = new Map<string, MenuModelItem[]>()
  for (const action of sorted) {
    const submenu = action.spec.menu!.submenu
    const item = actionItem(action, shortcuts[action.id], windowOnly)
    if (!submenu) { items.push(item); continue }
    let list = submenus.get(submenu)
    if (!list) {
      list = []
      submenus.set(submenu, list)
      items.push({ type: 'submenu', label: submenu, items: list })
    }
    list.push(item)
  }
  return items
}

export function buildMenuModel(): MenuModel {
  const shortcuts = shortcutRegistry().resolved()
  const windowOnly = windowKeyed()
  const supported = declaredActions().filter(({ id }) => actionSupported(id))
  const placed = new Set<ActionId>()
  const bar: MenuModelMenu[] = MENU_BAR.map((menuId) => {
    const skeleton = MENU_SKELETON[menuId]
    const byGroup = new Map<string, DeclaredAction[]>()
    for (const action of supported) {
      if (action.spec.menu?.bar !== menuId) continue
      placed.add(action.id)
      const list = byGroup.get(action.spec.menu.group) ?? []
      list.push(action)
      byGroup.set(action.spec.menu.group, list)
    }
    const named = new Set(skeleton.blocks.flat().flatMap((entry) => ('group' in entry ? [entry.group] : [])))
    const blocks = [
      ...skeleton.blocks.map((block) => block.flatMap((entry): MenuModelItem[] =>
        'role' in entry ? [{ type: 'role', role: entry.role }] : groupItems(byGroup.get(entry.group) ?? [], shortcuts, windowOnly))),
      ...[...byGroup].filter(([group]) => !named.has(group)).map(([, actions]) => groupItems(actions, shortcuts, windowOnly)),
    ].filter((block) => block.length > 0)
    return {
      id: menuId,
      label: skeleton.label,
      items: blocks.flatMap((block, i): MenuModelItem[] => (i === 0 ? block : [{ type: 'separator' }, ...block])),
    }
  }).filter((menu) => menu.items.length > 0)

  const hidden: MenuModel['hidden'] = []
  const guestKeys: MenuModel['guestKeys'] = []
  for (const action of supported) {
    const { id, spec } = action
    const shortcut = shortcuts[id]
    // Aliases answer only while the action is bound.
    if (!shortcut?.key) continue
    const keys = [shortcut, ...(spec.aliasKeys ?? [])]
    if (!windowOnly(action)) {
      if (!placed.has(id)) hidden.push({ action: id, label: spec.title, shortcut })
      for (const alias of spec.aliasKeys ?? []) hidden.push({ action: id, label: spec.title, shortcut: alias })
    }
    if (spec.keys?.fromGuests && !shortcutRecording()) for (const key of keys) guestKeys.push({ action: id, shortcut: key })
  }
  return { bar, hidden, guestKeys }
}

/** Keeps main's menu bar in step with this window's actions; returns the
 *  undo. */
export function syncMenuModel(api: DesktopApi): () => void {
  let queued = false
  const push = () => {
    if (queued) return
    queued = true
    queueMicrotask(() => {
      queued = false
      void api.menu.setModel(buildMenuModel())
    })
  }
  const stops = [subscribeActions(push), subscribeShortcuts(push), subscribeShortcutRecording(push)]
  push()
  return () => { for (const stop of stops) stop() }
}
