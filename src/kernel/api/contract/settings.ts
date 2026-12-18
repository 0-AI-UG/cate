import { defineSettings, setting } from '@kernel/settings/contract/define'

// The CLI switches: on, control on top of it, and the opt-ins methods
// declare with their API specs.
export const cateApiSettings = defineSettings({
  scope: 'workspace',
  keys: {
    cliEnabled: setting(true),
    /** Agents are told about the CLI: the `cate-cli` skill goes with their prompts. */
    cliSkillEnabled: setting(true),
    /** `control` methods: acting on panels, terminals, editors, browsers and agents. */
    cliControlEnabled: setting(true),
    /** Agents using and saving browser passwords (`cate browser login / signup`) is a separate opt-in. */
    cliBrowserPasswordsEnabled: setting(false),
  },
})
