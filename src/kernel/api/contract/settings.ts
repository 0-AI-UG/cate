import { defineSettings, setting } from '@kernel/settings/contract/define'

// The CLI switches: agents may use it, and the opt-ins methods declare with
// their API specs.
export const cateApiSettings = defineSettings({
  scope: 'machine',
  keys: {
    /** Agents know the CLI (the `cate-cli` skill) and may use it. */
    cliEnabled: setting(true),
    /** Agents using and saving browser passwords (`cate browser login / signup`) is a separate opt-in. */
    cliBrowserPasswordsEnabled: setting(false),
    /** So is agents sending the person notifications (`cate notify`). */
    cliNotifyEnabled: setting(false),
  },
})
