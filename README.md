# Ferrow

A fast, light browser with a Rust core and built-in ad and tracker blocking.

> **Status: 0.0.41 beta.** Ferrow is early software. Expect bugs and missing features.
> Download from [Releases](https://github.com/serdevir91/ferrow/releases).

Ferrow uses the engine that is already on your device: Android System WebView on Android,
Microsoft Edge WebView2 on Windows and Apple's WebKit (WKWebView) on macOS. The browser shell, the tab manager and the
ad blocker are Ferrow's own code; the blocking engine and list handling run in Rust.

**Free for good: no ads, no paid features, no tracking, no account.**

## Features

### Both platforms
- **Ad and tracker blocking** with uBlock Origin filter lists (uBO filters, privacy, badware,
  quick fixes, unbreak) plus EasyList and EasyPrivacy, run by Brave's
  [`adblock`](https://github.com/brave/adblock-rust) engine in Rust. uBO syntax works:
  network rules, `$3p`, `$xhr`, `$frame`, exceptions and element hiding (`##`).
- Lists update in the background every 4 days, or on demand. A copy of EasyList and
  EasyPrivacy ships with the app, so blocking works offline on first start.
- Per-page blocked-request counter and an on/off switch.
- **https first**: http links open over https when the site has it, and over http when it does not.
- **Ad blocker statistics**: today, last 7 days (chart) and all time, what kind of requests
  were blocked, the most blocked sources and an estimate of the data saved.
- Cosmetic filtering with uBO procedural filters (`:has-text`, `:upward`, `:matches-css`,
  `:remove()`, `:style()` …) and generic class/id hiding rules on dynamic pages.
- **Incognito tabs**: no history, session or cookies kept; everything is deleted when the last
  incognito tab closes. Links from an incognito tab stay incognito.
- **Extensions**, see below per platform.
- Tabs that sleep in the background to save memory; the session is restored on restart.
- **Default browser**: Ferrow asks once whether it should be your default browser and opens the
  system screen for it; Settings has the same button.
- **PDF**: PDFs open inside Ferrow, sharp and searchable, in the same viewer on every platform.
  Add text, highlights, drawings, pictures and your signature, fill in forms, turn, move, delete, extract and
  add pages, then save or print. Files open from the Files app / Finder / Explorer too.
- **In-app updates**: Ferrow checks GitHub releases at start and every 12 hours. One tap
  downloads the new version, checks its signature and `SHA256SUMS.txt`, and installs it; your tabs are kept.
  On Windows this works for the installed version (the portable zip opens the download page).

### Android (8.0+)
- **Own look**: one flat address field, accent tab counter, small corner radii, and a menu card
  with the page, quick actions and a tile grid.
- **Tab manager like recent apps**: big page cards side by side; swipe sideways to browse,
  swipe a card up to close it, long-press to **lock** a tab (a locked tab can't be closed until
  you unlock it).
- **Download manager**: Ferrow's own engine, up to 8 connections per file, pause and resume,
  continues where it stopped after a lost connection or a restart, SHA-256 check.
- **Torrents**: tap a magnet link or open a `.torrent` file, choose the files, done. They download
  in the same list, with pause and resume. Nothing is shared after the download unless you turn it on.
- **Password manager**: offers to save logins, fills them from a bar above the page, suggests
  strong passwords. Encrypted with the Android Keystore; the list opens with your screen lock.
- **Payment cards and addresses**: offers to save them after you send a form and fills them later.
  A card asks for your screen lock first. The security code (CVC) is never saved.
- **Import and export**: passwords (CSV), bookmarks (HTML or Chrome JSON) and history
  (Chrome/Edge/Brave History, Firefox places.sqlite, Google Takeout) from other browsers;
  export a full Ferrow backup (passwords encrypted with your passphrase), bookmarks HTML,
  passwords CSV and history CSV.
- **Tablets**: the layout of a computer (tab strip, one toolbar, menus at their buttons, panel at the side)
  and desktop sites from the start.
- **Edge swipes** (Android 14+ gesture navigation): swipe in from the right edge to go back,
  from the left edge to go forward. Tab history survives a restart.
- **Tab strip**: favicons and titles, close button on the active tab,
  `+` for a new tab. Drag a tab to move it; long-press for close, duplicate, reload, copy link,
  close others or close tabs to the right.
- **Your own layout**: address bar at the top or at the bottom, tab strip on/off, optional
  bottom toolbar, and you choose which buttons each bar shows and in which order. The Vivaldi
  style is: address bar at the top + bottom toolbar on.
- Themes (system, light, dark, pure black) with accent colours; darken websites.
- Bookmarks and history with search; address suggestions from history; find in page.
- Per-site ad-block switch, search engine choice, home page, text size, third-party cookies,
  clear browsing data.
- Low memory use: at most 3 live tabs, sleeping tabs are restored on demand, and the shared
  WebView renderer is recycled so memory from closed pages is given back.
  In an emulator test over 30 sites Ferrow averaged 480 MB in total (peak 831 MB) with
  blocking on; Chrome, without an ad blocker, used 1559 MB at the end of the same run
  ([details and limits](docs/PHASE0.md)).
- **Extensions**: user scripts from Greasy Fork or any `.user.js` link (`GM_*` API), and the
  content scripts and styles of Chrome extensions (`.crx`, `.zip` or a Chrome Web Store link).
  Android WebView cannot run full Chrome extensions: no background pages or toolbar buttons.
- Extra filter lists by URL and your own filter rules (uBlock Origin syntax).
- **Incognito** runs in its own process with its own WebView data folder (Android 9+), and
  screenshots are blocked unless you allow them.
  Optional: lock incognito tabs with your screen lock when you leave, close them some minutes after
  leaving, and choose sites that always open in incognito. Downloads made there stay in a private
  list, out of the gallery and the Downloads folder, until you move them or uninstall Ferrow.
  "Forget this site" removes one site's history, cookies and permissions.
  Websites, your network and your internet provider can still see what you visit.
- **Video player** on the page's own video, in the page and in full screen: full screen opens at once
  and the position stays when you leave it. Swipe to seek, for volume and brightness, double-tap
  to skip, speed, quality, lock, picture in picture. A site can keep its own player.
- **Pop-up guard**: a tap on a video or an empty place never opens an advertisement, hidden tap
  catchers are removed, blocked windows are listed so you can still open one. Incognito uses the strict mode.
- New address bar: lock or warning for the site, search words instead of long search URLs,
  live search suggestions, paste and go, copy, share, edit.
- **Panel**: one tap to bookmarks, history, notes and downloads, plus quick actions
  (incognito, ad blocker, extensions, dark pages, desktop site, find, share). Put it on the
  bottom toolbar; long-press the toolbar to choose its buttons.
- Works with **Google Password Manager** through Android autofill (fill and save).
- Downloads, file upload, full-screen video, desktop-site mode, share, open links from other apps.

### Desktop (Windows and macOS)
- **Your own layout**: tabs on the top, bottom, left or right (vertical tab list), changed live
  in `ferrow://settings`.
- **Sidebar** like Vivaldi's panels, on the left or right or off: bookmarks, history, downloads,
  notes and your own web panels (any site in a narrow side view). Drag the panel edge to resize.
- **Colours**: system, light or dark theme, any accent colour (presets or a colour picker) and
  an optional toolbar colour; text on the accent stays readable.
- **Download manager** (`ferrow://downloads`): Ferrow's own engine, 1 to 8 connections per file,
  pause, resume, retry, continues after a lost connection or a restart, SHA-256 on demand.
- **Torrents**: magnet links and `.torrent` files, choose files and folder before anything is written,
  queue, pause, resume, speed limits. A finished torrent is shared until ratio 1; you can change that
  or turn it off.
- **Passkeys**: on macOS Ferrow keeps its own, used only after Touch ID or your password, and signs you in
  with a passkey that is on your phone (QR code). On Windows they are the system's.
- **Passwords, payment cards and addresses**: saved encrypted on your computer, filled only after you
  pick one. A card also asks for Touch ID, Windows Hello or your password. The security code (CVC) is
  never saved.
- **Sync** (optional, Windows, macOS and Android): through your own Google Drive, at every start and
  after changes. Bookmarks, history, open tabs, notes, settings, and with a sync passphrase also
  passwords, cards and addresses, encrypted before they leave the device.
- **Type right away**: on a new tab the first key you press goes into the address bar.
- **Lock tabs**: right-click a tab, Lock tab. Locked tabs skip `Ctrl+W`, close others and close all.
- Bookmarks (star in the address bar) and history.
- **AI agents (MCP)**: Claude Code, Claude Desktop, Codex, Cursor, VS Code (Copilot), Copilot CLI, Gemini
  CLI, Antigravity, Windsurf, Kiro, OpenCode and other MCP clients can use Ferrow as their own browser.
  Connect them all with one click in Settings > AI agents, or in a terminal with the command
  shown there (`ferrow --connect`). No browser extension and no pairing: the agent runs `ferrow --mcp`, which starts Ferrow when it is not running.
  - Pages come as short text in reading order with numbered buttons and fields; every click answers with
    what changed on the page. Whole forms or up to 30 steps go in one call.
  - Screenshots of the page or one element, phone sizes and dark mode, console, requests with their
    answers, downloads, file dialogs, and the text of PDFs.
  - Clicks and keys are real browser input, so sites that ignore script events work. Agents work in their
    own tab, also in the background, and never move your mouse or take your keyboard.
  - They never see incognito tabs or Ferrow's own pages and have no tool for saved passwords or the cookie
    store, but they can read and use pages you are signed in to. An "AI agent" mark shows while one works,
    and a switch turns it all off.

  Manual setup: `claude mcp add --scope user ferrow -- /Applications/Ferrow.app/Contents/MacOS/ferrow --mcp`
  (Windows: `"%LOCALAPPDATA%\Programs\Ferrow\ferrow.exe"`, Store version: `ferrow`).
- **Ask AI about this page** (main menu): copies the title, address and selected or main text and opens
  Claude, ChatGPT or Gemini in the sidebar. You paste and send it yourself.

### Automation scripts
[`clients/python/ferrow.py`](clients/python/ferrow.py) is a small Playwright-like API in one file, no
packages needed:

```python
from ferrow import launch

with launch("work") as browser:          # profile id; starts Ferrow behind your windows if needed
    page = browser.new_page()
    page.goto("https://example.com/upload")
    with page.expect_file_chooser() as chooser:
        page.get_by_role("button", name="Select video").click()
    chooser.value.set_files("/path/video.mp4")
    page.get_by_label("Title").fill("My video")
    page.wait_for_url("**/done")
    page.screenshot(path="done.png")
```

Without Python: `ferrow --profile work --automation` starts a profile behind the other windows without
questions, `ferrow --profile work --quit` ends it. The AI agents switch of that profile must be on.

### Windows 10/11 (x64)
- Settings page (`ferrow://settings`).
- **Chrome extensions** through WebView2: "Add to Ferrow" on Chrome Web Store pages, or paste
  a store link, or pick a `.crx`/`.zip`. Turn them on/off, open their popup or options page,
  remove them (`ferrow://extensions`). Needs a WebView2 runtime with extension support.
- **Incognito tabs** (`Ctrl+Shift+N`, WebView2 InPrivate), shown in purple.
- Ad blocker statistics page (`ferrow://stats`, click the shield).
- Inactive tabs drop to low memory mode; at most 6 tabs stay loaded.
- Shortcuts: `Ctrl+T`, `Ctrl+Shift+N`, `Ctrl+W`, `Ctrl+L`, `Ctrl+Tab`, `Ctrl+Shift+Tab`, `Ctrl+R`/`F5`,
  `Alt+Left`, `Alt+Right`.

### macOS 11+ (Apple Silicon and Intel)
- Same tab strip, toolbar, settings, statistics and incognito tabs as on Windows.
- Ad and tracker blocking by WebKit content rule lists made from the same filter lists
  (compiled once, then cached); cosmetic filtering as on the other platforms.
- Native menu bar; `Cmd+T`, `Cmd+Shift+N`, `Cmd+W`, `Cmd+Shift+T` (reopen closed tab), `Cmd+L`,
  `Cmd+R`, `Cmd+[`/`Cmd+]`, `Cmd+1`…`Cmd+9`, `Ctrl+Tab`, `Cmd+F`/`Cmd+G` (find), `Cmd+=`/`Cmd+-`/`Cmd+0`
  (zoom), `Cmd+,` (settings), `Cmd+Q`.
- Self-update from GitHub Releases (checksum checked, old version kept until the new one starts).
- Not on Mac: Chrome extensions (they need WebView2). The blocked counter is an estimate: it
  counts blocked scripts, images, frames, styles and media, not fetch/XHR or beacons.

## Install

| Platform | File |
|---|---|
| Windows x64 | `Ferrow-<version>-windows-x64-setup.exe` (per-user, no admin) or the portable `.zip` |
| macOS 11+ | `Ferrow-<version>-macos-universal.dmg` or `.zip` (drag Ferrow to Applications) |
| Android, most phones | `ferrow-<version>-arm64-v8a.apk` |
| Android, older 32-bit phones | `ferrow-<version>-armeabi-v7a.apk` |
| Android emulators / Chromebooks | `ferrow-<version>-x86_64.apk` |
| Android, not sure | `ferrow-<version>-universal.apk` |

Check files against `SHA256SUMS.txt`. Android release APKs are signed with this certificate:

```
SHA-256 24:DB:95:B2:5E:2F:62:A9:6B:A3:F9:4A:DD:4A:12:A1:4B:69:43:E8:AD:73:3A:70:0C:1A:44:74:F7:B3:84:B1
```

Windows: the installer is not code-signed yet, so SmartScreen may warn ("More info" > "Run anyway").
WebView2 is part of Windows 11 and up-to-date Windows 10.

macOS: Ferrow is not notarized by Apple yet (no Developer ID certificate), so the first start is
blocked with "Apple could not verify Ferrow". To open it once:

1. Move Ferrow to Applications and try to open it. Close the warning.
2. Right-click (or Control-click) Ferrow in Applications and choose **Open**, then **Open** again.
   On macOS 15 and later, open **System Settings > Privacy & Security** instead, scroll down to
   "Ferrow was blocked", click **Open Anyway** and confirm with your password.

After that Ferrow opens normally, and its own updates need no extra step.

## Roadmap
- Video downloader (not in Play Store builds).
- Drag-and-drop layout editor; more themes.
- uBO scriptlet filters (`##+js`), custom lists.
- Reader mode, tab groups and stacks.
- Later: a Chromium build of our own for full control of the engine.

## Build

Needs Rust (stable), Android SDK + NDK 28, JDK 17, and for Windows cross builds from macOS
`mingw-w64` and `makensis` (NSIS).

```sh
cargo test -p ferrow-core            # blocker tests
scripts/fetch_lists.sh               # bundled EasyList / EasyPrivacy
scripts/build_android.sh release     # APKs per ABI in dist/android (needs android/keystore.properties)
scripts/build_windows.sh             # dist/windows/ferrow.exe (x86_64-pc-windows-gnu)
scripts/build_mac.sh                 # dist/mac/Ferrow.app + zip + dmg (universal with x86_64-apple-darwin)
scripts/mac_smoke.sh                 # blocking smoke test of dist/mac/Ferrow.app
scripts/release.sh 0.0.1-beta        # everything above + installer, zip, SHA256SUMS in dist/release
```

`cargo build -p ferrow-desktop --release` also builds the desktop app natively on Windows and macOS.

### Layout
- `core/` — `ferrow-core`: blocker (Brave `adblock`), filter list sources, resource type guessing.
- `android/` — Kotlin app and `android/rust` (JNI library `libferrow.so`).
- `desktop/` — Windows and macOS app: `wry` + `tao` on WebView2 / WKWebView, internal pages under
  `ferrow://`; `win.rs` and `mac.rs` hold the platform parts.
- `packaging/windows/ferrow.nsi` — installer script; `packaging/macos/Info.plist` — app bundle.
- `.github/workflows/windows-smoke.yml` — installs a release on a clean Windows runner and checks
  that a page loads and ads are blocked.

## License

Ferrow is MIT licensed (see [LICENSE](LICENSE)). Third-party parts and filter lists keep their
own licenses; see [NOTICE](NOTICE).
