//! Desktop side of Ferrow's download manager (engine: `ferrow_core::download`).
//!
//! Every tab's webview hands its downloads to one engine (`with_download_started_handler` cancels
//! the webview's own download). The page's cookies come from the webview: WebView2's cookie
//! manager (`GetCookies` for the URL) on Windows, WKHTTPCookieStore (all cookies of the tab's data
//! store, matched in core) on macOS. Incognito tabs read their own (in-memory) cookie store and
//! the engine never writes those cookies to disk. `blob:` and `data:` downloads stay with the
//! webview (the engine cannot fetch them); they are saved into the same download folder.
//!
//! State files: `<data>/downloads/<id>.json`; settings: `<data>/downloads.json`. The page
//! `ferrow://downloads` polls `ferrow://downloads/state.json` and sends actions over IPC.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use ferrow_core::download::{Config, Manager, Request, Status, unique_path};
use serde_json::{Value, json};

static MGR: OnceLock<Manager> = OnceLock::new();
static SETTINGS: OnceLock<PathBuf> = OnceLock::new();
static UA: Mutex<String> = Mutex::new(String::new());
static NOTE: Mutex<String> = Mutex::new(String::new());
/// Last page each tab finished loading (the Referer of its downloads).
static PAGES: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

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
    let _ = std::fs::write(path, v.to_string());
}

/// Loads the queue and continues unfinished downloads.
pub fn init(data: &Path) {
    let settings = data.join("downloads.json");
    let cfg = load_config(&settings);
    let _ = SETTINGS.set(settings);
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

/// Stops the workers at app exit (they continue at the next start).
pub fn shutdown() {
    if let Some(m) = mgr() {
        m.shutdown(Duration::from_millis(1500));
    }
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
    };
    match view {
        Some(v) => cookies(v, url, add),
        None => add(String::new()),
    }
}

/// `Cookie:` header for `url` from the tab's cookie store; `done` runs on the UI thread.
#[cfg(not(windows))]
fn cookies(view: &wry::WebView, url: &str, done: impl FnOnce(String) + 'static) {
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
fn cookies(view: &wry::WebView, url: &str, done: impl FnOnce(String) + 'static) {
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

/// Toolbar badge: downloads queued or running and their combined progress (0..1, -1 unknown).
pub fn badge() -> Value {
    let Some(m) = mgr() else { return json!({"active": 0, "progress": -1}) };
    let items = m.list();
    let active: Vec<_> = items.iter().filter(|i| matches!(i.status, Status::Queued | Status::Running)).collect();
    let known = !active.is_empty() && active.iter().all(|i| i.total > 0);
    let progress = if known {
        let (d, t) = active.iter().fold((0u64, 0u64), |(d, t), i| (d + i.done, t + i.total as u64));
        d as f64 / t.max(1) as f64
    } else {
        -1.0
    };
    json!({"active": active.len(), "progress": progress})
}

/// Everything the downloads page shows.
pub fn state() -> Value {
    let Some(m) = mgr() else { return json!({"items": [], "ready": false}) };
    let cfg = m.config();
    let note = NOTE.lock().map(|n| n.clone()).unwrap_or_default();
    json!({
        "ready": true,
        "items": m.list().iter().map(|i| i.to_json()).collect::<Vec<_>>(),
        "connections": cfg.connections,
        "dir": cfg.dir.to_string_lossy(),
        "defaultDir": default_dir().to_string_lossy(),
        "note": note,
    })
}

fn note(s: impl Into<String>) {
    if let Ok(mut n) = NOTE.lock() {
        *n = s.into();
    }
}

/// An action from the downloads page: `k` = action, `data` = download id or setting value.
pub fn ipc(k: &str, data: &str) {
    let Some(m) = mgr() else { return };
    let id = data.parse::<u64>().unwrap_or(0);
    match k {
        "pause" => m.pause(id),
        "resume" | "retry" => m.resume(id),
        "cancel" => m.cancel(id),
        "remove" => m.remove(id, false),
        "delete" => m.remove(id, true),
        "hash" => m.hash(id),
        "clear" => m.clear_finished(),
        "open" | "reveal" => {
            if let Some(it) = m.item(id).filter(|i| i.status == Status::Done && i.exists) {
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
fn open_path(p: &Path, reveal: bool) {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    {
        let mut c = Command::new("open");
        if reveal {
            c.arg("-R");
        }
        let _ = c.arg(p).spawn();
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
