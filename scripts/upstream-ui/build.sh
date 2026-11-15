#!/bin/sh
# Build the upstream 9router-pro dashboard as a static export for UI_DIR.
# The UI stays upstream's own code; this only strips server-only bits so `next build` can export.
# Usage: scripts/upstream-ui/build.sh <path-to-9router-pro checkout> <out-dir>
set -eu
SRC=$1; OUT=$2; HERE=$(cd "$(dirname "$0")" && pwd)
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
git -C "$SRC" archive HEAD | tar -x -C "$W"
cp "$HERE/navShim.js" "$W/src/navShim.js"
(cd "$W" && UI_SCRIPTS="$HERE" THEME_CSS="$HERE/theme.css" python3 "$HERE/patch.py" && npm install --no-audit --no-fund --ignore-scripts --loglevel=error && NEXT_TELEMETRY_DISABLED=1 npx next build --webpack)
rm -rf "$OUT" && mkdir -p "$(dirname "$OUT")" && cp -R "$W/out" "$OUT"
cp "$HERE/../../docs/MERGES.md" "$OUT/CHANGELOG.md"
echo "upstream $(git -C "$SRC" rev-parse --short HEAD) -> $OUT"
