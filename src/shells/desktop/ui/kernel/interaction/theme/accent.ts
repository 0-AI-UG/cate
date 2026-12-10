// The theme accent (--focus-blue) at a strength, for inline styles that need
// a strength the semantic tokens in globals.css do not name (canvas emphasis,
// guides, the marquee). Class-based UI uses those tokens instead.

/** The accent at `pct` percent strength. */
export const accent = (pct: number) => `color-mix(in srgb, var(--focus-blue) ${pct}%, transparent)`
