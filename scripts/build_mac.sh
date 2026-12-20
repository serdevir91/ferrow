#!/bin/zsh
# Build Ferrow for macOS: dist/mac/Ferrow.app (ad-hoc signed, not notarized) plus
#   dist/mac/Ferrow-<v>-macos-universal.zip   (or -macos-arm64.zip without the x86_64 target)
#   dist/mac/Ferrow-<v>-macos-universal.dmg   (when hdiutil works)
# The zip name is the updater contract (desktop/src/update.rs, mod mac). Usage: build_mac.sh [version]
set -euo pipefail
ROOT=${0:a:h:h}
export PATH=/opt/homebrew/opt/rustup/bin:$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH
cd "$ROOT"
source scripts/sync_client.sh
V=${1:-$(sed -nE 's/^const VERSION: &str = "(.*)";/\1/p' desktop/src/main.rs)}
NUMV=$(echo $V | sed -E 's/^([0-9]+\.[0-9]+\.[0-9]+).*/\1/')
export MACOSX_DEPLOYMENT_TARGET=11.0
export RUSTFLAGS="--remap-path-prefix=$HOME=~"

# Lists and icon sources (never committed).
[[ -f android/app/src/main/assets/easylist.txt ]] || scripts/fetch_lists.sh >/dev/null
python3 scripts/make_icons.py >/dev/null

TARGETS=(aarch64-apple-darwin)
if rustup target list --installed 2>/dev/null | grep -q x86_64-apple-darwin; then TARGETS+=(x86_64-apple-darwin); fi
for T in $TARGETS; do
  cargo build --release -p ferrow-desktop --target $T 2>&1 | grep -E "^(error|warning)" -A8 || true
  [[ -f target/$T/release/ferrow ]] || { echo "build failed for $T"; exit 1; }
done
if (( ${#TARGETS} == 2 )); then ARCH=universal; else ARCH=arm64; fi

OUT=dist/mac; APP=$OUT/Ferrow.app
rm -rf $OUT; mkdir -p $APP/Contents/MacOS $APP/Contents/Resources/lists
if [[ $ARCH == universal ]]; then
  lipo -create -output $APP/Contents/MacOS/ferrow target/aarch64-apple-darwin/release/ferrow target/x86_64-apple-darwin/release/ferrow
else
  cp target/aarch64-apple-darwin/release/ferrow $APP/Contents/MacOS/ferrow
fi
sed -e "s/__VERSION__/$V/g" -e "s/__NUMVER__/$NUMV/g" packaging/macos/Info.plist > $APP/Contents/Info.plist
plutil -lint $APP/Contents/Info.plist >/dev/null
printf 'APPL????' > $APP/Contents/PkgInfo
iconutil -c icns assets/ferrow.iconset -o $APP/Contents/Resources/ferrow.icns
cp android/app/src/main/assets/easylist.txt android/app/src/main/assets/easyprivacy.txt $APP/Contents/Resources/lists/
cp LICENSE NOTICE $APP/Contents/Resources/ 2>/dev/null || true

# Ad-hoc signature last (no Developer ID certificate: not notarized, see README).
codesign --force --deep --sign - --identifier com.erdevirlabs.ferrow.desktop $APP
codesign --verify --deep --strict $APP

ZIP=$OUT/Ferrow-$V-macos-$ARCH.zip
ditto -c -k --keepParent $APP $ZIP
DMG=$OUT/Ferrow-$V-macos-$ARCH.dmg
STAGE=$(mktemp -d)
ditto $APP $STAGE/Ferrow.app
ln -s /Applications $STAGE/Applications
if hdiutil create -quiet -volname "Ferrow $V" -srcfolder $STAGE -fs HFS+ -format UDZO -ov $DMG; then :; else echo "WARNING: hdiutil failed, no .dmg"; rm -f $DMG; fi
rm -rf $STAGE
# A build folder copy has the same bundle id as the installed app: keep it out of LaunchServices,
# otherwise links and the Dock may open it instead.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$ROOT/$APP" 2>/dev/null || true
lipo -archs $APP/Contents/MacOS/ferrow
ls -la $OUT
