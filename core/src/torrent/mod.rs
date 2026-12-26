//! BitTorrent downloads: magnet links and `.torrent` files (desktop and Android).
//!
//! The protocol is librqbit (Apache-2.0: DHT, trackers, peer exchange, UPnP). This module is what a
//! browser needs around it: an "add" step that shows the files before anything is saved, a list that
//! survives restarts, a queue, a seeding limit, safe file names ([`storage`]) and an engine that runs only
//! while there is something to do.
//!
//! State: `<state>/<info hash>.json` + `.torrent` per torrent (never for incognito ones),
//! `<state>/engine/` (librqbit: which pieces are there, so a restart does not check everything again),
//! `<state>/dht.json`, `<state>/parts/` (pieces of files the user left out).
//!
//! One task ([`run`]) compares every half second what each torrent should do ([`Item::want`]) with what it
//! does and corrects it; the public calls only change the wish. A finished torrent that does not seed leaves
//! the engine, and with nothing left to do the engine stops.
//!
//! A removed torrent is out of the list at once. Its engine part and files follow in the background, with
//! `<info hash>.gone` as the note of what is still to delete; until then the same torrent, added again, waits.

mod storage;

use std::collections::{BTreeMap, HashSet};
use std::net::{Ipv6Addr, SocketAddr};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use librqbit::api::TorrentIdOrHash;
use librqbit::dht::{DhtPersistenceConfig, Id20};
use librqbit::limits::LimitsConfig;
use librqbit::storage::StorageFactoryExt;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, DhtSessionConfig, ListenerOptions, Magnet, PeerConnectionOptions, Session, SessionOptions, SessionPersistenceConfig, TorrentStatsState};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio::sync::Notify;

use crate::names::{sanitize, unique_path};
use storage::{Entry, Files, Registry, Trash, free, used};

/// Largest `.torrent` file that is read.
pub const MAX_TORRENT_FILE: u64 = 32 << 20;
/// Torrents downloading at the same time; the rest wait.
const MAX_ACTIVE: usize = 5;
const TICK: Duration = Duration::from_millis(500);
/// The engine stops after this long with nothing to do.
const IDLE: Duration = Duration::from_secs(45);
/// Progress is written this often while a torrent runs.
const SAVE: Duration = Duration::from_secs(15);
/// Peers may be silent this long (they say something at least every two minutes, also when they have nothing
/// to give). librqbit's 10 s would drop everyone who lets us wait in line, and ask them again after 10 s, 1, 6
/// and 36 minutes and then every hour.
const SILENT: Duration = Duration::from_secs(130);
/// A download that gets nothing for this long looks for peers anew, then after twice as long and so on:
/// after a lost network the engine would come back to its peers only after minutes or hours.
const STALL: Duration = Duration::from_secs(45);
const STALL_MAX: Duration = Duration::from_secs(300);
/// A wait that took this much longer by the clock on the wall: the computer slept.
const SLEPT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Folder for new torrents.
    pub dir: PathBuf,
    /// Limits in KB/s, 0 = none.
    pub down: u32,
    pub up: u32,
    /// Share a finished torrent until this ratio of uploaded to size; 0 = stop when done, below 0 = no end.
    pub ratio: f64,
    /// Ask the router for an open port.
    pub upnp: bool,
    /// Find peers without a tracker.
    pub dht: bool,
}

impl Config {
    pub fn new(dir: PathBuf) -> Config {
        Config { dir, down: 0, up: 0, ratio: 1.0, upnp: true, dht: true }
    }

    /// Settings as JSON, without the folder.
    pub fn to_json(&self) -> Value {
        json!({"down": self.down, "up": self.up, "ratio": self.ratio, "upnp": self.upnp, "dht": self.dht})
    }

    pub fn read(mut self, v: &Value) -> Config {
        let n = |k: &str| v[k].as_u64().map(|n| n.min(4_000_000) as u32);
        self.down = n("down").unwrap_or(self.down);
        self.up = n("up").unwrap_or(self.up);
        self.ratio = v["ratio"].as_f64().filter(|r| r.is_finite()).unwrap_or(self.ratio);
        self.upnp = v["upnp"].as_bool().unwrap_or(self.upnp);
        self.dht = v["dht"].as_bool().unwrap_or(self.dht);
        self
    }

    fn limits(&self) -> LimitsConfig {
        let bps = |kb: u32| NonZeroU32::new(kb.saturating_mul(1024));
        LimitsConfig { upload_bps: bps(self.up), download_bps: bps(self.down) }
    }
}

/// Is this a link for [`Torrents::add_magnet`]?
pub fn is_magnet(url: &str) -> bool {
    url.trim_start().get(..8).is_some_and(|s| s.eq_ignore_ascii_case("magnet:?"))
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ------------------------------------------------------------------ a torrent file

/// What the user is asked about before a torrent starts.
#[derive(Clone)]
struct Meta {
    hash: String,
    name: String,
    /// More than one file: they go into a folder with the torrent's name.
    folder: bool,
    files: Vec<Entry>,
    bytes: Vec<u8>,
    trackers: Vec<String>,
}

impl Meta {
    fn parse(bytes: &[u8], fallback: Option<&str>) -> Result<Meta, String> {
        let t = librqbit::torrent_from_bytes(bytes).map_err(|_| {
            // BitTorrent v2 names its root hashes instead of a list of pieces.
            let v2 = bytes.windows(11).any(|w| w == b"9:file tree");
            if v2 { "This torrent uses only BitTorrent v2, which Ferrow cannot open yet." } else { "This is not a valid torrent file." }.to_string()
        })?;
        let hash = t.info_hash.as_string();
        let trackers = t.iter_announce().filter_map(|a| std::str::from_utf8(a.as_ref()).ok()).filter(|a| !a.is_empty()).map(str::to_string).collect::<Vec<_>>();
        let info = t.info.data.validate().map_err(|_| "This torrent file is damaged or not safe to open.".to_string())?;
        let folder = info.info().files.is_some();
        let mut taken = HashSet::new();
        let mut files = Vec::new();
        for f in info.iter_file_details() {
            let pad = f.attrs().padding;
            let mut path: PathBuf = f.filename.to_vec().iter().map(|p| sanitize(p)).collect();
            if !pad {
                // Two names can become one after the clean-up, and most disks ignore upper and lower case.
                let key = |p: &Path| p.to_string_lossy().to_lowercase();
                if taken.contains(&key(&path)) {
                    let (dir, name) = (path.parent().unwrap_or(Path::new("")).to_path_buf(), path.file_name().unwrap_or_default().to_string_lossy().into_owned());
                    path = unique_path(&dir, &name, &|p| taken.contains(&key(p)));
                }
                taken.insert(key(&path));
            }
            files.push(Entry { path, len: f.len, wanted: !pad, pad });
        }
        let name = info.name().map(|n| n.into_owned()).or_else(|| fallback.map(str::to_string)).unwrap_or_else(|| hash.clone());
        Ok(Meta { hash, name: sanitize(&name), folder, files, bytes: bytes.to_vec(), trackers })
    }

    fn magnet(&self) -> String {
        magnet(&self.hash, &self.name, &self.trackers)
    }
}

fn magnet(hash: &str, name: &str, trackers: &[String]) -> String {
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    let mut m = format!("magnet:?xt=urn:btih:{hash}&dn={}", enc(name));
    for t in trackers {
        m.push_str("&tr=");
        m.push_str(&enc(t));
    }
    m
}

// ------------------------------------------------------------------ list

#[derive(Clone, Copy, PartialEq, Debug)]
enum Seed {
    /// Until the ratio in the settings.
    Rule,
    Off,
    /// The user asked for it: no limit.
    On,
}

struct Item {
    meta: Meta,
    /// Folder the file paths start from.
    root: PathBuf,
    incognito: bool,
    created: u64,
    finished: u64,
    uploaded: u64,
    paused: bool,
    /// Every wanted file is there.
    complete: bool,
    seed: Seed,
    error: String,
    done: u64,
    have: Vec<u64>,
    // Only while it runs:
    speed: u64,
    up_speed: u64,
    peers: u32,
    seen: u32,
    live: bool,
    /// Bytes checked so far, while the files are checked.
    checking: Option<u64>,
    last_up: u64,
    saved: Instant,
    /// Disk space being made ready, 0..1.
    filling: Option<f64>,
    /// Bytes from peers since the engine started it, and when that number last grew.
    got: (u64, Instant),
    /// New starts since then.
    kicks: u32,
}

impl Item {
    fn total(&self) -> u64 {
        self.meta.files.iter().filter(|f| f.wanted).map(|f| f.len).sum()
    }

    fn path(&self) -> PathBuf {
        if self.meta.folder { self.root.clone() } else { self.root.join(&self.meta.files[0].path) }
    }

    /// The folder that was there before the torrent.
    fn keep(&self) -> &Path {
        self.root.parent().filter(|_| self.meta.folder).unwrap_or(&self.root)
    }

    fn missing(&self) -> bool {
        self.meta.files.iter().any(|f| f.wanted && !self.root.join(&f.path).is_file())
    }

    /// Finished and still sharing.
    fn seeding(&self, ratio: f64) -> bool {
        self.complete
            && match self.seed {
                Seed::On => true,
                Seed::Off => false,
                Seed::Rule => ratio < 0.0 || (self.uploaded as f64) < ratio * self.total() as f64,
            }
    }

    /// Should it run (the queue aside)?
    fn want(&self, ratio: f64) -> bool {
        self.error.is_empty() && if self.complete { self.seeding(ratio) } else { !self.paused }
    }

    fn quiet(&mut self) {
        (self.speed, self.up_speed, self.peers, self.live, self.checking, self.last_up, self.filling) = (0, 0, 0, false, None, 0, None);
        self.moved();
    }

    fn moved(&mut self) {
        (self.got, self.kicks) = ((0, Instant::now()), 0);
    }

    /// Runs, but nobody sends anything.
    fn stalled(&self) -> bool {
        self.live && !self.complete && self.speed == 0 && (self.kicks > 0 || self.got.1.elapsed() > Duration::from_secs(20))
    }

    fn status(&self, ratio: f64) -> &'static str {
        if !self.error.is_empty() {
            "failed"
        } else if !self.want(ratio) {
            if self.complete { "done" } else { "paused" }
        } else if self.checking.is_some() {
            "checking"
        } else if self.complete {
            "seeding"
        } else if self.live {
            "running"
        } else {
            "queued"
        }
    }

    fn to_json(&self, ratio: f64) -> Value {
        let (total, status) = (self.total(), self.status(ratio));
        let path = self.path();
        let left = total.saturating_sub(self.done);
        json!({
            "id": format!("t{}", self.meta.hash), "kind": "torrent", "name": self.meta.name, "url": self.meta.magnet(), "host": "Torrent",
            "status": status, "done": if self.complete { total } else { self.done }, "total": total, "speed": self.speed,
            "eta": if self.speed > 0 && status == "running" { (left / self.speed) as i64 } else { -1 },
            "error": self.error, "path": path.to_string_lossy(), "created": self.created, "finished": self.finished,
            "incognito": self.incognito, "resumable": true, "exists": !self.complete || path.exists(), "folder": self.meta.folder,
            "checked": self.checking.map(|c| (c as f64 / self.meta.files.iter().map(|f| f.len).sum::<u64>().max(1) as f64).min(1.0)),
            "filling": self.filling, "stalled": self.stalled(),
            "uploaded": self.uploaded, "upSpeed": self.up_speed, "peers": self.peers, "seen": self.seen,
            "files": self.meta.files.iter().filter(|f| !f.pad).count(), "chosen": self.meta.files.iter().filter(|f| f.wanted).count(),
            "hash": self.meta.hash, "trackers": self.meta.trackers.len(),
        })
    }

    fn state(&self) -> Value {
        json!({
            "name": self.meta.name, "root": self.root.to_string_lossy(), "folder": self.meta.folder,
            "paths": self.meta.files.iter().map(|f| f.path.to_string_lossy()).collect::<Vec<_>>(),
            "wanted": self.meta.files.iter().map(|f| f.wanted).collect::<Vec<_>>(),
            "created": self.created, "finished": self.finished, "uploaded": self.uploaded, "paused": self.paused, "complete": self.complete,
            "seed": match self.seed { Seed::Rule => 0, Seed::Off => 1, Seed::On => 2 }, "error": self.error, "done": self.done, "have": self.have,
        })
    }

    fn load(dir: &Path, hash: &str) -> Option<Item> {
        let v: Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{hash}.json"))).ok()?).ok()?;
        let mut meta = Meta::parse(&std::fs::read(dir.join(format!("{hash}.torrent"))).ok()?, v["name"].as_str()).ok().filter(|m| m.hash == hash)?;
        // The paths it was started with, even if the rules for safe names changed since.
        for (i, f) in meta.files.iter_mut().enumerate() {
            f.path = v["paths"][i].as_str().map(PathBuf::from).filter(|p| p.components().all(|c| matches!(c, std::path::Component::Normal(_))))?;
            f.wanted = !f.pad && v["wanted"][i].as_bool().unwrap_or(true);
        }
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        let count = meta.files.len();
        Some(Item {
            root: PathBuf::from(v["root"].as_str()?),
            incognito: false,
            created: n("created"),
            finished: n("finished"),
            uploaded: n("uploaded"),
            paused: v["paused"].as_bool().unwrap_or(false),
            complete: v["complete"].as_bool().unwrap_or(false),
            seed: match n("seed") {
                1 => Seed::Off,
                2 => Seed::On,
                _ => Seed::Rule,
            },
            error: v["error"].as_str().unwrap_or_default().to_string(),
            done: n("done"),
            have: (0..count).map(|i| v["have"][i].as_u64().unwrap_or(0)).collect(),
            ..Item::new(meta, PathBuf::new(), false)
        })
    }

    fn new(meta: Meta, root: PathBuf, incognito: bool) -> Item {
        let have = vec![0; meta.files.len()];
        Item {
            meta, root, incognito, created: now_ms(), finished: 0, uploaded: 0, paused: false, complete: false, seed: Seed::Rule, error: String::new(), done: 0, have,
            speed: 0, up_speed: 0, peers: 0, seen: 0, live: false, checking: None, last_up: 0, saved: Instant::now(),
            filling: None, got: (0, Instant::now()), kicks: 0,
        }
    }
}

/// A torrent the user has not started yet.
struct Add {
    id: u64,
    hash: String,
    name: String,
    link: String,
    created: u64,
    incognito: bool,
    /// None while the magnet link is looked up.
    meta: Option<Meta>,
    error: String,
    /// Why it could not start; the user may change something and try again.
    note: String,
    peers: Vec<SocketAddr>,
    task: Option<tokio::task::AbortHandle>,
}

impl Add {
    fn to_json(&self) -> Value {
        let files = self.meta.as_ref().map(|m| &m.files[..]).unwrap_or_default();
        json!({
            "id": format!("a{}", self.id), "kind": "add", "name": self.name, "url": self.link, "host": "Torrent", "created": self.created, "incognito": self.incognito,
            "status": if !self.error.is_empty() { "failed" } else if self.meta.is_some() { "ready" } else { "looking" },
            "error": self.error, "note": self.note, "files": files.iter().filter(|f| !f.pad).count(), "total": files.iter().filter(|f| f.wanted).map(|f| f.len).sum::<u64>(),
        })
    }
}

// ------------------------------------------------------------------ engine

/// The running sessions: the normal one writes its state, the one for incognito torrents writes nothing.
#[derive(Default)]
struct Engine {
    normal: Option<Arc<Session>>,
    private: Option<Arc<Session>>,
}

struct Shared {
    dir: PathBuf,
    cfg: Mutex<Config>,
    items: Mutex<BTreeMap<String, Item>>,
    adds: Mutex<Vec<Add>>,
    files: Registry,
    engine: tokio::sync::Mutex<Engine>,
    /// Nothing may run now (Android: no job or no network).
    hold: AtomicBool,
    closed: AtomicBool,
    /// Hashes that finished since the last [`Torrents::finished`].
    finished: Mutex<Vec<String>>,
    /// Messages for the user since the last [`Torrents::notes`].
    notes: Mutex<Vec<String>>,
    /// Removed torrents whose engine part or files are still there.
    leaving: Mutex<HashSet<String>>,
    /// One change to the engine's list at a time: a torrent must not enter it while its removal looks for it.
    step: tokio::sync::Mutex<()>,
    wake: Notify,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Torrents {
    sh: Arc<Shared>,
    rt: Mutex<Option<Runtime>>,
    next: AtomicU64,
}

impl Torrents {
    /// Reads the list. The engine starts only when a torrent has something to do.
    pub fn new(dir: &Path, cfg: Config) -> Torrents {
        let _ = std::fs::create_dir_all(dir);
        let mut items = BTreeMap::new();
        let mut gone = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(hash) = name.strip_suffix(".json").filter(|h| h.len() == 40)
                && let Some(item) = Item::load(dir, hash)
            {
                items.insert(hash.to_string(), item);
            }
            if let Some(hash) = name.strip_suffix(".gone").filter(|h| h.len() == 40) {
                gone.push(hash.to_string());
            }
        }
        // Removed in an earlier run, but not everything could be deleted.
        gone.retain(|h| !items.contains_key(h));
        if !gone.is_empty() {
            let dir = dir.to_path_buf();
            std::thread::spawn(move || {
                for hash in gone {
                    let note = dir.join(format!("{hash}.gone"));
                    let v: Value = std::fs::read(&note).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
                    if Trash::read(&v, dir.join("parts").join(&hash)).is_none_or(|t| t.run(1).is_none()) {
                        let _ = std::fs::remove_file(note);
                    }
                }
            });
        }
        let busy = items.values().any(|i| i.want(cfg.ratio));
        let sh = Shared {
            dir: dir.to_path_buf(),
            cfg: Mutex::new(cfg),
            items: Mutex::new(items),
            adds: Mutex::default(),
            files: Registry::default(),
            engine: Default::default(),
            hold: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            finished: Mutex::default(),
            notes: Mutex::default(),
            leaving: Mutex::default(),
            step: Default::default(),
            wake: Notify::new(),
        };
        let t = Torrents { sh: Arc::new(sh), rt: Mutex::new(None), next: AtomicU64::new(1) };
        if busy {
            t.poke();
        }
        t
    }

    /// Starts the task that drives the torrents, or wakes it.
    fn poke(&self) -> Option<tokio::runtime::Handle> {
        if self.sh.closed.load(Ordering::Relaxed) {
            return None;
        }
        let mut rt = lock(&self.rt);
        if rt.is_none() {
            // Many files stay open while a torrent runs; macOS gives an app 256.
            #[cfg(unix)]
            let _ = librqbit::try_increase_nofile_limit();
            let r = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(16).thread_name("torrent").enable_all().build().ok()?;
            r.spawn(run(self.sh.clone()));
            *rt = Some(r);
        }
        self.sh.wake.notify_one();
        rt.as_ref().map(|r| r.handle().clone())
    }

    pub fn config(&self) -> Config {
        lock(&self.sh.cfg).clone()
    }

    /// New limits apply at once; the router and DHT settings when the engine starts next.
    pub fn set_config(&self, cfg: Config) {
        let limits = cfg.limits();
        *lock(&self.sh.cfg) = cfg;
        if let Ok(e) = self.sh.engine.try_lock() {
            for s in [&e.normal, &e.private].into_iter().flatten() {
                s.ratelimits.set_download_bps(limits.download_bps);
                s.ratelimits.set_upload_bps(limits.upload_bps);
            }
        }
        if lock(&self.rt).is_some() {
            self.poke();
        }
    }

    /// `true` = everything waits.
    pub fn set_hold(&self, hold: bool) {
        if self.sh.hold.swap(hold, Ordering::Relaxed) != hold && (lock(&self.rt).is_some() || (!hold && self.pending())) {
            self.poke();
        }
    }

    // -------------------------------------------------------------- adding

    /// Is it in the list already? What the user stopped stays stopped; a finished one whose files are gone
    /// loads again.
    fn known(&self, hash: &str) -> Result<(), String> {
        let (again, paused) = match lock(&self.sh.items).get(hash) {
            None => return Ok(()),
            Some(i) => (i.complete && i.missing(), !i.complete && i.paused),
        };
        if again {
            self.resume(hash);
        }
        Err(if paused { "This torrent is already in the list, paused." } else { "This torrent is already in the list." }.into())
    }

    /// Opens a `.torrent` file. The id is for [`Self::start`] and [`Self::drop_add`].
    pub fn add_file(&self, bytes: &[u8], incognito: bool) -> Result<u64, String> {
        let meta = Meta::parse(bytes, None)?;
        self.known(&meta.hash)?;
        let mut adds = lock(&self.sh.adds);
        if let Some(a) = adds.iter_mut().find(|a| a.hash == meta.hash) {
            if let Some(t) = a.task.take() {
                t.abort();
            }
            (a.name, a.error, a.note, a.meta) = (meta.name.clone(), String::new(), String::new(), Some(meta));
            return Ok(a.id);
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        adds.push(Add { id, hash: meta.hash.clone(), name: meta.name.clone(), link: meta.magnet(), created: now_ms(), incognito, meta: Some(meta), error: String::new(), note: String::new(), peers: Vec::new(), task: None });
        Ok(id)
    }

    /// Opens a magnet link: the list of files comes from other people who have the torrent.
    pub fn add_magnet(&self, link: &str, incognito: bool) -> Result<u64, String> {
        let link = link.trim();
        // The scheme may be in capitals, the parser wants it small.
        let link = if is_magnet(link) { format!("magnet:{}", &link[7..]) } else { link.to_string() };
        let m = Magnet::parse(&link).map_err(|_| "This magnet link is not valid.".to_string())?;
        let hash = m.as_id20().ok_or("This magnet link uses only BitTorrent v2, which Ferrow cannot open yet.")?.as_string();
        self.known(&hash)?;
        {
            let mut adds = lock(&self.sh.adds);
            if let Some(i) = adds.iter().position(|a| a.hash == hash) {
                if adds[i].error.is_empty() {
                    return Ok(adds[i].id);
                }
                adds.remove(i);
            }
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let name = m.name.as_deref().map(sanitize).unwrap_or_else(|| hash.clone());
        lock(&self.sh.adds).push(Add { id, hash, name: name.clone(), link: link.clone(), created: now_ms(), incognito, meta: None, error: String::new(), note: String::new(), peers: Vec::new(), task: None });
        let Some(rt) = self.poke() else { return Err("Ferrow is closing.".into()) };
        let sh = self.sh.clone();
        let task = rt.spawn(async move {
            let found = look_up(&sh, &link, &name, incognito).await;
            if let Some(a) = lock(&sh.adds).iter_mut().find(|a| a.id == id) {
                match found {
                    Ok((meta, peers)) => (a.name, a.peers, a.meta) = (meta.name.clone(), peers, Some(meta)),
                    Err(e) => a.error = e,
                }
            }
        });
        if let Some(a) = lock(&self.sh.adds).iter_mut().find(|a| a.id == id) {
            a.task = Some(task.abort_handle());
        }
        Ok(id)
    }

    /// Starts an opened torrent. `wanted` = numbers of the files to download, None = all.
    pub fn start(&self, add: u64, wanted: Option<&[usize]>, dir: Option<&Path>) -> Result<String, String> {
        let dir = dir.map(Path::to_path_buf).unwrap_or_else(|| self.config().dir);
        let mut adds = lock(&self.sh.adds);
        let i = adds.iter().position(|a| a.id == add && a.meta.is_some()).ok_or("This torrent is no longer open.")?;
        let mut meta = adds[i].meta.clone().ok_or("")?;
        if let Some(w) = wanted {
            for (n, f) in meta.files.iter_mut().enumerate() {
                f.wanted = !f.pad && w.contains(&n);
            }
        }
        if !meta.files.iter().any(|f| f.wanted) {
            return Err("Choose at least one file.".into());
        }
        let hash = meta.hash.clone();
        let mut items = lock(&self.sh.items);
        let root = root(&meta, &dir, &items);
        let need: u64 = meta.files.iter().filter(|f| f.wanted).map(|f| f.len.saturating_sub(used(&root.join(&f.path)))).sum();
        if let Some(free) = free(&dir).filter(|f| *f < need) {
            adds[i].note = format!("Not enough space: {} needed, {} free on this disk.", size(need), size(free));
            return Err(adds[i].note.clone());
        }
        let _ = std::fs::remove_file(self.sh.dir.join(format!("{hash}.gone")));
        let a = adds.remove(i);
        let item = Item::new(meta, root, a.incognito);
        if !a.incognito {
            write(&self.sh.dir.join(format!("{hash}.torrent")), &item.meta.bytes).map_err(|e| format!("Cannot save the torrent: {e}"))?;
        }
        save(&self.sh.dir, &item);
        items.insert(hash.clone(), item);
        drop((items, adds));
        if !a.peers.is_empty() {
            lock(&PEERS).push((hash.clone(), a.peers));
        }
        self.poke();
        Ok(hash)
    }

    pub fn drop_add(&self, add: u64) {
        let mut adds = lock(&self.sh.adds);
        if let Some(i) = adds.iter().position(|a| a.id == add)
            && let Some(t) = adds.remove(i).task
        {
            t.abort();
        }
    }

    // -------------------------------------------------------------- list

    /// Torrents and opened ones, newest first.
    pub fn list(&self) -> Vec<Value> {
        let ratio = self.config().ratio;
        let mut v: Vec<Value> = lock(&self.sh.items).values().map(|i| i.to_json(ratio)).collect();
        v.extend(lock(&self.sh.adds).iter().map(Add::to_json));
        v.sort_by_key(|v| std::cmp::Reverse(v["created"].as_u64().unwrap_or(0)));
        v
    }

    /// Files of a torrent (`t<hash>`) or an opened one (`a<n>`): `[{i, path, len, wanted, have}]`.
    pub fn files(&self, id: &str) -> Value {
        let rows = |files: &[Entry], have: &[u64], complete: bool| -> Value {
            let row = |(i, f): (usize, &Entry)| {
                let have = if complete && f.wanted { f.len } else { have.get(i).copied().unwrap_or(0).min(f.len) };
                json!({"i": i, "path": f.path.to_string_lossy().replace('\\', "/"), "len": f.len, "wanted": f.wanted, "have": have})
            };
            files.iter().enumerate().filter(|(_, f)| !f.pad).map(row).collect()
        };
        if let Some(n) = id.strip_prefix('a').and_then(|n| n.parse::<u64>().ok()) {
            return lock(&self.sh.adds).iter().find(|a| a.id == n).and_then(|a| a.meta.as_ref()).map_or(json!([]), |m| rows(&m.files, &[], false));
        }
        id.strip_prefix('t').and_then(|h| lock(&self.sh.items).get(h).map(|i| rows(&i.meta.files, &i.have, i.complete))).unwrap_or(json!([]))
    }

    /// Path of a torrent on disk, or of one of its files; None when it is not finished.
    pub fn path(&self, hash: &str, file: Option<usize>) -> Option<PathBuf> {
        let items = lock(&self.sh.items);
        let i = items.get(hash)?;
        match file {
            None => i.complete.then(|| i.path()),
            Some(n) => {
                let f = i.meta.files.get(n).filter(|f| f.wanted && (i.complete || i.have.get(n).is_some_and(|h| *h >= f.len)))?;
                Some(i.root.join(&f.path))
            }
        }
        .filter(|p| p.exists())
    }

    /// Paths of all finished files of a torrent, for handing them over (Android).
    pub fn paths(&self, hash: &str) -> Vec<PathBuf> {
        lock(&self.sh.items).get(hash).map(|i| i.meta.files.iter().filter(|f| f.wanted).map(|f| i.root.join(&f.path)).collect()).unwrap_or_default()
    }

    /// Downloading torrents (also waiting ones) with their done and total bytes.
    pub fn active(&self) -> (usize, u64, u64) {
        let ratio = self.config().ratio;
        lock(&self.sh.items).values().filter(|i| !i.complete && i.want(ratio)).fold((0, 0, 0), |(n, d, t), i| (n + 1, d + i.done, t + i.total()))
    }

    /// Is there anything to do: a download, a torrent that is shared, a magnet link that is looked up?
    pub fn pending(&self) -> bool {
        let ratio = self.config().ratio;
        lock(&self.sh.items).values().any(|i| i.want(ratio)) || lock(&self.sh.adds).iter().any(|a| a.meta.is_none() && a.error.is_empty())
    }

    /// Torrents that finished since the last call.
    pub fn finished(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.sh.finished))
    }

    /// Messages for the user since the last call.
    pub fn notes(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.sh.notes))
    }

    fn change(&self, hash: &str, f: impl FnOnce(&mut Item)) {
        if let Some(i) = lock(&self.sh.items).get_mut(hash) {
            f(i);
            save(&self.sh.dir, i);
        } else {
            return;
        }
        self.poke();
    }

    /// Stops a download, or the sharing of a finished one.
    pub fn pause(&self, hash: &str) {
        self.change(hash, |i| if i.complete { i.seed = Seed::Off } else { i.paused = true });
    }

    /// Continues a paused or failed one. A finished one whose files are gone starts again.
    pub fn resume(&self, hash: &str) {
        self.change(hash, |i| {
            (i.paused, i.error) = (false, String::new());
            if i.complete && i.missing() {
                (i.complete, i.done, i.finished) = (false, 0, 0);
            }
        });
    }

    /// Shares a finished torrent until the user stops it.
    pub fn seed(&self, hash: &str) {
        self.change(hash, |i| if i.complete { (i.seed, i.error) = (Seed::On, String::new()) });
    }

    /// Another choice of files.
    pub fn choose(&self, hash: &str, wanted: &[usize]) -> Result<(), String> {
        {
            let items = lock(&self.sh.items);
            let i = items.get(hash).ok_or("This torrent is no longer in the list.")?;
            if !i.meta.files.iter().enumerate().any(|(n, f)| !f.pad && wanted.contains(&n)) {
                return Err("Choose at least one file.".into());
            }
        }
        self.change(hash, |i| {
            for (n, f) in i.meta.files.iter_mut().enumerate() {
                f.wanted = !f.pad && wanted.contains(&n);
            }
            i.complete = i.meta.files.iter().zip(&i.have).all(|(f, h)| !f.wanted || *h >= f.len);
            i.error.clear();
        });
        Ok(())
    }

    /// Takes a torrent out of the list; `delete` also deletes what it saved.
    pub fn remove(&self, hash: &str, delete: bool) {
        let Some(item) = lock(&self.sh.items).remove(hash) else { return };
        let (sh, hash) = (self.sh.clone(), hash.to_string());
        let files = open_files(&sh, &item);
        let trash = files.trash(item.keep());
        let trash = if delete { trash } else { trash.keep_files() };
        let note = sh.dir.join(format!("{hash}.gone"));
        if !item.incognito {
            let _ = write(&note, trash.to_json().to_string().as_bytes());
        }
        forget(&sh.dir, &hash);
        lock(&sh.leaving).insert(hash.clone());
        files.halt(true);
        let end = move |sh: &Shared, hash: &str, tries: u32| {
            files.end();
            let trash = trash.closed();
            let left = trash.run(tries);
            match &left {
                Some((path, e)) => {
                    if !item.incognito {
                        let _ = write(&note, trash.to_json().to_string().as_bytes());
                    }
                    lock(&sh.notes).push(format!("Cannot delete {}: {}. Ferrow tries again at the next start.", path.display(), plain(&e.to_string())));
                }
                None => drop(std::fs::remove_file(&note)),
            }
            sh.files.remove(hash);
            lock(&sh.leaving).remove(hash);
            sh.wake.notify_one();
        };
        match lock(&self.rt).as_ref() {
            // The engine lets go of the files first.
            Some(rt) => drop(rt.spawn(async move {
                {
                    let _one = sh.step.lock().await;
                    leave(&*sh.engine.lock().await, &hash).await;
                }
                let _ = tokio::task::spawn_blocking(move || end(&sh, &hash, 10)).await;
            })),
            None => end(&sh, &hash, 1),
        }
    }

    /// Takes finished torrents that are not shared out of the list. Their files stay.
    pub fn clear_finished(&self) {
        let ratio = self.config().ratio;
        let gone: Vec<String> = lock(&self.sh.items).values().filter(|i| i.complete && !i.want(ratio)).map(|i| i.meta.hash.clone()).collect();
        gone.iter().for_each(|h| self.remove(h, false));
    }

    /// Ends the engine (the app closes). Unfinished incognito torrents leave nothing behind.
    pub fn shutdown(&self, wait: Duration) {
        if self.sh.closed.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Some(rt) = lock(&self.rt).take() {
            let sh = self.sh.clone();
            for f in lock(&sh.items).keys().filter_map(|h| sh.files.get(h)) {
                f.halt(true);
            }
            rt.block_on(async move {
                // What was just removed gets its time to go; the rest of it follows at the next start.
                let end = Instant::now() + wait;
                while !lock(&sh.leaving).is_empty() && Instant::now() < end {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                if let Ok(e) = tokio::time::timeout(wait, sh.engine.lock()).await {
                    if let Some(s) = &e.normal {
                        let all: Vec<String> = lock(&sh.items).iter().filter(|(_, i)| !i.incognito && !i.complete).map(|(h, _)| h.clone()).collect();
                        all.iter().for_each(|h| note_pieces(&sh, s, h));
                    }
                    for s in [&e.normal, &e.private].into_iter().flatten() {
                        s.cancellation_token().cancel();
                    }
                }
            });
            rt.shutdown_timeout(wait);
        }
        for i in lock(&self.sh.items).values() {
            if i.incognito && !i.complete {
                let f = open_files(&self.sh, i);
                f.end();
                f.trash(i.keep()).run(3);
            }
            save(&self.sh.dir, i);
        }
    }
}

/// People who had the torrent when its magnet link was looked up: asked first when it starts.
static PEERS: Mutex<Vec<(String, Vec<SocketAddr>)>> = Mutex::new(Vec::new());

/// Folder for a new torrent. Files of the same name but another size are not overwritten; files of the same
/// size may be this torrent's own from before and are checked instead of loaded again.
fn root(meta: &Meta, dir: &Path, items: &BTreeMap<String, Item>) -> PathBuf {
    let clash = |root: &Path| {
        items.values().any(|i| if meta.folder { i.root == root } else { i.path() == root.join(&meta.files[0].path) })
            || meta.files.iter().any(|f| !f.pad && std::fs::symlink_metadata(root.join(&f.path)).is_ok_and(|m| !m.is_file() || m.len() != f.len))
    };
    if !meta.folder && !clash(dir) {
        return dir.to_path_buf();
    }
    unique_path(dir, &meta.name, &|p| p.is_file() || clash(p))
}

fn write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension(format!("{}.tmp", path.extension().unwrap_or_default().to_string_lossy()));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

fn save(dir: &Path, i: &Item) {
    if !i.incognito {
        let _ = write(&dir.join(format!("{}.json", i.meta.hash)), i.state().to_string().as_bytes());
    }
}

fn forget(dir: &Path, hash: &str) {
    for ext in ["json", "torrent"] {
        let _ = std::fs::remove_file(dir.join(format!("{hash}.{ext}")));
    }
}

/// The open files of a torrent; the engine and the calls here share them.
fn open_files(sh: &Shared, i: &Item) -> Arc<Files> {
    sh.files.get(&i.meta.hash).unwrap_or_else(|| {
        let f = Files::new(i.root.clone(), sh.dir.join("parts").join(&i.meta.hash), i.meta.files.clone());
        sh.files.set(&i.meta.hash, f.clone());
        f
    })
}

fn id(hash: &str) -> Option<TorrentIdOrHash> {
    hash.parse::<Id20>().ok().map(TorrentIdOrHash::Hash)
}

async fn leave(e: &Engine, hash: &str) {
    for s in [&e.normal, &e.private].into_iter().flatten() {
        if let Some(id) = id(hash).filter(|id| s.get(*id).is_some()) {
            let _ = s.delete(id, false).await;
        }
    }
}

/// The session for normal or incognito torrents, started when it is not running.
async fn session(sh: &Shared, incognito: bool) -> Result<Arc<Session>, String> {
    let mut e = sh.engine.lock().await;
    let slot = if incognito { &mut e.private } else { &mut e.normal };
    if let Some(s) = slot {
        return Ok(s.clone());
    }
    let cfg = lock(&sh.cfg).clone();
    if !incognito {
        // librqbit opens what it had at once: it needs the file lists before that.
        lock(&sh.items).values().filter(|i| !i.incognito).for_each(|i| drop(open_files(sh, i)));
    }
    // The same port every time: the router keeps it open and trackers know it.
    let port_file = sh.dir.join("port");
    let port = std::fs::read_to_string(&port_file).ok().and_then(|p| p.trim().parse::<u16>().ok()).filter(|_| !incognito).unwrap_or(0);
    let options = |port: u16, v4: bool| SessionOptions {
        dht: cfg.dht.then(|| DhtSessionConfig {
            bootstrap_addrs: None,
            port: None,
            persistence: (!incognito).then(|| DhtPersistenceConfig { dump_interval: None, config_filename: Some(sh.dir.join("dht.json")) }),
        }),
        fastresume: !incognito,
        persistence: (!incognito).then(|| SessionPersistenceConfig::Json { folder: Some(sh.dir.join("engine")) }),
        listen: Some(ListenerOptions { listen_addr: (Ipv6Addr::UNSPECIFIED, port).into(), enable_upnp_port_forwarding: cfg.upnp, ipv4_only: v4, ..Default::default() }),
        default_storage_factory: Some(sh.files.clone().boxed()),
        concurrent_init_limit: Some(2),
        connect: Some(ConnectionOptions { peer_opts: Some(PeerConnectionOptions { read_write_timeout: Some(SILENT), ..Default::default() }), ..Default::default() }),
        ratelimits: cfg.limits(),
        // Would announce every torrent to the whole local network.
        disable_local_service_discovery: true,
        ipv4_only: v4,
        client_name_and_version: Some(concat!("Ferrow ", env!("CARGO_PKG_VERSION")).into()),
        ..Default::default()
    };
    let mut last = String::new();
    // The port may be taken, and some systems have no IPv6.
    for (port, v4) in [(port, false), (0, false), (0, true)] {
        match Session::new_with_opts(cfg.dir.clone(), options(port, v4)).await {
            Ok(s) => {
                if let Some(p) = s.announce_port().filter(|_| !incognito) {
                    let _ = std::fs::write(&port_file, p.to_string());
                }
                // Its own list may name a torrent that was removed when it could not write any more.
                let known: HashSet<String> = lock(&sh.items).keys().cloned().collect();
                let old: Vec<_> = s.with_torrents(|all| all.filter(|(_, t)| !known.contains(&t.info_hash().as_string())).map(|(id, _)| id).collect());
                for id in old {
                    let _ = s.delete(TorrentIdOrHash::Id(id), false).await;
                }
                *slot = Some(s.clone());
                return Ok(s);
            }
            Err(e) => last = reason(&e),
        }
    }
    // A damaged state file must not end torrents for good.
    if !incognito {
        let _ = std::fs::remove_dir_all(sh.dir.join("engine"));
        let _ = std::fs::remove_file(sh.dir.join("dht.json"));
    }
    Err(format!("The torrent engine did not start: {last}"))
}

/// The innermost cause, which is the one that means something to the user.
fn reason(e: &anyhow::Error) -> String {
    plain(&e.root_cause().to_string())
}

/// An error of the system in the user's words.
fn plain(e: &str) -> String {
    let e = e.lines().rfind(|l| !l.trim().is_empty()).unwrap_or(e).trim().trim_start_matches(|c: char| c.is_ascii_digit() || c == ':' || c == ' ');
    // 28 = ENOSPC, 112 and 39 = Windows' ERROR_DISK_FULL and ERROR_HANDLE_DISK_FULL; 32 there = a file in use.
    let is = |n: &[u32]| n.iter().any(|n| e.contains(&format!("os error {n})")));
    if is(if cfg!(windows) { &[112, 39] } else { &[28, 69] }) {
        return "The disk is full. Free some space, then try again.".into();
    }
    if cfg!(windows) && is(&[32]) {
        return "another program uses the file".into();
    }
    e.chars().take(160).collect()
}

fn size(n: u64) -> String {
    if n >= 1_000_000_000 { format!("{:.1} GB", n as f64 / 1e9) } else { format!("{} MB", n.div_ceil(1_000_000)) }
}

/// The file list behind a magnet link.
async fn look_up(sh: &Shared, link: &str, name: &str, incognito: bool) -> Result<(Meta, Vec<SocketAddr>), String> {
    let s = session(sh, incognito).await?;
    let r = s.add_torrent(AddTorrent::from_url(link), Some(AddTorrentOptions { list_only: true, ..Default::default() })).await.map_err(|e| reason(&e))?;
    let AddTorrentResponse::ListOnly(r) = r else { return Err("This torrent is already in the list.".into()) };
    let mut meta = Meta::parse(&r.torrent_bytes, Some(name))?;
    // A link can name the files it is about.
    if let Some(only) = r.only_files.filter(|o| !o.is_empty()) {
        meta.files.iter_mut().enumerate().for_each(|(n, f)| f.wanted = !f.pad && only.contains(&n));
    }
    Ok((meta, r.seen_peers))
}

async fn run(sh: Arc<Shared>) {
    let mut idle: Option<Instant> = None;
    let mut slept = false;
    loop {
        if sh.closed.load(Ordering::Relaxed) {
            return;
        }
        let hold = sh.hold.load(Ordering::Relaxed);
        let ratio = lock(&sh.cfg).ratio;
        // What should run: torrents that are shared, and the first few downloads by age.
        let plan: Vec<(String, bool)> = {
            let items = lock(&sh.items);
            let mut all: Vec<&Item> = items.values().collect();
            all.sort_by_key(|i| i.created);
            let mut n = 0;
            all.iter()
                .map(|i| {
                    let mut want = !hold && i.want(ratio);
                    if want && !i.complete {
                        n += 1;
                        want = n <= MAX_ACTIVE;
                    }
                    (i.meta.hash.clone(), want)
                })
                .collect()
        };
        for (hash, want) in &plan {
            drive(&sh, hash, *want, slept).await;
        }
        slept = false;
        let looking = lock(&sh.adds).iter().any(|a| a.meta.is_none() && a.error.is_empty());
        if looking || plan.iter().any(|p| p.1) {
            idle = None;
        } else if idle.get_or_insert_with(Instant::now).elapsed() >= IDLE || hold {
            let e = std::mem::take(&mut *sh.engine.lock().await);
            for s in [e.normal, e.private].into_iter().flatten() {
                s.stop().await;
            }
            idle = None;
            // Nothing to do until somebody calls.
            sh.wake.notified().await;
            continue;
        }
        let before = SystemTime::now();
        let _ = tokio::time::timeout(TICK, sh.wake.notified()).await;
        slept = before.elapsed().is_ok_and(|t| t > SLEPT);
    }
}

fn fail(sh: &Shared, hash: &str, error: String) {
    if let Some(i) = lock(&sh.items).get_mut(hash) {
        i.error = error;
        i.quiet();
        save(&sh.dir, i);
    }
}

/// Brings one torrent closer to what it should do, and copies its numbers.
async fn drive(sh: &Shared, hash: &str, want: bool, slept: bool) {
    let Some(key) = id(hash) else { return };
    let _one = sh.step.lock().await;
    if lock(&sh.leaving).contains(hash) {
        return;
    }
    let Some((incognito, complete, missing, chosen)) = lock(&sh.items).get(hash).map(|i| (i.incognito, i.complete, want && i.complete && i.missing(), i.meta.files.iter().map(|f| f.wanted).collect::<Vec<_>>())) else { return };
    let want = want && !missing;
    if missing && let Some(i) = lock(&sh.items).get_mut(hash) {
        // The user moved or deleted the files: nothing to share, and not a wish to load them again.
        i.seed = Seed::Off;
        save(&sh.dir, i);
    }
    let running = {
        let e = sh.engine.lock().await;
        if incognito { e.private.clone() } else { e.normal.clone() }
    };
    let s = match running {
        Some(s) => s,
        None if want => match session(sh, incognito).await {
            Ok(s) => s,
            Err(e) => return fail(sh, hash, e),
        },
        None => {
            if let Some(i) = lock(&sh.items).get_mut(hash) {
                i.quiet();
            }
            return;
        }
    };
    let Some(h) = s.get(key) else {
        if !want {
            if let Some(i) = lock(&sh.items).get_mut(hash) {
                i.quiet();
            }
            return;
        }
        let peers = {
            let mut p = lock(&PEERS);
            p.iter().position(|(h, _)| h == hash).map(|i| p.remove(i).1)
        };
        let Some((bytes, root)) = lock(&sh.items).get(hash).map(|i| {
            drop(open_files(sh, i));
            (i.meta.bytes.clone(), i.root.to_string_lossy().into_owned())
        }) else {
            return;
        };
        let only = chosen.iter().enumerate().filter(|(_, w)| **w).map(|(n, _)| n).collect();
        let opts = AddTorrentOptions { only_files: Some(only), output_folder: Some(root), overwrite: true, initial_peers: peers, ..Default::default() };
        if let Err(e) = s.add_torrent(AddTorrent::from_bytes(bytes), Some(opts)).await {
            fail(sh, hash, reason(&e));
        }
        return;
    };

    // Another choice of files since the engine got it.
    let want_set: HashSet<usize> = chosen.iter().enumerate().filter(|(_, w)| **w).map(|(n, _)| n).collect();
    if h.only_files().is_some_and(|o| o.iter().copied().collect::<HashSet<_>>() != want_set) {
        if let Some(f) = sh.files.get(hash)
            && let Err(e) = f.want(&chosen)
        {
            return fail(sh, hash, e.to_string());
        }
        let _ = s.update_only_files(&h, &want_set).await;
    }

    let st = h.stats();
    let ready = matches!(st.state, TorrentStatsState::Live | TorrentStatsState::Paused);
    let mut leaves = false;
    let mut stop = false;
    let mut note = false;
    let mut kick = false;
    let files = sh.files.get(hash);
    let (filling, failed) = files.as_ref().map(|f| (f.filling(), f.failed())).unwrap_or_default();
    {
        let mut items = lock(&sh.items);
        let Some(i) = items.get_mut(hash) else { return };
        i.checking = matches!(st.state, TorrentStatsState::Initializing { paused: false }).then_some(st.progress_bytes);
        i.live = matches!(st.state, TorrentStatsState::Live);
        i.filling = filling;
        if !want {
            i.kicks = 0;
        }
        if ready {
            // The engine counts whole pieces, the list whole files.
            let total = i.total();
            i.done = if st.finished { total } else { (st.progress_bytes as u128 * total as u128 / st.total_bytes.max(1) as u128) as u64 };
            if st.file_progress.len() == i.have.len() {
                i.have.clone_from(&st.file_progress);
            }
        }
        match &st.live {
            Some(l) => {
                (i.speed, i.up_speed) = (if st.finished { 0 } else { l.download_speed.as_bytes() }, l.upload_speed.as_bytes());
                (i.peers, i.seen) = (l.snapshot.peer_stats.live, l.snapshot.peer_stats.seen);
                // Counted from zero at every start.
                i.uploaded += st.uploaded_bytes.saturating_sub(if st.uploaded_bytes < i.last_up { 0 } else { i.last_up });
                i.last_up = st.uploaded_bytes;
                let got = l.snapshot.fetched_bytes;
                if st.finished || got > i.got.0 {
                    i.moved();
                    i.got.0 = got;
                } else if want && (slept || i.got.1.elapsed() > (STALL * (1 << i.kicks.min(8))).min(STALL_MAX)) {
                    (i.got, i.kicks) = ((0, Instant::now()), i.kicks + 1);
                    kick = true;
                }
            }
            None => {
                (i.speed, i.up_speed, i.peers, i.last_up) = (0, 0, 0, 0);
                i.got = (0, Instant::now());
            }
        }
        if want && let Some(e) = st.error.as_ref().or(failed.as_ref()) {
            i.error = plain(e);
            i.quiet();
            save(&sh.dir, i);
            leaves = true;
        } else if st.error.is_some() || failed.is_some() || (!want && filling.is_some()) {
            // Stopped while the disk space was made ready, or it failed after the user stopped it.
            leaves = true;
        } else if ready && st.finished && !i.complete {
            (i.complete, i.finished) = (true, now_ms());
            save(&sh.dir, i);
            lock(&sh.finished).push(hash.to_string());
        } else if ready && !st.finished && complete && i.complete {
            // Checked before sharing, and something is missing: leave it finished and do not share it.
            i.seed = Seed::Off;
            save(&sh.dir, i);
            leaves = true;
        } else if i.complete && !want {
            leaves = true;
        } else if !want {
            stop = true;
        } else if i.saved.elapsed() >= SAVE {
            i.saved = Instant::now();
            save(&sh.dir, i);
            note = true;
        }
    }
    if note {
        note_pieces(sh, &s, hash);
    }
    if leaves {
        if let Some(f) = &files {
            f.halt(true);
        }
        let _ = s.delete(key, false).await;
        if let Some(f) = &files {
            f.end();
        }
        // The next start reads the choice of files again.
        sh.files.remove(hash);
        if let Some(i) = lock(&sh.items).get_mut(hash) {
            i.quiet();
        }
    } else if stop && matches!(st.state, TorrentStatsState::Live | TorrentStatsState::Initializing { paused: false }) {
        let _ = s.pause(&h).await;
        note_pieces(sh, &s, hash);
        if let Some(f) = sh.files.get(hash) {
            f.close();
        }
    } else if want && matches!(st.state, TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true }) {
        // By its state, not `is_paused()`: a torrent resumed while it is being checked forgets that it was.
        let _ = s.unpause(&h).await;
    } else if kick {
        // Asks trackers and the network for peers again and connects to all of them now.
        let _ = s.pause(&h).await;
        let _ = s.unpause(&h).await;
    }
}

/// Writes down which pieces are here. The engine does it every 16 MB only, and a killed browser would load
/// those again. In place, because the engine keeps the file open; bits only ever get set, so any mix of old
/// and new is right.
fn note_pieces(sh: &Shared, s: &Arc<Session>, hash: &str) {
    use std::io::Write as _;
    let Some(key) = id(hash) else { return };
    let Ok((have, _)) = librqbit::Api::new(s.clone(), None).api_dump_haves(key) else { return };
    let path = sh.dir.join("engine").join(format!("{hash}.bitv"));
    if std::fs::metadata(&path).is_ok_and(|m| m.len() == have.as_raw_slice().len() as u64)
        && let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&path)
    {
        let _ = f.write_all(have.as_raw_slice());
    }
}
