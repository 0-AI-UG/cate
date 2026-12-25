// Why a workspace cannot be added or opened: its folder overlaps one that is
// open on the same machine (open workspaces never nest). Travels as the
// refusal's `data`, so a client can offer to close the open one, or to use it
// instead.

export interface NestedRefusal {
  nested: {
    /** The open workspace it overlaps. */
    id: string
    root: string
    /** This folder lies inside that one (else it contains it). */
    inside: boolean
  }
}

/** The overlap of a refusal, or null when it is another refusal. */
export function nestedRefusalOf(data: unknown): NestedRefusal['nested'] | null {
  const nested = (data as Partial<NestedRefusal> | null | undefined)?.nested
  return typeof nested?.root === 'string' ? nested : null
}
