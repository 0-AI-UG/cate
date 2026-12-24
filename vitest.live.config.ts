import { defineConfig } from 'vitest/config'
import path from 'node:path'

// Runs the opt-in *.itest.ts suites: the installed agent CLIs against local
// fake model providers, so no keys or accounts. Missing CLIs and unknown or
// empty ids fail. Install one on a disposable machine with
// `bash scripts/install-agent-cli.sh <agent-id>` (global, latest version).
//   npm run test:agent-hooks:ci
//   CATE_HOOK_SMOKE_AGENTS=codex,opencode npm run test:agent-hooks:ci
//   npm run test:agent-changes
// One suite (also terminalLinks.itest.ts, hookLifecycle.itest.ts):
//   CATE_LIVE_AGENT_CLIS=1 CATE_HOOK_SMOKE_AGENTS=codex npx vitest run --config vitest.live.config.ts threads.itest.ts
// CATE_HOOK_LIFECYCLE_CASES=automatic-approval picks lifecycle cases.
// CATE_LIVE_KEEP_FIXTURES=1 keeps the recorded-change fixture folders.
// CATE_LIVE_MODELS=1 also runs the one suite that needs signed-in CLIs.
// Separate from vitest.config.ts so the normal suite never picks them up.
// Reuses the electron-log stub so the import graph doesn't hang.
export default defineConfig({
  plugins: [{
    // Match vitest.config.ts: Node 22 omits node:sqlite from builtinModules.
    name: 'externalize-node-sqlite',
    enforce: 'pre',
    resolveId(id) {
      if (id === 'node:sqlite') return { id, external: true }
    },
  }],
  resolve: {
    alias: {
      '@kernel': path.resolve(__dirname, 'src/kernel'),
      '@runtime': path.resolve(__dirname, 'src/runtime'),
      '@workspace': path.resolve(__dirname, 'src/workspace'),
      '@services': path.resolve(__dirname, 'src/services'),
      '@client': path.resolve(__dirname, 'src/client'),
      '@panels': path.resolve(__dirname, 'src/panels'),
      '@shells': path.resolve(__dirname, 'src/shells'),
      'electron-log/renderer': path.resolve(__dirname, 'src/test/electronLogStub.ts'),
      'electron-log/main': path.resolve(__dirname, 'src/test/electronLogStub.ts'),
      'electron-log': path.resolve(__dirname, 'src/test/electronLogStub.ts'),
    },
  },
  test: {
    include: ['src/**/*.itest.ts'],
    environment: 'node',
    testTimeout: 60_000,
    hookTimeout: 60_000,
  },
})
