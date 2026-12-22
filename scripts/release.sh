#!/bin/zsh
# Build release artifacts into dist/release/:
#   Ferrow-<v>-windows-x64-setup.exe   Windows installer (per-user)
#   ferrow-<v>-windows-x64.zip         Windows portable
#   ferrow-<v>-<abi>.apk               Android, one APK per ABI + universal (release-signed)
#   Ferrow-<v>-macos-universal.zip     macOS app (ad-hoc signed, not notarized; the updater uses it)
#   Ferrow-<v>-macos-universal.dmg     macOS disk image
#   SHA256SUMS.txt + SHA256SUMS.txt.sig (Ed25519, checked by the desktop updater)
set -euo pipefail
ROOT=${0:a:h:h}
V=${1:?usage: release.sh <version, e.g. 0.0.1-beta>}
NUMV=$(echo $V | sed -E 's/^([0-9]+\.[0-9]+\.[0-9]+).*/\1.0/')
cd "$ROOT"
source scripts/sync_client.sh
OUT=dist/release; rm -rf $OUT; mkdir -p $OUT

scripts/fetch_lists.sh >/dev/null
python3 scripts/make_icons.py >/dev/null

# Windows
scripts/build_windows.sh >/dev/null
W=$OUT/ferrow-$V-windows-x64; mkdir -p $W/lists
cp dist/windows/ferrow.exe $W/
cp "$(ls -d $HOME/.cargo/registry/src/*/webview2-com-sys-0.39*/x64/WebView2Loader.dll | head -1)" $W/
cp android/app/src/main/assets/easylist.txt android/app/src/main/assets/easyprivacy.txt $W/lists/
cp packaging/README-windows.txt $W/README.txt
(cd $OUT && zip -q -r ferrow-$V-windows-x64.zip ferrow-$V-windows-x64)
LC_ALL=en_US.UTF-8 LANG=en_US.UTF-8 makensis -V2 -DVERSION=$V -DNUMVER=$NUMV -DSRC="$ROOT/$W" \
  -DICON="$ROOT/assets/ferrow.ico" -DOUTFILE="$ROOT/$OUT/Ferrow-$V-windows-x64-setup.exe" packaging/windows/ferrow.nsi
rm -rf $W

# Android
scripts/build_android.sh release >/dev/null
cp dist/android/*.apk $OUT/

# macOS
scripts/build_mac.sh $V >/dev/null
cp dist/mac/Ferrow-$V-macos-*.zip $OUT/
cp dist/mac/Ferrow-$V-macos-*.dmg $OUT/ 2>/dev/null || true

(cd $OUT && shasum -a 256 *.exe *.zip *.apk *.dmg(N) > SHA256SUMS.txt)
# Ed25519 signature of the sums: installed copies accept only updates signed with the owner's key
# (public half: core/src/update_key.pub). Upload SHA256SUMS.txt.sig with the release.
OPENSSL=/opt/homebrew/opt/openssl@3/bin/openssl
UPDATE_KEY=${FERROW_UPDATE_KEY:-$HOME/SigningBackup/ferrow/update_ed25519.pem}
$OPENSSL pkeyutl -sign -rawin -inkey "$UPDATE_KEY" -in $OUT/SHA256SUMS.txt | base64 > $OUT/SHA256SUMS.txt.sig
[[ $($OPENSSL pkey -in "$UPDATE_KEY" -pubout -outform DER | tail -c 32 | base64) == $(<core/src/update_key.pub) ]] || { echo "ERROR: update key does not match core/src/update_key.pub"; exit 1; }

# Guards: no home paths, no signing password in shipped files.
if grep -rlaF "$HOME/" $OUT; then echo "ERROR: home path found in artifacts (above)"; exit 1; fi
KSP=$(grep -E '^storePassword=' android/keystore.properties | cut -d= -f2-)
if [[ -n "$KSP" ]] && grep -rqaF "$KSP" $OUT; then echo "ERROR: keystore password found in artifacts"; exit 1; fi
ls -la $OUT
