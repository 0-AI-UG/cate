// What is drawn on media itself (a screenshot being annotated, a thumbnail of
// one): light marks on the image in every theme. What lies under them is an
// image, not themed UI, so these are the one place the desktop UI uses fixed
// white and black instead of theme tokens. The chrome around media (the
// screenshot viewer, its tools) is themed like any other card.

/** A comment placed on the image (part of what is annotated). */
export const MEDIA_CALLOUT = 'rounded-2xl bg-black/30 text-white shadow-xl backdrop-blur-sm'

/** A small control on a callout. */
export const MEDIA_CALLOUT_CONTROL = 'rounded-full p-1 text-white/65 hover:bg-white/15 hover:text-white'

/** A small marker on a thumbnail (an annotated screenshot). */
export const MEDIA_BADGE = 'bg-black/75 text-white shadow-sm'

/** The callout text placeholder. */
export const MEDIA_PLACEHOLDER = 'placeholder:text-white/55'
