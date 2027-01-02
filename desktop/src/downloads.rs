//! Desktop side of Ferrow's download manager (engine: `ferrow_core::download`).
//!
//! Every tab's webview hands its downloads to one engine (`with_download_started_handler` cancels
//! the webview's own download). The page's cookies come from the webview: WebView2's cookie
//! manager (`GetCookies` for the URL) on Windows, WKHTTPCookieStore (all cookies of the tab's data
//! store, matched in core) on macOS. Incognito tabs read their own (in-memory) cookie store and
//! the engine never writes those cookies to disk. `blob:` and `data:` downloads stay with the
//! webview (the engine cannot fetch them); they are saved into the same download folder.
//!
//! State files: `<data>/downloads/<id>.json`; settings: `<data>/downloads.json`.
//!
//! One page shows the list: `ferrow://downloads/` (full view, with settings) and
//! `ferrow://downloads/?panel` (side panel, `dl_panel.rs`). It reads `state.json` once at load;
//! after that [`poll`] (a thread in `main.rs`, every 250 ms while something runs, else 1 s)
//! pushes [`view_state`] only when it changed, so an idle list costs nothing in the page.
//! Speeds are averaged over the last [`SPEED_WINDOW`]. Cancelled downloads (the engine forgets
//! them) stay in a list in memory for this session only, so incognito ones never reach the disk.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrow_core::download::{Config, Manager, Request, Status, unique_path};
use serde_json::{Value, json};

use crate::torrents;

static MGR: OnceLock<Manager> = OnceLock::new();
static SETTINGS: OnceLock<PathBuf> = OnceLock::new();
static UA: Mutex<String> = Mutex::new(String::new());
static NOTE: Mutex<String> = Mutex::new(String::new());
/// Last page each tab finished loading (the Referer of its downloads).
static PAGES: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());
/// Speed samples per running download.
static SPEEDS: Mutex<Option<HashMap<u64, Speedo>>> = Mutex::new(None);
/// Cancelled downloads of this session (item JSON, id "c<engine id>", status "cancelled").
static CANCELLED: Mutex<Vec<Value>> = Mutex::new(Vec::new());
/// Last state pushed to the pages and the active count the toolbar shows.
static PUSHED: Mutex<(String, usize)> = Mutex::new((String::new(), 0));
/// Poll fast until then (after an action or a new download, so the change shows at once).
static FAST_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// Speed and time left are averaged over this window (no jumpy numbers).
pub const SPEED_WINDOW: Duration = Duration::from_millis(2500);
/// Push interval while something runs (about 4 updates a second).
pub const FAST: Duration = Duration::from_millis(250);
const IDLE: Duration = Duration::from_millis(1000);

/// Byte counts of one download over the last [`SPEED_WINDOW`].
#[derive(Default)]
struct Speedo {
    samples: VecDeque<(Instant, u64)>,
    /// Last averaged speed, bytes per second.
    last: Option<u64>,
}

impl Speedo {
    /// Adds a sample; returns bytes per second over the window (None until 0.5 s of samples).
    fn add(&mut self, at: Instant, done: u64) -> Option<u64> {
        if self.samples.back().is_some_and(|&(_, d)| done < d) {
            self.samples.clear(); // restarted from zero (server without Range)
        }
        self.samples.push_back((at, done));
        while self.samples.len() > 2 && self.samples.get(1).is_some_and(|&(t, _)| at.duration_since(t) >= SPEED_WINDOW) {
            self.samples.pop_front();
        }
        let (t0, d0) = *self.samples.front()?;
        let dt = at.duration_since(t0).as_secs_f64();
        (dt >= 0.5).then(|| ((done - d0) as f64 / dt).round() as u64)
    }
}

/// The system Downloads folder.
pub fn default_dir() -> PathBuf {
    dirs::download_dir().or_else(|| dirs::home_dir().map(|h| h.join("Downloads"))).unwrap_or_else(std::env::temp_dir)
}

fn load_config(path: &Path) -> Config {
    let v: Value = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let dir = v["dir"].as_str().filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(default_dir);
    let connections = v["connections"].as_u64().map(|c| c as u8).unwrap_or(4);
    Config { dir, connections }
}

fn save_config(cfg: &Config) {
    let Some(path) = SETTINGS.get() else { return };
    let default = cfg.dir == default_dir();
    let v = json!({"dir": if default { String::new() } else { cfg.dir.to_string_lossy().into_owned() }, "connections": cfg.connections});
    let _ = crate::system::write_atomic(path, v.to_string().as_bytes());
}

/// Loads the queue and continues unfinished downloads.
pub fn init(data: &Path) {
    let settings = data.join("downloads.json");
    let cfg = load_config(&settings);
    let _ = SETTINGS.set(settings);
    torrents::init(data, cfg.dir.clone());
    let m = Manager::new(&data.join("downloads"), cfg);
    m.resume_all();
    let _ = MGR.set(m);
}

fn mgr() -> Option<&'static Manager> {
    MGR.get()
}

/// The webviews' user agent, sent with the engine's requests.
pub fn set_user_agent(ua: &str) {
    if let Ok(mut g) = UA.lock() {
        *g = ua.to_string();
    }
}

pub fn user_agent() -> String {
    UA.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Stops the workers at app exit (they continue at the next start).
pub fn shutdown() {
    if let Some(m) = mgr() {
        m.shutdown(Duration::from_millis(1500));
    }
    torrents::shutdown();
}

/// Files the webviews are saving themselves: address, file.
static OWN: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

/// A webview finished a download of its own (`blob:`, `data:`): the page made the file, so it is marked as
/// coming from the internet like every other one.
pub fn saved_by_webview(url: &str, path: Option<PathBuf>) {
    let Ok(mut o) = OWN.lock() else { return };
    let known = o.iter().position(|(u, _)| u == url).map(|i| o.remove(i).1);
    if let Some(p) = path.filter(|p| p.is_absolute()).or(known) {
        ferrow_core::download::mark_from_web(&p, None);
    }
}

/// The file a click on Open would run as a program, for the question before it (`App::on_dl`).
pub fn program(k: &str, data: &str) -> Option<PathBuf> {
    if let Some(p) = torrents::program(k, data) {
        return Some(p);
    }
    let it = mgr().filter(|_| k == "open")?.item(data.parse().ok()?)?;
    (it.status == Status::Done && it.exists && ferrow_core::download::runs_code(&it.path)).then_some(it.path)
}

/// Download-started handler of a tab: `true` lets the webview download it itself (`blob:`,
/// `data:`, into the download folder), `false` cancels it because `take` hands http(s) to the engine.
pub fn intercept(url: &str, path: &mut PathBuf, take: impl FnOnce(String)) -> bool {
    if url.starts_with("http://") || url.starts_with("https://") {
        let hint = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        take(hint);
        return false;
    }
    if let Some(m) = mgr() {
        let dir = m.config().dir;
        let _ = std::fs::create_dir_all(&dir);
        let name = path.file_name().map(|n| ferrow_core::download::sanitize(&n.to_string_lossy())).unwrap_or_else(|| "download".into());
        *path = unique_path(&dir, &name, &|p: &Path| p.exists());
        if let Ok(mut o) = OWN.lock() {
            o.push((url.to_string(), path.clone()));
        }
    }
    true
}

/// A tab finished loading `url` (webviews report the download URL itself as the navigation, so
/// the Referer comes from here).
pub fn page_loaded(tab: u32, url: &str) {
    let Ok(mut p) = PAGES.lock() else { return };
    p.retain(|(t, _)| *t != tab);
    if url.starts_with("http://") || url.starts_with("https://") {
        p.push((tab, url.to_string()));
    }
}

/// Referer for a download started in `tab` ("" when unknown).
pub fn referer(tab: u32) -> String {
    PAGES.lock().ok().and_then(|p| p.iter().find(|(t, _)| *t == tab).map(|(_, u)| u.clone())).unwrap_or_default()
}

/// Adds a download from a tab with the page's cookies (`view` = the tab's webview).
pub fn download(view: Option<&wry::WebView>, url: &str, referer: &str, hint: &str, incognito: bool) {
    let (u, referer, hint) = (url.to_string(), referer.to_string(), hint.to_string());
    let add = move |cookie: String| {
        let Some(m) = mgr() else { return };
        let ua = UA.lock().map(|g| g.clone()).unwrap_or_default();
        let r = Request { url: u, cookie, referer, user_agent: ua, name_hint: hint, mime: String::new(), incognito };
        if let Err(e) = m.add(r) {
            note(e);
        }
        kick();
    };
    match view {
        Some(v) => cookies(v, url, add),
        None => add(String::new()),
    }
}

/// `Cookie:` header for `url` from the tab's cookie store; `done` runs on the UI thread.
#[cfg(not(windows))]
pub fn cookies(view: &wry::WebView, url: &str, done: impl FnOnce(String) + 'static) {
    let list = view.cookies().unwrap_or_default();
    let infos: Vec<ferrow_core::download::CookieInfo> = list
        .iter()
        .map(|c| ferrow_core::download::CookieInfo {
            name: c.name().to_string(),
            value: c.value().to_string(),
            domain: c.domain().unwrap_or_default().to_string(),
            path: c.path().unwrap_or("/").to_string(),
            secure: c.secure().unwrap_or(false),
        })
        .collect();
    done(ferrow_core::download::cookie_header(&infos, url));
}

/// WebView2 matches the cookies for the URL itself (asynchronous, answer on the UI thread).
#[cfg(windows)]
pub fn cookies(view: &wry::WebView, url: &str, done: impl FnOnce(String) + 'static) {
    use std::cell::RefCell;
    use std::rc::Rc;
    use webview2_com::GetCookiesCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_2;
    use webview2_com::take_pwstr;
    use windows::core::{HSTRING, Interface, PWSTR};
    use wry::WebViewExtWindows;

    let cell: Rc<RefCell<Option<Box<dyn FnOnce(String)>>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    let c2 = cell.clone();
    let res: windows::core::Result<()> = (|| unsafe {
        let core = view.webview().cast::<ICoreWebView2_2>()?;
        let mgr = core.CookieManager()?;
        let handler = GetCookiesCompletedHandler::create(Box::new(move |res, list| {
            let mut parts = Vec::new();
            if let (Ok(()), Some(list)) = (res, list) {
                let mut n = 0u32;
                list.Count(&mut n)?;
                for i in 0..n {
                    let c = list.GetValueAtIndex(i)?;
                    let (mut name, mut value) = (PWSTR::null(), PWSTR::null());
                    c.Name(&mut name)?;
                    c.Value(&mut value)?;
                    parts.push(format!("{}={}", take_pwstr(name), take_pwstr(value)));
                }
            }
            if let Some(d) = c2.borrow_mut().take() {
                d(parts.join("; "));
            }
            Ok(())
        }));
        mgr.GetCookies(&HSTRING::from(url), &handler)
    })();
    if res.is_err() {
        if let Some(d) = cell.borrow_mut().take() {
            d(String::new());
        }
    }
}

/// Toolbar badge: downloads and torrents queued or running and their combined progress (0..1, -1 unknown).
pub fn badge() -> Value {
    let Some(m) = mgr() else { return json!({"active": 0, "progress": -1}) };
    let items = m.list();
    let active: Vec<_> = items.iter().filter(|i| matches!(i.status, Status::Queued | Status::Running)).collect();
    let (torrents, done, total) = torrents::active();
    let known = active.len() + torrents > 0 && active.iter().all(|i| i.total > 0);
    let progress = if known {
        let (d, t) = active.iter().fold((done, total), |(d, t), i| (d + i.done, t + i.total as u64));
        d as f64 / t.max(1) as f64
    } else {
        -1.0
    };
    json!({"active": active.len() + torrents, "progress": progress})
}

/// Engine items with the averaged speed and time left.
fn items(m: &Manager) -> Vec<Value> {
    let list = m.list();
    let speeds = SPEEDS.lock().ok().and_then(|g| g.as_ref().map(|h| h.iter().filter_map(|(id, s)| Some((*id, s.last?))).collect::<HashMap<_, _>>())).unwrap_or_default();
    list.iter()
        .map(|i| {
            let mut v = i.to_json();
            if let (Status::Running, Some(&sp)) = (i.status, speeds.get(&i.id)) {
                v["speed"] = sp.into();
                v["eta"] = if sp > 0 && i.total > 0 { ((i.total as u64).saturating_sub(i.done) / sp) as i64 } else { -1 }.into();
            }
            v["parts"] = i.connections.into();
            v
        })
        .collect()
}

/// Everything the downloads page shows (agents read the engine items only).
pub fn state() -> Value {
    let Some(m) = mgr() else { return json!({"items": [], "ready": false}) };
    let cfg = m.config();
    let note = NOTE.lock().map(|n| n.clone()).unwrap_or_default();
    json!({
        "ready": true,
        "items": items(m),
        "connections": cfg.connections,
        "dir": cfg.dir.to_string_lossy(),
        "defaultDir": default_dir().to_string_lossy(),
        "note": note,
    })
}

/// [`state`] plus torrents and the cancelled downloads of this session, newest first: what the pages show.
pub fn view_state() -> Value {
    let mut s = state();
    let ghosts = CANCELLED.lock().map(|c| c.clone()).unwrap_or_default();
    let torrents = torrents::list();
    s["torrents"] = torrents::settings();
    if let (Some(items), false) = (s["items"].as_array_mut(), ghosts.is_empty() && torrents.is_empty()) {
        // A cancelled download may still be listed while its worker stops: show the ghost only.
        items.retain(|v| !ghosts.iter().any(|g| g["id"].as_str().and_then(|g| g.strip_prefix('c')) == v["id"].as_str()));
        items.extend(ghosts);
        items.extend(torrents);
        // Torrents that wait for an answer come first.
        items.sort_by_key(|v| std::cmp::Reverse((v["kind"] == "add", v["created"].as_u64().unwrap_or(0))));
    }
    s
}

/// Connections per download (cheap: the sync fingerprint reads it every second).
pub fn connections() -> u8 {
    mgr().map(|m| m.config().connections).unwrap_or(4)
}

/// Folder and connections for the settings window.
pub fn settings_state() -> Value {
    let s = state();
    json!({"dir": s["dir"], "defaultDir": s["defaultDir"], "connections": s["connections"], "note": s["note"]})
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Poll fast for the next 2 s (an action or a new download is on its way).
pub fn kick() {
    if let Ok(mut f) = FAST_UNTIL.lock() {
        *f = Some(Instant::now() + Duration::from_secs(2));
    }
}

/// How long the push thread sleeps before the next [`poll`].
pub fn interval() -> Duration {
    let fast = FAST_UNTIL.lock().ok().and_then(|f| *f).is_some_and(|t| Instant::now() < t);
    let active = mgr().is_some_and(|m| m.active_count() > 0) || torrents::active().0 > 0;
    if fast || active { FAST } else { IDLE }
}

/// What changed since the last push.
pub struct Changed {
    /// New page state (JSON), `None` = same as last time.
    pub state: Option<String>,
    /// The number of active downloads changed (toolbar badge and ring).
    pub badge: bool,
    /// A `.torrent` file was downloaded and opened.
    pub torrent: bool,
}

/// Samples speeds and returns the page state when it differs from the last push. Runs on the
/// push thread (engine and statics are thread-safe).
pub fn poll() -> Changed {
    let Some(m) = mgr() else { return Changed { state: None, badge: false, torrent: false } };
    let now = Instant::now();
    let list = m.list();
    if let Ok(mut g) = SPEEDS.lock() {
        let h = g.get_or_insert_with(HashMap::new);
        h.retain(|id, _| list.iter().any(|i| i.id == *id && i.status == Status::Running));
        for i in list.iter().filter(|i| i.status == Status::Running) {
            let sp = h.entry(i.id).or_default();
            sp.last = sp.add(now, i.done).or(sp.last);
        }
    }
    let torrent = torrents::watch(&list);
    torrents::notes().into_iter().for_each(note);
    let active = list.iter().filter(|i| matches!(i.status, Status::Queued | Status::Running)).count() + torrents::active().0;
    let text = view_state().to_string();
    let Ok(mut p) = PUSHED.lock() else { return Changed { state: None, badge: false, torrent } };
    let badge = p.1 != active;
    p.1 = active;
    if p.0 == text {
        return Changed { state: None, badge, torrent };
    }
    p.0 = text.clone();
    Changed { state: Some(text), badge, torrent }
}

pub fn note(s: impl Into<String>) {
    if let Ok(mut n) = NOTE.lock() {
        *n = s.into();
    }
}

/// An action from the downloads page: `k` = action, `data` = download id or setting value.
pub fn ipc(k: &str, data: &str) {
    let Some(m) = mgr() else { return };
    kick();
    if torrents::ipc(k, data) {
        return;
    }
    // Cancelled downloads of this session: "c<id>".
    let ghost = data.len() > 1 && data.starts_with('c') && data[1..].bytes().all(|b| b.is_ascii_digit());
    if ghost && matches!(k, "remove" | "cancel" | "retry" | "resume") {
        let mut c = CANCELLED.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = c.iter().position(|v| v["id"] == data) else { return };
        match k {
            "remove" | "cancel" => {
                c.remove(pos);
            }
            "retry" | "resume" => {
                // A new request: the cookies of the first one are gone (never stored).
                let v = c.remove(pos);
                drop(c);
                let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
                download(None, &s("url"), &s("referer"), &s("name"), v["incognito"].as_bool().unwrap_or(false));
            }
            _ => {}
        }
        return;
    }
    let id = data.parse::<u64>().unwrap_or(0);
    match k {
        "pause" => m.pause(id),
        "resume" | "retry" => m.resume(id),
        "cancel" => {
            if let Some(it) = m.item(id).filter(|i| i.status != Status::Done) {
                let mut v = it.to_json();
                v["id"] = format!("c{id}").into();
                v["status"] = "cancelled".into();
                v["speed"] = 0.into();
                v["eta"] = (-1).into();
                v["finished"] = now_ms().into();
                v["exists"] = false.into();
                if let Ok(mut c) = CANCELLED.lock() {
                    c.retain(|x| x["id"] != v["id"]);
                    c.push(v);
                    if c.len() > 200 {
                        c.remove(0);
                    }
                }
            }
            m.cancel(id)
        }
        "remove" | "delete" => {
            if let Err(e) = m.remove(id, k == "delete") {
                note(e);
            }
        }
        "hash" => m.hash(id),
        "clear" => {
            m.clear_finished();
            torrents::clear();
            if let Ok(mut c) = CANCELLED.lock() {
                c.clear();
            }
        }
        "open" | "reveal" => {
            if let Some(it) = m.item(id).filter(|i| i.status == Status::Done && i.exists) {
                if k == "open" && torrents::is_file(&it.path) {
                    return torrents::add_file(&it.path, it.incognito);
                }
                open_path(&it.path, k == "reveal");
            } else {
                note("The file is no longer there.");
            }
        }
        "openFolder" => {
            let d = m.config().dir;
            let _ = std::fs::create_dir_all(&d);
            open_path(&d, false);
        }
        "connections" => {
            let c = data.parse::<u8>().unwrap_or(4).clamp(1, ferrow_core::download::MAX_CONNECTIONS);
            let cfg = Config { connections: c, ..m.config() };
            m.set_config(cfg.clone());
            save_config(&cfg);
        }
        "folder" | "folderDefault" => {
            let dir = if k == "folderDefault" { default_dir() } else { PathBuf::from(data.trim()) };
            if !dir.is_absolute() {
                note("Enter a full folder path.");
                return;
            }
            if let Err(e) = std::fs::create_dir_all(&dir) {
                note(format!("Cannot use this folder: {e}"));
                return;
            }
            torrents::set_dir(&dir);
            let cfg = Config { dir, ..m.config() };
            m.set_config(cfg.clone());
            save_config(&cfg);
            note("New downloads are saved to this folder.");
        }
        "note" => note(""),
        _ => {}
    }
}

/// Opens a file with its app, or shows it in the file manager (`reveal`).
pub fn open_path(p: &Path, reveal: bool) {
    #[cfg(not(target_os = "macos"))]
    use std::process::Command;
    #[cfg(target_os = "macos")]
    {
        crate::mac::open_file(p, reveal);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("explorer");
        if reveal {
            c.raw_arg(format!("/select,\"{}\"", p.display()));
        } else {
            c.arg(p);
        }
        let _ = c.spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if reveal { p.parent().unwrap_or(p) } else { p };
        let _ = Command::new("xdg-open").arg(target).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_is_averaged_over_the_window() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut s = Speedo::default();
        assert_eq!(s.add(ms(0), 0), None);
        assert_eq!(s.add(ms(250), 250_000), None); // less than 0.5 s of samples
        assert_eq!(s.add(ms(500), 500_000), Some(1_000_000));
        // A burst moves the average only a little.
        let mut v = 500_000;
        for n in 3..=10 {
            v += 250_000;
            s.add(ms(n * 250), v);
        }
        assert_eq!(s.add(ms(2750), v + 1_000_000), Some((v + 1_000_000 - 250_000) * 1000 / 2500));
        // Old samples drop out: the window stays about 2.5 s long.
        assert!(s.samples.len() <= 12);
        assert!(ms(2750).duration_since(s.samples[0].0) <= SPEED_WINDOW);
        // Restart from zero (no Range): starts over.
        assert_eq!(s.add(ms(3000), 10), None);
    }
}
