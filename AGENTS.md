# Ferrow browser

Rust-core browser on the system Chromium: Android System WebView (Kotlin, no androidx) and Windows WebView2 (`wry`/`tao`). Public repo `serdevir91/ferrow`, MIT. Plan: `~/Documents/ClaudeVault/notes/projects/ferrow-browser-plan.md`. Phase 0 results: `docs/PHASE0.md`.

## Layout
- `core/` crate `ferrow-core`: `blocker.rs` = Brave `adblock` 0.13 (default features off so Engine is Send+Sync), cosmetic CSS + procedural filters (`page_runtime.js`), generic class/id CSS, `guess_type`; `lists.rs` = uBO uAssets + EasyList URLs, 96 h refresh; `crx.rs` = CRX2/3 + zip unpack for Windows extensions (Web Store key kept in manifest so the id stays).
- `android/rust/` cdylib `libferrow.so`, hand-written JNI (`jni` 0.21) for `com.erdevirlabs.ferrow.Native` (initBlockerFiles = Rust reads list files, check = blocked kind code, pageScript, genericCss).
- `android/app/.../MainActivity.kt`: browser shell (chrome layout from prefs, tabs, hibernation, renderer recycle, session, menus). `TabStrip.kt` top strip, `TabSwitcher.kt` grid manager, `Tab.kt` model, `Prefs.kt` settings + toolbar actions, `Ui.kt` palette/widgets, `Store.kt` SQLite history+bookmarks (no UPSERT: old Android SQLite), `SettingsActivity.kt`, `LibraryActivity.kt`, `Filters.kt` list download/engine swap, `Updates.kt` self-update (GitHub release check every 12 h, ABI APK download, SHA256SUMS check, PackageInstaller + `UpdateReceiver`), `Stats.kt` blocking statistics, `Sheets.kt` bottom sheets + bar chart, `Panel.kt` bottom panel (+ notes), `Suggest.kt` search suggestions, `Extensions.kt` + `ExtensionsActivity.kt` user scripts / extension content scripts (GM_* + chrome.* shim, values in site localStorage), `IncognitoActivity.kt` incognito. Test extras in the MainActivity doc. Icons = Material vectors in `res/drawable/ic_*.xml`.
- `desktop/`: `main.rs` window, tab webviews, `ferrow://` pages, session, `--smoke <url>`; `win.rs` WebView2 hooks (request blocking + stats, password autosave, extensions via ICoreWebView2Profile7, all best effort); `stats.rs`; `blocking.rs` engine + lists; `update.rs` self-update (setup.exe download, SHA256 check, `/S /UPDATE` restarts Ferrow, `--update-test <ver>`); `ui.html`, `settings.html`, `stats.html`, `extensions.html`.
- `packaging/windows/ferrow.nsi` per-user NSIS installer.

## Commands
- Core tests: `PATH=/opt/homebrew/opt/rustup/bin:$PATH cargo test -p ferrow-core`
- Release (all artifacts to `dist/release`): `scripts/release.sh <version>`; needs `android/keystore.properties` (copy from `~/SigningBackup/ferrow/`).
- Parts: `scripts/build_android.sh release`, `scripts/build_windows.sh` (mingw cross build), `scripts/fetch_lists.sh`, `scripts/make_icons.py`.
- Windows check: run workflow `windows-smoke` with the release tag (drafts work). Mac cannot run the exe.
- RAM test on booted emulator: `AD=<agent-device> [RECYCLE=8] scripts/ram_test.sh ferrow <maxLive>` or `... chrome`; uses `scripts/urls30.txt`.

## Rules
- Ferrow has NO ads and NO paid features, ever. This overrides the workspace baseline (IAP/paywall, in-app review prompts).
- Incognito on Android = `IncognitoActivity` in process `:incognito` with `WebView.setDataDirectorySuffix("incognito")` (API 28+), data dirs wiped before start and after the last incognito tab, process killed. Never write history, session, thumbnails or stats from it.
- Windows incognito = `with_incognito` (InPrivate, same data folder); never put such a tab to sleep (`enforce_live_limit`), never save it. Every webview sets `with_browser_extensions_enabled(true)` (same value required per data folder); do not use wry `with_extensions_path` (its errors fail the webview build).
- `windows-smoke` exit codes: 3 nothing blocked, 4 no load, 7 test extension not installed, 8 its content script did not run, 9 incognito tab failed. Run it on the DRAFT release before publishing.
- Kotlin KDoc must not contain `/*` (nested comment, "Unclosed comment").
- Bump versions in `android/app/build.gradle.kts` (versionCode+versionName), `desktop/src/main.rs` `VERSION`, crate versions; tag `v<version>`.
- Never regenerate the signing key (`~/SigningBackup/ferrow`). Never commit keystore files or the bundled list txt files.
- WebView has ONE renderer per app and never returns memory of destroyed WebViews; recycle the renderer at a tab wake, after 5 min in background, or on trim memory. Never instantly on `onStop` (kills half-filled logins).
- Play build: no YouTube download, and no self-updater (Play forbids it): drop `Updates` download/install, `REQUEST_INSTALL_PACKAGES`, `UPDATE_PACKAGES_WITHOUT_USER_ACTION`; use Play In-App Updates.
- Updater test without a new release: build with `-PtestVersionCode=1 -PtestVersionName=0.0.1-beta`, install release-signed, it must update itself to the published release.
