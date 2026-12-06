#!/usr/bin/env bash
# Build target/release/Wicterm.app (and optionally copy it to /Applications).
#   scripts/bundle.sh            # build bundle
#   scripts/bundle.sh --install  # build and copy to /Applications
#   BIN=path/to/wicterm scripts/bundle.sh   # bundle a prebuilt binary (CI)
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ -z "${BIN:-}" ]]; then
  cargo build --release
  BIN=target/release/wicterm
fi
VERSION=$(grep '^version' Cargo.toml | head -1 | cut -d'"' -f2)
APP=target/release/Wicterm.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/wicterm"

# App icon for Finder/Launchpad (the Dock uses `icon` from the config while
# running). ICON=teide-alba scripts/bundle.sh picks another; `wicterm icon` lists them.
ICON=${ICON:-mulhacen-minimo}
SET=$(mktemp -d)/wicterm.iconset
mkdir -p "$SET"
for s in 16 32 128 256 512; do
  "$BIN" icon "$ICON" $s "$SET/icon_${s}x${s}.png"
  "$BIN" icon "$ICON" $((s * 2)) "$SET/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$SET" -o "$APP/Contents/Resources/wicterm.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Wicterm</string>
  <key>CFBundleDisplayName</key><string>Wicterm</string>
  <key>CFBundleIdentifier</key><string>dev.wicterm.app</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleExecutable</key><string>wicterm</string>
  <key>CFBundleIconFile</key><string>wicterm</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict>
</plist>
PLIST

codesign --force --sign - "$APP" >/dev/null 2>&1 || true
echo "built $APP"

if [[ "${1:-}" == "--install" ]]; then
  rm -rf /Applications/Wicterm.app
  cp -R "$APP" /Applications/
  echo "installed /Applications/Wicterm.app"
fi
