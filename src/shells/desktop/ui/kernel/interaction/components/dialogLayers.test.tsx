import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it } from 'vitest'
import { panelMayTakeFocus, useEscapeLayer } from './dialogLayers'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function Layer({ open }: { open: boolean }): null {
  useEscapeLayer(() => {}, open)
  return null
}

it('lets a panel take focus only while no dialog, menu or popover is open', () => {
  const root = createRoot(document.createElement('div'))
  expect(panelMayTakeFocus()).toBe(true)
  act(() => root.render(<Layer open />))
  expect(panelMayTakeFocus()).toBe(false)
  act(() => root.render(<Layer open={false} />))
  expect(panelMayTakeFocus()).toBe(true)
  act(() => root.unmount())
})
