//! Ad-blocking statistics across all normal tabs (incognito tabs are not counted): blocked
//! requests per day (last 60 days), per kind and per blocked domain. Saved to `stats.json`.
//! Same model as the Android `Stats` object.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Kind names by index; index 0 is unused (as on Android).
pub const KINDS: [&str; 6] = ["", "Scripts", "Images", "Frames", "Requests", "Other"];
/// Rough average size of a blocked request per kind, for the "data saved" estimate.
const AVG_BYTES: [u64; 6] = [0, 30_000, 20_000, 60_000, 4_000, 8_000];

#[derive(Serialize, Deserialize, Default)]
struct Data {
    total: u64,
    /// Day number (days since 1970, UTC) to count.
    days: BTreeMap<u64, u64>,
    kinds: [u64; 6],
    hosts: BTreeMap<String, u64>,
}

struct State {
    data: Data,
    path: Option<PathBuf>,
    dirty: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    data: Data { total: 0, days: BTreeMap::new(), kinds: [0; 6], hosts: BTreeMap::new() },
    path: None,
    dirty: false,
});

fn today() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0)
}

pub fn init(path: PathBuf) {
    let data = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    if let Ok(mut s) = STATE.lock() {
        s.data = data;
        s.path = Some(path);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Counts one blocked request of `kind` (index into [`KINDS`]) from `host`.
pub fn record(kind: usize, host: &str) {
    let Ok(mut s) = STATE.lock() else { return };
    let d = &mut s.data;
    d.total += 1;
    *d.days.entry(today()).or_default() += 1;
    d.kinds[kind.min(5)] += 1;
    let host = host.trim_start_matches("www.");
    if !host.is_empty() {
        *d.hosts.entry(host.to_string()).or_default() += 1;
        if d.hosts.len() > 400 {
            // Keep the 300 biggest.
            let mut v: Vec<_> = std::mem::take(&mut d.hosts).into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1));
            v.truncate(300);
            d.hosts = v.into_iter().collect();
        }
    }
    s.dirty = true;
}

/// Writes the file if anything changed since the last save.
pub fn save() {
    let Ok(mut s) = STATE.lock() else { return };
    if !s.dirty {
        return;
    }
    let cut = today().saturating_sub(60);
    s.data.days.retain(|d, _| *d >= cut);
    if let (Some(p), Ok(json)) = (s.path.clone(), serde_json::to_string(&s.data)) {
        let _ = crate::system::write_atomic(&p, json.as_bytes());
    }
    s.dirty = false;
}

pub fn reset() {
    if let Ok(mut s) = STATE.lock() {
        s.data = Data::default();
        s.dirty = true;
    }
    save();
}

/// Everything the stats page shows, as JSON.
pub fn snapshot() -> serde_json::Value {
    let Ok(s) = STATE.lock() else { return serde_json::Value::Null };
    let d = &s.data;
    let t = today();
    let day = |n: u64| d.days.get(&n).copied().unwrap_or(0);
    let last7: Vec<u64> = (0..7).rev().map(|i| day(t.saturating_sub(i))).collect();
    let mut top: Vec<_> = d.hosts.iter().map(|(h, n)| (h.clone(), *n)).collect();
    top.sort_by(|a, b| b.1.cmp(&a.1));
    top.truncate(8);
    let bytes: u64 = d.kinds.iter().zip(AVG_BYTES).map(|(n, b)| n * b).sum();
    serde_json::json!({
        "total": d.total,
        "today": day(t),
        "week": last7.iter().sum::<u64>(),
        "last7": last7,
        "kinds": KINDS.iter().zip(d.kinds).skip(1).map(|(k, n)| serde_json::json!([k, n])).collect::<Vec<_>>(),
        "top": top,
        "bytesSaved": bytes,
        // About 40 ms of loading per blocked request on a desktop connection.
        "secondsSaved": d.total * 40 / 1000,
    })
}
