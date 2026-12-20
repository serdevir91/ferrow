#!/bin/zsh
# Cross-compile the Windows desktop app (ferrow.exe) from macOS with mingw-w64.
set -euo pipefail
ROOT=${0:a:h:h}
export PATH=/opt/homebrew/opt/rustup/bin:$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH
T=x86_64-pc-windows-gnu
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
export CXXSTDLIB_x86_64_pc_windows_gnu="static=stdc++"
LIBDIR=$(dirname "$(x86_64-w64-mingw32-g++ -print-file-name=libstdc++.a)")
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-L native=$LIBDIR --remap-path-prefix=$HOME=~ -C link-arg=-s"
cd "$ROOT"
source scripts/sync_client.sh
cargo build --release -p ferrow-desktop --target $T 2>&1 | grep -E "^error|^warning: unused" -A8 || true
mkdir -p dist/windows
cp target/$T/release/ferrow.exe dist/windows/ferrow.exe
if x86_64-w64-mingw32-objdump -p dist/windows/ferrow.exe | grep -qiE "libstdc|libgcc|libwinpthread"; then
  echo "WARNING: exe depends on MinGW DLLs"; exit 1
fi
x86_64-w64-mingw32-objdump -p dist/windows/ferrow.exe | grep "DLL Name" | sort -u
ls -la dist/windows/ferrow.exe
