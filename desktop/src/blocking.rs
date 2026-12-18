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
/// Extra engine details shown after [`info`] (Mac: compiled WebKit rule lists).
static EXTRA: RwLock<String> = RwLock::new(String::new());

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
    let info = INFO.read().map(|s| s.clone()).unwrap_or_default();
    match EXTRA.read().map(|s| s.clone()) {
        Ok(extra) if !extra.is_empty() => format!("{info}; {extra}"),
        _ => info,
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn set_extra_info(s: &str) {
    if let Ok(mut e) = EXTRA.write() {
        *e = s.to_string();
    }
}

fn lists_dir(data: &Path) -> PathBuf {
    let d = data.join("lists");
    let _ = fs::create_dir_all(&d);
    d
}

fn bundled_dir() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    // Ferrow.app keeps them in Contents/Resources/lists (Contents/MacOS is for code only).
    #[cfg(target_os = "macos")]
    if let Some(res) = exe_dir.parent().map(|c| c.join("Resources/lists")).filter(|d| d.is_dir()) {
        return Some(res);
    }
    Some(exe_dir.join("lists"))
}

/// Texts of every list Ferrow uses: downloaded copies, falling back to the bundled ones.
pub fn list_texts(data: &Path) -> Vec<String> {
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
    texts
}

/// Builds the engine from downloaded lists, falling back to the bundled copies. Returns the list
/// texts it was built from.
pub fn build(data: &Path) -> Vec<String> {
    let start = std::time::Instant::now();
    let texts = list_texts(data);
    let blocker = Blocker::new(texts.iter().map(String::as_str), None);
    let msg = format!("{} lists, {} rules, {} ms", texts.len(), blocker.rule_count, start.elapsed().as_millis());
    if let Ok(mut g) = ENGINE.write() {
        *g = Some(Arc::new(blocker));
    }
    if let Ok(mut i) = INFO.write() {
        *i = msg;
    }
    texts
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

/// True when `tag` ("v1.2.3" or "v1.2.3-beta") is a later version than `current`.
/// A final release beats its pre-releases.
pub fn is_newer(tag: &str, current: &str) -> bool {
    fn parse(v: &str) -> (Vec<u32>, &str) {
        let s = v.trim().trim_start_matches('v');
        let (core, pre) = s.split_once('-').unwrap_or((s, ""));
        let mut n: Vec<u32> = core.split('.').map(|x| x.parse().unwrap_or(0)).collect();
        n.resize(n.len().max(3), 0);
        (n, pre)
    }
    let (a, ap) = parse(tag);
    let (b, bp) = parse(current);
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    match (ap.is_empty(), bp.is_empty()) {
        _ if ap == bp => false,
        (true, _) => true,
        (_, true) => false,
        _ => ap > bp,
    }
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn version_order() {
        assert!(!is_newer("v0.0.1-beta", "0.0.1-beta"));
        assert!(!is_newer("v0.0.1-beta", "0.0.2-beta"));
        assert!(is_newer("v0.0.2-beta", "0.0.1-beta"));
        assert!(is_newer("v0.0.1", "0.0.1-beta"));
        assert!(!is_newer("v0.0.1-beta", "0.0.1"));
        assert!(is_newer("v0.1.0-beta", "0.0.9"));
        assert!(is_newer("v0.0.1-rc", "0.0.1-beta"));
    }
}
