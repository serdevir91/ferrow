//! The engine that draws the pages belongs to the system, not to Ferrow: WebView2 (Chromium) on Windows,
//! updated by Microsoft's updater, and WebKit on macOS, updated with macOS. Ferrow has no Chromium of its
//! own. This module says which version runs, whether a newer one exists and how to get it: a restart of
//! Ferrow (Windows, already installed), macOS Software Update, or Microsoft's installer.

use std::sync::Mutex;

/// What the user can do about it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Act {
    None,
    /// The new engine is installed; the running Ferrow still uses the old one.
    Restart,
    /// The system has to update it.
    System,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Engine {
    pub name: &'static str,
    /// The one drawing pages now.
    pub version: String,
    /// The newer one, as the user sees it ("macOS 27.3.1", "159.0.4402.78").
    pub newer: Option<String>,
    pub act: Act,
}

static STATE: Mutex<Option<Engine>> = Mutex::new(None);

/// Version numbers, compared part by part.
pub fn parts(v: &str) -> Vec<u64> {
    v.split('.').map_while(|p| p.parse().ok()).collect()
}

/// Looks again (network on Windows; reads what macOS itself found on a Mac). Not on the main thread.
pub fn check() {
    let e = look();
    if let Ok(mut s) = STATE.lock() {
        *s = Some(e);
    }
}

/// State for the settings page.
pub fn json() -> serde_json::Value {
    let Some(e) = STATE.lock().ok().and_then(|s| s.clone()) else { return serde_json::Value::Null };
    serde_json::json!({"name": e.name, "version": e.version, "newer": e.newer,
        "act": match e.act { Act::None => "", Act::Restart => "restart", Act::System => "system" }})
}

/// A one-line message about a newer engine; None when there is nothing new or `seen` already names it.
pub fn news(seen: &str) -> Option<(String, String)> {
    let e = STATE.lock().ok()?.clone()?;
    let v = e.newer?;
    let text = match e.act {
        Act::Restart => format!("Web engine {v} is installed. Restart Ferrow to use it."),
        Act::System => format!("A newer web engine is available: {v}. See Settings, About."),
        Act::None => return None,
    };
    (seen != v).then_some((v, text))
}

/// Opens macOS Software Update; on Windows returns the page to show in a tab.
pub fn open_update() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    crate::nav_mac::open_app("x-apple.systempreferences:com.apple.Software-Update-Settings.extension");
    cfg!(windows).then_some("https://developer.microsoft.com/microsoft-edge/webview2/#download")
}

#[cfg(target_os = "macos")]
fn look() -> Engine {
    let value = |p: &str, key: &str| {
        let o = std::process::Command::new("/usr/bin/plutil").args(["-extract", key, "raw", "-o", "-", p]).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let os = value("/System/Library/CoreServices/SystemVersion.plist", "ProductVersion").unwrap_or_default();
    let kit = value("/System/Library/Frameworks/WebKit.framework/Resources/Info.plist", "CFBundleVersion").unwrap_or_default();
    // Dates in the plist have no JSON form: only the one list is taken out.
    let list = std::process::Command::new("/usr/bin/plutil")
        .args(["-extract", "RecommendedUpdates", "json", "-o", "-", "/Library/Preferences/com.apple.SoftwareUpdate.plist"])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or_default();
    let newer = mac_newer(&list, &os);
    Engine { name: "WebKit", version: format!("{} (macOS {os})", webkit_version(&kit)), act: if newer.is_some() { Act::System } else { Act::None }, newer }
}

/// "22626.1.17.11.6" is WebKit 626.1.17.11.6 built for system generation 22.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn webkit_version(bundle: &str) -> String {
    match bundle.split_once('.') {
        Some((a, _)) if a.len() == 5 => bundle[2..].to_string(),
        _ => bundle.to_string(),
    }
}

/// The update macOS found for itself that brings a new WebKit: macOS or Safari.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mac_newer(list: &serde_json::Value, os: &str) -> Option<String> {
    list.as_array()?.iter().find_map(|u| {
        let (name, v) = (u["Display Name"].as_str()?, u["Display Version"].as_str()?);
        // The list can be from before an update that is installed by now.
        ((name.starts_with("macOS") && parts(v) > parts(os)) || name.starts_with("Safari")).then(|| if name.contains(v) { name.to_string() } else { format!("{name} {v}") })
    })
}

#[cfg(windows)]
fn look() -> Engine {
    static RUNNING: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let installed = wry::webview_version().unwrap_or_default();
    // The first call is right after the start: that version draws the pages until Ferrow ends.
    let running = RUNNING.get_or_init(|| installed.clone()).clone();
    if parts(&installed) > parts(&running) {
        return Engine { name: "WebView2 (Chromium)", version: running, newer: Some(installed), act: Act::Restart };
    }
    let newer = ureq::get("https://edgeupdates.microsoft.com/api/products?view=enterprise")
        .header("User-Agent", "Ferrow")
        .call()
        .ok()
        .and_then(|mut r| r.body_mut().with_config().limit(8 << 20).read_to_vec().ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .and_then(|v| win_newer(&v, &running, &days_ago(10)));
    Engine { name: "WebView2 (Chromium)", version: running, act: if newer.is_some() { Act::System } else { Act::None }, newer }
}

/// ISO date of `n` days ago.
#[cfg_attr(not(windows), allow(dead_code))]
fn days_ago(n: i64) -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86400) - n;
    // Civil date from a day count (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

/// The newest stable version, if `running` misses one that is out since before `date`. Microsoft hands an
/// update out over some days, so a younger one says nothing about this computer.
#[cfg_attr(not(windows), allow(dead_code))]
fn win_newer(products: &serde_json::Value, running: &str, date: &str) -> Option<String> {
    let run = parts(running);
    let stable = products.as_array()?.iter().find(|p| p["Product"] == "Stable")?;
    let newer: Vec<(&str, &str)> = stable["Releases"]
        .as_array()?
        .iter()
        .filter(|r| r["Platform"] == "Windows" && r["Architecture"] == "x64")
        .filter_map(|r| Some((r["ProductVersion"].as_str()?, r["PublishedTime"].as_str()?)))
        .filter(|(v, _)| !run.is_empty() && parts(v) > run)
        .collect();
    newer.iter().any(|(_, t)| *t < date).then(|| newer.iter().max_by_key(|(v, _)| parts(v)).map(|(v, _)| v.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn macos() {
        assert_eq!(webkit_version("22626.1.17.11.6"), "626.1.17.11.6");
        let l = json!([{"Display Name": "Command Line Tools", "Display Version": "27.3"}, {"Display Name": "macOS 27.3.1", "Display Version": "27.3.1"}]);
        assert_eq!(mac_newer(&l, "27.3").as_deref(), Some("macOS 27.3.1"));
        assert_eq!(mac_newer(&l, "27.3.1"), None, "already installed");
        assert_eq!(mac_newer(&json!([{"Display Name": "Safari", "Display Version": "27.4"}]), "26.9").as_deref(), Some("Safari 27.4"));
        assert_eq!(mac_newer(&json!(null), "27.3"), None);
    }

    #[test]
    fn windows() {
        let r = |v: &str, t: &str| json!({"Platform": "Windows", "Architecture": "x64", "ProductVersion": v, "PublishedTime": t});
        let p = json!([{"Product": "Stable", "Releases": [r("159.0.4402.78", "2026-12-21T17:48:00"), r("159.0.4402.55", "2026-12-10T22:37:00"), r("158.0.4370.61", "2026-12-03T21:46:00")]}]);
        assert_eq!(win_newer(&p, "159.0.4402.55", "2026-12-12"), None, "the newest is a day old");
        assert_eq!(win_newer(&p, "158.0.4370.61", "2026-12-12").as_deref(), Some("159.0.4402.78"));
        assert_eq!(win_newer(&p, "159.0.4402.78", "2026-12-31"), None);
        assert_eq!(win_newer(&p, "", "2026-12-31"), None, "unknown version");
        assert!(days_ago(0).starts_with("20") && days_ago(0) > days_ago(1) && days_ago(0).len() == 10);
    }
}
