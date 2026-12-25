// The first-run tour's steps. `target` is a CSS selector of the element to
// spotlight (omit it for a centered card); an anchored step whose target is
// not on screen falls back to a centered card, so the tour never breaks.
// Keys are never written out: `{action}` in a body is that action's current
// key (`{mod}` the zoom modifier), drawn for this keyboard.

export interface OnboardingStep {
  id: string
  title: string
  body: string
  /** CSS selector of the element to highlight. Omit for a centered card. */
  target?: string
  /** Clip the spotlight to the visible canvas area (between the sidebars),
   *  not the full canvas element which extends edge-to-edge behind them. */
  clipToVisibleCanvas?: boolean
  /** Hug the target's edges exactly (no outward padding, outline inset inward).
   *  Use for large container targets (canvas, sidebar) where padding would
   *  overshoot the real boundary; small targets keep the breathing room. */
  tight?: boolean
  /** Show the command palette inside the tour's layer. */
  previewCommandPalette?: boolean
  /** Render the larger, image-topped "hero" card layout (used for the finale). */
  hero?: boolean
}

export const ONBOARDING_STEPS: OnboardingStep[] = [
  {
    id: 'canvas',
    target: '[data-canvas-container]',
    clipToVisibleCanvas: true,
    tight: true,
    title: 'Your infinite canvas',
    body: 'Drag panels to arrange them. Pan with two fingers and zoom with {mod} + scroll.',
  },
  {
    id: 'toolbar',
    // Prefer the first-run welcome launcher; fall back to the canvas toolbar
    // (which only appears once the canvas has panels, e.g. on replay).
    target: '[data-onboarding="welcome-actions"], [data-onboarding="toolbar"]',
    title: 'Add anything',
    body: 'Open panels from the toolbar, or drag them onto the canvas.',
  },
  {
    id: 'sidebar',
    target: '[data-app-sidebar="left"]',
    tight: true,
    title: 'Your workspaces',
    body: 'Open and switch workspaces from the sidebar.',
  },
  {
    id: 'palette',
    target: '[data-onboarding="command-palette"]',
    previewCommandPalette: true,
    title: 'One shortcut for everything',
    body: 'Press {commandPalette} to find files, panels, and commands.',
  },
  {
    id: 'phone',
    // The sidebar's button, or this computer's heading (whose menu has it).
    target: '[data-onboarding="connect-device"], [data-machine="this"]',
    title: 'Take it with you',
    body: 'Connect your phone or another computer to follow your agents from there.',
  },
  {
    id: 'done',
    hero: true,
    title: 'You’re all set',
    body: 'Replay this tour with **{commandPalette} → “Show Tutorial”**.',
  },
]
