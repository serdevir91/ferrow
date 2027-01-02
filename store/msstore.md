# Microsoft Store (product 9NBJZFPXRDNW)

Upload packages through the submission API, never through the Partner Center web page. The web upload (`packages/api/v2.0/packagesets`) fails with 400 "request headers too long" for this account: its session cookies are too big. The page then only shows "Status: OK, FaultCode: undefined".

The API can only change, upload to or commit a submission that the API created. A draft started in the web page has `FileUploadUrl: null` and cannot be deleted with `msstore submission delete`; delete it in the web page ("Delete submission").

## New version
1. Build the msix: workflow `msix.yml` on the release tag. Copy it to `dist/msstore/`.
2. Create the submission: `msstore publish <file>.msix -id 9NBJZFPXRDNW --noCommit`. It creates the submission, then stops at an interactive prompt (category/listings). That is fine: the submission exists.
3. `msstore submission get 9NBJZFPXRDNW` gives the JSON. Set `ApplicationCategory` (Productivity), `Listings.en-us.BaseListing` from `store/msstore_listing.json` with `Images` (`FileStatus: PendingUpload`, `ImageType: Screenshot`), `ApplicationPackages` (`FileName`, `FileStatus: PendingUpload`), `AllowTargetFutureDeviceFamilies` (Desktop true, Mobile/Xbox/Holographic false), `NotesForCertification` (runFullTrust reason). Send it: `msstore submission update 9NBJZFPXRDNW "$(cat sub.json)"`.
4. Zip the msix and the screenshots (1920x1080 from the msix workflow artifact `store-shots`, without the news site). Upload: `curl -X PUT -H 'x-ms-blob-type: BlockBlob' --data-binary @pkg.zip "<FileUploadUrl>"` (201).
5. Commit: `msstore submission publish 9NBJZFPXRDNW`. The first submission (2026-12-20) failed the commit because Pricing and Properties need a web save once. Open both pages, save (Pricing: pick the price again so "Save draft" turns on; Properties: privacy policy URL, website, support URL), then press "Submit for certification" in the web page. These pages work with this account; only the package upload does not.

## Update (app already published)
`msstore publish <file>.msix -id 9NBJZFPXRDNW --noCommit` creates the submission as a copy of the live one, uploads the package itself and marks the old package `PendingDelete`; listing, images, pricing and properties carry over. Then only change `ReleaseNotes` (`submission get` -> edit -> `submission update`) and `msstore submission publish 9NBJZFPXRDNW`. Status goes CommitStarted -> PreProcessing -> Certification (done this way for 0.0.26 on 2026-12-21 0.0.27 on 2026-12-22, 0.0.30 on 2026-12-23, 0.0.32 on 2026-12-24, 0.0.34 on 2026-12-26, 0.0.35, 0.0.36 and 0.0.37 on 2026-12-27, 0.0.38 on 2026-12-28, 0.0.40 on 2027-01-01, 0.0.41 on 2027-01-02).

## Only new images
Same draft command with the live msix, then `submission get`, set `ApplicationPackages` back to the one live package with `FileStatus: Uploaded`, add the image (`PendingUpload`), `submission update`, upload a zip with only the image, `submission publish` (2027-01-01, `3-measured.png`).

## Comparison image
`store/compare/make.py` draws it from `windows.json` (workflow `bench.yml`) and refuses a claim that does not hold in every run. No names or logos of other browsers: Turkish advertising rules (Ticari Reklam Yönetmeliği, article 8) forbid them, and Google Play forbids comparisons with other apps at all, so Play shows Ferrow with its blocker on and off (`android.json`).
