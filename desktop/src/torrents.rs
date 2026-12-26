//! Torrents in the downloads list (engine: `ferrow_core::torrent`).
//!
//! A magnet link that is clicked, typed or handed over by the system and every `.torrent` file (downloaded
//! in Ferrow, opened from the file manager or picked in the list) becomes a card on top of the downloads
//! page: the user chooses files and folder there, nothing is written before. Pages can only offer a link.
//!
//! State: `<data>/torrents/`, settings `<data>/torrents.json`. Off in the Mac App Store build
//! (`torrents_off.rs`): Apple does not accept torrent apps.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferrow_core::download::{Item, Status, runs_code};
use ferrow_core::torrent::{Config, MAX_TORRENT_FILE, Torrents, is_magnet};
use serde_json::{Value, json};

use crate::downloads::{note, open_path};
use crate::side_panel::Kind;
use crate::{App, DOWNLOADS, Msg, downloads};

static ENGINE: OnceLock<Torrents> = OnceLock::new();
static SETTINGS: OnceLock<PathBuf> = OnceLock::new();
/// Open `.torrent` files when their download is done.
static OPEN: AtomicBool = AtomicBool::new(true);
/// Downloaded `.torrent` files already looked at, and when this run started.
static SEEN: Mutex<Option<(u64, HashSet<u64>)>> = Mutex::new(None);

fn engine() -> Option<&'static Torrents> {
    ENGINE.get()
}

/// Loads the list; the engine itself starts only when there is something to do.
pub fn init(data: &Path, dir: PathBuf) {
    let file = data.join("torrents.json");
    let v: Value = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    OPEN.store(v["open"].as_bool().unwrap_or(true), Ordering::Relaxed);
    let _ = SETTINGS.set(file);
    if let Ok(mut s) = SEEN.lock() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        *s = Some((now, HashSet::new()));
    }
    let _ = ENGINE.set(Torrents::new(&data.join("torrents"), Config::new(dir).read(&v)));
}

/// Ends the connections and writes the state; the downloads go on at the next start.
pub fn shutdown() {
    if let Some(t) = engine() {
        t.shutdown(Duration::from_millis(1500));
    }
}

/// The folder for new downloads changed.
pub fn set_dir(dir: &Path) {
    if let Some(t) = engine() {
        t.set_config(Config { dir: dir.to_path_buf(), ..t.config() });
    }
}

pub fn is_link(url: &str) -> bool {
    is_magnet(url)
}

pub fn is_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
}

/// Rows for the downloads page, newest first.
pub fn list() -> Vec<Value> {
    engine().map(Torrents::list).unwrap_or_default()
}

/// Downloading torrents with their done and total bytes.
pub fn active() -> (usize, u64, u64) {
    engine().map(Torrents::active).unwrap_or_default()
}

/// Files of the row `id`.
pub fn files(id: &str) -> Value {
    engine().map_or(json!([]), |t| t.files(id))
}

pub fn settings() -> Value {
    let Some(t) = engine() else { return Value::Null };
    let mut v = t.config().to_json();
    v["open"] = OPEN.load(Ordering::Relaxed).into();
    v
}

fn add_link(url: &str, incognito: bool) {
    let Some(t) = engine() else { return };
    if let Err(e) = t.add_magnet(&url.trim().replace(' ', "%20"), incognito) {
        note(e);
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut b = Vec::new();
    let f = std::fs::File::open(path).map_err(|e| format!("Cannot open the torrent file: {e}"))?;
    f.take(MAX_TORRENT_FILE + 1).read_to_end(&mut b).map_err(|e| format!("Cannot read the torrent file: {e}"))?;
    if b.len() as u64 > MAX_TORRENT_FILE { Err("This torrent file is too big.".into()) } else { Ok(b) }
}

pub fn add_file(path: &Path, incognito: bool) {
    let Some(t) = engine() else { return };
    if let Err(e) = read(path).and_then(|b| t.add_file(&b, incognito)) {
        note(e);
    }
}

/// Messages of the engine for the user.
pub fn notes() -> Vec<String> {
    engine().map(Torrents::notes).unwrap_or_default()
}

/// Opens `.torrent` files that finished downloading since the last call (push thread). True = one was opened.
pub fn watch(list: &[Item]) -> bool {
    let mut new = Vec::new();
    if let Ok(mut g) = SEEN.lock()
        && let Some((start, seen)) = g.as_mut()
    {
        for i in list.iter().filter(|i| i.status == Status::Done && i.finished >= *start && is_file(&i.path)) {
            if seen.insert(i.id) {
                new.push((i.path.clone(), i.incognito));
            }
        }
    }
    if new.is_empty() || !OPEN.load(Ordering::Relaxed) {
        return false;
    }
    new.iter().for_each(|(p, private)| add_file(p, *private));
    true
}

/// `t<40 hex digits>` = a torrent.
fn hash(id: &str) -> Option<&str> {
    id.strip_prefix('t').filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `a<number>` = an opened one that waits for the user.
fn opened(id: &str) -> Option<u64> {
    id.strip_prefix('a').filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).and_then(|n| n.parse().ok())
}

/// `{"id": …, "files": [numbers], "dir": …, "i": number}` or the bare id.
fn parts(data: &str) -> (String, Value) {
    match serde_json::from_str::<Value>(data) {
        Ok(v) if v.is_object() => (v["id"].as_str().unwrap_or_default().to_string(), v),
        _ => (data.to_string(), Value::Null),
    }
}

/// The file a click on Open would run as a program.
pub fn program(k: &str, data: &str) -> Option<PathBuf> {
    let (id, v) = parts(data);
    let file = v["i"].as_u64().map(|i| i as usize);
    engine().filter(|_| k == "open")?.path(hash(&id)?, file).filter(|p| runs_code(p))
}

/// An action from the downloads page. False = not about a torrent.
pub fn ipc(k: &str, data: &str) -> bool {
    let Some(t) = engine() else { return false };
    let (id, v) = parts(data);
    let picked: Option<Vec<usize>> = v["files"].as_array().map(|a| a.iter().filter_map(|n| n.as_u64().map(|n| n as usize)).collect());
    if let Some(n) = opened(&id) {
        match k {
            "start" => {
                let dir = v["dir"].as_str().map(PathBuf::from).filter(|d| d.is_absolute());
                // The card shows why it did not start.
                let _ = t.start(n, picked.as_deref(), dir.as_deref());
            }
            "retry" => {
                let old = t.list().into_iter().find(|r| r["id"] == id.as_str());
                t.drop_add(n);
                if let Some(o) = old {
                    add_link(o["url"].as_str().unwrap_or_default(), o["incognito"].as_bool().unwrap_or(false));
                }
            }
            "cancel" | "remove" => t.drop_add(n),
            _ => {}
        }
        return true;
    }
    if let Some(h) = hash(&id) {
        // What an earlier message said may no longer be true.
        note("");
        match k {
            "pause" => t.pause(h),
            "resume" | "retry" => t.resume(h),
            "seed" => t.seed(h),
            "choose" => {
                if let Err(e) = t.choose(h, &picked.unwrap_or_default()) {
                    note(e);
                }
            }
            "remove" => t.remove(h, false),
            "cancel" | "delete" => t.remove(h, true),
            "open" | "reveal" => match t.path(h, v["i"].as_u64().map(|i| i as usize)) {
                Some(p) => open_path(&p, k == "reveal"),
                None => note("The file is no longer there."),
            },
            _ => {}
        }
        return true;
    }
    if k != "torrentSet" {
        return false;
    }
    if let Some(open) = v["open"].as_bool() {
        OPEN.store(open, Ordering::Relaxed);
    }
    t.set_config(t.config().read(&v));
    if let Some(p) = SETTINGS.get() {
        let _ = crate::system::write_atomic(p, settings().to_string().as_bytes());
    }
    true
}

/// "Clear finished": torrents that are still shared stay.
pub fn clear() {
    if let Some(t) = engine() {
        t.clear_finished();
    }
}

impl App {
    /// A magnet link opens as a card in the downloads list, not as a page. True = it was one.
    pub fn take_magnet(&mut self, url: &str, private: bool) -> bool {
        if !is_link(url) {
            return false;
        }
        add_link(url, private);
        self.show_torrents();
        true
    }

    /// Opens a `.torrent` file. True = it was one.
    pub fn take_torrent_file(&mut self, path: &Path) -> bool {
        if !is_file(path) {
            return false;
        }
        add_file(path, false);
        self.show_torrents();
        true
    }

    /// Brings the downloads list to the user.
    pub fn show_torrents(&mut self) {
        downloads::kick();
        if !self.tabs.get(self.active).is_some_and(|t| t.url.starts_with(DOWNLOADS)) {
            self.open_side(Kind::Downloads);
        }
        self.push_downloads(&downloads::view_state().to_string());
        self.render();
    }

    /// Messages that need a dialog or the tab in front. True = done.
    pub fn on_torrent_msg(&mut self, m: &Msg) -> bool {
        let private = self.active_private();
        match m.k.as_str() {
            "torrentLink" => {
                if is_link(&m.data) {
                    add_link(&m.data, private);
                } else {
                    note("This is not a magnet link. It starts with \"magnet:?\".");
                }
            }
            "torrentPick" => match crate::secure::pick_torrent(&self.window) {
                Some(p) => add_file(&p, private),
                None => return true,
            },
            "torrentFolder" => {
                if let Some(d) = crate::secure::pick_folder(&self.window) {
                    self.downloads_js(&format!("window.F&&F.folder&&F.folder({},{})", json!(m.data), json!(d.to_string_lossy())));
                }
                return true;
            }
            _ => return false,
        }
        downloads::kick();
        self.push_downloads(&downloads::view_state().to_string());
        true
    }
}
