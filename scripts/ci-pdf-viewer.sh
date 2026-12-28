#!/usr/bin/env bash
# Fetches the pinned PDF.js inputs and stages the PDF viewer in
# target/pdf-dev-stage, where `cargo xtask package` picks it up.
set -euo pipefail
cd "$(dirname "$0")/.."

pins=assets/browser/pdf/bundle.json
inputs=$(mktemp -d)
trap 'rm -rf "$inputs"' EXIT
files=()
for name in distribution font_source font_debian_source; do
  url=$(jq -re ".$name.url" "$pins")
  curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' --retry 5 --max-time 300 \
    --output "$inputs/$name" "$url"
  files+=("$inputs/$name")
done
mkdir -p target
rm -rf target/pdf-base target/pdf-bounded
# Both refuse anything that differs from the pins.
python3 assets/browser/pdf/stage.py "${files[@]}" --output target/pdf-base
node fixtures/pdf-viewer/stage-bounded-assets.mjs --base target/pdf-base --out target/pdf-bounded \
  --outline-fonts --block-attachment-content
mv target/pdf-bounded/pdf target/pdf-dev-stage
rm -rf target/pdf-base target/pdf-bounded
