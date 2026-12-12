#!/bin/sh
# Profiling aid: the runtime's Node with the spawn logger preloaded
# (CATE_RUNTIME_NODE for e2e/perf-audit-2026-12-10.spec.ts).
exec "$CATE_REAL_NODE" --require "$(dirname "$0")/spawn-log.cjs" "$@"
