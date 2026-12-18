# Ferrow ad-blocking resources

`resources.json` holds the scriptlets and `$redirect` stand-ins used by Ferrow's ad blocker
(adblock-rust resource format). Ferrow downloads it at runtime; it is not bundled in the app.

Built from **uBlock Origin** 1.77.5rc3 (commit 45f9f7f), https://github.com/gorhill/uBlock
(`src/js/resources/*.js` and `src/web_accessible_resources/`), with
`scripts/make_resources.mjs` from https://github.com/serdevir91/ferrow:

    node scripts/make_resources.mjs <uBlock checkout> resources.json

This file is a derivative of uBlock Origin and is licensed under the
GNU General Public License v3.0 (see `LICENSE`). Ferrow itself is MIT licensed;
this branch is kept separate from it.
