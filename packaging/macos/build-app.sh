#!/usr/bin/env bash
# Builds "Assistant JV.app" and a .dmg around it. Runs on macOS only.
#
#   build-app.sh <version> <path to the (universal) assistant-jv binary> <output dir>
#
# Signing: with SIGN_IDENTITY set (a "Developer ID Application: ..." identity already in the
# keychain) the app and the disk image are signed, ready for notarization. With SIGN_SELF (the
# fingerprint from use-signing-key.sh) the app is signed with the project's own free certificate:
# macOS still warns at the first start, but an update keeps the permissions. Without both the app
# gets an ad-hoc signature: it runs, but macOS warns the first time it is opened, and asks for
# the Microphone, Screen Recording and Accessibility permissions again after an update.
set -euo pipefail

VERSION=${1:?version}
BIN=${2:?path to assistant-jv}
OUT=${3:?output dir}
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
NAME="Assistant JV"

mkdir -p "$OUT"
APP="$OUT/$NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/Legal"
cp "$BIN" "$APP/Contents/MacOS/assistant-jv"
chmod 755 "$APP/Contents/MacOS/assistant-jv"
# Apple wants numbers only: 1.2.3-rc1 becomes 1.2.3.
sed "s/@VERSION@/${VERSION%%-*}/g" "$HERE/Info.plist.in" > "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist"
cp "$ROOT/packaging/icon.icns" "$APP/Contents/Resources/AppIcon.icns"
cp "$ROOT/LICENSE" "$ROOT/NOTICE" "$ROOT"/legal/* "$APP/Contents/Resources/Legal/"

SIGN=(--force --options runtime --entitlements "$HERE/entitlements.plist")
if [ -n "${SIGN_IDENTITY:-}" ]; then
  codesign "${SIGN[@]}" --timestamp --sign "$SIGN_IDENTITY" "$APP"
elif [ -n "${SIGN_SELF:-}" ]; then
  codesign "${SIGN[@]}" --timestamp=none --sign "$SIGN_SELF" "$APP"
else
  codesign "${SIGN[@]}" --sign - "$APP"
fi
codesign --verify --strict --verbose=2 "$APP"
codesign --display --entitlements - "$APP"

DMG="$OUT/Assistant-JV-$VERSION-macos-universal.dmg"
STAGE="$(mktemp -d)"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
mkdir "$STAGE/Legal"
cp "$APP/Contents/Resources/Legal/"* "$STAGE/Legal/"
rm -f "$DMG"
make_dmg() { hdiutil create -volname "$NAME" -srcfolder "$STAGE" -ov -format UDZO "$@" "$DMG"; }
if ! make_dmg; then
  # The automatic size estimate can come out too small for a large app ("No space left on
  # device" while copying into the image). Detach any half-made volume, give it room, retry.
  hdiutil detach "/Volumes/$NAME" -force >/dev/null 2>&1 || true
  need="$(du -sm "$STAGE" | cut -f1)"
  rm -f "$DMG"
  make_dmg -size "$((need * 2 + 100))m"
fi
if [ -n "${SIGN_IDENTITY:-}" ]; then
  codesign --force --timestamp --sign "$SIGN_IDENTITY" "$DMG"
fi
rm -rf "$STAGE"
echo "$DMG"
