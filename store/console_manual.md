# Ferrow Browser: No Ads - Play Console checklist

Package: `com.erdevirlabs.ferrow` | Console app id `4975609714829572895` | Developer: Erdevir Labs | Contact: info@erdevirlabs.com
Privacy: https://erdevirlabs.com/ferrow/privacy.html (repo `~/Code/erdevirlabs.com/ferrow/`)

Bot: `~/Code/browser_bots/play_console.py` (config `store/play_content.json`), run with `~/.local/share/scrapling-venv/bin/python`.

## Build and upload
- Play AAB = flavor `play` (no self-updater, no install permissions, Play In-App Updates): `scripts/build_android.sh release` -> `dist/android/ferrow-<v>-play.aab`.
- Upload: `python ~/Code/upload_to_playstore.py --app ferrow --action upload` (key `ferrow`, track auto; first release went to alpha as draft). Update `aab_path` + `release_notes` there per version.
- Listing: `store_tools/upload_listing.py --app ferrow --commit`; screenshots `store_tools/frame_screenshots.py --app ferrow` from `store/raw/` (plan in `listing.json`), feature graphic `make_feature_graphic.py --app ferrow`.
- Upload key = the release key in `~/SigningBackup/ferrow` (Play App Signing on). Developer verification: package registered + key SHA-256 submitted 2026-12-18.

## Store settings
- App, category **Communication (Haberleşme)**. Free. No ads, no IAP (never).

## App content (done 2026-12-18)
- Privacy policy URL above. App access: all functionality available, no login.
- Ads: No. Advertising ID: No. Government / financial / health: none. Trader: yes (account declaration).
- Target audience: 13-15, 16-17, 18+.
- Content rating (IARC): All Other App Types; every answer No except "Is the app a web browser or search engine?" = Yes (`iarc --browser`). PEGI 3.
- Data safety: sync data declared as collected, optional, not shared, for app functionality: email, name, address, phone, other personal info (passwords), payment info, browsing history, user content (`sync_data_safety.md`; cards and addresses added 2026-12-27 for 0.0.35). Change it with `play_console.py ds-export` / `ds-import`.

## Testing
- Closed test (alpha), Google Group testers-community@googlegroups.com, 178 countries. Sent for review 2026-12-18 (0.0.6-beta, versionCode 6).
- Testers: `engines/testers_pack.py` (key `ferrow`, status review -> set live when approved). Production: `engines/production_watch.py` tracks 12 testers x 14 days.
