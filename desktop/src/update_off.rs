//! Mac App Store build: the App Store updates Ferrow, so there is no updater, only the calls the rest of the app makes.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
}

pub fn newer_release(_: &str) -> Option<Release> {
    None
}
pub fn store_package() -> bool {
    true
}
pub fn installed() -> bool {
    true
}
pub fn download(_: &Release) -> Result<PathBuf, String> {
    Err("the App Store updates Ferrow".into())
}
pub fn run_installer(_: &PathBuf) -> Result<(), String> {
    Err("the App Store updates Ferrow".into())
}
