// The first-run tour's steps. `target` is a CSS selector of the element to
// spotlight (omit it for a centered card); an anchored step whose target is
// not on screen falls back to a centered card, so the tour never breaks.
// Keys are never written out: `{action}` in a body is that action's current
// key (`{mod}` the zoom modifier), drawn for this keyboard.

import type { ActionId } from '@kernel/interaction/contract'

export interface OnboardingStep {
  id: string
  title: string
  body: string
  /** CSS selector of the element to highlight. Omit for a centered card. */
  target?: string
  /** An action whose current key shows as a keycap chip. */
  keyAction?: ActionId
  /** Clip the spotlight to the visible canvas area (between the sidebars),
   *  not the full canvas element which extends edge-to-edge behind them. */
  clipToVisibleCanvas?: boolean
  /** Hug the target's edges exactly (no outward padding, outline inset inward).
   *  Use for large container targets (canvas, sidebar) where padding would
   *  overshoot the real boundary; small targets keep the breathing room. */
  tight?: boolean
  /** Force the command palette open while this step is active (and close it
   *  again on leaving), so the step can spotlight the real palette. */
  openCommandPalette?: boolean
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
    body: 'Everything lives here. Drag panels anywhere, two-finger drag to pan, and {mod} + scroll to zoom in and out.',
  },
  {
    id: 'toolbar',
    // Prefer the first-run welcome launcher; fall back to the canvas toolbar
    // (which only appears once the canvas has panels, e.g. on replay).
    target: '[data-onboarding="welcome-actions"], [data-onboarding="toolbar"]',
    title: 'Add anything',
    body: 'Spin up a terminal, editor, browser, or Agent from here or the bottom toolbar. Drag one straight onto the canvas to place it exactly where you want.',
  },
  {
    id: 'sidebar',
    target: '[data-app-sidebar="left"]',
    tight: true,
    title: 'Your projects',
    body: 'Switch, open and join workspaces, including ones shared from another device, from the sidebar.',
  },
  {
    id: 'palette',
    target: '[data-onboarding="command-palette"]',
    openCommandPalette: true,
    title: 'One shortcut for everything',
    body: 'Press {commandPalette} to search files, jump between panels, and run any command. The fastest way to get around Cate.',
    keyAction: 'commandPalette',
  },
  {
    id: 'phone',
    // An open workspace row's Share button; with none, a centered card.
    target: '[data-onboarding="share"]',
    title: 'Take it with you',
    body: 'Cate has an iPhone app. Open a workspace on your phone to follow your agents and answer them from anywhere. Share works the same way for another computer.',
  },
  {
    id: 'done',
    hero: true,
    title: 'You’re all set',
    body: 'Make the canvas your own: drag panels around to arrange your workspace. Replay this tour anytime from **{commandPalette} → “Show Tutorial”**.',
  },
]
