// First-run welcome and privacy notice, one screen. Shown once per
// TELEMETRY_NOTICE_VERSION in the main window before the tour, so fresh
// installs see it once and everyone sees it again when the notice changes.
// Informational only: there is no choice, just the privacy policy link.

import { useState } from 'react'
import { CateLogo, Spinner } from '../../kernel/interaction'
import { clientUi } from '@kernel/interaction'
import { track } from '../desktop'
import { TELEMETRY_NOTICE_VERSION, setUiState, useUiState } from '../../kernel/state'
import headerImg from '../assets/welcome-header.jpg'
import { AnimatedDotGrid } from './AnimatedDotGrid'

const GITHUB_REPO = 'https://github.com/0-AI-UG/cate'
const NEWSLETTER_URL = 'https://cate.cero-ai.com'
const PRIVACY_URL = 'https://cate.cero-ai.com/privacy'

export function openLink(url: string, name: string): void {
  track('link_click', { link: name })
  clientUi().openExternal(url)
}

export function WelcomeDialog(): JSX.Element | null {
  const { telemetryNoticeAcknowledgedVersion: acknowledgedVersion, loaded } = useUiState()

  const [saving, setSaving] = useState(false)
  const [exiting, setExiting] = useState(false)

  if (!loaded || acknowledgedVersion >= TELEMETRY_NOTICE_VERSION) return null

  const onContinue = (): void => {
    if (saving) return
    setSaving(true)
    setExiting(true)
    track('telemetry_notice_acknowledged')
    // Let the fade-out play before the state change unmounts this dialog and
    // hands off to the tour, so the transition dissolves instead of cutting.
    window.setTimeout(() => setUiState('telemetryNoticeAcknowledgedVersion', TELEMETRY_NOTICE_VERSION), 320)
  }

  // Opaque themed fill, the welcome is a takeover screen, not a modal over the
  // app, so the UI behind is hidden. bg-canvas-bg uses the active theme's canvas
  // color (default/basic theme on first start, the user's theme later), overlaid
  // with the canvas dot grid animated as soft waves (AnimatedDotGrid).
  return (
    <div
      className={`fixed inset-0 z-[60] flex items-center justify-center bg-canvas-bg transition-opacity duration-300 ease-out ${exiting ? 'opacity-0' : 'opacity-100'}`}
    >
      <AnimatedDotGrid className="absolute inset-0 w-full h-full pointer-events-none" />
      <div className={`relative z-10 w-[440px] max-w-[92vw] rounded-[10px] overflow-hidden border border-subtle bg-surface-1 shadow-[0_16px_48px_-16px_rgb(0_0_0/0.8)] transition-all duration-300 ease-out ${exiting ? 'opacity-0 scale-[0.98] translate-y-1' : 'opacity-100 scale-100'}`}>
        {/* Moebius landscape header, slightly blurred and fading out, so it's
            only visible at the very top of the card. */}
        <img
          src={headerImg}
          alt=""
          aria-hidden="true"
          className="pointer-events-none absolute top-0 left-0 w-full h-[240px] object-cover select-none"
          style={{
            filter: 'blur(2.5px)',
            opacity: 0.85,
            transform: 'scale(1.06)',
            // Softer, more gradual fade-out with extra stops so there's no hard edge.
            WebkitMaskImage: 'linear-gradient(to bottom, rgba(0,0,0,0.9) 0%, rgba(0,0,0,0.72) 28%, rgba(0,0,0,0.42) 52%, rgba(0,0,0,0.16) 74%, transparent 100%)',
            maskImage: 'linear-gradient(to bottom, rgba(0,0,0,0.9) 0%, rgba(0,0,0,0.72) 28%, rgba(0,0,0,0.42) 52%, rgba(0,0,0,0.16) 74%, transparent 100%)',
          }}
        />

        {/* Header content over the image. */}
        <div className="relative flex flex-col items-center pt-9 pb-7">
          <div
            className="relative w-16 h-16 rounded-[18px] flex items-center justify-center"
            style={{
              // Subtle vertical bevel, lighter top, darker bottom.
              background: 'linear-gradient(180deg, #27272c 0%, #161619 100%)',
              boxShadow: '0 12px 30px rgba(0,0,0,0.5), inset 0 -1px 1px rgba(0,0,0,0.5)',
            }}
          >
            {/* macOS-style asymmetric highlight border: a 1px gradient ring that's
                brightest at the top-left and bottom-right corners and dimmer in
                between. The mask cuts out the centre so only the border shows. */}
            <span
              aria-hidden="true"
              className="pointer-events-none absolute inset-0 rounded-[18px]"
              style={{
                padding: '1px',
                background:
                  'linear-gradient(135deg, rgba(255,255,255,0.6) 0%, rgba(255,255,255,0.02) 42%, rgba(255,255,255,0) 60%, rgba(255,255,255,0.48) 100%)',
                WebkitMask: 'linear-gradient(#000 0 0) content-box, linear-gradient(#000 0 0)',
                WebkitMaskComposite: 'xor',
                maskComposite: 'exclude',
              }}
            />
            <CateLogo size={30} className="relative text-white" />
          </div>
          <h2 className="mt-5 text-primary text-[22px] font-bold tracking-tight [text-shadow:0_2px_12px_rgba(0,0,0,0.5)]">Welcome to Cate</h2>
          <p className="mt-1.5 px-10 text-center text-muted text-[12.5px] leading-relaxed">
            An infinite canvas for coding.
          </p>
        </div>

        {/* Content */}
        <div className="relative px-6 pb-6 flex flex-col gap-4">
          {/* Community asks as two clean buttons. */}
          <div className="flex gap-2">
            <button
              onClick={() => openLink(GITHUB_REPO, 'github_star')}
              className="flex-1 inline-flex items-center justify-center gap-2 h-9 rounded-lg border border-strong bg-surface-0/60 hover:bg-hover text-primary text-[12.5px] font-medium transition-colors"
            >
              Star on GitHub
            </button>
            <button
              onClick={() => openLink(NEWSLETTER_URL, 'newsletter')}
              className="flex-1 inline-flex items-center justify-center gap-2 h-9 rounded-lg border border-strong bg-surface-0/60 hover:bg-hover text-primary text-[12.5px] font-medium transition-colors"
            >
              Newsletter
            </button>
          </div>

          <div className="border-t border-subtle" />

          {/* Telemetry notice, informational only. */}
          <p className="text-center text-[12px] text-secondary leading-relaxed">
            Cate collects usage data and crash reports.{' '}
            <button
              type="button"
              onClick={() => openLink(PRIVACY_URL, 'privacy_policy')}
              className="text-accent hover:underline font-medium"
            >
              Privacy Policy
            </button>
          </p>

          <button
            onClick={onContinue}
            disabled={saving}
            className="mt-1 h-10 inline-flex items-center justify-center gap-1.5 rounded-lg bg-accent text-inverse text-[13.5px] font-semibold hover:brightness-110 transition-colors disabled:opacity-50"
          >
            {saving && <Spinner size={14} />}
            {saving ? 'Saving' : 'Continue'}
          </button>
        </div>
      </div>
    </div>
  )
}
