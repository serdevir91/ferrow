//! Ferrow's own download engine for the desktop app (platform-neutral, std threads + `ureq`).
//!
//! Same design as the Android engine (`Downloads.kt`): every download is `<final name>.part` in the
//! download folder plus a JSON state file in the app data folder (`<state dir>/<id>.json`). The
//! state holds the URL, the validators (ETag, Last-Modified), the total length and the offset of
//! every segment. Offsets are written only after the bytes before them are flushed to disk
//! (positions captured, `.part` synced, then the state written by tmp + fsync + rename), so a
//! download continues by HTTP `Range` + `If-Range` after a pause, a network loss, a killed process
//! or a reboot. A `206` whose `Content-Range` does not match, a `200` to a range request or a
//! `416` means the file changed: the download starts again from byte 0.
//!
//! Servers with range support and files of 2 MB or more are split into up to
//! [`MAX_CONNECTIONS`] parallel segments written with positioned writes. Network errors, `408`,
//! `429` and `5xx` are retried with backoff (`Retry-After` honoured, capped at 30 s). A connection
//! that goes silent for 10 s or drops to a crawl is replaced at the same byte. A planned download
//! fails for the network only after 30 minutes without any byte (busy server: 5 minutes). A finished
//! `.part` is renamed atomically to a unique final name.
//!
//! Cookies of incognito downloads stay in memory only: they are never written to the state file.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use crate::names::{sanitize, unique_path};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Highest "connections per download" setting.
pub const MAX_CONNECTIONS: u8 = 8;
/// Downloads running at the same time; the rest wait in the queue.
const MAX_FILES: usize = 3;
/// Files below this size use one connection.
const SPLIT_MIN: u64 = 2 << 20;
const BUF: usize = 64 * 1024;
/// Attempts per request before a download fails (the counter resets when bytes arrive).
const MAX_TRIES: u32 = 6;
const MAX_WAIT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: u32 = 8;
/// A connection that sends nothing for this long is replaced; the new one continues at the same byte.
const STALL: Duration = Duration::from_secs(10);
/// The same while it is unknown whether the server has ranges, and for one without them, where a new
/// connection means starting from byte 0.
const STALL_NO_RANGES: Duration = Duration::from_secs(30);
/// A planned download fails for a lost network or a busy server only after this long without any byte.
const LOST_LIMIT: Duration = Duration::from_secs(30 * 60);
const BUSY_LIMIT: Duration = Duration::from_secs(5 * 60);
/// Longest wait before the next try while the network is gone.
const LOST_WAIT: Duration = Duration::from_secs(10);
/// Restarts from byte 0 in one run before the download fails ("the file keeps changing").
const MAX_RESTARTS: u32 = 3;
const DEFAULT_UA: &str = "Mozilla/5.0 (compatible; Ferrow)";

// ------------------------------------------------------------------ public types

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Queued,
    Running,
    Paused,
    Done,
    Failed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Paused => "paused",
            Status::Done => "done",
            Status::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Status {
        match s {
            "running" => Status::Running,
            "paused" => Status::Paused,
            "done" => Status::Done,
            "failed" => Status::Failed,
            _ => Status::Queued,
        }
    }

    fn active(self) -> bool {
        matches!(self, Status::Queued | Status::Running | Status::Paused)
    }
}

/// Engine settings. A new folder or connection count applies to downloads added afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub dir: PathBuf,
    /// 1, 2, 4 or 8 (anything else is clamped to 1..=8).
    pub connections: u8,
}

/// A download to add. `cookie` is a ready `Cookie:` header value (see [`cookie_header`]).
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub url: String,
    pub cookie: String,
    pub referer: String,
    pub user_agent: String,
    /// File name the browser suggested; used when the server sends no Content-Disposition.
    pub name_hint: String,
    pub mime: String,
    /// From an incognito tab: the cookie is never written to disk.
    pub incognito: bool,
}

/// Snapshot of one download for the UI.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: u64,
    pub name: String,
    pub url: String,
    pub status: Status,
    pub done: u64,
    /// -1 = unknown.
    pub total: i64,
    /// Bytes per second (smoothed).
    pub speed: u64,
    /// Seconds left, -1 = unknown.
    pub eta: i64,
    pub error: String,
    /// Final path (the `.part` is this plus ".part" until the download is done).
    pub path: PathBuf,
    pub created: u64,
    pub finished: u64,
    pub sha256: String,
    pub incognito: bool,
    pub connections: usize,
    /// Server supports ranges: pause/restart keeps the bytes.
    pub resumable: bool,
    /// Finished file still on disk.
    pub exists: bool,
    /// Running, but nothing arrives at the moment: the engine is getting a new connection.
    pub waiting: bool,
}

impl Item {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id.to_string(), "name": self.name, "url": self.url, "host": host_of(&self.url),
            "status": self.status.as_str(), "done": self.done, "total": self.total, "speed": self.speed,
            "eta": self.eta, "error": self.error, "path": self.path.to_string_lossy(), "created": self.created,
            "finished": self.finished, "sha256": self.sha256, "incognito": self.incognito,
            "connections": self.connections, "resumable": self.resumable, "exists": self.exists, "waiting": self.waiting,
        })
    }
}

// ------------------------------------------------------------------ state

/// One byte range of the file. `end` is inclusive, -1 = length unknown (read to the end).
struct Seg {
    start: u64,
    end: AtomicI64,
    pos: AtomicU64,
}

impl Seg {
    fn new(start: u64, end: i64, pos: u64) -> Arc<Seg> {
        Arc::new(Seg { start, end: AtomicI64::new(end), pos: AtomicU64::new(pos) })
    }
    fn end(&self) -> i64 {
        self.end.load(Ordering::Acquire)
    }
    fn pos(&self) -> u64 {
        self.pos.load(Ordering::Acquire)
    }
    fn done(&self) -> bool {
        let e = self.end();
        e >= 0 && self.pos() as i64 > e
    }
    fn triple(&self) -> (u64, i64, u64) {
        (self.start, self.end(), self.pos())
    }
}

/// Everything about a download that goes into the state file (plus the in-memory cookie).
#[derive(Clone, Debug, PartialEq)]
pub struct Meta {
    pub id: u64,
    pub url: String,
    pub cookie: String,
    pub incognito: bool,
    pub referer: String,
    pub ua: String,
    pub name: String,
    pub mime: String,
    pub dir: PathBuf,
    /// Final path; empty until the first response chose the name.
    pub path: PathBuf,
    pub total: i64,
    pub etag: String,
    pub last_mod: String,
    pub ranges: bool,
    pub planned: bool,
    pub status: Status,
    pub error: String,
    pub created: u64,
    pub finished: u64,
    pub sha256: String,
}

/// State file JSON. `segs` = (start, end, pos) known to be on disk.
pub fn state_json(m: &Meta, segs: &[(u64, i64, u64)]) -> Value {
    json!({
        "v": 1, "id": m.id, "url": m.url, "cookie": if m.incognito { "" } else { m.cookie.as_str() },
        "incognito": m.incognito, "referer": m.referer, "ua": m.ua, "name": m.name, "mime": m.mime,
        "dir": m.dir.to_string_lossy(), "path": m.path.to_string_lossy(), "total": m.total, "etag": m.etag,
        "lastMod": m.last_mod, "ranges": m.ranges, "planned": m.planned, "status": m.status.as_str(),
        "error": m.error, "created": m.created, "finished": m.finished, "sha256": m.sha256,
        "segs": segs.iter().map(|&(s, e, p)| json!([s, e, p])).collect::<Vec<_>>(),
    })
}

/// Inverse of [`state_json`]; `None` for a broken file.
pub fn parse_state(v: &Value) -> Option<(Meta, Vec<(u64, i64, u64)>)> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let u = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let m = Meta {
        id: v.get("id")?.as_u64()?,
        url: v.get("url")?.as_str()?.to_string(),
        cookie: s("cookie"),
        incognito: b("incognito"),
        referer: s("referer"),
        ua: s("ua"),
        name: s("name"),
        mime: s("mime"),
        dir: PathBuf::from(s("dir")),
        path: PathBuf::from(s("path")),
        total: v.get("total").and_then(Value::as_i64).unwrap_or(-1),
        etag: s("etag"),
        last_mod: s("lastMod"),
        ranges: b("ranges"),
        planned: b("planned"),
        status: Status::parse(&s("status")),
        error: s("error"),
        created: u("created"),
        finished: u("finished"),
        sha256: s("sha256"),
    };
    let mut segs = Vec::new();
    for t in v.get("segs").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        let a = t.as_array()?;
        segs.push((a.first()?.as_u64()?, a.get(1)?.as_i64()?, a.get(2)?.as_u64()?));
    }
    Some((m, segs))
}

struct Entry {
    meta: Mutex<Meta>,
    segs: Mutex<Vec<Arc<Seg>>>,
    /// Why the worker must stop (STOP_*), 0 = keep going.
    stop: AtomicU8,
    /// Resume was asked while the worker was still stopping after a pause.
    requeue: AtomicBool,
    /// The open `.part` while a worker runs (for checkpoints).
    file: Mutex<Option<Arc<File>>>,
    speed: AtomicU64,
    last: Mutex<(u64, Instant)>,
    /// When the last byte arrived on any connection (or the worker started).
    heard: Mutex<Instant>,
    save_lock: Mutex<()>,
    /// Removed from the list: no state file may be written any more.
    gone: AtomicBool,
}

const STOP_PAUSE: u8 = 1;
const STOP_SYSTEM: u8 = 2;
const STOP_CANCEL: u8 = 3;

impl Entry {
    fn new(m: Meta, segs: Vec<(u64, i64, u64)>) -> Arc<Entry> {
        Arc::new(Entry {
            meta: Mutex::new(m),
            segs: Mutex::new(segs.into_iter().map(|(s, e, p)| Seg::new(s, e, p)).collect()),
            stop: AtomicU8::new(0),
            requeue: AtomicBool::new(false),
            file: Mutex::new(None),
            speed: AtomicU64::new(0),
            last: Mutex::new((0, Instant::now())),
            heard: Mutex::new(Instant::now()),
            save_lock: Mutex::new(()),
            gone: AtomicBool::new(false),
        })
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) != 0
    }
    /// How long no connection has received anything.
    fn silence(&self) -> Duration {
        self.heard.lock().unwrap().elapsed()
    }
    fn positions(&self) -> Vec<(u64, i64, u64)> {
        self.segs.lock().unwrap().iter().map(|s| s.triple()).collect()
    }
    fn done_bytes(&self) -> u64 {
        let m = self.meta.lock().unwrap();
        if m.status == Status::Done {
            return m.total.max(0) as u64;
        }
        drop(m);
        self.segs.lock().unwrap().iter().map(|s| s.pos().saturating_sub(s.start)).sum()
    }
    fn item(&self) -> Item {
        let done = self.done_bytes();
        let m = self.meta.lock().unwrap().clone();
        let speed = if m.status == Status::Running { self.speed.load(Ordering::Relaxed) } else { 0 };
        let eta = if speed > 0 && m.total > 0 { (m.total - done as i64).max(0) / speed as i64 } else { -1 };
        let connections = self.segs.lock().unwrap().iter().filter(|s| !s.done()).count();
        Item {
            id: m.id,
            exists: m.status == Status::Done && m.path.is_file(),
            name: m.name,
            url: m.url,
            status: m.status,
            done,
            total: m.total,
            speed,
            eta,
            error: m.error,
            path: m.path,
            created: m.created,
            finished: m.finished,
            sha256: m.sha256,
            incognito: m.incognito,
            connections,
            resumable: m.ranges,
            waiting: m.status == Status::Running && done > 0 && self.silence() > Duration::from_secs(4),
        }
    }
}

// ------------------------------------------------------------------ manager

struct Inner {
    state_dir: PathBuf,
    items: Mutex<HashMap<u64, Arc<Entry>>>,
    cfg: Mutex<Config>,
    agent: ureq::Agent,
    workers: Mutex<HashSet<u64>>,
    /// Held while a final name is chosen and reserved (no two downloads pick the same name).
    names: Mutex<()>,
}

/// The download queue. Cheap to clone; all methods are thread-safe and return at once.
#[derive(Clone)]
pub struct Manager {
    inner: Arc<Inner>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn new_id() -> u64 {
    static N: AtomicU64 = AtomicU64::new(0);
    (now_ms() << 8) | (N.fetch_add(1, Ordering::Relaxed) & 0xff)
}

impl Manager {
    /// Loads the state files in `state_dir`. Downloads that were running continue after
    /// [`Manager::resume_all`].
    pub fn new(state_dir: &Path, cfg: Config) -> Manager {
        let _ = std::fs::create_dir_all(state_dir);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .accept_encoding(ureq::config::AutoHeaderValue::None)
            .user_agent(ureq::config::AutoHeaderValue::None)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(30)))
            .build()
            .into();
        let mut items = HashMap::new();
        if let Ok(rd) = std::fs::read_dir(state_dir) {
            for f in rd.flatten() {
                let p = f.path();
                if p.extension().is_some_and(|e| e == "json") {
                    let parsed = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| parse_state(&v));
                    match parsed {
                        Some((mut m, segs)) => {
                            if m.status == Status::Running {
                                m.status = Status::Queued;
                            }
                            items.insert(m.id, Entry::new(m, segs));
                        }
                        None => {
                            let _ = std::fs::remove_file(&p);
                        }
                    }
                }
            }
        }
        let inner = Arc::new(Inner {
            state_dir: state_dir.to_path_buf(),
            items: Mutex::new(items),
            cfg: Mutex::new(Config { connections: cfg.connections.clamp(1, MAX_CONNECTIONS), ..cfg }),
            agent,
            workers: Mutex::new(HashSet::new()),
            names: Mutex::new(()),
        });
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new().name("dl-tick".into()).spawn(move || ticker(weak)).ok();
        Manager { inner }
    }

    pub fn config(&self) -> Config {
        self.inner.cfg.lock().unwrap().clone()
    }

    pub fn set_config(&self, cfg: Config) {
        *self.inner.cfg.lock().unwrap() = Config { connections: cfg.connections.clamp(1, MAX_CONNECTIONS), ..cfg };
    }

    /// Starts every queued download (call once at app start).
    pub fn resume_all(&self) {
        pump(&self.inner);
    }

    /// Adds a download (or continues the same unfinished URL). Only http and https.
    pub fn add(&self, r: Request) -> Result<u64, String> {
        if !(r.url.starts_with("http://") || r.url.starts_with("https://")) {
            return Err("Only http and https links can be downloaded".into());
        }
        let existing = {
            let items = self.inner.items.lock().unwrap();
            items.values().find(|e| { let m = e.meta.lock().unwrap(); m.url == r.url && m.status.active() }).cloned()
        };
        if let Some(e) = existing {
            let id = {
                let mut m = e.meta.lock().unwrap();
                // Fresh cookie, but never an incognito tab's into a normal download's state file.
                if !r.cookie.is_empty() && m.incognito == r.incognito {
                    m.cookie = r.cookie.clone();
                }
                m.id
            };
            self.resume(id);
            return Ok(id);
        }
        let dir = self.inner.cfg.lock().unwrap().dir.clone();
        let m = Meta {
            id: new_id(),
            name: choose_name(None, &r.url, &r.name_hint, &r.mime),
            url: r.url,
            cookie: r.cookie,
            incognito: r.incognito,
            referer: r.referer,
            ua: r.user_agent,
            mime: r.mime,
            dir,
            path: PathBuf::new(),
            total: -1,
            etag: String::new(),
            last_mod: String::new(),
            ranges: false,
            planned: false,
            status: Status::Queued,
            error: String::new(),
            created: now_ms(),
            finished: 0,
            sha256: String::new(),
        };
        let id = m.id;
        let e = Entry::new(m, Vec::new());
        save(&self.inner, &e, None);
        self.inner.items.lock().unwrap().insert(id, e);
        pump(&self.inner);
        Ok(id)
    }

    fn get(&self, id: u64) -> Option<Arc<Entry>> {
        self.inner.items.lock().unwrap().get(&id).cloned()
    }

    fn running(&self, id: u64) -> bool {
        self.inner.workers.lock().unwrap().contains(&id)
    }

    pub fn pause(&self, id: u64) {
        let Some(e) = self.get(id) else { return };
        e.requeue.store(false, Ordering::Release);
        if self.running(id) {
            let _ = e.stop.compare_exchange(0, STOP_PAUSE, Ordering::AcqRel, Ordering::Acquire);
        } else {
            let mut m = e.meta.lock().unwrap();
            if m.status == Status::Queued {
                m.status = Status::Paused;
                drop(m);
                save(&self.inner, &e, None);
            }
        }
    }

    /// Continues a paused or failed download (also "retry").
    pub fn resume(&self, id: u64) {
        let Some(e) = self.get(id) else { return };
        if self.running(id) {
            if e.stop.load(Ordering::Acquire) == STOP_PAUSE {
                e.requeue.store(true, Ordering::Release);
            }
            return;
        }
        {
            let mut m = e.meta.lock().unwrap();
            if !matches!(m.status, Status::Paused | Status::Failed | Status::Queued) {
                return;
            }
            m.status = Status::Queued;
            m.error.clear();
        }
        save(&self.inner, &e, None);
        pump(&self.inner);
    }

    pub fn retry(&self, id: u64) {
        self.resume(id)
    }

    /// Stops the download and deletes the partial file and its state.
    pub fn cancel(&self, id: u64) {
        let Some(e) = self.get(id) else { return };
        if self.running(id) {
            e.stop.store(STOP_CANCEL, Ordering::Release);
        } else if e.meta.lock().unwrap().status != Status::Done {
            forget(&self.inner, &e, true);
        }
    }

    /// Removes a download from the list; `delete_file` also deletes a finished file. When that fails it stays
    /// in the list.
    pub fn remove(&self, id: u64, delete_file: bool) -> Result<(), String> {
        let Some(e) = self.get(id) else { return Ok(()) };
        if self.running(id) {
            e.stop.store(STOP_CANCEL, Ordering::Release);
            return Ok(());
        }
        let m = e.meta.lock().unwrap().clone();
        if delete_file && m.status == Status::Done && !m.path.as_os_str().is_empty() {
            // Windows refuses while a program (often the virus scanner) still reads the file.
            let mut tries = 0;
            while let Err(err) = std::fs::remove_file(&m.path) {
                tries += 1;
                if err.kind() == std::io::ErrorKind::NotFound {
                    break;
                }
                if tries == 4 {
                    let busy = cfg!(windows) && err.raw_os_error() == Some(32);
                    return Err(format!("Cannot delete {}: {}.", m.path.display(), if busy { "another program uses it".to_string() } else { err.to_string() }));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        forget(&self.inner, &e, m.status != Status::Done);
        Ok(())
    }

    /// Removes finished downloads from the list (the files stay).
    pub fn clear_finished(&self) {
        let done: Vec<Arc<Entry>> =
            self.inner.items.lock().unwrap().values().filter(|e| e.meta.lock().unwrap().status == Status::Done).cloned().collect();
        for e in done {
            forget(&self.inner, &e, false);
        }
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Item> {
        let entries: Vec<Arc<Entry>> = self.inner.items.lock().unwrap().values().cloned().collect();
        let mut v: Vec<Item> = entries.iter().map(|e| e.item()).collect();
        v.sort_by(|a, b| b.created.cmp(&a.created).then(b.id.cmp(&a.id)));
        v
    }

    pub fn item(&self, id: u64) -> Option<Item> {
        self.get(id).map(|e| e.item())
    }

    /// Downloads queued or running.
    pub fn active_count(&self) -> usize {
        self.inner.items.lock().unwrap().values().filter(|e| matches!(e.meta.lock().unwrap().status, Status::Queued | Status::Running)).count()
    }

    /// Computes the SHA-256 of a finished file in the background; it appears in [`Item::sha256`].
    pub fn hash(&self, id: u64) {
        let Some(e) = self.get(id) else { return };
        let inner = self.inner.clone();
        std::thread::spawn(move || {
            let path = {
                let m = e.meta.lock().unwrap();
                if m.status != Status::Done || !m.sha256.is_empty() {
                    return;
                }
                m.path.clone()
            };
            if let Ok(h) = sha256_file(&path) {
                e.meta.lock().unwrap().sha256 = h;
                save(&inner, &e, None);
            }
        });
    }

    /// Stops all workers so they continue at the next start; waits up to `wait`.
    pub fn shutdown(&self, wait: Duration) {
        let ids: Vec<u64> = self.inner.workers.lock().unwrap().iter().copied().collect();
        for id in ids {
            if let Some(e) = self.get(id) {
                let _ = e.stop.compare_exchange(0, STOP_SYSTEM, Ordering::AcqRel, Ordering::Acquire);
            }
        }
        let t = Instant::now();
        while !self.inner.workers.lock().unwrap().is_empty() && t.elapsed() < wait {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Blocks until download `id` is done, failed, paused or gone (for tools and tests).
    pub fn wait(&self, id: u64) -> Option<Item> {
        loop {
            let it = self.item(id)?;
            if matches!(it.status, Status::Done | Status::Failed | Status::Paused) && !self.running(id) {
                return Some(it);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn state_path(inner: &Inner, id: u64) -> PathBuf {
    inner.state_dir.join(format!("{id}.json"))
}

pub fn part_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Writes the state file atomically. `positions` = segment offsets known to be on disk
/// (`None` = the current ones, for states without a running worker).
fn save(inner: &Inner, e: &Entry, positions: Option<Vec<(u64, i64, u64)>>) {
    let _g = e.save_lock.lock().unwrap();
    if e.gone.load(Ordering::Acquire) {
        return;
    }
    let segs = positions.unwrap_or_else(|| e.positions());
    let m = e.meta.lock().unwrap().clone();
    let body = state_json(&m, &segs).to_string();
    let path = state_path(inner, m.id);
    let tmp = path.with_extension("json.tmp");
    let ok = (|| -> std::io::Result<()> {
        let mut o = OpenOptions::new();
        o.write(true).create(true).truncate(true);
        // Holds the site's cookies until the download is done: for this user only.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(&tmp)?;
        std::io::Write::write_all(&mut f, body.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &path)
    })();
    if ok.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Positions first, then flush the `.part`, then write those positions.
fn checkpoint(inner: &Inner, e: &Entry) {
    let Some(f) = e.file.lock().unwrap().clone() else { return };
    let positions = e.positions();
    if f.sync_data().is_err() {
        return;
    }
    save(inner, e, Some(positions));
}

fn forget(inner: &Inner, e: &Entry, delete_part: bool) {
    let m = e.meta.lock().unwrap().clone();
    inner.items.lock().unwrap().remove(&m.id);
    {
        // Under the save lock: a checkpoint running right now cannot write the state back.
        let _g = e.save_lock.lock().unwrap();
        e.gone.store(true, Ordering::Release);
        let _ = std::fs::remove_file(state_path(inner, m.id));
    }
    if delete_part && !m.path.as_os_str().is_empty() {
        let _ = std::fs::remove_file(part_path(&m.path));
    }
}

fn ticker(weak: Weak<Inner>) {
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        let Some(inner) = weak.upgrade() else { return };
        let ids: Vec<u64> = inner.workers.lock().unwrap().iter().copied().collect();
        for id in ids {
            let Some(e) = inner.items.lock().unwrap().get(&id).cloned() else { continue };
            // Speed: smoothed bytes per second.
            let b = e.done_bytes();
            let mut last = e.last.lock().unwrap();
            let dt = last.1.elapsed().as_millis().max(1) as u64;
            let inst = b.saturating_sub(last.0) * 1000 / dt;
            let old = e.speed.load(Ordering::Relaxed);
            e.speed.store(if old == 0 { inst } else { (old * 6 + inst * 4) / 10 }, Ordering::Relaxed);
            *last = (b, Instant::now());
            drop(last);
            checkpoint(&inner, &e);
        }
    }
}

/// Starts workers for queued downloads, oldest first, up to [`MAX_FILES`].
fn pump(inner: &Arc<Inner>) {
    let mut queued: Vec<Arc<Entry>> =
        inner.items.lock().unwrap().values().filter(|e| e.meta.lock().unwrap().status == Status::Queued).cloned().collect();
    queued.sort_by_key(|e| e.meta.lock().unwrap().created);
    let mut workers = inner.workers.lock().unwrap();
    for e in queued {
        if workers.len() >= MAX_FILES {
            break;
        }
        let id = e.meta.lock().unwrap().id;
        if workers.contains(&id) {
            continue;
        }
        workers.insert(id);
        e.stop.store(0, Ordering::Release);
        e.requeue.store(false, Ordering::Release);
        e.speed.store(0, Ordering::Relaxed);
        *e.last.lock().unwrap() = (e.done_bytes(), Instant::now());
        *e.heard.lock().unwrap() = Instant::now();
        e.meta.lock().unwrap().status = Status::Running;
        let inner2 = inner.clone();
        let spawned = std::thread::Builder::new().name(format!("dl-{id}")).spawn(move || run(inner2, e));
        if spawned.is_err() {
            workers.remove(&id);
        }
    }
}

// ------------------------------------------------------------------ worker

fn run(inner: Arc<Inner>, e: Arc<Entry>) {
    let res = download(&inner, &e);
    let reason = e.stop.load(Ordering::Acquire);
    let id = e.meta.lock().unwrap().id;
    if reason == STOP_CANCEL {
        forget(&inner, &e, true);
    } else if res.is_ok() {
        match finish(&inner, &e) {
            Ok(()) => {}
            Err(err) => fail(&inner, &e, err),
        }
    } else {
        let err = res.err().unwrap_or_default();
        let status = match reason {
            0 => None,
            STOP_PAUSE if e.requeue.load(Ordering::Acquire) => Some(Status::Queued),
            STOP_PAUSE => Some(Status::Paused),
            _ => Some(Status::Queued),
        };
        match status {
            Some(s) => {
                e.meta.lock().unwrap().status = s;
                save(&inner, &e, None);
            }
            None => fail(&inner, &e, err),
        }
    }
    inner.workers.lock().unwrap().remove(&id);
    pump(&inner);
}

fn fail(inner: &Inner, e: &Entry, err: String) {
    {
        let mut m = e.meta.lock().unwrap();
        m.status = Status::Failed;
        m.error = err;
    }
    save(inner, e, None);
}

/// `.part` to the final name (a new unique one if that name was taken meanwhile).
fn finish(inner: &Inner, e: &Entry) -> Result<(), String> {
    let _g = inner.names.lock().unwrap();
    let mut m = e.meta.lock().unwrap();
    let part = part_path(&m.path);
    let mut target = m.path.clone();
    if target.exists() {
        let dir = target.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "download".into());
        target = unique_path(&dir, &name, &|p: &Path| p.exists());
    }
    std::fs::rename(&part, &target).map_err(|x| format!("Cannot save the file: {x}"))?;
    mark_from_web(&target, (!m.incognito).then_some(m.url.as_str()));
    m.name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    m.path = target;
    m.status = Status::Done;
    m.finished = now_ms();
    m.cookie.clear();
    m.error.clear();
    drop(m);
    e.speed.store(0, Ordering::Relaxed);
    save(inner, e, None);
    Ok(())
}

/// Network round outcome shared by the segment threads.
struct Round {
    state: AtomicU8,
    error: Mutex<String>,
}
const R_OK: u8 = 0;
const R_RESTART: u8 = 1;
const R_FALLBACK: u8 = 2;
const R_FATAL: u8 = 3;

impl Round {
    fn ok(&self) -> bool {
        self.state.load(Ordering::Acquire) == R_OK
    }
    fn signal(&self, s: u8, err: &str) {
        if self.state.compare_exchange(R_OK, s, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            *self.error.lock().unwrap() = err.to_string();
        }
    }
}

enum Step {
    Restart,
    Fallback,
    Fatal(String),
    /// The server is busy: retry after the given wait (None = backoff).
    Busy(String, Option<Duration>),
    /// The connection failed, went silent or slowed to a crawl: get a new one.
    Lost(String),
}

type Resp = ureq::http::Response<ureq::Body>;

fn download(inner: &Inner, e: &Entry) -> Result<(), String> {
    let mut restarts = 0u32;
    let mut fallback = false;
    // Start again from byte 0 when a server without ranges cannot continue, or when the .part
    // is gone or shorter than the saved offsets (deleted or truncated outside Ferrow).
    {
        let (planned, ranges, path) = {
            let m = e.meta.lock().unwrap();
            (m.planned, m.ranges, m.path.clone())
        };
        let positions = e.positions();
        let progressed = positions.iter().any(|&(s, _, p)| p > s);
        let needed = positions.iter().filter(|&&(s, _, p)| p > s).map(|&(_, _, p)| p).max().unwrap_or(0);
        let len = std::fs::metadata(part_path(&path)).map(|m| m.len()).ok();
        let broken = planned && progressed && len.is_none_or(|l| l < needed);
        if planned && progressed && (!ranges || broken) {
            reset(inner, e);
        }
    }
    let result = (|| loop {
        if e.stopped() {
            return Err("stopped".to_string());
        }
        let mut first = None;
        if !e.meta.lock().unwrap().planned {
            first = Some(probe(inner, e)?);
            // With several parts the first one gets its own connection too: this one was opened with the
            // long silence limit, and a stall on it would hold the download up.
            if e.segs.lock().unwrap().len() > 1 {
                first = None;
            }
        }
        let path = e.meta.lock().unwrap().path.clone();
        let open = e.file.lock().unwrap().clone(); // not in the match: its guard would live through it
        let file = match open {
            Some(f) => f,
            None => {
                let f = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(part_path(&path))
                    .map_err(|x| format!("Cannot write to {}: {x}", path.parent().unwrap_or(&path).display()))?;
                let f = Arc::new(f);
                *e.file.lock().unwrap() = Some(f.clone());
                f
            }
        };
        let pending: Vec<Arc<Seg>> = e.segs.lock().unwrap().iter().filter(|s| !s.done()).cloned().collect();
        if pending.is_empty() {
            let total = e.meta.lock().unwrap().total;
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            if total >= 0 && len < total as u64 {
                return Err("Incomplete file".to_string());
            }
            if total < 0 {
                e.meta.lock().unwrap().total = len as i64;
            }
            return Ok(());
        }
        let round = Round { state: AtomicU8::new(R_OK), error: Mutex::new(String::new()) };
        run_round(inner, e, &file, &pending, first, fallback, &round);
        if e.stopped() {
            return Err("stopped".to_string());
        }
        match round.state.load(Ordering::Acquire) {
            R_RESTART => {
                restarts += 1;
                if restarts > MAX_RESTARTS {
                    return Err("The file changed on the server".to_string());
                }
                reset(inner, e);
            }
            R_FALLBACK => fallback = true,
            R_FATAL => return Err(round.error.lock().unwrap().clone()),
            _ => {}
        }
    })();
    checkpoint(inner, e);
    *e.file.lock().unwrap() = None;
    result
}

/// Forget all progress: the next round probes again and writes from byte 0.
fn reset(inner: &Inner, e: &Entry) {
    e.segs.lock().unwrap().clear();
    let path = {
        let mut m = e.meta.lock().unwrap();
        m.planned = false;
        m.total = -1;
        m.path.clone()
    };
    let f = e.file.lock().unwrap().clone();
    match f {
        Some(f) => {
            let _ = f.set_len(0);
        }
        None if !path.as_os_str().is_empty() => {
            if let Ok(f) = OpenOptions::new().write(true).open(part_path(&path)) {
                let _ = f.set_len(0);
            }
        }
        None => {}
    }
    save(inner, e, None);
}

fn header(r: &Resp, name: &str) -> Option<String> {
    let v = r.headers().get(name)?;
    let b = v.as_bytes();
    Some(match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(), // Latin-1
    })
}

fn is_retryable(code: u16) -> bool {
    code == 408 || code == 429 || code >= 500
}

/// scheme://host[:port] of an http(s) URL.
fn origin_of(url: &str) -> Option<String> {
    let u = url.strip_prefix("https://").map(|r| ("https://", r)).or_else(|| url.strip_prefix("http://").map(|r| ("http://", r)))?;
    let auth = u.1.split(['/', '?', '#']).next()?;
    let auth = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
    (!auth.is_empty()).then(|| format!("{}{}", u.0, auth.to_ascii_lowercase()))
}

/// Referer by the browsers' default policy (strict-origin-when-cross-origin): the full address on
/// the same origin, only the origin elsewhere, nothing from https to http.
fn referer_for(referer: &str, url: &str) -> Option<String> {
    let (from, to) = (origin_of(referer)?, origin_of(url)?);
    if from == to {
        return Some(referer.split('#').next().unwrap_or_default().to_string());
    }
    (!(from.starts_with("https://") && to.starts_with("http://"))).then(|| format!("{from}/"))
}

/// GET [`Meta::url`] with up to 8 redirects followed by hand (the cookie goes to the first host only).
/// `stall` = how long the server may stay silent, before the answer and inside the body.
fn request(inner: &Inner, e: &Entry, range: Option<&str>, if_range: Option<&str>, stall: Duration) -> Result<Resp, Step> {
    let (url, referer) = {
        let m = e.meta.lock().unwrap();
        (m.url.clone(), m.referer.clone())
    };
    get(inner, e, url, &referer, range, if_range, stall)
}

/// [`request`] for any address; the cookie is the one of [`Meta::url`], so `url0` must be on its origin.
fn get(inner: &Inner, e: &Entry, url0: String, referer: &str, range: Option<&str>, if_range: Option<&str>, stall: Duration) -> Result<Resp, Step> {
    let (ua, cookie) = {
        let m = e.meta.lock().unwrap();
        (m.ua.clone(), m.cookie.clone())
    };
    let first_host = host_of(&url0).to_string();
    let first_https = url0.starts_with("https://");
    let mut url = url0;
    for _ in 0..=MAX_REDIRECTS {
        if e.stopped() {
            return Err(Step::Fatal("stopped".into()));
        }
        let mut rb = inner
            .agent
            .get(&url)
            .config()
            .timeout_per_read(Some(stall))
            .build()
            .header("Accept-Encoding", "identity")
            .header("User-Agent", if ua.is_empty() { DEFAULT_UA } else { ua.as_str() });
        // Never to another host, and never in clear text after an https start.
        if !cookie.is_empty() && host_of(&url) == first_host && (!first_https || url.starts_with("https://")) {
            rb = rb.header("Cookie", &cookie);
        }
        if let Some(r) = referer_for(referer, &url) {
            rb = rb.header("Referer", r);
        }
        if let Some(r) = range {
            rb = rb.header("Range", r);
        }
        if let Some(v) = if_range {
            rb = rb.header("If-Range", v);
        }
        let resp = rb.call().map_err(|x| Step::Lost(net_error(&x)))?;
        let code = resp.status().as_u16();
        if (300..400).contains(&code) && code != 304 {
            let Some(loc) = header(&resp, "Location") else { return Ok(resp) };
            url = join_url(&url, loc.trim()).ok_or_else(|| Step::Fatal("Bad redirect".into()))?;
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(Step::Fatal("Bad redirect".into()));
            }
            continue;
        }
        return Ok(resp);
    }
    Err(Step::Fatal("Too many redirects".into()))
}

/// Does the file name belong to something that is not a web page? Endings of scripts tell nothing.
fn names_a_file(name: &str) -> bool {
    const PAGES: &[&str] = &["html", "htm", "xhtml", "xht", "shtml", "mht", "mhtml", "php", "asp", "aspx", "jsp", "jspx", "do", "cgi", "pl", "cfm"];
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && (1..=8).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric()) && !PAGES.contains(&ext.to_ascii_lowercase().as_str())
    })
}

/// Do these first bytes of a body start a web page?
fn starts_page(b: &[u8]) -> bool {
    let b = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b).trim_ascii_start();
    [&b"<!doctype html"[..], b"<html", b"<head", b"<body", b"<title", b"<meta", b"<script", b"<!--"].iter().any(|t| b.get(..t.len()).is_some_and(|h| h.eq_ignore_ascii_case(t)))
}

/// `None` = the server sent a web page where a file was expected (a used one-time link, an ended session).
/// A file that is only labelled as a page passes: the first bytes decide, and they stay in the answer.
fn not_a_page(e: &Entry, resp: Resp) -> Result<Option<Resp>, Step> {
    let html = header(&resp, "Content-Type").is_some_and(|t| {
        let t = t.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        t == "text/html" || t == "application/xhtml+xml"
    });
    let named = header(&resp, "Content-Disposition").is_some_and(|d| disposition_name(&d).is_some());
    let expected = {
        let m = e.meta.lock().unwrap();
        names_a_file(&m.name) || url_name(&m.url).is_some_and(|n| names_a_file(&n))
    };
    if resp.status().as_u16() != 200 || !html || named || !expected {
        return Ok(Some(resp));
    }
    let (parts, body) = resp.into_parts();
    let mut reader = body.into_reader();
    let mut head = Vec::new();
    Read::by_ref(&mut reader).take(1024).read_to_end(&mut head).map_err(|x| Step::Lost(format!("Network error: {x}")))?;
    if starts_page(&head) {
        return Ok(None);
    }
    Ok(Some(Resp::from_parts(parts, ureq::Body::builder().reader(std::io::Cursor::new(head).chain(reader)))))
}

/// Opens the page the download came from once more, as the browser does on a reload: sites with one-time
/// links (the webview used the first one) then allow the file again. Errors do not matter here.
fn open_page_again(inner: &Inner, e: &Entry) {
    let (url, referer) = {
        let m = e.meta.lock().unwrap();
        (m.url.clone(), m.referer.clone())
    };
    if origin_of(&referer).is_none() || origin_of(&referer) != origin_of(&url) {
        return;
    }
    if let Ok(r) = get(inner, e, referer, "", None, None, STALL_NO_RANGES) {
        // To the end: some servers forget the visit when the connection closes early.
        let _ = std::io::copy(&mut r.into_body().into_reader().take(2 << 20), &mut std::io::sink());
    }
}

fn net_error(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "Connection timed out".into(),
        ureq::Error::HostNotFound => "No connection".into(),
        ureq::Error::Io(x) => format!("Network error: {x}"),
        x => format!("Network error: {x}"),
    }
}

/// Sleeps in small steps; false when the download was stopped meanwhile.
fn nap(e: &Entry, round: Option<&Round>, d: Duration) -> bool {
    let t = Instant::now();
    while t.elapsed() < d {
        if e.stopped() || round.is_some_and(|r| !r.ok()) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50).min(d.saturating_sub(t.elapsed())).max(Duration::from_millis(1)));
    }
    !e.stopped()
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(1u64 << attempt.saturating_sub(1).min(5)).min(MAX_WAIT)
}

/// First request (`Range: bytes=0-`): learns size, range support, validators and the file name,
/// plans the segments and reserves the final name. Retries 408/429/5xx and network errors.
fn probe(inner: &Inner, e: &Entry) -> Result<Resp, String> {
    let mut attempt = 0;
    let mut reopened = false;
    let resp = loop {
        let answer = request(inner, e, Some("bytes=0-"), None, STALL_NO_RANGES).and_then(|r| not_a_page(e, r));
        let wait = match answer {
            Ok(None) if reopened => return Err("The site sent a web page instead of the file".into()),
            Ok(None) => {
                reopened = true;
                open_page_again(inner, e);
                continue;
            }
            Ok(Some(r)) if is_retryable(r.status().as_u16()) => {
                let code = r.status().as_u16();
                (format!("Server busy ({code})"), header(&r, "Retry-After").and_then(|h| retry_after(&h, SystemTime::now())))
            }
            Ok(Some(r)) => break r,
            Err(Step::Lost(msg)) => (msg, None),
            Err(Step::Fatal(m)) => return Err(m),
            Err(_) => return Err("Download failed".into()),
        };
        attempt += 1;
        if attempt >= MAX_TRIES {
            return Err(wait.0);
        }
        if !nap(e, None, wait.1.unwrap_or_else(|| backoff(attempt)).min(MAX_WAIT)) {
            return Err("stopped".into());
        }
    };
    let code = resp.status().as_u16();
    let (ranges, total) = match code {
        206 => match header(&resp, "Content-Range").and_then(|h| parse_content_range(&h)) {
            Some((0, _, t)) => (t.is_some(), t.map(|t| t as i64).unwrap_or(-1)),
            _ => return Err("Bad answer from the server".into()),
        },
        200 => (false, header(&resp, "Content-Length").and_then(|h| h.trim().parse::<i64>().ok()).unwrap_or(-1)),
        c => return Err(format!("Server error {c}")),
    };
    let disposition = header(&resp, "Content-Disposition");
    let ctype = header(&resp, "Content-Type").map(|t| t.split(';').next().unwrap_or_default().trim().to_string()).unwrap_or_default();
    let n = if ranges && total >= SPLIT_MIN as i64 { inner.cfg.lock().unwrap().connections.clamp(1, MAX_CONNECTIONS) as u64 } else { 1 };
    let plan: Vec<(u64, i64, u64)> = if total < 0 {
        vec![(0, -1, 0)]
    } else {
        split(total as u64, n).into_iter().map(|(s, e)| (s, e as i64, s)).collect()
    };
    {
        let _g = inner.names.lock().unwrap();
        let mut m = e.meta.lock().unwrap();
        m.ranges = ranges;
        m.total = total;
        m.etag = header(&resp, "ETag").unwrap_or_default();
        m.last_mod = header(&resp, "Last-Modified").unwrap_or_default();
        if (m.mime.is_empty() || m.mime == "application/octet-stream") && !ctype.is_empty() {
            m.mime = ctype;
        }
        if m.path.as_os_str().is_empty() {
            m.name = choose_name(disposition.as_deref(), &m.url, &m.name, &m.mime);
            let _ = std::fs::create_dir_all(&m.dir);
            // Every planned download has its .part on disk (created below under the same lock).
            let path = unique_path(&m.dir, &m.name, &|p: &Path| p.exists() || part_path(p).exists());
            m.name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            m.path = path;
        }
        // Creates (and empties) the .part: reserves the name and drops any stale bytes.
        let f = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(part_path(&m.path))
            .map_err(|x| format!("Cannot write to {}: {x}", m.dir.display()))?;
        *e.file.lock().unwrap() = Some(Arc::new(f));
        m.planned = true;
    }
    *e.segs.lock().unwrap() = plan.into_iter().map(|(s, en, p)| Seg::new(s, en, p)).collect();
    save(inner, e, None);
    Ok(resp)
}

fn run_round(inner: &Inner, e: &Entry, file: &File, pending: &[Arc<Seg>], first: Option<Resp>, fallback: bool, round: &Round) {
    let single = e.segs.lock().unwrap().len() == 1;
    let first_idx = if first.is_some() { pending.iter().position(|s| s.start == 0 && s.pos() == 0) } else { None };
    let mut first = if first_idx.is_some() { first } else { None }; // otherwise dropped (connection closed)
    if fallback || pending.len() == 1 {
        for (i, s) in pending.iter().enumerate() {
            if !round.ok() || e.stopped() {
                break;
            }
            let conn = if Some(i) == first_idx { first.take() } else { None };
            segment(inner, e, file, s, conn, false, single, round);
        }
    } else {
        std::thread::scope(|sc| {
            for (i, s) in pending.iter().enumerate() {
                let conn = if Some(i) == first_idx { first.take() } else { None };
                sc.spawn(move || segment(inner, e, file, s, conn, s.start > 0, single, round));
            }
        });
    }
}

fn if_range(e: &Entry) -> Option<String> {
    let m = e.meta.lock().unwrap();
    if !m.etag.is_empty() && !m.etag.starts_with("W/") {
        Some(m.etag.clone())
    } else if !m.last_mod.is_empty() {
        Some(m.last_mod.clone())
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn segment(inner: &Inner, e: &Entry, file: &File, s: &Seg, conn0: Option<Resp>, extra: bool, single: bool, round: &Round) {
    let mut attempts = 0u32;
    let mut conn = conn0;
    while !s.done() && round.ok() && !e.stopped() {
        let before = s.pos();
        let step = (|| -> Result<(), Step> {
            let checked = conn.is_some();
            let mut resp = match conn.take() {
                Some(r) => r,
                None => {
                    let end = s.end();
                    let range = if end >= 0 { format!("bytes={}-{}", s.pos(), end) } else { format!("bytes={}-", s.pos()) };
                    // A server that needs long for its answer gets more time with every try.
                    let stall = if e.meta.lock().unwrap().ranges { (STALL * (attempts + 1)).min(STALL_NO_RANGES) } else { STALL_NO_RANGES };
                    request(inner, e, Some(&range), if_range(e).as_deref(), stall)?
                }
            };
            if !checked {
                let code = resp.status().as_u16();
                match code {
                    206 => {
                        let total = e.meta.lock().unwrap().total;
                        match header(&resp, "Content-Range").and_then(|h| parse_content_range(&h)) {
                            Some((start, _, t)) if start == s.pos() && (total < 0 || t.is_none_or(|t| t as i64 == total)) => {}
                            _ => return Err(Step::Restart),
                        }
                    }
                    200 if s.pos() == 0 && single => resp = not_a_page(e, resp)?.ok_or(Step::Restart)?,
                    200 | 416 => return Err(Step::Restart),
                    403 if extra => return Err(Step::Fallback),
                    c if is_retryable(c) => {
                        let wait = header(&resp, "Retry-After").and_then(|h| retry_after(&h, SystemTime::now()));
                        return Err(Step::Busy(format!("Server busy ({c})"), wait));
                    }
                    c => return Err(Step::Fatal(format!("Server error {c}"))),
                }
            }
            let mut reader = resp.into_body().into_reader();
            pump_body(&mut reader, file, s, e, round)?;
            if e.stopped() || !round.ok() {
                return Ok(());
            }
            if !s.done() {
                if s.end() < 0 {
                    let p = s.pos();
                    s.end.store(p as i64 - 1, Ordering::Release);
                    e.meta.lock().unwrap().total = p as i64;
                } else {
                    return Err(Step::Lost("Connection closed early".into()));
                }
            }
            Ok(())
        })();
        match step {
            Ok(()) => {}
            Err(Step::Restart) => return round.signal(R_RESTART, ""),
            Err(Step::Fallback) => return round.signal(R_FALLBACK, ""),
            Err(Step::Fatal(m)) => return round.signal(R_FATAL, &m),
            Err(step @ (Step::Busy(..) | Step::Lost(_))) => {
                if e.stopped() || !round.ok() {
                    return;
                }
                let moved = s.pos() > before;
                attempts = if moved { 0 } else { attempts + 1 };
                // Other connections may still be fine, so the whole download decides, not this one.
                let (msg, limit, wait) = match step {
                    Step::Busy(m, wait) => (m, BUSY_LIMIT, wait.unwrap_or_else(|| backoff(attempts)).min(MAX_WAIT)),
                    Step::Lost(m) if moved => (m, LOST_LIMIT, Duration::from_millis(250)),
                    Step::Lost(m) => (m, LOST_LIMIT, backoff(attempts).min(LOST_WAIT)),
                    _ => return,
                };
                if attempts >= MAX_TRIES && e.silence() > limit {
                    return round.signal(R_FATAL, &msg);
                }
                if !nap(e, Some(round), wait) {
                    return;
                }
            }
        }
    }
}

fn pump_body(r: &mut impl Read, file: &File, s: &Seg, e: &Entry, round: &Round) -> Result<(), Step> {
    let mut buf = vec![0u8; BUF];
    let ranges = e.meta.lock().unwrap().ranges;
    let mut pace = Pace::new(Instant::now());
    loop {
        if e.stopped() || !round.ok() {
            return Ok(());
        }
        let pos = s.pos();
        let end = s.end();
        let want = if end >= 0 { (end + 1 - pos as i64).clamp(0, BUF as i64) as usize } else { BUF };
        if want == 0 {
            return Ok(());
        }
        let n = match r.read(&mut buf[..want]) {
            Ok(n) => n,
            Err(x) if x.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(x) => return Err(Step::Lost(format!("Network error: {x}"))),
        };
        if n == 0 {
            return Ok(());
        }
        write_all_at(file, &buf[..n], pos).map_err(|x| Step::Fatal(format!("Cannot write the file: {x}")))?;
        s.pos.fetch_add(n as u64, Ordering::AcqRel);
        let now = Instant::now();
        *e.heard.lock().unwrap() = now;
        if pace.crawls(now, n as u64) && ranges {
            return Err(Step::Lost("The connection became too slow".into()));
        }
    }
}

/// Speed of one connection. A connection that was fast and then drops to almost nothing is replaced; one
/// that was slow from its start is left alone, so a slow network causes no reconnects.
struct Pace {
    since: Instant,
    bytes: u64,
    best: u64,
    slow: u32,
}

impl Pace {
    const WINDOW: Duration = Duration::from_secs(4);
    const WINDOWS: u32 = 3;
    /// Bytes per second: "was fast" and "almost nothing".
    const FAST: u64 = 64 * 1024;
    const CRAWL: u64 = 8 * 1024;

    fn new(now: Instant) -> Pace {
        Pace { since: now, bytes: 0, best: 0, slow: 0 }
    }

    /// Counts `n` more bytes; true when the connection crawls.
    fn crawls(&mut self, now: Instant, n: u64) -> bool {
        self.bytes += n;
        let dt = now.duration_since(self.since);
        if dt < Self::WINDOW {
            return false;
        }
        let speed = self.bytes * 1000 / dt.as_millis().max(1) as u64;
        self.best = self.best.max(speed);
        self.slow = if speed < Self::CRAWL && self.best >= Self::FAST { self.slow + 1 } else { 0 };
        self.since = now;
        self.bytes = 0;
        self.slow >= Self::WINDOWS
    }
}

#[cfg(unix)]
fn write_all_at(f: &File, buf: &[u8], pos: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, buf, pos)
}

#[cfg(windows)]
fn write_all_at(f: &File, mut buf: &[u8], mut pos: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_write(buf, pos)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        buf = &buf[n..];
        pos += n as u64;
    }
    Ok(())
}

// ------------------------------------------------------------------ pure helpers

/// Splits `total` bytes into `n` segments (start, inclusive end).
pub fn split(total: u64, n: u64) -> Vec<(u64, u64)> {
    if total == 0 {
        return Vec::new();
    }
    let n = n.clamp(1, total);
    let size = total / n;
    (0..n).map(|i| (i * size, if i == n - 1 { total - 1 } else { (i + 1) * size - 1 })).collect()
}

/// `Content-Range: bytes a-b/total` to (a, b, Some(total)); total `*` = None.
pub fn parse_content_range(h: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = h.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (a, b) = range.trim().split_once('-')?;
    let (a, b) = (a.trim().parse::<u64>().ok()?, b.trim().parse::<u64>().ok()?);
    if b < a {
        return None;
    }
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse::<u64>().ok()?),
    };
    if total.is_some_and(|t| b >= t) {
        return None;
    }
    Some((a, b, total))
}

/// Seconds (`Retry-After: 120`) or an HTTP date, as a wait from `now`; capped at 30 s.
pub fn retry_after(h: &str, now: SystemTime) -> Option<Duration> {
    let h = h.trim();
    if let Ok(s) = h.parse::<u64>() {
        return Some(Duration::from_secs(s).min(MAX_WAIT));
    }
    let at = parse_http_date(h)?;
    let now = now.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Duration::from_secs(at.saturating_sub(now)).min(MAX_WAIT))
}

/// IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) to Unix seconds.
fn parse_http_date(s: &str) -> Option<u64> {
    let p: Vec<&str> = s.split_whitespace().collect();
    if p.len() != 6 || p[5] != "GMT" {
        return None;
    }
    let day: i64 = p[1].parse().ok()?;
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| *m == p[2])? as i64 + 1;
    let year: i64 = p[3].parse().ok()?;
    let t: Vec<i64> = p[4].split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    if t.len() != 3 {
        return None;
    }
    // Days from civil (Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days * 86400 + t[0] * 3600 + t[1] * 60 + t[2];
    u64::try_from(secs).ok()
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// File name from `Content-Disposition` (RFC 6266): `filename*` (RFC 5987, UTF-8 or ISO-8859-1)
/// wins over `filename`. Not sanitized.
pub fn disposition_name(h: &str) -> Option<String> {
    let mut plain = None;
    let mut ext = None;
    let b = h.as_bytes();
    // Skip the disposition type.
    let mut i = h.find(';')?;
    while i < b.len() {
        while i < b.len() && (b[i] == b';' || b[i].is_ascii_whitespace()) {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' && b[i] != b';' {
            i += 1;
        }
        let key = h[ks..i].trim().to_ascii_lowercase();
        if i >= b.len() || b[i] == b';' {
            continue;
        }
        i += 1; // '='
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < b.len() && b[i] == b'"' {
            i += 1;
            let mut v = Vec::new();
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                }
                v.push(b[i]);
                i += 1;
            }
            i += 1;
            String::from_utf8_lossy(&v).into_owned()
        } else {
            let vs = i;
            while i < b.len() && b[i] != b';' {
                i += 1;
            }
            h[vs..i].trim().to_string()
        };
        match key.as_str() {
            "filename*" => {
                let mut parts = value.splitn(3, '\'');
                let (cs, _lang, enc) = (parts.next(), parts.next(), parts.next());
                if let (Some(cs), Some(enc)) = (cs, enc) {
                    let bytes = percent_decode(enc);
                    let cs = cs.to_ascii_lowercase();
                    let s = if cs == "utf-8" {
                        String::from_utf8(bytes).ok()
                    } else if cs == "iso-8859-1" || cs == "latin1" {
                        Some(bytes.iter().map(|&c| c as char).collect())
                    } else {
                        None
                    };
                    if let Some(s) = s.filter(|s| !s.trim().is_empty()) {
                        ext = Some(s);
                    }
                }
            }
            "filename" if !value.trim().is_empty() => plain = Some(value),
            _ => {}
        }
    }
    ext.or(plain)
}

/// Last path segment of a URL, percent-decoded; `None` for an empty one.
pub fn url_name(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    let path = path.split_once('/').map(|(_, p)| p)?;
    let seg = path.rsplit('/').next()?;
    if seg.is_empty() {
        return None;
    }
    let s = String::from_utf8_lossy(&percent_decode(seg)).into_owned();
    if s.trim().is_empty() { None } else { Some(s) }
}

fn mime_ext(mime: &str) -> Option<&'static str> {
    Some(match mime.to_ascii_lowercase().as_str() {
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-7z-compressed" => "7z",
        "application/vnd.rar" | "application/x-rar-compressed" => "rar",
        "application/x-tar" => "tar",
        "application/json" => "json",
        "application/xml" | "text/xml" => "xml",
        "application/vnd.android.package-archive" => "apk",
        "application/x-msdownload" | "application/vnd.microsoft.portable-executable" => "exe",
        "application/x-msi" | "application/x-ms-installer" => "msi",
        "application/x-apple-diskimage" => "dmg",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "text/html" => "html",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "audio/mpeg" => "mp3",
        "audio/ogg" => "ogg",
        "audio/wav" | "audio/x-wav" => "wav",
        _ => return None,
    })
}

/// Name for a download: Content-Disposition, else a URL name with an extension, else the
/// browser's hint, else the URL name, else "download"; an extension from the MIME type when the
/// name has none. Always sanitized.
pub fn choose_name(disposition: Option<&str>, url: &str, hint: &str, mime: &str) -> String {
    let from_url = url_name(url);
    let name = disposition
        .and_then(disposition_name)
        .or_else(|| from_url.clone().filter(|n| n.contains('.')))
        .or_else(|| Some(hint.to_string()).filter(|h| !h.trim().is_empty() && h != "download"))
        .or(from_url)
        .unwrap_or_else(|| "download".into());
    let mut name = sanitize(&name);
    if !name.contains('.') {
        if let Some(ext) = mime_ext(mime.split(';').next().unwrap_or_default().trim()) {
            name = sanitize(&format!("{name}.{ext}"));
        }
    }
    // Often sent by a script ("download.php"); only the ending tells that it is a torrent.
    if mime.trim_start().get(..24).is_some_and(|m| m.eq_ignore_ascii_case("application/x-bittorrent")) && !name.to_ascii_lowercase().ends_with(".torrent") {
        name = sanitize(&format!("{name}.torrent"));
    }
    name
}

/// Types that run code when opened: "Open" asks first.
pub fn runs_code(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    const WIN: &[&str] = &[
        "exe", "msi", "msix", "msixbundle", "appx", "appxbundle", "appinstaller", "msp", "com", "scr", "pif", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse",
        "wsf", "wsh", "hta", "cpl", "msc", "jar", "reg", "inf", "gadget", "application", "chm", "iso", "img", "vhd", "vhdx", "url", "lnk", "xll", "rdp",
    ];
    const MAC: &[&str] = &["app", "pkg", "mpkg", "dmg", "command", "tool", "sh", "zsh", "bash", "csh", "scpt", "scptd", "applescript", "workflow", "action", "terminal", "jar", "py", "pl", "rb", "inetloc", "fileloc", "webloc", "mobileconfig", "prefpane", "osax", "iso"];
    if cfg!(windows) { WIN.contains(&ext.as_str()) } else { MAC.contains(&ext.as_str()) || ext == "sh" }
}

/// Marks a saved file as coming from the internet, so Gatekeeper (macOS) and SmartScreen / Protected
/// View (Windows) check it. `url` is left out for incognito downloads. Errors are ignored: some
/// disks have no place for the mark (FAT, network shares).
pub fn mark_from_web(path: &Path, url: Option<&str>) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        unsafe extern "C" {
            fn setxattr(path: *const std::ffi::c_char, name: *const std::ffi::c_char, value: *const std::ffi::c_void, size: usize, pos: u32, options: i32) -> i32;
        }
        let _ = url; // macOS keeps the source only in the user's own quarantine database
        let Ok(p) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return };
        // flags;time;agent;event id: 0x0081 = downloaded, not yet approved by the user.
        let v = format!("0081;{:08x};Ferrow;", now_ms() / 1000);
        unsafe { setxattr(p.as_ptr(), c"com.apple.quarantine".as_ptr(), v.as_ptr().cast(), v.len(), 0, 0) };
    }
    #[cfg(windows)]
    {
        let mut s = path.as_os_str().to_owned();
        s.push(":Zone.Identifier");
        let mut body = "[ZoneTransfer]\r\nZoneId=3\r\n".to_string();
        if let Some(u) = url.filter(|u| !u.contains(['\r', '\n'])) {
            body.push_str(&format!("HostUrl={}\r\n", u.split(['?', '#']).next().unwrap_or_default()));
        }
        let _ = std::fs::write(PathBuf::from(s), body);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (path, url);
}

/// Host of an http(s) URL, lowercase, without port or user info.
pub fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let auth = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
    let host = if auth.starts_with('[') { auth.split(']').next().map(|h| &h[1..]).unwrap_or_default() } else { auth.split(':').next().unwrap_or_default() };
    host.to_ascii_lowercase()
}

/// Resolves a `Location` against the URL it came from.
pub fn join_url(base: &str, loc: &str) -> Option<String> {
    if loc.contains("://") {
        return Some(loc.to_string());
    }
    let (scheme, rest) = base.split_once("://")?;
    if let Some(r) = loc.strip_prefix("//") {
        return Some(format!("{scheme}://{r}"));
    }
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", &rest[..auth_end]);
    if loc.starts_with('/') {
        return Some(format!("{origin}{loc}"));
    }
    let path = rest[auth_end..].split(['?', '#']).next().unwrap_or_default();
    if loc.starts_with('?') {
        return Some(format!("{origin}{}{loc}", if path.is_empty() { "/" } else { path }));
    }
    let dir = match path.rfind('/') {
        Some(i) => &path[..=i],
        None => "/",
    };
    // Resolve "." and ".." segments.
    let mut segs: Vec<&str> = Vec::new();
    let full = format!("{dir}{loc}");
    let (p, q) = match full.find(['?', '#']) {
        Some(i) => (full[..i].to_string(), full[i..].to_string()),
        None => (full.clone(), String::new()),
    };
    let ends_slash = p.ends_with('/') || p.ends_with("/.") || p.ends_with("/..");
    for s in p.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    let mut out = format!("{origin}/{}", segs.join("/"));
    if ends_slash && !segs.is_empty() {
        out.push('/');
    }
    Some(out + &q)
}

/// A cookie as the webview reports it.
#[derive(Clone, Debug, Default)]
pub struct CookieInfo {
    pub name: String,
    pub value: String,
    /// Cookie domain (a leading dot is ignored); a cookie without one never matches.
    pub domain: String,
    pub path: String,
    pub secure: bool,
}

/// `Cookie:` header value for `url` from all of a profile's cookies (RFC 6265 domain, path and
/// secure matching; loopback hosts count as secure).
pub fn cookie_header(cookies: &[CookieInfo], url: &str) -> String {
    let host = host_of(url);
    let https = url.starts_with("https://");
    let local = host == "localhost" || host == "127.0.0.1" || host == "::1";
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let path = rest.find('/').map(|i| &rest[i..]).unwrap_or("/");
    let path = path.split(['?', '#']).next().unwrap_or("/");
    let mut out: Vec<(usize, String)> = Vec::new();
    for c in cookies {
        let d = c.domain.trim().trim_start_matches('.').to_ascii_lowercase();
        let domain_ok = !d.is_empty()
            && (host == d || (host.len() > d.len() && host.ends_with(&d) && host.as_bytes()[host.len() - d.len() - 1] == b'.'));
        let cp = if c.path.is_empty() { "/" } else { c.path.as_str() };
        let path_ok = path == cp || (path.starts_with(cp) && (cp.ends_with('/') || path.as_bytes().get(cp.len()) == Some(&b'/')));
        let secure_ok = !c.secure || https || local;
        if domain_ok && path_ok && secure_ok && !c.name.is_empty() {
            out.push((cp.len(), format!("{}={}", c.name, c.value)));
        }
    }
    // Longer paths first (RFC 6265 5.4).
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, s)| s).collect::<Vec<_>>().join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_connection_that_was_fast_can_crawl() {
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        // Fast for 4 s, then 1 KB/s: replaced after three slow windows.
        let mut p = Pace::new(t);
        assert!(!p.crawls(at(4), 4 << 20));
        assert!(!p.crawls(at(8), 4096) && !p.crawls(at(12), 4096));
        assert!(p.crawls(at(16), 4096));
        // One better window in between starts the count again.
        let mut p = Pace::new(t);
        p.crawls(at(4), 4 << 20);
        assert!(!p.crawls(at(8), 0) && !p.crawls(at(12), 1 << 20) && !p.crawls(at(16), 0) && !p.crawls(at(20), 0));
        // Always slow = a slow network, not a broken connection.
        let mut p = Pace::new(t);
        assert!((1..50).all(|i| !p.crawls(at(i * 4), 4096)));
    }

    #[test]
    fn referer_policy() {
        let r = "https://a.com/x?token=1#f";
        assert_eq!(referer_for(r, "https://a.com/file.zip").as_deref(), Some("https://a.com/x?token=1"));
        assert_eq!(referer_for(r, "https://cdn.b.com/file.zip").as_deref(), Some("https://a.com/"));
        assert_eq!(referer_for(r, "http://a.com/file.zip"), None);
        assert_eq!(referer_for("http://a.com/x", "https://b.com/").as_deref(), Some("http://a.com/"));
        assert_eq!(referer_for("", "https://b.com/"), None);
        assert_eq!(referer_for("about:blank", "https://b.com/"), None);
    }

    #[test]
    fn deceiving_names() {
        assert_eq!(sanitize("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(sanitize("a.LNK"), "a.LNK.download");
        assert_eq!(sanitize("x.library-ms"), "x.library-ms.download");
        assert!(runs_code(Path::new(if cfg!(windows) { "a.EXE" } else { "a.PKG" })));
        assert!(!runs_code(Path::new("a.pdf")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn files_are_quarantined() {
        let p = std::env::temp_dir().join(format!("ferrow-mark-{}", std::process::id()));
        std::fs::write(&p, b"x").unwrap();
        mark_from_web(&p, Some("https://a.com/x"));
        let o = std::process::Command::new("/usr/bin/xattr").args(["-p", "com.apple.quarantine"]).arg(&p).output().unwrap();
        let _ = std::fs::remove_file(&p);
        assert!(String::from_utf8_lossy(&o.stdout).contains(";Ferrow;"), "{o:?}");
    }

    #[test]
    fn split_covers_every_byte_once() {
        for total in [1u64, 2, 7, 1000, 2 << 20, (2 << 20) + 3, 10_000_019] {
            for n in [1u64, 2, 4, 8] {
                let s = split(total, n);
                assert_eq!(s.len() as u64, n.min(total));
                assert_eq!(s[0].0, 0);
                assert_eq!(s.last().unwrap().1, total - 1);
                for w in s.windows(2) {
                    assert_eq!(w[0].1 + 1, w[1].0);
                }
                assert_eq!(s.iter().map(|(a, b)| b - a + 1).sum::<u64>(), total);
            }
        }
        assert!(split(0, 4).is_empty());
    }

    #[test]
    fn content_range() {
        assert_eq!(parse_content_range("bytes 0-99/1000"), Some((0, 99, Some(1000))));
        assert_eq!(parse_content_range("bytes 500-999/*"), Some((500, 999, None)));
        assert_eq!(parse_content_range(" bytes  10-10/11 "), Some((10, 10, Some(11))));
        assert_eq!(parse_content_range("bytes 10-5/100"), None);
        assert_eq!(parse_content_range("bytes 0-100/100"), None);
        assert_eq!(parse_content_range("bytes */1000"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn disposition() {
        assert_eq!(disposition_name("attachment; filename=\"a b.zip\"").as_deref(), Some("a b.zip"));
        assert_eq!(disposition_name("attachment; filename=plain.txt").as_deref(), Some("plain.txt"));
        assert_eq!(disposition_name("attachment; filename=\"q\\\"x.txt\"").as_deref(), Some("q\"x.txt"));
        assert_eq!(
            disposition_name("attachment; filename=\"fallback.txt\"; filename*=UTF-8''na%C3%AFve%20file.txt").as_deref(),
            Some("naïve file.txt")
        );
        assert_eq!(disposition_name("attachment; filename*=utf-8'en'%E2%82%AC%20rates.pdf").as_deref(), Some("€ rates.pdf"));
        assert_eq!(disposition_name("attachment; filename*=iso-8859-1''caf%E9.txt").as_deref(), Some("café.txt"));
        assert_eq!(disposition_name("inline; FILENAME=\"Up.PDF\"").as_deref(), Some("Up.PDF"));
        assert_eq!(disposition_name("attachment"), None);
        assert_eq!(disposition_name("attachment; filename=\"\""), None);
        // Bad filename* falls back to filename.
        assert_eq!(disposition_name("attachment; filename*=bogus; filename=ok.bin").as_deref(), Some("ok.bin"));
    }

    #[test]
    fn names() {
        assert_eq!(url_name("https://x.org/a/b/report%202024.pdf?x=1#y").as_deref(), Some("report 2024.pdf"));
        assert_eq!(url_name("https://x.org/"), None);
        assert_eq!(url_name("https://x.org"), None);
        assert_eq!(choose_name(None, "https://x.org/dl", "", "application/pdf"), "dl.pdf");
        assert_eq!(choose_name(None, "https://x.org/", "", ""), "download");
        assert_eq!(choose_name(None, "https://x.org/get?id=3", "Real Name.zip", ""), "Real Name.zip");
        assert_eq!(choose_name(Some("attachment; filename=\"../../evil.exe\""), "https://x.org/f.bin", "", ""), "evil.exe");
        assert_eq!(sanitize("a<b>c:d\"e|f?g*.txt"), "a_b_c_d_e_f_g_.txt");
        assert_eq!(sanitize("  ..hidden. "), "hidden");
        assert_eq!(sanitize("CON.txt"), "_CON.txt");
        assert_eq!(sanitize("com1"), "_com1");
        assert_eq!(sanitize(""), "download");
        let long = format!("{}.zip", "é".repeat(150));
        let s = sanitize(&long);
        assert!(s.len() <= 200 && s.ends_with(".zip"));
    }

    #[test]
    fn unique_names() {
        let taken = |p: &Path| {
            let n = p.file_name().unwrap().to_string_lossy();
            n == "a.zip" || n == "a (1).zip" || n == "noext"
        };
        let d = Path::new("/tmp/x");
        assert_eq!(unique_path(d, "a.zip", &taken), d.join("a (2).zip"));
        assert_eq!(unique_path(d, "b.zip", &taken), d.join("b.zip"));
        assert_eq!(unique_path(d, "noext", &taken), d.join("noext (1)"));
    }

    #[test]
    fn state_round_trip() {
        let m = Meta {
            id: 123456789,
            url: "https://x.org/f.bin".into(),
            cookie: "a=1; b=2".into(),
            incognito: false,
            referer: "https://x.org/".into(),
            ua: "UA".into(),
            name: "f.bin".into(),
            mime: "application/octet-stream".into(),
            dir: PathBuf::from("/d"),
            path: PathBuf::from("/d/f.bin"),
            total: 10_000,
            etag: "\"abc\"".into(),
            last_mod: "Wed, 21 Oct 2015 07:28:00 GMT".into(),
            ranges: true,
            planned: true,
            status: Status::Paused,
            error: "x".into(),
            created: 1,
            finished: 0,
            sha256: String::new(),
        };
        let segs = vec![(0, 4999, 1200), (5000, 9999, 7000)];
        let v = state_json(&m, &segs);
        let back = parse_state(&serde_json::from_str(&v.to_string()).unwrap()).unwrap();
        assert_eq!(back.0, m);
        assert_eq!(back.1, segs);
        // Incognito cookies never reach the file.
        let inc = Meta { incognito: true, ..m.clone() };
        let v = state_json(&inc, &segs);
        assert_eq!(v["cookie"], "");
        assert!(!v.to_string().contains("a=1"));
        // Unknown length survives.
        let v = state_json(&Meta { total: -1, ..m }, &[(0, -1, 77)]);
        let back = parse_state(&v).unwrap();
        assert_eq!(back.0.total, -1);
        assert_eq!(back.1, vec![(0, -1, 77)]);
        assert!(parse_state(&json!({"url": "x"})).is_none());
    }

    #[test]
    fn retry_after_values() {
        let now = UNIX_EPOCH + Duration::from_secs(1_445_412_470); // 2015-10-21 07:27:50 GMT
        assert_eq!(retry_after("5", now), Some(Duration::from_secs(5)));
        assert_eq!(retry_after("3600", now), Some(MAX_WAIT));
        assert_eq!(retry_after("Wed, 21 Oct 2015 07:28:00 GMT", now), Some(Duration::from_secs(10)));
        assert_eq!(retry_after("Wed, 21 Oct 2015 07:00:00 GMT", now), Some(Duration::ZERO));
        assert_eq!(retry_after("soon", now), None);
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
    }

    #[test]
    fn urls() {
        assert_eq!(host_of("https://User@Dl.Example.com:8443/x"), "dl.example.com");
        assert_eq!(host_of("http://[::1]:8080/"), "::1");
        assert_eq!(join_url("https://a.com/x/y?q", "https://b.com/z").unwrap(), "https://b.com/z");
        assert_eq!(join_url("https://a.com/x/y?q", "//c.com/z").unwrap(), "https://c.com/z");
        assert_eq!(join_url("https://a.com/x/y?q", "/z?1").unwrap(), "https://a.com/z?1");
        assert_eq!(join_url("https://a.com/x/y?q", "z").unwrap(), "https://a.com/x/z");
        assert_eq!(join_url("https://a.com/x/y/", "../z").unwrap(), "https://a.com/x/z");
        assert_eq!(join_url("https://a.com", "f.bin").unwrap(), "https://a.com/f.bin");
        assert_eq!(join_url("https://a.com/p", "?v=2").unwrap(), "https://a.com/p?v=2");
    }

    #[test]
    fn cookies_match() {
        let c = |n: &str, d: &str, p: &str, s: bool| CookieInfo { name: n.into(), value: "1".into(), domain: d.into(), path: p.into(), secure: s };
        let all = vec![
            c("dot", ".example.com", "/", false),
            c("host", "dl.example.com", "/", false),
            c("other", "other.com", "/", false),
            c("suffix", "ample.com", "/", false),
            c("sec", "example.com", "/", true),
            c("deep", "dl.example.com", "/files", false),
            c("nope", "dl.example.com", "/filesx", false),
        ];
        let h = cookie_header(&all, "https://dl.example.com/files/a.zip?x");
        assert_eq!(h, "deep=1; dot=1; host=1; sec=1");
        let h = cookie_header(&all, "http://dl.example.com/");
        assert_eq!(h, "dot=1; host=1");
        let h = cookie_header(&[c("s", "localhost", "/", true)], "http://localhost:8080/f");
        assert_eq!(h, "s=1");
        assert_eq!(cookie_header(&[c("nodomain", "", "/", false)], "https://x.org/"), "");
    }
}
