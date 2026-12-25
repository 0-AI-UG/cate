// CLI permissions of the `cate` API: `cliEnabled` lets the agents in Cate's
// terminals use it. A method that needs more declares an opt-in, a switch of
// its own that is off unless the person turns it on (`cate browser login`).
// They apply to CLI callers only.

export const CLI_KEY = 'cliEnabled'

/** A `read` method changes nothing; a `control` method takes its panel
 *  exclusively while it runs. */
export type ApiAccess = 'read' | 'control'

export interface CliOptIn {
  /** The machine setting that turns it on. */
  key: string
  /** Stable error slug returned while it is off. */
  code: string
  /** Row label in Settings, and part of the denial text. */
  label: string
  /** What it allows, for the settings page. */
  detail: string
}

/** Declares an opt-in. The module that owns the method declares it in its
 *  `contract/api.ts`; the settings page lists the opt-ins of `CATE_API`
 *  (`cliOptInsOf`). */
export function defineCliOptIn<const O extends CliOptIn>(optIn: O): O {
  return optIn
}

/** The distinct opt-ins of some API namespaces' methods, in order. */
export function cliOptInsOf(namespaces: readonly { methods: Record<string, { optIn?: CliOptIn }> }[]): CliOptIn[] {
  return [...new Set(namespaces.flatMap((namespace) =>
    Object.values(namespace.methods).map((method) => method.optIn).filter((optIn) => optIn !== undefined)))]
}

export const CLI_LABEL = 'Agents can control Cate'

const denied = (code: string, label: string): string => `${code}: turn on “${label}” in Cate Settings → Agents`

/** The denial text while the CLI or the method's opt-in is off, else null.
 *  `setting` reads a machine setting; anything but `true` counts as off. */
export function cliAccessDenied(setting: (key: string) => unknown, optIn?: CliOptIn): string | null {
  if (setting(CLI_KEY) !== true) return denied('cli-disabled', CLI_LABEL)
  if (optIn && setting(optIn.key) !== true) return denied(optIn.code, optIn.label)
  return null
}
