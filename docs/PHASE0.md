# Phase 0 results (2026-12-17)

Device: Pixel_9_API_36 emulator (Android 16, arm64), WebView/Chrome 158.0.8127.94. 30 URLs (`scripts/urls30.txt`, news/shop heavy), 6 s each. PSS from `dumpsys meminfo`, browser + its renderer processes.

## (c) RAM, 30 tabs opened

| Setup | Renderer | App/browser | Total |
|---|---|---|---|
| Ferrow, all 30 WebViews live | 1540 MB | 175 MB | 1715 MB |
| Ferrow, max 3 live (hibernate = saveState + destroy) | 794 MB | 151 MB | 945 MB |
| Ferrow, max 3 live + renderer recycle every 8 page loads | 343 MB | 163 MB | **506 MB** |
| Chrome 158, 30 tabs (13 renderers alive) | ~1290 MB | 233+36 MB | 1559 MB |
| Ferrow, only 3 pages ever opened (floor) | 304 MB | 161 MB | 465 MB |

- Finding: destroying WebViews does not shrink the shared renderer (trim-memory does not help either). Only killing it (`WebViewRenderProcess.terminate()`, API 29+) frees memory.
- Recycle policy: at a hibernated-tab wake (reload happens anyway) when >= N loads since last recycle, and on `onStop`.
- Sampled every ~5 s during the run (recycle 8): adblock on mean 480 MB, peak 831 MB, end 483 MB. Adblock off: mean 696, peak 1302, end 791 MB (app process 195 MB). So blocking cuts both renderer and app-process memory; the engine costs less than it saves.
- Chrome numbers are an end snapshot only (no peak sampled) and Chrome had no ad blocking.
- MISSED: app process 150-165 MB vs plan target < 120 MB. The app process also holds WebView's browser-side (network, image decode) memory.
- Recycle cost: `saveState` keeps navigation history only, not form text or JS state. The `onStop` recycle would reset a half-filled login when the user leaves for an SMS/authenticator app. Before MVP: recycle on background only after N minutes or on `onTrimMemory`, never instantly.

## (b) Ad blocking

- EasyList + EasyPrivacy = 140,653 lines, engine build 96-104 ms on device (background thread).
- Whole `shouldInterceptRequest` path (Kotlin + JNI + type guess + Rust): p50 20-26 µs, p95 0.2-0.4 ms, p99 1.2-3 ms on the emulator. p95 is above the 50 µs target; the cause of the tail is not measured yet (next: time the Rust call alone).
- ~14 % of requests blocked (453-501 of ~3300-3800).
- Hand-written JNI is enough; no UniFFI/JNA needed for the hot path.
- APK 5.2 MB, `libferrow.so` 2.9 MB, LOAD align 0x4000 (16 KB OK).

## (a) Google Password Manager: PASS (no extra code)

- Emulator signed in to Google, autofill service = Google. First the "Autofill with Google" consent had to be accepted once in Settings > Google > Autofill (before that only an "Autofill settings" chip showed).
- Fill: github.com/login in Ferrow -> GPM sheet "Use your saved password for https://github.com?" -> extra GMS dialog "Use your saved password for https://github.com in Ferrow?" (shown because Ferrow is not a known browser; has "Don't show again") -> username + password filled. Not submitted.
- Save: demo login (the-internet.herokuapp.com, dummy creds) submitted -> GMS "Save password to Google Password Manager?" sheet appeared. Dismissed with "Not now", nothing written to the vault.
- Caveat: values set through accessibility (not IME/autofill) were picked up stale; real typing works.
