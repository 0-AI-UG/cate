// The project's two-letter badge, coloured by its name: the same mark in every sidebar view.
// The five identity hues are the theme's own, so the badge follows every theme.

const PROJECT_BADGE_HUES = ['--git-added', '--git-deleted', '--focus-blue', '--git-renamed', '--git-modified']

export function ProjectBadge({ name }: { name: string }) {
  const words = name.split(/[^a-zA-Z0-9]+/).filter(Boolean)
  const initials = words.length > 1 ? words[0][0] + words.at(-1)![0] : name.slice(0, 2)
  const hue = `var(${PROJECT_BADGE_HUES[Math.max(0, (name.toUpperCase().charCodeAt(0) || 65) - 65) % PROJECT_BADGE_HUES.length]})`
  return (
    <span
      aria-hidden="true"
      className="flex h-4 w-4 shrink-0 items-center justify-center rounded text-[9px] font-semibold"
      style={{ color: hue, backgroundColor: `color-mix(in srgb, ${hue} 10%, transparent)` }}
    >
      {initials.toUpperCase()}
    </span>
  )
}
