import { describe, expect, it } from 'vitest'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { panelMenuItems, runPanelMenuItem } from '@client/host'
import { MAIN_WINDOW } from '@workspace/document/contract'
import { installMockClientUi } from '../../../../../test/clientUi'
import { add, attachTestWorkspace, buildDocument } from '../../../../../test/clientWorkspace'
import { registerBuiltinActions } from './builtin'

describe('a panel menu', () => {
  it('copies a reference with the name and id of its panel', async () => {
    const { writeClipboard } = installMockClientUi()
    installClientIdentity(createClientIdentity({ device: { name: 'test', publicKey: 'test' }, features: ['clipboard'] }))
    const ws = attachTestWorkspace('ws', buildDocument([add('t1', { to: 'window', windowId: MAIN_WINDOW })]))
    const stop = registerBuiltinActions()
    try {
      expect(panelMenuItems('ws', 't1').map((item) => item.id)).toContain('copyPanelReference')
      await runPanelMenuItem('ws', 't1', 'copyPanelReference')
      const { title } = ws.confirmed().panels.t1
      expect(writeClipboard).toHaveBeenCalledExactlyOnceWith(`"${title}" (panel t1)`)
    } finally {
      stop()
      ws.detach()
      installClientIdentity(null)
    }
  })
})
