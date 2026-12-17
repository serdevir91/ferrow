# Ferrow browser

Rust-core browser. Android shell = System WebView (Chromium), Kotlin, no androidx. Plan: `~/Documents/ClaudeVault/notes/projects/ferrow-browser-plan.md`. Phase 0 results: `docs/PHASE0.md`.

## Layout
- `core/` crate `ferrow-core`: `blocker.rs` = Brave `adblock` 0.13 (default features off so Engine is Send+Sync) + `guess_type` (WebView gives no resource type).
- `android/rust/` cdylib `libferrow.so`, hand-written JNI (`jni` 0.21) for `com.erdevirlabs.ferrow.Native`.
- `android/app/.../MainActivity.kt`: spike shell. Tabs with hibernation (`maxLive`), renderer recycle (`recycle`), timing of `shouldInterceptRequest`. Test extras in the class doc.

## Commands
- Core tests: `PATH=/opt/homebrew/opt/rustup/bin:$PATH cargo test -p ferrow-core`
- Filter lists into assets: `scripts/fetch_lists.sh`
- APK (arm64, 16 KB aligned .so): `scripts/build_android.sh` -> `dist/ferrow-debug.apk`
- RAM test on booted emulator: `AD=<agent-device> [RECYCLE=8] scripts/ram_test.sh ferrow <maxLive>` or `... chrome`; uses `scripts/urls30.txt`.

## Rules
- WebView has ONE renderer per app and never returns memory of destroyed WebViews; recycle the renderer (kill + restore) at a tab wake or on background.
- Play build: no YouTube download.
