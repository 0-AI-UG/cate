import { defineConfig } from '@playwright/test'

export default defineConfig({
  testDir: './e2e',
  globalSetup: './e2e/global-setup.ts',
  // Generous per-test cap: a test launches the app and a runtime daemon, some
  // more than one.
  timeout: 120_000,
  expect: { timeout: 5_000 },
  fullyParallel: false,
  workers: 1,
  // The windowless e2e harness throttles the renderer's rAF loop, which makes a
  // few node-creation / animation-settle waits timing-sensitive. Retry twice on
  // CI so a transient timing flake doesn't redden an otherwise-green run; locally
  // keep 0 so flakes surface immediately.
  retries: process.env.CI ? 2 : 0,
  reporter: [['list']],
  projects: [{ name: 'electron' }],
})
