# Mac App Store

- App: macOS, bundle id `com.erdevirlabs.ferrow.desktop` (ASC id B9K27GBU3N). Texts: `appstore_listing.json`.
- Signing: Apple Distribution certificate B6Z24T5973, installer certificate ZRFZHXZUUT, profile "Ferrow Mac App Store" (WFZ6WS7DX5). Files in `~/SigningBackup/ferrow/mas` and `~/Code/apple_credentials`; never in the repo.
- Build: `scripts/build_mas.sh local 1.0.0` (sandboxed test app with its own id), `scripts/build_mas.sh store <version> <build>` (signed pkg). Run it outside the agent sandbox: trust checks fail inside it.
- What differs from the GitHub build (cargo feature `mas`): App Sandbox, no self-updater, no Chrome extensions (Guideline 2.5.2 risk), AI agents off by default and no edits to other apps' config files, default browser choice through System Settings, no private WebKit keys (`packaging/macos/wry-mas.patch`; the script fails when one is left), no "beta" in the version, no torrents, no "Check for Updates". `desktop/build.rs` cuts the parts between `nomas` marks out of the pages, `update_off.rs` and `torrents_off.rs` replace the modules: nothing hidden stays in the app (Guidelines 2.3.1, 5.6). The Python tests need their data in the sandbox container (`TMPDIR=~/Library/Containers/com.erdevirlabs.ferrow.mastest/Data/tmp`) and `{"ai_agents":true}` in `<data>/ui.json`.
- The account is on an "Extended Review" warning (4.3, 2026-11-03): one submission at a time.
- `ferrow --smoke` on the `mas` build ends with 10 (`popup=0`): expected, it uses native menus. All other fields must be 1.
