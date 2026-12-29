#!/usr/bin/env bash
# Assembles "Hermes Desk.app" around target/release/hermes-desk-app, with the workspace
# version in Contents/Info.plist and the icon from scripts/build_icns.sh.
# Runs on macOS.
#   scripts/build_macos_app.sh            build build/macos/Hermes Desk.app
#   scripts/build_macos_app.sh --install  also install it to /Applications (quits the running app first)
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
BIN="target/release/hermes-desk-app"
ICON="build/icon/AppIcon.icns"
APP="build/macos/Hermes Desk.app"

[ -x "$BIN" ] || {
  echo "missing $BIN — run: cargo build --release" >&2
  exit 1
}
[ -f "$ICON" ] || scripts/build_icns.sh

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 755 "$BIN" "$APP/Contents/MacOS/Hermes Desk"
install -m 644 "$ICON" "$APP/Contents/Resources/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Hermes Desk</string>
  <key>CFBundleDisplayName</key><string>Hermes Desk</string>
  <key>CFBundleIdentifier</key><string>dev.hermes.desk</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleExecutable</key><string>Hermes Desk</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force -s - "$APP"
echo "Built $APP ($VERSION)"

if [ "${1:-}" = "--install" ]; then
  DEST="${APP_DEST:-/Applications/Hermes Desk.app}"
  osascript -e 'tell application "Hermes Desk" to quit' >/dev/null 2>&1 || true
  sleep 1
  rm -rf "$DEST"
  cp -R "$APP" "$DEST"
  open "$DEST"
  echo "Installed in $DEST"
fi
