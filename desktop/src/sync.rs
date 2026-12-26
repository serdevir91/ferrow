//! Cross-device sync through the user's Google Drive (desktop side). No `App` here: the window
//! glue is in `sync_ui.rs`. Format and merge rules come from `ferrow_core::sync`, transport and
//! OAuth from `ferrow_core::drive` (docs/ARCHITECTURE.md "Sync engine" and "Sync (desktop)").
//!
//! Per profile, files in `<data>/sync/`:
//! - `state.json`: device id, chosen kinds, last sync, account email, other devices.
//! - `tokens.json` (0600 on macOS): OAuth tokens = the account link.
//! - `shadow.json`: the record set of the last merge (what this device uploaded, plus other
//!   devices' tabs). Local records are built as a diff of the stores against it, so unchanged
//!   items keep their `updated` and their `data` byte for byte (fields of other platforms survive).
//! - `pending.json`: merge results the window has not applied yet (applied again at start).
//! - `history_removed.json`: history entries the user removed since the last sync (`sidebar.rs`).
//! - `tabs.json`: other devices and their open tabs, for the history panel.
//!
//! Record shapes (same ids and keys as Android, times in ms):
//! - `bookmark`: id = the URL ([`url_id`]), data `{url, title, created}`.
//! - `history`: id = the URL, data `{url, title, last, visits}`, `updated` = last visit.
//! - `note`: id = random sync id here, `<device>-<local id>` from Android (any id is kept as is),
//!   data `{text, url, title, time}`, `updated` = last edit.
//! - `tab`: id = `<device>:<tab>`, data `{url, title}`.
//! - `home`, `todo`, `setting`, `site`, `extension`: items of `ferrow_core::items` (same code on
//!   Android). `items.json` keeps their echo state; the new tab picture is a file of its own in the
//!   sync folder (`ferrow-bg-<hash>.jpg`), downloaded to `sync/picture-in.jpg` until it is applied.
//! - `password`: only with a sync passphrase, encrypted with it, applied here on the worker thread
//!   and never in any of the files above ([`pw`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferrow_core::drive::{self, DriveClient, DriveError, Loopback, OAuthConfig, Pkce, Tokens};
use ferrow_core::items::{self, Item, KIND_EXTENSION, KIND_HOME, KIND_SETTING, KIND_SITE, KIND_TODO};
use ferrow_core::sync::{self as core, sealed, KIND_HISTORY, KIND_PASSWORD, KIND_TAB, Record, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::sidebar::{Entry, Note};

pub mod pw;

pub const KIND_BOOKMARK: &str = "bookmark";
pub const KIND_NOTE: &str = "note";
/// How long the browser sign-in may take.
pub const SIGNIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Changes of stores that the window does not see (sites where passwords are never saved).
static TOUCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A store the window cannot hash changed: sync soon.
pub fn touch() {
    TOUCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn touched() -> u64 {
    TOUCH.load(std::sync::atomic::Ordering::Relaxed)
}

/// One sync or sign-out at a time per profile, and never while the window writes `shadow.json`.
static LOCK: Mutex<()> = Mutex::new(());

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Record id of a bookmark or history entry: the URL itself (same as Android).
pub fn url_id(url: &str) -> String {
    url.to_owned()
}

fn random_hex(n: usize) -> String {
    let seed = drive::random_state().unwrap_or_else(|_| format!("{}{:?}", now_ms(), std::thread::current().id()));
    Sha256::digest(seed.as_bytes()).iter().take(n / 2).map(|b| format!("{b:02x}")).collect()
}

/// New random note sync id.
pub fn new_note_id() -> String {
    random_hex(24)
}

pub fn platform() -> &'static str {
    if cfg!(windows) { "windows" } else { "macos" }
}

// ------------------------------------------------------------------ API endpoints

/// OAuth client and Drive base URLs.
#[derive(Clone, Debug)]
pub struct Api {
    pub oauth: OAuthConfig,
    pub api: Option<(String, String)>,
}

/// The account API, or `None` when this build has no OAuth client ("Sync is not available").
/// `FERROW_SYNC_API=<base>` (only together with `FERROW_DATA`, so a stray variable never sends a
/// real token elsewhere) points everything at a test server: `<base>/auth`, `/token`, `/drive/v3`,
/// `/upload/drive/v3`, with the client id `ferrow-test`.
pub fn api() -> Option<Api> {
    if let (Some(base), Some(_)) = (std::env::var_os("FERROW_SYNC_API"), std::env::var_os("FERROW_DATA")) {
        let base = base.to_string_lossy().trim_end_matches('/').to_string();
        let oauth = OAuthConfig { client_id: "ferrow-test".into(), client_secret: None, auth_url: format!("{base}/auth"), token_url: format!("{base}/token") };
        return Some(Api { oauth, api: Some((format!("{base}/drive/v3"), format!("{base}/upload/drive/v3"))) });
    }
    let id = option_env!("FERROW_GOOGLE_CLIENT_ID").filter(|s| !s.is_empty())?;
    let secret = option_env!("FERROW_GOOGLE_CLIENT_SECRET").filter(|s| !s.is_empty());
    Some(Api { oauth: OAuthConfig::google(id, secret), api: None })
}

fn client(api: &Api, tokens: Tokens) -> DriveClient {
    let c = DriveClient::new(api.oauth.clone(), tokens);
    match &api.api {
        Some((a, u)) => c.with_bases(a, u),
        None => c,
    }
}

// ------------------------------------------------------------------ files

fn dir(data: &Path) -> PathBuf {
    data.join("sync")
}

fn read_json<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// tmp + rename; `private` = owner-only (macOS/Linux).
fn write_file(p: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("tmp");
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let _ = private;
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, p)
}

fn write_json<T: Serialize>(p: &Path, v: &T, private: bool) -> std::io::Result<()> {
    write_file(p, &serde_json::to_vec(v).map_err(std::io::Error::other)?, private)
}

fn read_records(p: &Path) -> Vec<Record> {
    read_json::<Value>(p).and_then(|v| core::records_from_json(&v).ok()).unwrap_or_default()
}

fn write_records(p: &Path, r: &[Record]) -> std::io::Result<()> {
    write_file(p, core::records_to_json(r).to_string().as_bytes(), false)
}

/// Which kinds sync (Settings > Sync toggles).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kinds {
    pub bookmarks: bool,
    pub history: bool,
    pub notes: bool,
    pub tabs: bool,
    /// Settings, site lists and extensions.
    pub settings: bool,
    /// New tab page (layout, shortcuts, picture) and its to-dos.
    pub home: bool,
    /// Only together with a sync passphrase ([`pw`]).
    pub passwords: bool,
    /// Payment cards and addresses; also only with the passphrase.
    pub forms: bool,
}

impl Default for Kinds {
    fn default() -> Self {
        Kinds { bookmarks: true, history: true, notes: true, tabs: true, settings: true, home: true, passwords: true, forms: true }
    }
}

/// Item kinds this build applies itself; other kinds are passed on as they are.
pub fn item_kinds(k: Kinds) -> Vec<&'static str> {
    let mut v = Vec::new();
    if k.home {
        v.extend([KIND_HOME, KIND_TODO]);
    }
    if k.settings {
        v.extend([KIND_SETTING, KIND_SITE]);
        if cfg!(not(feature = "mas")) {
            v.push(KIND_EXTENSION);
        }
    }
    v
}

/// Missing items of these are deletions (`site` only for the lists the desktop has).
fn owned() -> Vec<String> {
    vec![KIND_HOME.into(), KIND_TODO.into(), KIND_EXTENSION.into(), format!("{KIND_SITE}\nneverpw:")]
}

impl Kinds {
    /// Whether records of `kind` sync. Kinds this build does not know are relayed as they are.
    pub fn on(&self, kind: &str) -> bool {
        match kind {
            KIND_BOOKMARK => self.bookmarks,
            KIND_HISTORY => self.history,
            KIND_NOTE => self.notes,
            KIND_TAB => self.tabs,
            KIND_SETTING | KIND_SITE | KIND_EXTENSION | items::KIND_SCRIPT => self.settings,
            KIND_HOME | KIND_TODO => self.home,
            KIND_PASSWORD => false, // on their own way ([`pw`]), never relayed
            _ if sealed::is_sealed(kind) => self.forms, // relayed as they are without a passphrase
            _ => true,
        }
    }

    pub fn set(&mut self, k: &str, on: bool) -> bool {
        match k {
            "bookmarks" => self.bookmarks = on,
            "history" => self.history = on,
            "notes" => self.notes = on,
            "tabs" => self.tabs = on,
            "settings" => self.settings = on,
            "home" => self.home = on,
            "passwords" => self.passwords = on,
            "forms" => self.forms = on,
            _ => return false,
        }
        true
    }
}

/// Another device seen in the sync folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Device {
    pub device: String,
    pub name: String,
    pub platform: String,
    pub written: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// This profile's device id (random hex, no ':').
    pub device: String,
    pub kinds: Kinds,
    /// Last successful sync (ms).
    pub last_sync: i64,
    /// Last error text (empty after a good sync).
    pub error: String,
    /// The Google account (from the ID token).
    pub email: String,
    /// The link was revoked or expired: sign in again.
    pub relink: bool,
    /// A sync passphrase is set (it is in the password store, not here).
    pub pass_set: bool,
    /// What the last sync has to say about passwords ([`pw::PwOut::note`]).
    pub pw_note: String,
    /// File version; 2 = settings and the new tab page sync (on for everyone once).
    pub v: u32,
}

impl State {
    pub fn load(data: &Path) -> State {
        let mut s: State = read_json(&dir(data).join("state.json")).unwrap_or_default();
        if s.device.is_empty() || s.device.contains(':') {
            s.device = random_hex(16);
            s.save(data);
        }
        if s.v < 2 {
            // "Everything syncs": settings were off before, the new tab page did not exist.
            s.kinds.settings = true;
            s.kinds.home = true;
            s.v = 2;
            s.save(data);
        }
        s
    }

    pub fn save(&self, data: &Path) {
        let _ = write_json(&dir(data).join("state.json"), self, false);
    }
}

pub fn load_tokens(data: &Path) -> Option<Tokens> {
    let b = std::fs::read(dir(data).join("tokens.json")).ok()?;
    // Windows: protected for this Windows user (an older Ferrow wrote plain JSON).
    #[cfg(windows)]
    let b = if b.starts_with(b"{") { b } else { crate::secure::unprotect(&b).ok()?.to_vec() };
    Tokens::from_json(&serde_json::from_slice(&b).ok()?)
}

pub fn save_tokens(data: &Path, t: &Tokens) -> std::io::Result<()> {
    let b = serde_json::to_vec(&t.to_json())?;
    #[cfg(windows)]
    let b = crate::secure::protect(&b).map_err(|_| std::io::Error::other("Windows could not protect the sign-in"))?;
    write_file(&dir(data).join("tokens.json"), &b, true)
}

/// Other devices and their open tabs (`tabs.json`), for the history panel.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Remote {
    pub devices: Vec<Device>,
    /// `[tab id, url, title]` of other devices.
    pub tabs: Vec<(String, String, String)>,
    /// Web Store extensions of other devices that this profile does not have: `[id, name]`.
    #[serde(default)]
    pub extensions: Vec<(String, String)>,
}

impl Remote {
    pub fn load(data: &Path) -> Remote {
        read_json(&dir(data).join("tabs.json")).unwrap_or_default()
    }

    /// Panel state: devices with tabs, newest first.
    pub fn json(&self, me: &str) -> Value {
        let mut list: Vec<Value> = Vec::new();
        let mut devs: Vec<&Device> = self.devices.iter().filter(|d| d.device != me).collect();
        devs.sort_by(|a, b| b.written.cmp(&a.written));
        for d in devs {
            let prefix = format!("{}:", d.device);
            let tabs: Vec<Value> = self.tabs.iter().filter(|t| t.0.starts_with(&prefix)).map(|t| json!({"url": t.1, "title": t.2})).collect();
            if !tabs.is_empty() {
                list.push(json!({"name": if d.name.is_empty() { &d.device } else { &d.name }, "platform": d.platform, "written": d.written, "tabs": tabs}));
            }
        }
        Value::Array(list)
    }
}

/// History entries removed by the user since the last sync (written by `sidebar.rs`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Removed {
    pub urls: Vec<String>,
    /// "Clear all" time (s); 0 = none.
    pub cleared: u64,
}

pub fn removed_path(data: &Path) -> PathBuf {
    dir(data).join("history_removed.json")
}

pub fn load_removed(data: &Path) -> Removed {
    read_json(&removed_path(data)).unwrap_or_default()
}

pub fn save_removed(data: &Path, r: &Removed) {
    if *r == Removed::default() {
        let _ = std::fs::remove_file(removed_path(data));
    } else {
        let _ = write_json(&removed_path(data), r, false);
    }
}

// ------------------------------------------------------------------ items

/// Echo state of the items (`items.json`).
pub fn load_items_state(data: &Path) -> items::State {
    read_json::<Value>(&dir(data).join("items.json")).map(|v| items::State::from_json(&v)).unwrap_or_default()
}

pub fn save_items_state(data: &Path, st: &items::State) {
    let _ = write_json(&dir(data).join("items.json"), &st.to_json(), false);
}

/// The picture of another device, downloaded and not applied yet.
pub fn picture_in(data: &Path) -> PathBuf {
    dir(data).join("picture-in.jpg")
}

/// Sync name of the local picture: the name it came with when it came from another device (it
/// was written again here), else its own hash name.
fn picture_name(data: &Path, jpeg: &[u8]) -> String {
    let sha = hex_sha(jpeg);
    match read_json::<Value>(&dir(data).join("picture.json")) {
        Some(v) if v["sha"] == sha.as_str() && items::is_picture_name(v["name"].as_str().unwrap_or("")) => v["name"].as_str().unwrap_or("").to_string(),
        _ => items::picture_name(jpeg),
    }
}

/// The local picture now is the applied picture `name`.
pub fn picture_applied(data: &Path, name: &str, jpeg: &[u8]) {
    let _ = write_json(&dir(data).join("picture.json"), &json!({"name": name, "sha": hex_sha(jpeg)}), false);
}

fn hex_sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Largest picture taken from the sync folder.
const MAX_PICTURE: usize = 12 << 20;

/// Sites where passwords are never saved, as items (the password store needs no key for them).
fn never_items(data: &Path) -> Vec<Item> {
    if !data.join("passwords.db").is_file() {
        return Vec::new();
    }
    let Ok(v) = crate::vault::Vault::open(data, crate::secure::keys(data)) else { return Vec::new() };
    v.never().iter().map(|h| Item::new(KIND_SITE, &format!("neverpw:{h}"), json!({}))).collect()
}

fn apply_never(data: &Path, recs: &[Record]) {
    let list: Vec<&Record> = recs.iter().filter(|r| r.kind == KIND_SITE && r.id.starts_with("neverpw:")).collect();
    if list.is_empty() {
        return;
    }
    let Ok(v) = crate::vault::Vault::open(data, crate::secure::keys(data)) else { return };
    for r in list {
        let host = &r.id["neverpw:".len()..];
        if !host.is_empty() && host.len() <= 253 && !host.contains(['/', ' ']) {
            let _ = v.set_never(host, !r.deleted);
        }
    }
}

// ------------------------------------------------------------------ local records

/// What the window hands to a sync: copies of the stores and the synced settings.
#[derive(Clone, Debug, Default)]
pub struct Local {
    pub bookmarks: Vec<Entry>,
    pub history: Vec<Entry>,
    pub notes: Vec<Note>,
    /// This window's tabs worth syncing: (tab number, url, title).
    pub tabs: Vec<(u32, String, String)>,
    /// Settings and installed Web Store extensions (`ferrow_core::items`).
    pub items: Vec<Item>,
    /// The new tab page; `picture` holds the picture facts without `file` (added from `home_bg.jpg`).
    pub home: Option<items::Home>,
    pub removed: Removed,
}

fn obj(data: Option<&Value>) -> Map<String, Value> {
    data.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn i(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}

/// A synced tab: http(s) only (no Ferrow pages, no file:// and no sign-in redirect).
pub fn tab_syncable(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && !url.starts_with("http://ferrow.") && !url.starts_with("http://127.0.0.1") && !url.starts_with("http://localhost")
}

/// The records this device brings to the merge: the shadow, with every store difference as a new
/// record version. `updated` of a new entry = its own time, of a changed or removed one = `now`.
pub fn local_records(local: &Local, shadow: &[Record], me: &str, kinds: Kinds, now: i64) -> Vec<Record> {
    let sh: HashMap<(&str, &str), &Record> = shadow.iter().map(|r| ((r.kind.as_str(), r.id.as_str()), r)).collect();
    let mut out: Vec<Record> = Vec::new();
    let mut done: HashSet<(String, String)> = HashSet::new();
    // A new version of `old` (or a first one): later than the old one in any case.
    let next = |old: Option<&&Record>, first: i64| match old {
        Some(o) => now.max(o.updated + 1),
        None => first,
    };

    if kinds.bookmarks {
        for b in &local.bookmarks {
            let id = url_id(&b.url);
            if b.url.is_empty() || !done.insert((KIND_BOOKMARK.into(), id.clone())) {
                continue;
            }
            let old = sh.get(&(KIND_BOOKMARK, id.as_str()));
            match old {
                Some(o) if !o.deleted && s(&o.data, "url") == b.url && s(&o.data, "title") == b.title => out.push((*o).clone()),
                _ => {
                    let mut d = obj(old.filter(|o| !o.deleted).map(|o| &o.data));
                    d.insert("url".into(), b.url.clone().into());
                    d.insert("title".into(), b.title.clone().into());
                    d.entry("created").or_insert(json!(b.time as i64 * 1000));
                    out.push(Record::new(KIND_BOOKMARK, &id, next(old, (b.time as i64 * 1000).max(1)), Value::Object(d)));
                }
            }
        }
    }
    if kinds.notes {
        for n in &local.notes {
            if n.sid.is_empty() || !done.insert((KIND_NOTE.into(), n.sid.clone())) {
                continue;
            }
            let old = sh.get(&(KIND_NOTE, n.sid.as_str()));
            match old {
                Some(o) if !o.deleted && s(&o.data, "text") == n.text => out.push((*o).clone()),
                _ => {
                    let mut d = obj(old.filter(|o| !o.deleted).map(|o| &o.data));
                    d.insert("text".into(), n.text.clone().into());
                    d.insert("time".into(), json!(n.time as i64 * 1000));
                    d.entry("url").or_insert(json!(""));
                    d.entry("title").or_insert(json!(""));
                    out.push(Record::new(KIND_NOTE, &n.sid, next(old, (n.time as i64 * 1000).max(1)), Value::Object(d)));
                }
            }
        }
    }
    if kinds.history {
        let removed: HashSet<String> = local.removed.urls.iter().map(|u| url_id(u)).collect();
        let cleared = local.removed.cleared as i64 * 1000;
        for e in &local.history {
            let id = url_id(&e.url);
            if e.url.is_empty() || !done.insert((KIND_HISTORY.into(), id.clone())) {
                continue;
            }
            let old = sh.get(&(KIND_HISTORY, id.as_str()));
            let last = e.time as i64 * 1000;
            match old {
                // Same visit time (seconds) and title: unchanged.
                Some(o) if !o.deleted && i(&o.data, "last") / 1000 == e.time as i64 && (e.title.is_empty() || s(&o.data, "title") == e.title) => out.push((*o).clone()),
                _ => {
                    let live = old.filter(|o| !o.deleted);
                    let mut d = obj(live.map(|o| &o.data));
                    let newer_visit = live.is_none_or(|o| i(&o.data, "last") / 1000 < e.time as i64);
                    let visits = d.get("visits").and_then(Value::as_i64).unwrap_or(0) + i64::from(newer_visit);
                    d.insert("url".into(), e.url.clone().into());
                    d.insert("title".into(), e.title.clone().into());
                    let old_last = d.get("last").and_then(Value::as_i64).unwrap_or(0);
                    d.insert("last".into(), json!(last.max(old_last)));
                    d.insert("visits".into(), json!(visits.max(1)));
                    let updated = match old {
                        Some(o) => last.max(o.updated + 1),
                        None => last.max(1),
                    };
                    out.push(Record::new(KIND_HISTORY, &id, updated, Value::Object(d)));
                }
            }
        }
        // Explicit removals and "clear all" (truncation of the local list is never a delete).
        for r in shadow.iter().filter(|r| r.kind == KIND_HISTORY) {
            if done.contains(&(KIND_HISTORY.to_string(), r.id.clone())) {
                continue;
            }
            let gone = !r.deleted && (removed.contains(&r.id) || (cleared > 0 && r.updated <= cleared));
            out.push(if gone { Record::tombstone(KIND_HISTORY, &r.id, now.max(r.updated + 1)) } else { r.clone() });
            done.insert((KIND_HISTORY.into(), r.id.clone()));
        }
    }
    if kinds.tabs {
        let prefix = format!("{me}:");
        for (n, url, title) in &local.tabs {
            let id = core::tab_id(me, &n.to_string());
            done.insert((KIND_TAB.into(), id.clone()));
            match sh.get(&(KIND_TAB, id.as_str())) {
                Some(o) if !o.deleted && s(&o.data, "url") == url && s(&o.data, "title") == title => out.push((*o).clone()),
                old => out.push(Record::new(KIND_TAB, &id, next(old, now), json!({"url": url, "title": title}))),
            }
        }
        // Other devices' tabs as last seen (the merge replaces them per device).
        out.extend(shadow.iter().filter(|r| r.kind == KIND_TAB && !r.id.starts_with(&prefix) && !r.deleted).cloned());
    }
    // The rest of the shadow: deletions of bookmarks/notes that are gone locally, carried
    // tombstones, kinds this build does not know.
    for r in shadow {
        if done.contains(&(r.kind.clone(), r.id.clone())) || !kinds.on(&r.kind) || r.kind == KIND_TAB || r.kind == KIND_HISTORY || sealed::is_sealed(&r.kind) || item_kinds(kinds).contains(&r.kind.as_str()) {
            continue;
        }
        match r.kind.as_str() {
            KIND_BOOKMARK | KIND_NOTE if !r.deleted => out.push(Record::tombstone(&r.kind, &r.id, now.max(r.updated + 1))),
            _ => out.push(r.clone()),
        }
    }
    out
}

// ------------------------------------------------------------------ sync run

/// A sync request from the window.
pub struct Job {
    pub data: PathBuf,
    pub api: Api,
    pub tokens: Tokens,
    pub local: Local,
    pub kinds: Kinds,
    /// A sync passphrase is set: passwords sync too.
    pub pass_set: bool,
    pub device: String,
    /// Device name shown on other devices; `None` = the computer name.
    pub profile_suffix: Option<String>,
}

/// Result of [`run`].
#[derive(Debug, Default)]
pub struct Outcome {
    /// Changes for the stores (also saved as `pending.json` until [`applied`]).
    pub apply: Vec<Record>,
    pub remote: Remote,
    pub tokens: Option<Tokens>,
    pub error: Option<String>,
    /// The account link is gone (`invalid_grant`): sign in again.
    pub relink: bool,
    pub uploaded: usize,
    pub skipped_files: usize,
    /// The removals that went into this sync (cleared from `history_removed.json` on success).
    pub removed: Removed,
    /// Item kinds of this sync, their rows of the new shadow and the usable rows before it.
    pub item_kinds: Vec<&'static str>,
    pub item_shadow: Vec<Record>,
    pub before: Vec<Record>,
    pub items_state: items::State,
    /// Never-save sites after the sync (applied on the worker thread).
    pub site_items: Vec<Item>,
    /// Passwords: already applied to the store when the sync ends.
    pub pw: pw::PwOut,
}

/// This computer's name ("Mac mini", "DESKTOP-1234").
pub fn computer_name() -> String {
    #[cfg(windows)]
    if let Ok(n) = std::env::var("COMPUTERNAME") {
        return n;
    }
    #[cfg(target_os = "macos")]
    if let Ok(o) = std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"]).output() {
        let n = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !n.is_empty() {
            return n;
        }
    }
    if cfg!(windows) { "Windows PC".into() } else { "Mac".into() }
}

/// A Google sign-in or Drive error in plain words, and whether only a new sign-in helps
/// (`relink`). Raw codes and HTTP bodies never reach the user.
pub fn plain_error(e: &DriveError) -> (String, bool) {
    let again = |s: &str| (s.to_string(), true);
    let later = |s: &str| (s.to_string(), false);
    match e {
        DriveError::Auth { error, .. } => match error.as_str() {
            "access_denied" => later("The Google sign-in was cancelled. Nothing was changed."),
            "invalid_grant" | "no_refresh_token" | "invalid_token" => again("Google no longer accepts this link. Sign in again."),
            "invalid_client" | "unauthorized_client" | "deleted_client" | "redirect_uri_mismatch" | "invalid_request" | "unsupported_response_type" => {
                again("Google did not accept this copy of Ferrow's sign-in. Update Ferrow, then try again.")
            }
            "admin_policy_enforced" | "org_internal" | "policy_enforced" => again("Your organization's Google settings do not allow Ferrow. Try a personal Google account."),
            "invalid_scope" | "insufficient_scope" => again("Ferrow needs access to its own files in Google Drive. Sign in again and tick the Google Drive box."),
            "temporarily_unavailable" | "server_error" => later("Google's sign-in service has a problem right now. Try again in a minute."),
            _ => later("Google refused the sign-in. Try again."),
        },
        DriveError::StateMismatch => later("The answer from Google did not belong to this sign-in. Try again."),
        DriveError::Timeout => later("The Google sign-in page waited 10 minutes without an answer. Try again."),
        DriveError::Network(_) => later("Ferrow could not reach Google. Check the internet connection, then try again."),
        DriveError::Http { status: 401, .. } => again("Google no longer accepts this link. Sign in again."),
        // Scope missing (Drive box unticked on the consent page). Not `insufficientFilePermissions`:
        // that is one file, a new sign-in would not help.
        DriveError::Http { status: 403, body } if body.contains("insufficientPermissions") || body.contains("ACCESS_TOKEN_SCOPE_INSUFFICIENT") => {
            again("Ferrow may not use Google Drive with this sign-in. Sign in again and tick the Google Drive box.")
        }
        DriveError::Http { status: 403 | 429, body } if body.contains("storageQuotaExceeded") => {
            later("Your Google Drive is full. Free some space; Ferrow tries again later.")
        }
        DriveError::Http { status: 403 | 429, .. } => later("Google Drive is busy. Ferrow tries again later."),
        DriveError::Http { status, .. } if *status >= 500 => later("Google Drive has a problem right now. Ferrow tries again later."),
        DriveError::Http { .. } | DriveError::BadResponse(_) => later("Google Drive gave an answer Ferrow did not expect. Ferrow tries again later."),
        DriveError::Io(_) => later("Ferrow could not write its sync files on this computer. Check the free disk space, then try again."),
    }
}

fn drive_error(e: &DriveError) -> (String, bool) {
    plain_error(e)
}

/// Downloads every other device's file, merges, uploads this device's file and saves the new
/// shadow. Runs on a worker thread.
pub fn run(job: Job) -> Outcome {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = dir(&job.data);
    let now = now_ms();
    let mut out = Outcome { removed: job.local.removed.clone(), ..Outcome::default() };
    let shadow = read_records(&d.join("shadow.json"));
    let mut local = local_records(&job.local, &shadow, &job.device, job.kinds, now);
    let kinds_i = item_kinds(job.kinds);
    let ist = load_items_state(&job.data);
    let before: Vec<Record> = ist.usable(&shadow, &kinds_i).into_iter().cloned().collect();
    let mut its = job.local.items.clone();
    if job.kinds.settings {
        its.extend(never_items(&job.data));
    }
    // (sync name, bytes) of the local picture.
    let mut pic: Option<(String, Vec<u8>)> = None;
    if let Some(h) = &job.local.home {
        let mut h = h.clone();
        match std::fs::read(job.data.join("home_bg.jpg")) {
            Ok(b) if h.picture.is_object() => {
                let name = picture_name(&job.data, &b);
                h.picture["file"] = name.clone().into();
                pic = Some((name, b));
            }
            _ => h.picture = Value::Null,
        }
        its.extend(items::home_items(&h, &before.iter().collect::<Vec<_>>()));
    }
    let installed: HashSet<String> = its.iter().filter(|i| i.kind == KIND_EXTENSION).map(|i| i.id.clone()).collect();
    let (irecs, weak) = items::diff(&its, &owned(), &shadow, &ist, &kinds_i, now);
    local.extend(irecs);
    out.item_kinds = kinds_i.clone();
    out.before = before.clone();
    out.items_state = ist;
    let mut store = None;
    if (job.kinds.passwords || job.kinds.forms) && job.pass_set {
        match pw::Store::open(&job.data).and_then(|s| s.map(|mut s| s.records(job.kinds, &shadow, now).map(|r| (s, r))).transpose()) {
            Ok(Some((s, recs))) => {
                local.extend(recs);
                out.pw.on = true;
                store = Some(s);
            }
            Ok(None) => out.pw.lost = true,
            Err(e) => out.pw.error = e,
        }
    }
    if store.is_none() && job.kinds.forms {
        // Other devices' cards and addresses are passed on unopened.
        local.extend(shadow.iter().filter(|r| sealed::is_sealed(&r.kind)).cloned());
    }
    let mut c = client(&job.api, job.tokens);
    let res = (|| -> Result<(Vec<Snapshot>, usize), DriveError> {
        let folder = c.find_or_create_folder(drive::FOLDER_NAME)?;
        let files = c.list(&folder)?;
        let mut snaps = Vec::new();
        let mut skipped = 0;
        for f in &files {
            let Some(dev) = drive::device_of(&f.name) else { continue };
            if dev == job.device {
                continue;
            }
            let bytes = c.download(&f.id)?;
            let pass = store.as_ref().map(|s| s.pass());
            let mut snap = core::decode(&bytes, pass);
            if snap == Err(core::SyncError::WrongPassphrase) {
                // The rest of that device still syncs.
                snap = core::decode(&bytes, None);
                out.pw.wrong.extend(snap.as_ref().ok().map(|s| s.name.clone()));
            } else if !job.pass_set {
                let waits = |s: &&Snapshot| (job.kinds.passwords && s.locked_passwords > 0) || (job.kinds.forms && s.records.iter().any(|r| sealed::is_sealed(&r.kind) && !r.deleted));
                out.pw.locked.extend(snap.as_ref().ok().filter(waits).map(|s| s.name.clone()));
            }
            match snap {
                Ok(mut s) => {
                    s.records.retain(|r| job.kinds.on(&r.kind) || (pass.is_some() && job.kinds.passwords && r.kind == KIND_PASSWORD));
                    snaps.push(s);
                }
                Err(e) => {
                    eprintln!("sync: {} skipped: {e}", f.name);
                    skipped += 1;
                }
            }
        }
        items::drop_weak(&mut local, &weak, &snaps);
        let mut m = core::merge(&local, &snaps, &job.device, now);
        // Passwords leave the common way here: they must not reach a file or the window.
        let (pw_apply, mut apply): (Vec<Record>, Vec<Record>) = std::mem::take(&mut m.apply_local).into_iter().partition(|r| r.kind == KIND_PASSWORD || sealed::is_sealed(&r.kind));
        // The new tab picture: upload ours once, fetch another device's, remove the one we replaced.
        let is_pic = |r: &&Record| r.kind == KIND_HOME && r.id == items::HOME_PICTURE;
        let live_file = |r: Option<&Record>| r.filter(|r| !r.deleted).and_then(|r| r.data["file"].as_str()).filter(|f| items::is_picture_name(f)).map(str::to_owned);
        let merged = live_file(m.upload.iter().find(is_pic));
        let mine = pic.as_ref().map(|p| p.0.clone());
        if let Some(file) = &merged {
            if mine.as_ref() == Some(file) {
                if !files.iter().any(|f| &f.name == file) {
                    c.create(&folder, file, &pic.as_ref().expect("mine").1)?;
                }
            } else if let Some(f) = files.iter().find(|f| &f.name == file).filter(|f| f.size.is_none_or(|s| s as usize <= MAX_PICTURE)) {
                let b = c.download(&f.id)?;
                if b.len() <= MAX_PICTURE {
                    write_file(&picture_in(&job.data), &b, false).map_err(|e| DriveError::Io(e.to_string()))?;
                    for id in [items::HOME_PICTURE, items::HOME_LAYOUT] {
                        if !apply.iter().any(|r| r.kind == KIND_HOME && r.id == id) {
                            apply.extend(m.upload.iter().find(|r| r.kind == KIND_HOME && r.id == id && !r.deleted).cloned());
                        }
                    }
                }
            }
        }
        if let Some(old) = live_file(before.iter().find(is_pic)) {
            if merged.as_ref() != Some(&old) && mine == merged {
                if let Some(f) = files.iter().find(|f| f.name == old) {
                    c.delete(&f.id)?;
                }
            }
        }
        apply_never(&job.data, &apply);
        if job.kinds.settings {
            out.site_items = never_items(&job.data);
        }
        out.item_shadow = m.upload.iter().filter(|r| kinds_i.contains(&r.kind.as_str())).cloned().collect();
        out.remote.extensions = out
            .item_shadow
            .iter()
            .filter(|r| r.kind == KIND_EXTENSION && !r.deleted && !installed.contains(&r.id) && ferrow_core::crx::store_id(&r.id).as_deref() == Some(r.id.as_str()))
            .map(|r| (r.id.clone(), s(&r.data, "name").chars().take(80).collect()))
            .collect();
        let name = match &job.profile_suffix {
            Some(p) => format!("{} ({p})", computer_name()),
            None => computer_name(),
        };
        let snap = Snapshot { device: job.device.clone(), name, platform: platform().into(), written: now, records: m.upload.clone(), locked_passwords: 0 };
        let bytes = core::encode(&snap, store.as_ref().map(|s| s.pass())).map_err(|e| DriveError::BadResponse(e.to_string()))?;
        drop(snap);
        c.put_device_file(&folder, &files, &job.device, &bytes)?;
        out.uploaded = m.upload.len();
        let (pw_upload, upload): (Vec<Record>, Vec<Record>) = std::mem::take(&mut m.upload).into_iter().partition(|r| r.kind == KIND_PASSWORD);
        if let Some(s) = &mut store {
            let done = (if job.kinds.passwords { s.apply(&pw_apply, &pw_upload) } else { Ok(0) }).and_then(|n| {
                let (f, locked) = if job.kinds.forms { s.apply_forms(&pw_apply, &upload)? } else { (0, 0) };
                out.pw.forms_locked = locked;
                Ok(n + f)
            });
            match done {
                Ok(n) => out.pw.applied = n,
                Err(e) => out.pw.error = e,
            }
        }
        out.apply = apply;
        // Shadow = what was uploaded + other devices' tabs after this merge + kinds switched off.
        // Tabs of a device whose file is gone (signed out with "delete") are dropped.
        let present: HashSet<&str> = files.iter().filter_map(|f| drive::device_of(&f.name)).collect();
        let owner_present = |id: &str| id.split_once(':').is_some_and(|(d, _)| present.contains(d));
        let mut foreign: HashMap<String, Record> = local
            .iter()
            .filter(|r| r.kind == KIND_TAB && !r.id.starts_with(&format!("{}:", job.device)) && owner_present(&r.id))
            .map(|r| (r.id.clone(), r.clone()))
            .collect();
        for r in out.apply.iter().filter(|r| r.kind == KIND_TAB) {
            if r.deleted {
                foreign.remove(&r.id);
            } else {
                foreign.insert(r.id.clone(), r.clone());
            }
        }
        let mut new_shadow = upload;
        new_shadow.extend(shadow.iter().filter(|r| !job.kinds.on(&r.kind) && r.kind != KIND_PASSWORD).cloned());
        let mut ftabs: Vec<Record> = foreign.into_values().collect();
        ftabs.sort_by(|a, b| a.id.cmp(&b.id));
        out.remote.tabs = ftabs.iter().map(|r| (r.id.clone(), s(&r.data, "url").to_string(), s(&r.data, "title").to_string())).collect();
        out.remote.devices = snaps.iter().map(|s| Device { device: s.device.clone(), name: s.name.clone(), platform: s.platform.clone(), written: s.written }).collect();
        new_shadow.extend(ftabs);
        // Pending first: a crash before the window applied it must not turn into deletions.
        if !out.apply.is_empty() {
            write_records(&d.join("pending.json"), &out.apply).map_err(|e| DriveError::Io(e.to_string()))?;
        }
        write_records(&d.join("shadow.json"), &new_shadow).map_err(|e| DriveError::Io(e.to_string()))?;
        let _ = write_json(&d.join("tabs.json"), &out.remote, false);
        Ok((snaps, skipped))
    })();
    match res {
        Ok((_, skipped)) => out.skipped_files = skipped,
        Err(e) => {
            let (msg, relink) = drive_error(&e);
            out.error = Some(msg);
            out.relink = relink;
        }
    }
    if let Some(s) = store {
        s.keep();
    }
    let t = c.tokens().clone();
    let _ = save_tokens(&job.data, &t);
    out.tokens = Some(t);
    out
}

/// Merge results not applied yet (after a crash), or empty.
pub fn pending(data: &Path) -> Vec<Record> {
    read_records(&dir(data).join("pending.json"))
}

/// The window applied the merge results.
pub fn applied(data: &Path) {
    let _ = std::fs::remove_file(dir(data).join("pending.json"));
}

// ------------------------------------------------------------------ applying to the stores

/// What changed in the stores.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub bookmarks: bool,
    pub history: bool,
    pub notes: bool,
    /// Settings to apply: (record id, value).
    pub settings: Vec<(String, Value)>,
}

/// Applies merge results to the stores (bookmarks, history, notes). Settings are returned for
/// the window; tabs live in `tabs.json`.
pub fn apply(stores: &mut crate::sidebar::Stores, recs: &[Record]) -> Changed {
    let mut ch = Changed::default();
    let secs = |ms: i64| (ms.max(0) / 1000) as u64;
    // History: index once (up to 50 000 records on a first sync).
    let mut hist: HashMap<String, Entry> = HashMap::new();
    let mut hist_touched = false;
    for r in recs {
        match r.kind.as_str() {
            KIND_BOOKMARK => {
                let pos = stores.bookmarks.iter().position(|b| url_id(&b.url) == r.id);
                if r.deleted {
                    if let Some(p) = pos {
                        stores.bookmarks.remove(p);
                        ch.bookmarks = true;
                    }
                    continue;
                }
                let url = s(&r.data, "url");
                if url.is_empty() || url_id(url) != r.id {
                    continue; // not a bookmark this build understands
                }
                let title = s(&r.data, "title").to_string();
                let created = secs(i(&r.data, "created"));
                match pos {
                    Some(p) => stores.bookmarks[p].title = title,
                    None => stores.bookmarks.insert(0, Entry { url: url.into(), title, time: if created > 0 { created } else { secs(r.updated) } }),
                }
                ch.bookmarks = true;
            }
            KIND_HISTORY => {
                if !hist_touched {
                    hist_touched = true;
                    hist = stores.history.drain(..).map(|e| (url_id(&e.url), e)).collect();
                }
                if r.deleted {
                    ch.history |= hist.remove(&r.id).is_some();
                    continue;
                }
                let url = s(&r.data, "url");
                if url.is_empty() || url_id(url) != r.id {
                    continue;
                }
                let last = match i(&r.data, "last") {
                    0 => secs(r.updated),
                    l => secs(l),
                };
                hist.insert(r.id.clone(), Entry { url: url.into(), title: s(&r.data, "title").into(), time: last });
                ch.history = true;
            }
            KIND_NOTE => {
                let pos = stores.notes.iter().position(|n| n.sid == r.id);
                if r.deleted {
                    if let Some(p) = pos {
                        stores.notes.remove(p);
                        ch.notes = true;
                    }
                    continue;
                }
                let text = s(&r.data, "text");
                if text.trim().is_empty() {
                    continue;
                }
                let time = match i(&r.data, "time") {
                    0 => secs(r.updated),
                    t => secs(t),
                };
                match pos {
                    Some(p) => {
                        stores.notes[p].text = text.into();
                        stores.notes[p].time = time;
                    }
                    None => {
                        let id = stores.notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
                        stores.notes.push(Note { id, text: text.into(), time, sid: r.id.clone() });
                    }
                }
                ch.notes = true;
            }
            KIND_SETTING if !r.deleted => {
                if let Some(v) = r.data.get("value") {
                    ch.settings.push((r.id.clone(), v.clone()));
                }
            }
            _ => {}
        }
    }
    if hist_touched {
        let mut v: Vec<Entry> = hist.into_values().collect();
        v.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.url.cmp(&b.url)));
        v.truncate(crate::sidebar::HISTORY_MAX);
        stores.history = v;
    }
    if ch.notes {
        stores.notes.sort_by(|a, b| b.time.cmp(&a.time));
    }
    ch
}

// ------------------------------------------------------------------ sign-in and sign-out

/// A started browser sign-in: open `url`, then [`finish`] on a worker thread.
pub struct SignIn {
    pub url: String,
    lb: Loopback,
    pkce: Pkce,
    state: String,
}

pub fn begin(api: &Api) -> Result<SignIn, String> {
    let lb = Loopback::bind().map_err(|e| e.to_string())?;
    let pkce = Pkce::new().map_err(|e| e.to_string())?;
    let state = drive::random_state().map_err(|e| e.to_string())?;
    let url = drive::auth_url(&api.oauth, &lb.redirect_uri(), &pkce, &state);
    Ok(SignIn { url, lb, pkce, state })
}

/// Waits for the redirect and exchanges the code. The caller saves the tokens (only if the
/// sign-in was not cancelled meanwhile).
pub fn finish(api: &Api, s: SignIn) -> Result<Tokens, String> {
    let code = s.lb.wait(&s.state, SIGNIN_TIMEOUT).map_err(|e| plain_error(&e).0)?;
    let t = drive::exchange_code(&api.oauth, &code, &s.pkce.verifier, &s.lb.redirect_uri()).map_err(|e| match e {
        // The one-time code was refused: a new sign-in gets a new code.
        DriveError::Auth { error, .. } if error == "invalid_grant" => "Google refused the sign-in code. Try again.".to_string(),
        e => plain_error(&e).0,
    })?;
    if t.refresh_token.is_none() {
        return Err("Google sent no refresh token. Remove Ferrow from your Google account's third-party access and sign in again.".into());
    }
    Ok(t)
}

/// Forgets the local sync data of an account (not the device id or the chosen kinds).
pub fn forget_local(data: &Path, keep_tokens: bool) {
    let d = dir(data);
    for f in ["shadow.json", "pending.json", "tabs.json", "history_removed.json", "items.json", "picture.json", "picture-in.jpg", "pw_shadow.json", "tokens.json"] {
        if !(keep_tokens && f == "tokens.json") {
            let _ = std::fs::remove_file(d.join(f));
        }
    }
}

/// Sign out: optionally deletes the whole "Ferrow Sync" folder (every device's file), then
/// forgets the local sync data and tokens. No token revoke: Google's revoke can end the grant of
/// the whole client for the account, which would sign out the user's other desktops too.
/// Runs on a worker thread.
pub fn sign_out(api: Option<&Api>, data: &Path, tokens: Option<Tokens>, delete_drive: bool) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut err = None;
    if let (Some(api), Some(t)) = (api, tokens) {
        if delete_drive {
            let mut c = client(api, t);
            let r = c.find_folder(drive::FOLDER_NAME).and_then(|f| match f {
                Some(id) => {
                    // Files first: with the drive.file scope the folder delete may not reach them all.
                    for f in c.list(&id)? {
                        c.delete(&f.id)?;
                    }
                    c.delete(&id)
                }
                None => Ok(()),
            });
            if let Err(e) = r {
                err = Some(format!("Could not delete the sync data from Google Drive: {}", drive_error(&e).0));
            }
        }
    }
    if let Some(e) = err {
        return Err(e);
    }
    forget_local(data, false);
    Ok(())
}

#[cfg(test)]
mod tests;
