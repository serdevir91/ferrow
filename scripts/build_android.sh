#!/bin/zsh
# Builds libferrow.so for arm64-v8a, armeabi-v7a, x86_64 and the per-ABI + universal APKs.
#   scripts/build_android.sh [release|debug]   -> dist/android/ferrow-<version>-<abi>.apk
# Release signing needs android/keystore.properties (not in git).
set -euo pipefail
ROOT=${0:a:h:h}
MODE=${1:-release}
export PATH=/opt/homebrew/opt/rustup/bin:$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH
SDK=${ANDROID_HOME:-$HOME/Library/Android/sdk}
NDK=${ANDROID_NDK_HOME:-$(ls -d $SDK/ndk/* | sort -V | tail -1)}
BIN=$NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin
API=26
# 16 KB page alignment (Play requirement for Android 15+ devices) + no home paths in binaries.
FLAGS="-C link-arg=-Wl,-z,max-page-size=16384 --remap-path-prefix=$HOME=~"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$BIN/aarch64-linux-android$API-clang
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER=$BIN/x86_64-linux-android$API-clang
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER=$BIN/armv7a-linux-androideabi$API-clang
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS=$FLAGS
export CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS=$FLAGS
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_RUSTFLAGS=$FLAGS
export CC_aarch64_linux_android=$BIN/aarch64-linux-android$API-clang
export CC_x86_64_linux_android=$BIN/x86_64-linux-android$API-clang
export CC_armv7_linux_androideabi=$BIN/armv7a-linux-androideabi$API-clang
export AR_aarch64_linux_android=$BIN/llvm-ar
export AR_x86_64_linux_android=$BIN/llvm-ar
export AR_armv7_linux_androideabi=$BIN/llvm-ar
cd "$ROOT"
[[ -f android/app/src/main/assets/easylist.txt ]] || scripts/fetch_lists.sh
JNI=android/app/src/main/jniLibs
for t in aarch64-linux-android:arm64-v8a armv7-linux-androideabi:armeabi-v7a x86_64-linux-android:x86_64; do
  triple=${t%%:*}; abi=${t##*:}
  cargo build --release -p ferrow-android --target $triple 2>&1 | grep -E "^(error|warning)" -A6 || true
  mkdir -p $JNI/$abi
  cp target/$triple/release/libferrow.so $JNI/$abi/
  $BIN/llvm-strip $JNI/$abi/libferrow.so
done
cd android
export JAVA_HOME=${JAVA_HOME:-/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home}
echo "sdk.dir=$SDK" > local.properties
V=$(grep -m1 'versionName' app/build.gradle.kts | sed -E 's/.*"(.*)".*/\1/')
if [[ $MODE == release ]]; then
  [[ -f keystore.properties ]] || { echo "ERROR: android/keystore.properties missing"; exit 1; }
  ./gradlew -q assembleRelease
else
  ./gradlew -q assembleDebug
fi
OUT="$ROOT/dist/android"; rm -rf "$OUT"; mkdir -p "$OUT"
for f in app/build/outputs/apk/$MODE/*.apk; do
  abi=$(basename $f .apk | sed -E "s/^app-//; s/-$MODE//")
  cp $f "$OUT/ferrow-$V-$abi.apk"
done
ls -la "$OUT"
