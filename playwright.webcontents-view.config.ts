import { defineConfig } from '@playwright/test'

// Standalone Electron testbed (e2e/fixtures/webcontents-view): no Cate shell or
// runtime is built or loaded. Opt-in: the spec skips unless CATE_WCV_PROFILE=1.
export default defineConfig({
  testDir: './e2e', testMatch: 'webcontents-view-canvas.spec.ts',
  fullyParallel: false, workers: 1, retries: 0, reporter: [['list']],
  timeout: 1_800_000, expect: { timeout: 5_000 }, projects: [{ name: 'electron' }],
})
