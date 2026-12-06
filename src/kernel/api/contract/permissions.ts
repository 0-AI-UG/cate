// CLI permissions of the `cate` API (architecture 8 and 14): `cliEnabled`
// turns the CLI on, `cliControlEnabled` allows `control` methods on top of
// it. A method that needs more declares an opt-in, a switch of its own that
// is off unless the person turns it on (`cate browser login`). They apply to
// CLI callers only.

export const CLI_MASTER_KEY = 'cliEnabled'
export const CLI_CONTROL_KEY = 'cliControlEnabled'

export type ApiAccess = 'read' | 'control'

export interface CliOptIn {
  /** The workspace setting that turns it on. */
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

export const CLI_DISABLED_MESSAGE =
  'cli-disabled: enable Command-line control (cate CLI) in Cate Settings → CLI'
export const CLI_CONTROL_DISABLED_MESSAGE =
  'cli-control-disabled: enable Allow control in Cate Settings → CLI'

/**
 * Checks the master switch, the control switch for `control` methods and
 * the method's opt-in, if any. Returns the denial text, or null when
 * allowed. `setting` reads a workspace setting; anything but `true` counts
 * as off.
 */
export function cliAccessDenied(access: ApiAccess, setting: (key: string) => unknown, optIn?: CliOptIn): string | null {
  if (setting(CLI_MASTER_KEY) !== true) return CLI_DISABLED_MESSAGE
  if (access === 'control' && setting(CLI_CONTROL_KEY) !== true) return CLI_CONTROL_DISABLED_MESSAGE
  if (optIn && setting(optIn.key) !== true) return `${optIn.code}: enable ${optIn.label} in Cate Settings → CLI`
  return null
}
