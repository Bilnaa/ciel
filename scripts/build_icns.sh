#!/usr/bin/env bash
# Builds AppIcon.icns from scripts/gen_macos_icon.swift (CoreGraphics vector mark).
# Runs on macOS (needs swift, sips, iconutil).
#   scripts/build_icns.sh            build only, into build/icon/AppIcon.icns
#   scripts/build_icns.sh --install  also copy it into the app bundle ($APP, default /Applications/Hermes Desk.app)
set -euo pipefail
cd "$(dirname "$0")/.."
OUT="build/icon"
rm -rf "$OUT/AppIcon.iconset"
mkdir -p "$OUT/AppIcon.iconset"
swift scripts/gen_macos_icon.swift "$OUT/AppIcon-1024.png"
SRC="$OUT/AppIcon-1024.png"
for pair in 16:16x16 32:16x16@2x 32:32x32 64:32x32@2x 128:128x128 256:128x128@2x 256:256x256 512:256x256@2x 512:512x512 1024:512x512@2x; do
  px="${pair%%:*}"; name="${pair##*:}"
  sips -z "$px" "$px" "$SRC" --out "$OUT/AppIcon.iconset/icon_${name}.png" >/dev/null
done
iconutil -c icns "$OUT/AppIcon.iconset" -o "$OUT/AppIcon.icns"
echo "Wrote $OUT/AppIcon.icns"
if [ "${1:-}" = "--install" ]; then
  APP="${APP:-/Applications/Hermes Desk.app}"
  res="$APP/Contents/Resources"
  mkdir -p "$res"
  install -m 644 "$OUT/AppIcon.icns" "$res/AppIcon.icns"
  echo "Installed in $res/AppIcon.icns"
  touch "$APP/Contents/Info.plist"
fi
