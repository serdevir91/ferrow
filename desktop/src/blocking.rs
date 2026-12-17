//! Filter lists and the shared ad-block engine for the desktop app.
//! Bundled lists live next to the exe in `lists/`; uBlock Origin lists are downloaded at runtime
//! into the data dir and refreshed every `REFRESH_HOURS` (never shipped in the installer).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use ferrow_core::blocker::Blocker;
use ferrow_core::lists::{BUNDLED_LISTS, REFRESH_HOURS, REMOTE_LISTS};

static ENGINE: RwLock<Option<Arc<Blocker>>> = RwLock::new(None);
static ENABLED: AtomicBool = AtomicBool::new(true);
static INFO: RwLock<String> = RwLock::new(String::new());

pub fn current() -> Option<Arc<Blocker>> {
    ENGINE.read().ok().and_then(|g| g.clone())
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn info() -> String {
    INFO.read().map(|s| s.clone()).unwrap_or_default()
}

fn lists_dir(data: &Path) -> PathBuf {
    let d = data.join("lists");
    let _ = fs::create_dir_all(&d);
    d
}

fn bundled_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|p| p.join("lists"))
}

/// Builds the engine from downloaded lists, falling back to the bundled copies.
pub fn build(data: &Path) {
    let start = std::time::Instant::now();
    let dir = lists_dir(data);
    let bundled = bundled_dir();
    let mut texts = Vec::new();
    for (name, _) in REMOTE_LISTS {
        let cached = dir.join(name);
        let text = fs::read_to_string(&cached).ok().filter(|t| !t.is_empty()).or_else(|| {
            if BUNDLED_LISTS.contains(name) {
                bundled.as_ref().and_then(|b| fs::read_to_string(b.join(name)).ok())
            } else {
                None
            }
        });
        if let Some(t) = text {
            texts.push(t);
        }
    }
    let blocker = Blocker::new(texts.iter().map(String::as_str), None);
    let msg = format!("{} lists, {} rules, {} ms", texts.len(), blocker.rule_count, start.elapsed().as_millis());
    if let Ok(mut g) = ENGINE.write() {
        *g = Some(Arc::new(blocker));
    }
    if let Ok(mut i) = INFO.write() {
        *i = msg;
    }
}

/// Downloads stale (or all, with `force`) lists. Returns true when anything changed.
pub fn refresh(data: &Path, force: bool) -> bool {
    let dir = lists_dir(data);
    let max_age = Duration::from_secs(REFRESH_HOURS * 3600);
    let mut changed = false;
    for (name, url) in REMOTE_LISTS {
        let path = dir.join(name);
        let fresh = fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < max_age);
        if fresh && !force {
            continue;
        }
        let body = ureq::get(*url)
            .header("User-Agent", "Ferrow")
            .call()
            .ok()
            .and_then(|mut r| r.body_mut().with_config().limit(32 * 1024 * 1024).read_to_string().ok());
        if let Some(text) = body.filter(|t| t.len() > 1000) {
            let tmp = dir.join(format!("{name}.tmp"));
            if fs::write(&tmp, text).is_ok() && fs::rename(&tmp, &path).is_ok() {
                changed = true;
            }
        }
    }
    changed
}

/// Newest release tag on GitHub when it differs from this build.
pub fn newer_release(current: &str) -> Option<String> {
    let body = ureq::get("https://api.github.com/repos/serdevir91/ferrow/releases?per_page=1")
        .header("User-Agent", "Ferrow")
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()?
        .body_mut()
        .read_to_string()
        .ok()?;
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    let tag = v.get(0)?.get("tag_name")?.as_str()?.to_string();
    (tag.trim_start_matches('v') != current).then_some(tag)
}
