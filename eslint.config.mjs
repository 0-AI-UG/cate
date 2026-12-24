// =============================================================================
// ESLint flat config.
//
// Goal: catch genuine bugs (React hooks misuse, unreachable code, fallthroughs)
// without drowning a large existing codebase in stylistic noise. Style-only and
// intentional-pattern rules (explicit `any`, empty `catch {}` blocks) are
// relaxed; correctness rules stay as errors so CI fails on real problems.
// =============================================================================

import js from '@eslint/js'
import tseslint from 'typescript-eslint'
import reactHooks from 'eslint-plugin-react-hooks'
import globals from 'globals'

export default tseslint.config(
  {
    // Build output, deps, generated assets, and the runtime bundle.
    ignores: [
      'dist/**',
      'release/**',
      'build/**',
      'out/**',
      'node_modules/**',
      'coverage/**',
      'test-results/**',
      '**/*.config.js',
      '**/*.config.ts',
      '**/*.config.mjs',
      '.dependency-cruiser.cjs',
      'scripts/**',
      // Sample extensions and the (gitignored) catalog repo checkout are their
      // own JS/TS projects, not app source; don't lint them with the app config.
      'examples/**',
      'cate-extensions/**',
      // Gitignored generated output / local worktrees — never app source.
      'dist-runtime/**',
      '.cate/**',
      'cate-local-install-*/**',
      // The iOS app's build output and its bundled client core.
      'ios/build/**',
      'ios/Cate/Core/Web/core.js',
    ],
  },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    // The codebase carries many intentional `eslint-disable @typescript-eslint/
    // no-explicit-any` (and similar) directives for rules relaxed below. Leave
    // them in place instead of reporting/stripping them as "unused".
    linterOptions: { reportUnusedDisableDirectives: 'off' },
  },
  {
    files: ['src/**/*.{ts,tsx}', 'e2e/**/*.ts'],
    languageOptions: {
      ecmaVersion: 2022,
      sourceType: 'module',
      globals: { ...globals.browser, ...globals.node },
    },
    plugins: { 'react-hooks': reactHooks },
    rules: {
      // ---- Correctness (errors) ----
      ...reactHooks.configs.recommended.rules,
      'no-fallthrough': 'error',
      'no-cond-assign': ['error', 'except-parens'],
      'no-unsafe-optional-chaining': 'error',
      // Composition roots declare late-bound services that closures read.
      'prefer-const': ['error', { ignoreReadBeforeAssign: true }],
      // Terminal/PTY/ANSI code legitimately matches control characters
      // (\x00, \x1b, \x07) in regexes — this is intentional, not a typo.
      'no-control-regex': 'off',

      // ---- Relaxed: intentional patterns in this codebase ----
      // `any` is used deliberately at native/electron/webview boundaries.
      '@typescript-eslint/no-explicit-any': 'off',
      // Empty `catch {}` / `catch { /* noop */ }` is a deliberate best-effort idiom.
      'no-empty': ['warn', { allowEmptyCatch: true }],
      '@typescript-eslint/no-empty-function': 'off',
      '@typescript-eslint/no-empty-object-type': 'off',
      // ts-expect-error / ts-ignore comments are used at typed-boundary casts.
      '@typescript-eslint/ban-ts-comment': 'off',
      // Non-null assertions appear at DOM/getElementById and known-present maps.
      '@typescript-eslint/no-non-null-assertion': 'off',
      // require() appears in a few native-module lazy loads.
      '@typescript-eslint/no-require-imports': 'off',

      // ---- Hygiene (warnings — visible, non-blocking) ----
      '@typescript-eslint/no-unused-vars': [
        'warn',
        { argsIgnorePattern: '^_', varsIgnorePattern: '^_', caughtErrors: 'none' },
      ],
      'react-hooks/exhaustive-deps': 'warn',
      'no-console': 'off',
    },
  },
  {
    // The client core and contracts run on every client, the iOS app's
    // headless web view included: no DOM or browser globals.
    files: [
      'src/client/**/*.ts',
      'src/**/client/**/*.ts',
      'src/kernel/interaction/**/*.ts',
      'src/**/contract.ts',
      'src/**/contract/**/*.ts',
      'src/panels/*/definition.ts',
    ],
    ignores: ['src/shells/**', '**/*.test.ts'],
    rules: {
      'no-restricted-globals': ['error', 'window', 'document', 'localStorage', 'sessionStorage', 'navigator'],
    },
  },
  {
    // Desktop UI: one select and one floating layer. A choice is the shared
    // DropdownSelect (never a native <select>); floating UI portals through
    // FloatingLayer / PopoverSurface / AttachedFlyout / Tooltip / Modal in
    // ui/kernel/interaction.
    files: ['src/shells/desktop/**/*.tsx'],
    ignores: ['**/*.test.tsx'],
    rules: {
      'no-restricted-syntax': ['error', {
        selector: 'JSXOpeningElement[name.name="select"]',
        message: 'Use DropdownSelect from ui/kernel/interaction instead of a native <select>.',
      }],
    },
  },
  {
    files: ['src/shells/desktop/**/*.tsx'],
    // The interaction kit itself, and structural portals that are not floating
    // UI: canvas world layers, dock stack hosts, keep-alive panel hosts, drag
    // and drop overlays, the full-screen screenshot viewer and drawing tools.
    ignores: [
      '**/*.test.tsx',
      'src/shells/desktop/ui/kernel/interaction/components/**',
      'src/shells/desktop/ui/client/layout/canvas/Canvas.tsx',
      'src/shells/desktop/ui/client/layout/canvas/CanvasNode.tsx',
      'src/shells/desktop/ui/client/layout/canvas/CanvasToolbar.tsx',
      'src/shells/desktop/ui/client/layout/canvas/PlacementLayer.tsx',
      'src/shells/desktop/ui/client/layout/canvas/ScreenshotViewer.tsx',
      'src/shells/desktop/ui/client/layout/canvas/items/SelectedItemBar.tsx',
      'src/shells/desktop/ui/client/layout/canvas/ScreenshotDrawing.tsx',
      'src/shells/desktop/ui/client/layout/dock/DockLayout.tsx',
      'src/shells/desktop/ui/client/layout/drag/Overlay.tsx',
      'src/shells/desktop/ui/client/layout/drag/fileDrop.tsx',
      'src/shells/desktop/ui/client/host/PersistentPanelHost.tsx',
      'src/shells/desktop/ui/workspace/relations/useConnectionDrag.tsx',
    ],
    rules: {
      'no-restricted-imports': ['error', {
        paths: [{
          name: 'react-dom',
          importNames: ['createPortal'],
          message: 'Floating UI goes through FloatingLayer (or PopoverSurface, AttachedFlyout, Tooltip, Modal) from ui/kernel/interaction.',
        }],
      }],
    },
  },
  {
    // Tests lean on mocks/any and intentionally throw — relax further.
    files: ['**/*.test.{ts,tsx}', 'e2e/**/*.ts'],
    rules: {
      '@typescript-eslint/no-unused-vars': 'off',
      'no-empty': 'off',
    },
  },
)
