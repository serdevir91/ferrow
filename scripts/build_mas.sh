#!/bin/bash
# Mac App Store build (feature `mas`: sandbox, no self-updater, wry without private WebKit keys).
#   build_mas.sh local <version>          dist/mas/Ferrow.app, ad-hoc signed with the sandbox on (runs here)
#   build_mas.sh store <version> <build>  dist/mas/Ferrow-<version>-<build>.pkg, signed for App Store Connect
# <version> is the App Store version (1.0.0, never "beta"). Signing files: ~/SigningBackup/ferrow/mas
# and ~/Code/apple_credentials, used through a temporary keychain that is removed again.
set -euo pipefail
MODE=${1:?local or store}; V=${2:?version}; B=${3:-1}
cd "$(dirname "$0")/.."; ROOT=$PWD
export PATH=/opt/homebrew/opt/rustup/bin:$PATH MACOSX_DEPLOYMENT_TARGET=12.3
export RUSTFLAGS="--remap-path-prefix=$HOME=~" CARGO_TARGET_DIR=$ROOT/target/mas FERROW_MAS_VERSION=$V
source scripts/sync_client.sh
[[ -f android/app/src/main/assets/easylist.txt ]] || scripts/fetch_lists.sh >/dev/null
python3 scripts/make_icons.py >/dev/null

TMP=$(mktemp -d /private/tmp/ferrow-mas.XXXXXX); KC=$TMP/k.keychain-db; OLD=()
cp Cargo.lock "$TMP/Cargo.lock"
cleanup() {
  cp "$TMP/Cargo.lock" "$ROOT/Cargo.lock"
  if (( ${#OLD[@]} )); then security list-keychains -d user -s "${OLD[@]}"; security delete-keychain "$KC" 2>/dev/null || true; fi
  rm -rf "$TMP"
}
trap cleanup EXIT

# wry without private API, for this build only.
WRY=$(ls -d ~/.cargo/registry/src/*/wry-0.58.2 | head -1)
cp -R "$WRY" "$TMP/wry"; patch -s -d "$TMP/wry" -p1 < packaging/macos/wry-mas.patch
TARGETS=(aarch64-apple-darwin); [[ $MODE == store ]] && TARGETS+=(x86_64-apple-darwin)
BINS=()
for T in "${TARGETS[@]}"; do
  cargo build --release -p ferrow-desktop --no-default-features --features mas --target "$T" --config "patch.crates-io.wry.path=\"$TMP/wry\"" 2>&1 | grep -E "^error" -A8 || true
  BINS+=("target/mas/$T/release/ferrow"); [[ -f ${BINS[${#BINS[@]}-1]} ]] || { echo "build failed for $T"; exit 1; }
done

OUT=dist/mas; APP=$OUT/Ferrow.app; rm -rf $OUT; mkdir -p $APP/Contents/MacOS $APP/Contents/Resources/lists
lipo -create -output $APP/Contents/MacOS/ferrow "${BINS[@]}"
sed -e "s/__VERSION__/$B/g" -e "s/__NUMVER__/$V/g" packaging/macos/Info.plist > $APP/Contents/Info.plist
P="plutil -replace"; I=$APP/Contents/Info.plist
# No camera or microphone in the store build: its sandbox has no entitlement for them.
plutil -remove NSBluetoothAlwaysUsageDescription $I; plutil -remove NSCameraUsageDescription $I; plutil -remove NSMicrophoneUsageDescription $I
# No torrents in the store build either.
plutil -remove CFBundleURLTypes.1 $I; plutil -remove CFBundleDocumentTypes.2 $I; plutil -remove UTImportedTypeDeclarations $I; plutil -remove NSLocalNetworkUsageDescription $I
! grep -qi "torrent\|magnet:" $I || { echo "torrent entry left in Info.plist"; exit 1; }
$P CFBundleGetInfoString -string "Ferrow $V" $I; $P LSMinimumSystemVersion -string 12.3 $I
$P ITSAppUsesNonExemptEncryption -bool NO $I; $P CFBundleSupportedPlatforms -json '["MacOSX"]' $I
printf 'APPL????' > $APP/Contents/PkgInfo
iconutil -c icns assets/ferrow.iconset -o $APP/Contents/Resources/ferrow.icns
cp android/app/src/main/assets/easylist.txt android/app/src/main/assets/easyprivacy.txt $APP/Contents/Resources/lists/
cp LICENSE NOTICE $APP/Contents/Resources/

# App Review 2.5.1: no private WebKit keys may be left in the binary.
BAD=$(strings -a $APP/Contents/MacOS/ferrow | grep -E "drawsBackground|fullScreenEnabled|developerExtrasEnabled|allowsPictureInPictureMediaPlayback" || true)
[[ -z $BAD ]] || { echo "private API left: $BAD"; exit 1; }

if [[ $MODE == local ]]; then
  # Own id and no URL handling, so the test app never competes with an installed Ferrow.
  $P CFBundleIdentifier -string com.erdevirlabs.ferrow.mastest $I; plutil -remove CFBundleURLTypes $I; plutil -remove CFBundleDocumentTypes $I
  codesign --force --sign - --identifier com.erdevirlabs.ferrow.mastest --entitlements packaging/macos/mas.entitlements $APP
  codesign --verify --strict $APP; echo "$APP"; exit 0
fi

TEAM=2G42D35K2L; C=~/Code/apple_credentials; M=~/SigningBackup/ferrow/mas; PW=$(openssl rand -hex 16)
while IFS= read -r l; do OLD+=("$l"); done < <(security list-keychains -d user | sed 's/^ *"//;s/"$//')
openssl pkcs12 -export -legacy -in $C/distribution_combined.pem -out "$TMP/d.p12" -passout "pass:$PW"
openssl x509 -inform DER -in $M/installer.cer -out "$TMP/i.pem"
openssl pkcs12 -export -legacy -inkey $M/installer.key -in "$TMP/i.pem" -out "$TMP/i.p12" -passout "pass:$PW"
curl -fsS -o "$TMP/w.cer" https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer
security create-keychain -p "$PW" "$KC"; security set-keychain-settings "$KC"; security unlock-keychain -p "$PW" "$KC"
for f in d i; do security import "$TMP/$f.p12" -k "$KC" -P "$PW" -T /usr/bin/codesign -T /usr/bin/productbuild >/dev/null; done
security import "$TMP/w.cer" -k "$KC" >/dev/null
security set-key-partition-list -S apple-tool:,apple:,codesign:,productbuild: -s -k "$PW" "$KC" >/dev/null
security list-keychains -d user -s "$KC" "${OLD[@]}"
cp $M/Ferrow_MAS.provisionprofile $APP/Contents/embedded.provisionprofile
xattr -cr $APP
cp packaging/macos/mas.entitlements "$TMP/e.plist"
/usr/libexec/PlistBuddy -c "Add :com.apple.application-identifier string $TEAM.com.erdevirlabs.ferrow.desktop" -c "Add :com.apple.developer.team-identifier string $TEAM" "$TMP/e.plist"
codesign --force --timestamp=none --sign "Apple Distribution: Soner Erdevir ($TEAM)" --entitlements "$TMP/e.plist" $APP
codesign --verify --strict $APP
PKG=$OUT/Ferrow-$V-$B.pkg
productbuild --component $APP /Applications --sign "3rd Party Mac Developer Installer: Soner Erdevir ($TEAM)" $PKG >/dev/null
# The signed app has the real bundle id: do not leave it where LaunchServices could pick it for links.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$ROOT/$APP" 2>/dev/null || true
rm -rf $APP
pkgutil --check-signature $PKG | sed -n 2p; ls -la $PKG
