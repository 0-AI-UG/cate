import path from 'node:path'
import { CATE_HOOK_MARKER, type AgentHookTrust, type AgentId } from '../../contract'
import { readCodexInspection } from './codexInspection'
import { mainCheckoutOf } from './mainCheckout'

const record = (value: unknown): Record<string, unknown> =>
  value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}

/** Only Cate's hooks for the requested checkout count: its own, or its main
 * checkout's, which Codex runs in a linked worktree. Unrelated user hooks
 * cannot make Cate look blocked or ready. Unsupported protocols stay unknown. */
export function codexHookTrust(response: unknown, cwd: string, mainCheckout: string | null = null): AgentHookTrust {
  const data = record(response).data
  if (!Array.isArray(data)) return 'unknown'
  const entry = data.map(record).find((item) => item.cwd === cwd)
  if (!entry || !Array.isArray(entry.hooks) || (Array.isArray(entry.errors) && entry.errors.length)) return 'unknown'
  const hooks = entry.hooks.map(record).filter((hook) =>
    [cwd, mainCheckout].some((checkout) => checkout && hook.sourcePath === path.join(checkout, '.codex', 'hooks.json'))
    && hook.handlerType === 'command' && typeof hook.command === 'string' && hook.command.includes(CATE_HOOK_MARKER))
  if (!hooks.length) return 'unknown'
  if (hooks.some((hook) => hook.trustStatus === 'untrusted' || hook.trustStatus === 'modified')) return 'approval-required'
  return hooks.every((hook) => hook.enabled === true && (hook.trustStatus === 'trusted' || hook.trustStatus === 'managed'))
    ? 'trusted' : 'unknown'
}

export async function readCodexHookTrust(cwd: string, env?: NodeJS.ProcessEnv): Promise<AgentHookTrust> {
  return codexHookTrust(await readCodexInspection(cwd, 'hooks/list', { cwds: [cwd] }, { env }), cwd, await mainCheckoutOf(cwd))
}

/** Reads whether the CLI trusts Cate's repo-local hooks, with the env its
 *  config resolves in. */
export type HookTrustReader = (cwd: string, env?: NodeJS.ProcessEnv) => Promise<AgentHookTrust>

/** The CLIs that gate repo-local hooks behind their own trust prompt. */
export const HOOK_TRUST_READERS: Partial<Record<AgentId, HookTrustReader>> = {
  codex: readCodexHookTrust,
}
