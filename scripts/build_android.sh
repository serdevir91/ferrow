#!/bin/zsh
# Builds libferrow.so (arm64) + debug APK -> dist/ferrow-debug.apk
set -euo pipefail
ROOT=${0:a:h:h}
export PATH=/opt/homebrew/opt/rustup/bin:$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH
SDK=${ANDROID_HOME:-$HOME/Library/Android/sdk}
NDK=${ANDROID_NDK_HOME:-$(ls -d $SDK/ndk/* | sort -V | tail -1)}
BIN=$NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin
API=26
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$BIN/aarch64-linux-android$API-clang
export CC_aarch64_linux_android=$BIN/aarch64-linux-android$API-clang
export AR_aarch64_linux_android=$BIN/llvm-ar
# 16 KB page alignment (Play requirement since Android 15 devices).
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 --remap-path-prefix=$HOME=~"
cd "$ROOT"
cargo build --release -p ferrow-android --target aarch64-linux-android 2>&1 | grep -E "^(error|warning)" -A6 || true
JNI=android/app/src/main/jniLibs/arm64-v8a
mkdir -p $JNI
cp target/aarch64-linux-android/release/libferrow.so $JNI/
ls -la $JNI/libferrow.so
cd android
export JAVA_HOME=${JAVA_HOME:-/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home}
echo "sdk.dir=$SDK" > local.properties
./gradlew -q assembleDebug
mkdir -p "$ROOT/dist"
cp app/build/outputs/apk/debug/app-debug.apk "$ROOT/dist/ferrow-debug.apk"
ls -la "$ROOT/dist/ferrow-debug.apk"
