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
- App process ~150-165 MB in a debug spike with 2 lists loaded; target < 120 MB needs measurement of the engine share (next).

## (b) Ad blocking

- EasyList + EasyPrivacy = 140,653 lines, engine build 96-104 ms on device (background thread).
- Whole `shouldInterceptRequest` path (Kotlin + JNI + type guess + Rust): p50 20-26 µs, p95 0.2-0.4 ms, p99 1.2-3 ms (emulator; the tail is thread scheduling / GC, not matching).
- ~14 % of requests blocked (453-501 of ~3300-3800).
- Hand-written JNI is enough; no UniFFI/JNA needed for the hot path.
- APK 5.2 MB, `libferrow.so` 2.9 MB, LOAD align 0x4000 (16 KB OK).

## (a) Google Password Manager

- Emulator signed in to Google, autofill service = `com.google.android.gms/.autofill.service.AutofillService`.
- Tapping a login field in Ferrow's WebView (github.com/login, instagram.com login) opens Google's autofill popup ("Autofill settings"): WebView -> Android Autofill -> GMS chain works with no extra code.
- NOT yet verified: a saved credential appearing and filling. Needs a site that has a saved password in this account (or a real phone). Save prompt not tested (would write to the real vault).
