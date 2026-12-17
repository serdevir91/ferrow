//! Filter lists Ferrow uses. Bundled lists ship inside the app; the uBlock Origin lists
//! (uAssets, GPLv3) are only downloaded at runtime and cached, never redistributed.

/// (file name, URL). Downloaded on first start and refreshed every [`REFRESH_HOURS`].
pub const REMOTE_LISTS: &[(&str, &str)] = &[
    ("ubo-filters.txt", "https://ublockorigin.github.io/uAssets/filters/filters.min.txt"),
    ("ubo-privacy.txt", "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt"),
    ("ubo-badware.txt", "https://ublockorigin.github.io/uAssets/filters/badware.min.txt"),
    ("ubo-quick-fixes.txt", "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt"),
    ("ubo-unbreak.txt", "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt"),
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    ("easyprivacy.txt", "https://easylist.to/easylist/easyprivacy.txt"),
];

/// Lists bundled in the app so blocking works offline on first start (CC BY-SA 3.0, EasyList authors).
pub const BUNDLED_LISTS: &[&str] = &["easylist.txt", "easyprivacy.txt"];

pub const REFRESH_HOURS: u64 = 96;
