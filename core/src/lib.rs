//! Ferrow core: engine-independent browser logic shared by the Android and Windows apps.

pub mod blocker;
pub mod crx;
#[cfg(feature = "download")]
pub mod download;
pub mod lists;
/// WebKit content-blocker rules (Ferrow for Mac).
#[cfg(feature = "content-blocking")]
pub mod webkit;
