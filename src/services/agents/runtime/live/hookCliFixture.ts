import { copyFile, mkdir, readFile, symlink, writeFile } from 'node:fs/promises'
import path from 'node:path'
import type { AgentId } from '../../contract'
import { codexTrustedHash } from './codexTrust'
import type { createHookMockProvider } from './hookMockProvider'

// Read once: a test may replace the environment before it sets up the CLI.
const OPENCODE_DEPENDENCIES = process.env.CATE_OPENCODE_HOOK_DEPS

/** Where this fixture's CLI keeps the sessions Cate reads (it moves them off
 *  the real home through each CLI's own env): the path under a home the
 *  production store reader looks at, and where they are; null where the CLI
 *  keeps the real home's. */
export function relocatedStore(agentId: AgentId, env: Record<string, string>): [string, string] | null {
  switch (agentId) {
    case 'claude-code': return ['.claude/projects', path.join(env.CLAUDE_CONFIG_DIR, 'projects')]
    case 'codex': return ['.codex', env.CODEX_HOME] // Its thread index is beside the sessions.
    case 'pi': return ['.pi/agent/sessions', path.join(env.PI_CODING_AGENT_DIR, 'sessions')]
    case 'opencode': return ['.local/share/opencode', path.join(env.XDG_DATA_HOME, 'opencode')]
  }
}

export const HOOK_SMOKE_PROMPT = 'Reply with only the number 41872 plus one. Do not use any tools.'

export function cleanHookEnv(): Record<string, string> {
  return Object.fromEntries(Object.entries(process.env).filter(([key, value]) => value !== undefined
    && /^(PATH|HOME|USER|LOGNAME|SHELL|LANG|LC_.*|TERM.*|TMPDIR|TMP|TEMP|SystemRoot|ComSpec|PATHEXT)$/i.test(key)
    && !/^(CATE_HOOK_|CATE_TERMINAL_ID$|CLAUDE|ANTHROPIC|CODEX)/.test(key))) as Record<string, string>
}

/** `initialPrompt` null: the CLI opens its interactive session without one.
 *  `otherCheckouts`: more directories it trusts and is configured in, their
 *  hook files written already.
 *
 *  A new agent needs a case here, its fake protocol in hookMockProvider.ts,
 *  scenarios and a reset command in hookLifecycle.config.ts, and entries in
 *  scripts/agent-cli-matrix.json and scripts/install-agent-cli.sh.
 *  Never launch Codex with -c, --profile, --no-daemon or a trust bypass: they
 *  can turn its daemon off and hide a regression of the CODEX_EXEC_SERVER_URL
 *  workaround. Put trust and provider settings in CODEX_HOME/config.toml. */
export async function configureHookCli(agentId: AgentId, directory: string, cwd: string, env: Record<string, string>, provider: Awaited<ReturnType<typeof createHookMockProvider>>, initialPrompt: string | null = HOOK_SMOKE_PROMPT, otherCheckouts: readonly string[] = []): Promise<{ args: string[] }> {
  const mockUrl = provider.url
  const checkouts = [cwd, ...otherCheckouts]
  const prompt = initialPrompt === null ? [] : [initialPrompt]
  switch (agentId) {
    case 'claude-code': {
      env.CLAUDE_CONFIG_DIR = path.join(directory, 'claude')
      env.ANTHROPIC_BASE_URL = mockUrl
      env.ANTHROPIC_AUTH_TOKEN = 'cate-fake-key'
      env.ANTHROPIC_API_KEY = ''
      env.DISABLE_AUTOUPDATER = '1'
      await mkdir(env.CLAUDE_CONFIG_DIR)
      await writeFile(path.join(env.CLAUDE_CONFIG_DIR, '.claude.json'), JSON.stringify({
        hasCompletedOnboarding: true, theme: 'dark',
        projects: Object.fromEntries(checkouts.map((checkout) => [checkout, { hasTrustDialogAccepted: true }])),
      }))
      return { args: ['--model', 'haiku', '--setting-sources', 'project,local', ...prompt] }
    }
    case 'codex': {
      env.CODEX_HOME = path.join(directory, 'codex')
      env.OPENROUTER_API_KEY = 'cate-fake-key'
      await mkdir(env.CODEX_HOME)
      const trust = (await Promise.all(checkouts.map(async (checkout) => {
        const file = path.join(checkout, '.codex', 'hooks.json')
        const config = JSON.parse(await readFile(file, 'utf8')) as {
          hooks: Record<string, Array<{ hooks: Array<{ command: string; timeout: number }> }>>
        }
        const hooks = Object.entries(config.hooks).map(([event, groups]) => {
          const label = event.replace(/[A-Z]/g, (letter, index) => `${index ? '_' : ''}${letter.toLowerCase()}`)
          const hook = groups[0].hooks[0]
          return `[hooks.state.${JSON.stringify(`${file}:${label}:0:0`)}]\ntrusted_hash = ${JSON.stringify(codexTrustedHash(label, hook.command, hook.timeout))}`
        })
        return [`[projects.${JSON.stringify(checkout)}]`, 'trust_level = "trusted"', ...hooks]
      }))).flat().join('\n')
      // Trust/provider config belongs in the file, NOT -c/--profile/--no-daemon:
      // those argv overrides independently disable the shared daemon and would
      // mask a regression in Cate's envForPty workaround (#708).
      await writeFile(path.join(env.CODEX_HOME, 'config.toml'), [
        // The mock model must match Codex's bundled catalog, or apply_patch is not offered.
        'model = "openai/gpt-5.5"',
        'model_provider = "openrouter"', 'model_reasoning_effort = "low"',
        'check_for_update_on_startup = false',
        '[model_providers.openrouter]', 'name = "OpenRouter"',
        `base_url = ${JSON.stringify(`${mockUrl}/v1`)}`, 'env_key = "OPENROUTER_API_KEY"', 'wire_api = "responses"',
        trust, '',
      ].join('\n'))
      return { args: prompt }
    }
    case 'pi': {
      env.PI_CODING_AGENT_DIR = path.join(directory, 'pi')
      env.PI_OFFLINE = '1'
      await mkdir(env.PI_CODING_AGENT_DIR)
      await writeFile(path.join(env.PI_CODING_AGENT_DIR, 'settings.json'), JSON.stringify({ defaultProjectTrust: 'always', tuiMode: 'regular', retry: { enabled: false }, autoCompact: false }))
      await writeFile(path.join(env.PI_CODING_AGENT_DIR, 'models.json'), JSON.stringify({ providers: { fixture: {
        baseUrl: `${mockUrl}/v1`, api: 'openai-completions', apiKey: 'cate-fake-key', authHeader: true,
        models: [{ id: 'cate-mock', input: ['text', 'image'] }],
      } } }))
      return { args: ['--provider', 'fixture', '--model', 'cate-mock', '--tools', 'read,bash,edit,write', ...prompt] }
    }
    case 'opencode': {
      env.OPENCODE_DISABLE_AUTOUPDATE = '1'
      // The fixture declares its model locally. A public catalog fetch can block startup.
      env.OPENCODE_DISABLE_MODELS_FETCH = '1'
      env.XDG_CONFIG_HOME = path.join(directory, 'config')
      env.XDG_DATA_HOME = path.join(directory, 'data')
      env.XDG_STATE_HOME = path.join(directory, 'state')
      // OpenCode waits for dependency installation before loading local plugins.
      // CI installs the matching SDK once so each isolated fixture can start immediately.
      if (OPENCODE_DEPENDENCIES) {
        for (const config of [path.join(env.XDG_CONFIG_HOME, 'opencode'), ...checkouts.map((checkout) => path.join(checkout, '.opencode'))]) {
          await mkdir(config, { recursive: true })
          await copyFile(path.join(OPENCODE_DEPENDENCIES, 'package.json'), path.join(config, 'package.json'))
          await copyFile(path.join(OPENCODE_DEPENDENCIES, 'package-lock.json'), path.join(config, 'package-lock.json'))
          await symlink(path.join(OPENCODE_DEPENDENCIES, 'node_modules'), path.join(config, 'node_modules'), 'dir')
        }
      }
      for (const checkout of checkouts) await writeFile(path.join(checkout, 'opencode.json'), JSON.stringify({
        provider: { cate: { npm: '@ai-sdk/openai-compatible', name: 'Cate mock', options: { baseURL: `${mockUrl}/v1`, apiKey: 'cate-fake-key' }, models: { 'cate-mock': { name: 'Cate mock' } } } },
      }))
      return { args: ['--model', 'cate/cate-mock', ...prompt.flatMap((text) => ['--prompt', text])] }
    }
  }
}

/** Makes the CLI ask the person before it runs a command. Claude does by its
 *  permission mode, and Codex when its model asks to leave the sandbox. */
export async function askFirst(agentId: AgentId, cwd: string): Promise<void> {
  if (agentId === 'opencode') {
    const file = path.join(cwd, 'opencode.json')
    await writeFile(file, JSON.stringify({ ...JSON.parse(await readFile(file, 'utf8')), permission: { bash: 'ask' } }))
  } else if (agentId === 'pi') {
    // Pi has no permissions of its own: extensions ask.
    await writeFile(path.join(cwd, '.pi/extensions/cate-fixture.ts'), `export default function (pi) {
      pi.on("tool_call", async (event, ctx) => {
        if (event.toolName === "bash" && !await ctx.ui.confirm("Allow command?", event.input.command)) return { block: true, reason: "Denied by user" }
      })
    }`)
  }
}
