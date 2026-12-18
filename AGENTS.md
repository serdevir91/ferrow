# Ferrow browser

Rust-core browser on the system Chromium: Android System WebView (Kotlin, no androidx) and Windows WebView2 (`wry`/`tao`). Public repo `serdevir91/ferrow`, MIT. Plan: `~/Documents/ClaudeVault/notes/projects/ferrow-browser-plan.md`. Phase 0 results: `docs/PHASE0.md`.

## Layout
- `core/` crate `ferrow-core`: `blocker.rs` = Brave `adblock` 0.13 (default features off so Engine is Send+Sync), cosmetic CSS, `guess_type`; `lists.rs` = uBO uAssets + EasyList URLs, 96 h refresh.
- `android/rust/` cdylib `libferrow.so`, hand-written JNI (`jni` 0.21) for `com.erdevirlabs.ferrow.Native` (initBlocker, shouldBlock, pageScript).
- `android/app/.../MainActivity.kt`: browser shell (chrome layout from prefs, tabs, hibernation, renderer recycle, session, menus). `TabStrip.kt` top strip, `TabSwitcher.kt` grid manager, `Tab.kt` model, `Prefs.kt` settings + toolbar actions, `Ui.kt` palette/widgets, `Store.kt` SQLite history+bookmarks (no UPSERT: old Android SQLite), `SettingsActivity.kt`, `LibraryActivity.kt`, `Filters.kt` list download/engine swap, `Updates.kt` self-update (GitHub release check every 12 h, ABI APK download, SHA256SUMS check, PackageInstaller + `UpdateReceiver`). Test extras in the MainActivity doc. Icons = Material vectors in `res/drawable/ic_*.xml`.
- `desktop/`: `main.rs` window, tab webviews, `ferrow://` pages, session, `--smoke <url>`; `win.rs` WebView2 hooks (request blocking, password autosave); `blocking.rs` engine + lists; `update.rs` self-update (setup.exe download, SHA256 check, `/S /UPDATE` restarts Ferrow, `--update-test <ver>`); `ui.html`, `settings.html`.
- `packaging/windows/ferrow.nsi` per-user NSIS installer.

## Commands
- Core tests: `PATH=/opt/homebrew/opt/rustup/bin:$PATH cargo test -p ferrow-core`
- Release (all artifacts to `dist/release`): `scripts/release.sh <version>`; needs `android/keystore.properties` (copy from `~/SigningBackup/ferrow/`).
- Parts: `scripts/build_android.sh release`, `scripts/build_windows.sh` (mingw cross build), `scripts/fetch_lists.sh`, `scripts/make_icons.py`.
- Windows check: run workflow `windows-smoke` with the release tag (drafts work). Mac cannot run the exe.
- RAM test on booted emulator: `AD=<agent-device> [RECYCLE=8] scripts/ram_test.sh ferrow <maxLive>` or `... chrome`; uses `scripts/urls30.txt`.

## Rules
- Bump versions in `android/app/build.gradle.kts` (versionCode+versionName), `desktop/src/main.rs` `VERSION`, crate versions; tag `v<version>`.
- Never regenerate the signing key (`~/SigningBackup/ferrow`). Never commit keystore files or the bundled list txt files.
- WebView has ONE renderer per app and never returns memory of destroyed WebViews; recycle the renderer at a tab wake, after 5 min in background, or on trim memory. Never instantly on `onStop` (kills half-filled logins).
- Play build: no YouTube download, and no self-updater (Play forbids it): drop `Updates` download/install, `REQUEST_INSTALL_PACKAGES`, `UPDATE_PACKAGES_WITHOUT_USER_ACTION`; use Play In-App Updates.
- Updater test without a new release: build with `-PtestVersionCode=1 -PtestVersionName=0.0.1-beta`, install release-signed, it must update itself to the published release.
