// Why a workspace's runtime refuses every client: its folder overlaps one that
// is already running on the same machine (workspaces never nest). Travels as
// the hello refusal's `data`, so a client can offer to stop the running one,
// or to open it instead.

export interface NestedRefusal {
  nested: {
    /** The root of the running workspace it overlaps. */
    root: string
    /** This folder lies inside that one (else it contains it). */
    inside: boolean
  }
}

/** The overlap of a refusal, or null when it is another refusal. */
export function nestedRefusalOf(data: unknown): NestedRefusal['nested'] | null {
  const nested = (data as Partial<NestedRefusal> | null | undefined)?.nested
  return typeof nested?.root === 'string' ? { root: nested.root, inside: nested.inside !== false } : null
}
