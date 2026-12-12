#!/usr/bin/env bash
# Latest public CLI releases: deliberately not cached/pinned, to detect upstream drift.
set -euo pipefail

case "${1:?Pass a supported agent id}" in
  claude-code) npm install --global @anthropic-ai/claude-code@latest ;;
  codex) npm install --global @openai/codex@latest ;;
  opencode) npm install --global opencode-ai@latest ;;
  pi) npm install --global --ignore-scripts @earendil-works/pi-coding-agent@latest ;;
  *) echo "Unknown agent id: $1" >&2; exit 2 ;;
esac
