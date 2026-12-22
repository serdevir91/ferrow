//! Ferrow core: engine-independent browser logic shared by the Android and Windows apps.

pub mod blocker;
pub mod crx;
/// Extension manifests, match patterns, support level, update checks (desktop extensions).
pub mod extension;
#[cfg(feature = "download")]
pub mod download;
pub mod lists;
/// Registrable domains by the Public Suffix List.
pub mod site;
/// Signature checks: CRX3 packages, release sums.
pub mod verify;
/// WebKit content-blocker rules (Ferrow for Mac).
#[cfg(feature = "content-blocking")]
pub mod webkit;
/// Cross-device sync: snapshot format and merge.
#[cfg(feature = "sync")]
pub mod sync;
/// Sync of the new tab page, settings and lists as items (diff, apply, echo).
#[cfg(feature = "sync")]
pub mod items;
/// Google OAuth + Drive v3 client for sync (desktop).
#[cfg(feature = "sync-drive")]
pub mod drive;
