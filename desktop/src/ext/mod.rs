//! Chrome extensions on the desktop, both platforms: one-click install from the Chrome Web Store
//! (an "Add to Ferrow" button on the store page), install from a pasted link or a .crx/.zip file,
//! a native install question with the permissions, the toolbar extensions menu (`popup.rs`
//! menu, ids `ext:`), the popup window, a daily update check and the state behind
//! `ferrow://extensions/`.
//!
//! Windows runs extensions in WebView2 (`win.rs`, ICoreWebView2Profile7). macOS has no engine
//! support: Ferrow's own runtime in `rt_mac.rs` + `api.js`, API calls in `calls_mac.rs`.
//! Every profile is its own data folder and process, so extensions, their state and storage are
//! per profile (`<data>/extensions`, `<data>/extensions-state.json`, `<data>/extension-data`).

#[cfg(target_os = "macos")]
mod calls_mac;
#[cfg(target_os = "macos")]
pub mod rt_mac;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrow_core::extension::{self as fx, Manifest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::sync_ui::Line;
use crate::{App, Ev, Msg};

/// Store page script (tabs, page world, main frame): the "Add to Ferrow" button.
pub const STORE_JS: &str = if ON { include_str!("store.js") } else { "" };

/// Extensions are offered in this build. Not in the Mac App Store version: App Review Guideline
/// 2.5.2 does not allow code that is downloaded and adds features.
pub const ON: bool = !cfg!(feature = "mas");

const DAY: Duration = Duration::from_secs(24 * 3600);

/// An extension's own icon for its menu row: the smallest one with at least 32 px (or the largest
/// there is), from inside its folder only.
fn icon_data_url(dir: &Path) -> Option<String> {
    use base64::Engine as _;
    let m: Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).ok()?).ok()?;
    let mut icons: Vec<(u32, &str)> = m["icons"].as_object()?.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?))).collect();
    icons.sort();
    let rel = icons.iter().find(|i| i.0 >= 32).or(icons.last())?.1.trim_start_matches('/');
    let path = Path::new(rel);
    if path.components().any(|c| !matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        return None;
    }
    let mime = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    let file = dir.join(path);
    if std::fs::metadata(&file).ok()?.len() > 200_000 {
        return None;
    }
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(std::fs::read(file).ok()?)))
}

#[derive(Debug)]
pub enum ExtEv {
    /// A package was downloaded and read (not written yet): ask the user.
    Fetched(Result<Fetched, String>),
    /// Daily (or manual) update check finished: new packages by id, and the result line.
    Updates(Vec<(String, Vec<u8>)>, String),
    /// A call from an extension context (macOS runtime): (sender, body, reply id).
    #[cfg(target_os = "macos")]
    Call(rt_mac::Ctx, Value, u64),
    /// A native fetch for an extension page finished: (reply id, result).
    #[cfg(target_os = "macos")]
    Fetch(u64, Result<Value, String>),
    /// declarativeNetRequest rules converted off the main thread: (id, hash, chunks, skipped).
    #[cfg(target_os = "macos")]
    Rules(String, String, Vec<String>, usize),
    /// A click outside the popup window (macOS): close the popup, like Chrome.
    #[cfg(target_os = "macos")]
    ClosePopup,
    /// Windows: turn an extension back on after an update (reloads its folder).
    #[cfg(windows)]
    Reenable(String),
}

pub struct Fetched {
    pub bytes: Vec<u8>,
    pub store: Option<String>,
    pub id: String,
    pub manifest: Value,
}

impl std::fmt::Debug for Fetched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Fetched({}, {} bytes)", self.id, self.bytes.len())
    }
}

/// Per-extension facts Ferrow keeps (`extensions-state.json`).
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct ExtInfo {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Installed from the Chrome Web Store (gets update checks).
    #[serde(default)]
    pub store: bool,
    #[serde(default)]
    pub installed: u64,
    #[serde(default)]
    pub updated: u64,
    /// `install` / `update` until the background has seen `runtime.onInstalled`.
    #[serde(default)]
    pub pending: Option<String>,
    #[serde(default)]
    pub previous: Option<String>,
    /// New rights an update asks for: the extension stays off until the user accepts them.
    #[serde(default)]
    pub asks: Vec<String>,
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Default)]
struct StateFile {
    #[serde(default)]
    exts: HashMap<String, ExtInfo>,
    /// Last update check (ms).
    #[serde(default)]
    checked: u64,
}

/// Extension state of this window (App field).
pub struct Exts {
    file: StateFile,
    started: Instant,
    checking: bool,
    /// Result line of the last update check.
    pub update_status: String,
    /// Toolbar button rect in the chrome webview (CSS px), for the popup position.
    anchor: Option<(f64, f64, f64, f64)>,
    /// APIs an extension called that Ferrow does not have (macOS), by id.
    pub missing: HashMap<String, Vec<String>>,
    /// Badge text and title set by extensions (shown in the toolbar menu).
    pub badge: HashMap<String, String>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub title: HashMap<String, String>,
    pub popup_override: HashMap<String, String>,
    /// Background errors (macOS), by id.
    pub errors: HashMap<String, String>,
    #[cfg(target_os = "macos")]
    pub mac: calls_mac::MacState,
}

static UA: Mutex<String> = Mutex::new(String::new());

/// The engine's user agent as the chrome reports it (Chrome major version for the Web Store).
pub fn set_user_agent(ua: &str) {
    if let Ok(mut g) = UA.lock() {
        *g = ua.to_string();
    }
}

/// What the engine's own requests send.
pub fn user_agent() -> String {
    UA.lock().map(|u| u.clone()).unwrap_or_default()
}

/// Chrome version told to the Web Store: WebView2's own on Windows, a recent one on macOS.
pub fn chrome_major() -> u32 {
    UA.lock().ok().and_then(|u| fx::chrome_major(&u)).unwrap_or(fx::DEFAULT_CHROME_MAJOR)
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Windows serves Ferrow's own pages as `http://ferrow.<page>/`, which `<all_urls>` content scripts match:
/// every content script gets these pages excluded before WebView2 reads the manifest. Writes only a change.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn shield_internal(dir: &Path) {
    let path = dir.join("manifest.json");
    let Some(mut m) = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok()) else { return };
    let Some(list) = m.get_mut("content_scripts").and_then(Value::as_array_mut) else { return };
    let own: Vec<Value> = crate::PAGES.iter().map(|p| format!("*://ferrow.{p}/*").into()).collect();
    let mut changed = false;
    for c in list.iter_mut().filter_map(Value::as_object_mut) {
        let mut ex = c.get("exclude_matches").and_then(Value::as_array).cloned().unwrap_or_default();
        let new: Vec<Value> = own.iter().filter(|o| !ex.contains(o)).cloned().collect();
        changed |= !new.is_empty();
        ex.extend(new);
        c.insert("exclude_matches".into(), ex.into());
    }
    if let Some(s) = serde_json::to_string_pretty(&m).ok().filter(|_| changed) {
        let _ = crate::system::write_atomic(&path, s.as_bytes());
    }
}

/// [`shield_internal`] for every installed extension; before the first webview.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn shield_all(root: &Path) {
    for d in std::fs::read_dir(root).into_iter().flatten().flatten() {
        shield_internal(&d.path());
    }
}

fn http_get(url: &str) -> Result<Vec<u8>, String> {
    let ua = format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36", chrome_major());
    let mut r = ureq::get(url).header("User-Agent", &ua).call().map_err(|e| format!("Download failed: {e}"))?;
    if r.status() == 204 {
        return Err("The Chrome Web Store has no package of this extension for this browser version.".into());
    }
    let b = r.body_mut().with_config().limit(96 << 20).read_to_vec().map_err(|e| format!("Download failed: {e}"))?;
    if b.is_empty() {
        return Err("The Chrome Web Store sent an empty package.".into());
    }
    Ok(b)
}

impl Exts {
    pub fn load(data: &Path) -> Self {
        let file = std::fs::read_to_string(data.join("extensions-state.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Exts {
            file,
            started: Instant::now(),
            checking: false,
            update_status: String::new(),
            anchor: None,
            missing: HashMap::new(),
            badge: HashMap::new(),
            title: HashMap::new(),
            popup_override: HashMap::new(),
            errors: HashMap::new(),
            #[cfg(target_os = "macos")]
            mac: Default::default(),
        }
    }

    fn save(&self, data: &Path) {
        let p = data.join("extensions-state.json");
        let tmp = p.with_extension("tmp");
        if let Ok(j) = serde_json::to_string_pretty(&self.file) {
            if std::fs::write(&tmp, j).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    pub fn info(&self, id: &str) -> ExtInfo {
        self.file.exts.get(id).cloned().unwrap_or(ExtInfo { enabled: true, ..Default::default() })
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub fn enabled(&self, id: &str) -> bool {
        self.file.exts.get(id).is_none_or(|e| e.enabled)
    }
}

/// Text of the install question.
fn question(f: &Fetched) -> (String, String) {
    let m = Manifest::parse(f.manifest.clone());
    let name = f.manifest.get("name").and_then(Value::as_str).unwrap_or("this extension").to_string();
    let mut text = String::new();
    let perms = m.permission_summary();
    if perms.is_empty() {
        text.push_str("It needs no special permissions.");
    } else {
        text.push_str("It can:\n");
        for p in perms {
            text.push_str(&format!("• {p}\n"));
        }
    }
    if cfg!(target_os = "macos") {
        let (level, missing) = fx::support(&m);
        text.push_str(&format!("\nIn Ferrow for Mac: {}.", level.label()));
        if !missing.is_empty() {
            let shown: Vec<_> = missing.iter().take(6).cloned().collect();
            let more = if missing.len() > 6 { format!(" and {} more", missing.len() - 6) } else { String::new() };
            text.push_str(&format!(" Not available: {}{more}.", shown.join(", ")));
        }
    }
    (format!("Add \"{name}\" to Ferrow?"), text.trim_end().to_string())
}

/// Native yes/no question (modal). Tests: `FERROW_EXT_AUTO_ACCEPT=1` with `FERROW_DATA` answers yes.
fn confirm(_window: &tao::window::Window, title: &str, text: &str, ok: &str) -> bool {
    if std::env::var_os("FERROW_DATA").is_some() && std::env::var("FERROW_EXT_AUTO_ACCEPT").as_deref() == Ok("1") {
        eprintln!("ferrow: auto-accepted: {title}\n{text}");
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn};
        use objc2_foundation::NSString;
        let Some(mtm) = MainThreadMarker::new() else { return false };
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(text));
        alert.addButtonWithTitle(&NSString::from_str(ok));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        alert.runModal() == NSAlertFirstButtonReturn
    }
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{IDOK, MB_ICONQUESTION, MB_OKCANCEL, MessageBoxW};
        let _ = ok;
        let hwnd = HWND(_window.hwnd() as _);
        unsafe { MessageBoxW(Some(hwnd), &windows::core::HSTRING::from(text), &windows::core::HSTRING::from(title), MB_OKCANCEL | MB_ICONQUESTION) == IDOK }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (title, text, ok);
        false
    }
}

/// The 32-letter id of a Web Store detail page URL.
pub fn store_page_id(url: &str) -> Option<String> {
    if !ON {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    if !(rest.starts_with("chromewebstore.google.com/detail/") || rest.starts_with("chrome.google.com/webstore/detail/")) {
        return None;
    }
    ferrow_core::crx::store_id(url)
}

impl App {
    /// Downloads (Web Store link or id, .crx / .zip URL) or takes `bytes`, reads the package off
    /// the UI thread, then asks (`ExtEv::Fetched`).
    pub fn ext_install(&mut self, source: &str, bytes: Option<Vec<u8>>) {
        if self.ext_busy || !ON {
            return;
        }
        let store = ferrow_core::crx::store_id(source);
        if bytes.is_none() && store.is_none() && !source.starts_with("https://") {
            self.ext_status = "Paste a Chrome Web Store link, an extension id or an https:// link.".into();
            self.render_settings();
            return;
        }
        self.ext_busy = true;
        self.ext_status = "Downloading extension…".into();
        self.render_settings();
        self.render();
        let (p, source) = (self.proxy.clone(), source.to_string());
        let major = chrome_major();
        std::thread::spawn(move || {
            let bytes = match bytes {
                Some(b) => Ok(b),
                None => http_get(&store.as_deref().map(|id| fx::download_url(id, major)).unwrap_or(source)),
            };
            let res = bytes.and_then(|b| {
                let (id, manifest) = ferrow_core::crx::inspect(&b, store.as_deref())?;
                Ok(Fetched { bytes: b, store, id, manifest })
            });
            let _ = p.send_event(Ev::Ext(ExtEv::Fetched(res)));
        });
    }

    pub fn on_ext_ev(&mut self, ev: ExtEv) {
        match ev {
            ExtEv::Fetched(Err(e)) => {
                self.ext_busy = false;
                self.ext_status = e;
                self.render_settings();
                self.render();
            }
            ExtEv::Fetched(Ok(f)) => {
                let (title, text) = question(&f);
                if !confirm(&self.window, &title, &text, "Add extension") {
                    self.ext_busy = false;
                    self.ext_status = "Not installed.".into();
                    self.render_settings();
                    self.render();
                    return;
                }
                let prev = ferrow_core::crx::read(&self.ext_root().join(&f.id)).map(|u| u.version);
                let e = self.exts.file.exts.entry(f.id.clone()).or_insert(ExtInfo { enabled: true, ..Default::default() });
                e.store = f.store.is_some();
                e.enabled = true;
                e.asks.clear();
                if e.installed == 0 {
                    e.installed = now_ms();
                }
                e.pending = Some(if prev.is_some() { "update".into() } else { "install".into() });
                e.previous = prev;
                self.exts.save(&self.data);
                self.ext_status = "Installing…".into();
                self.render_settings();
                let (p, root) = (self.proxy.clone(), self.ext_root());
                std::thread::spawn(move || {
                    // Windows: an installed extension's folder stays in use by WebView2.
                    let res = if cfg!(windows) && root.join(&f.id).exists() {
                        ferrow_core::crx::unpack_in_place(&f.bytes, f.store.as_deref(), &root)
                    } else {
                        ferrow_core::crx::unpack(&f.bytes, f.store.as_deref(), &root)
                    };
                    #[cfg(windows)]
                    if let Ok(u) = &res {
                        shield_internal(&u.dir);
                    }
                    let _ = p.send_event(Ev::ExtUnpacked(res));
                });
            }
            ExtEv::Updates(pkgs, status) => self.ext_apply_updates(pkgs, status),
            #[cfg(target_os = "macos")]
            ExtEv::Call(ctx, v, rid) => self.ext_call(ctx, v, rid),
            #[cfg(target_os = "macos")]
            ExtEv::Fetch(rid, res) => rt_mac::reply(rid, res),
            #[cfg(target_os = "macos")]
            ExtEv::Rules(id, hash, chunks, skipped) => self.ext_rules_ready(id, hash, chunks, skipped),
            #[cfg(target_os = "macos")]
            ExtEv::ClosePopup => {
                rt_mac::close_popup();
            }
            #[cfg(windows)]
            ExtEv::Reenable(wid) => {
                let p = self.proxy.clone();
                crate::win::enable_extension(&self.ui, &wid, true, move || {
                    let _ = p.send_event(Ev::ExtAdded(Ok(String::new())));
                });
            }
        }
    }

    /// An unpacked extension is on disk (install or update): start using it.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn ext_installed(&mut self, folder: &str) {
        crate::sync::touch();
        #[cfg(target_os = "macos")]
        self.ext_mac_reload(folder);
        #[cfg(not(target_os = "macos"))]
        let _ = folder;
    }

    /// Store page button (IPC `storeAdd` from a tab on the Web Store; the id comes from the tab URL).
    pub fn ext_store_add(&mut self, tab: u32) {
        let Some(i) = self.index_of(tab) else { return };
        if self.tabs[i].private {
            return;
        }
        let url = self.tabs[i].url.clone();
        if store_page_id(&url).is_some() {
            self.ext_install(&url, None);
        }
    }

    // ---------------------------------------------------------------- toolbar menu

    /// Toolbar extensions button: menu of the installed extensions. `rect` = the button
    /// in the chrome webview ("x,y,w,h", CSS px) for the popup position.
    pub fn ext_menu(&mut self, rect: &str) {
        let r: Vec<f64> = rect.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        if r.len() == 4 {
            self.exts.anchor = Some((r[0], r[1], r[2], r[3]));
        }
        let mut lines = Vec::new();
        let mut meta = serde_json::Map::new();
        let list = ferrow_core::crx::list(&self.ext_root());
        let ids = self.ext_ids();
        for u in list.iter().filter(|u| u.id != "smoke-test") {
            let wid = ids.get(&u.id).cloned().unwrap_or_else(|| u.id.clone());
            let on = self.ext_is_on(&u.id, &wid);
            let badge = self.exts.badge.get(&u.id).filter(|b| !b.is_empty()).map(|b| format!("  [{b}]")).unwrap_or_default();
            let has_popup = self.exts.popup_override.get(&u.id).map(|p| !p.is_empty()).unwrap_or(u.popup.is_some());
            let action = format!("ext:action:{}", u.id);
            if let Some(icon) = icon_data_url(&u.dir) {
                meta.insert(format!("sub:{action}"), json!({"icon": icon}));
            }
            lines.push(Line::Sub(
                format!("{}{badge}", u.name),
                vec![
                    Line::Item(action, if has_popup { "Open" } else { "Run on this page" }.into(), on),
                    Line::Item(format!("ext:options:{}", u.id), "Options".into(), on && u.options.is_some()),
                    Line::Sep,
                    Line::Item(format!("ext:toggle:{}", u.id), if on { "Turn off" } else { "Turn on" }.into(), true),
                    Line::Item(format!("ext:remove:{}", u.id), "Remove…".into(), true),
                ],
            ));
        }
        if lines.is_empty() {
            lines.push(Line::Item("ext:none".into(), "No extensions yet".into(), false));
        }
        lines.push(Line::Sep);
        lines.push(Line::Item("ext:store".into(), "Get extensions (Chrome Web Store)".into(), true));
        lines.push(Line::Item("ext:manage".into(), "Manage extensions".into(), true));
        self.show_menu("ext", self.button_anchor(rect), lines, meta.into());
    }

    #[cfg_attr(windows, allow(unused_variables))]
    fn ext_is_on(&self, folder: &str, _wid: &str) -> bool {
        #[cfg(windows)]
        return self.ext_list.as_ref().and_then(|l| l.iter().find(|(i, _, _)| i == _wid)).is_some_and(|l| l.2);
        #[cfg(not(windows))]
        return self.exts.enabled(folder);
    }

    /// `ext:<action>:<id>` menu picks.
    pub fn on_ext_menu(&mut self, rest: &str) {
        let (action, id) = rest.split_once(':').unwrap_or((rest, ""));
        match action {
            "store" => self.new_tab("https://chromewebstore.google.com/category/extensions"),
            "manage" => self.open_page(crate::EXTENSIONS),
            "action" => {
                self.ext_grant_tab(id);
                self.ext_action(id)
            }
            "options" => self.ext_open_options(id),
            "toggle" => {
                let on = !self.ext_is_on(id, &self.ext_ids().get(id).cloned().unwrap_or_else(|| id.to_string()));
                self.ext_set_enabled(id, on);
            }
            "remove" => {
                let name = ferrow_core::crx::read(&self.ext_root().join(id)).map(|u| u.name).unwrap_or_else(|| id.into());
                if confirm(&self.window, &format!("Remove \"{name}\"?"), "Its settings and data in Ferrow are deleted too.", "Remove") {
                    self.ext_remove(id);
                }
            }
            _ => {}
        }
    }

    /// Screen position (physical px) under the toolbar button for the popup.
    fn ext_anchor(&self) -> Option<(i32, i32)> {
        let (x, y, w, h) = self.exts.anchor?;
        let scale = self.window.scale_factor();
        let inner = self.window.inner_position().ok()?;
        let chrome = self.layout().chrome;
        let popup_w = 360.0 * scale;
        let px = inner.x as f64 + chrome.x as f64 + (x + w) * scale - popup_w;
        let py = inner.y as f64 + chrome.y as f64 + (y + h) * scale + 4.0 * scale;
        Some((px.max(inner.x as f64) as i32, py as i32))
    }

    /// The user picked the extension: `activeTab` covers the page in front until it leaves its site.
    fn ext_grant_tab(&mut self, _id: &str) {
        #[cfg(target_os = "macos")]
        if let Some(t) = self.tabs.get(self.active).filter(|t| !t.private && !crate::is_internal(&t.url)) {
            self.exts.mac.granted.insert(_id.to_string(), (t.id, calls_mac::origin_of(&t.url)));
        }
    }

    /// Toolbar action: the popup, or `action.onClicked` for extensions without one.
    pub fn ext_action(&mut self, id: &str) {
        let Some(u) = ferrow_core::crx::read(&self.ext_root().join(id)) else { return };
        let popup = self.exts.popup_override.get(id).cloned().filter(|p| !p.is_empty()).or(u.popup.clone());
        #[cfg(target_os = "macos")]
        {
            match popup {
                Some(p) => {
                    let anchor = self.ext_anchor();
                    if let Err(e) = rt_mac::open_page(id, rt_mac::PageKind::Popup, &p, anchor) {
                        self.ext_status = e;
                        self.render_settings();
                    }
                }
                None => self.ext_action_clicked(id),
            }
        }
        #[cfg(windows)]
        {
            let wid = self.ext_ids().get(id).cloned().unwrap_or_else(|| id.to_string());
            match popup {
                Some(p) => {
                    let anchor = self.ext_anchor();
                    self.ext_win_popup(&format!("chrome-extension://{wid}/{}", p.trim_start_matches('/')), anchor);
                }
                None => {
                    self.ext_status = format!("{} has no popup; WebView2 runs its toolbar action only from Chrome's own toolbar.", u.name);
                    self.open_page(crate::EXTENSIONS);
                }
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = popup;
    }

    pub fn ext_open_options(&mut self, id: &str) {
        let Some(u) = ferrow_core::crx::read(&self.ext_root().join(id)) else { return };
        let Some(opt) = u.options else { return };
        #[cfg(target_os = "macos")]
        if let Err(e) = rt_mac::open_page(id, rt_mac::PageKind::Options, &opt, None) {
            self.ext_status = e;
            self.render_settings();
        }
        #[cfg(not(target_os = "macos"))]
        {
            let wid = self.ext_ids().get(id).cloned().unwrap_or_else(|| id.to_string());
            self.new_tab(&format!("chrome-extension://{wid}/{}", opt.trim_start_matches('/')));
        }
    }

    pub fn ext_set_enabled(&mut self, id: &str, on: bool) {
        let asks = self.exts.info(id).asks;
        if on && !asks.is_empty() {
            let name = ferrow_core::crx::read(&self.ext_root().join(id)).map(|u| u.name).unwrap_or_else(|| id.into());
            let list: String = asks.iter().map(|l| format!("\n• {l}")).collect();
            if !confirm(&self.window, &format!("\"{name}\" asks for new rights"), &format!("Since its last update it can also:{list}"), "Accept and turn on") {
                self.render_settings();
                return;
            }
            if let Some(e) = self.exts.file.exts.get_mut(id) {
                e.asks.clear();
            }
        }
        self.exts.file.exts.entry(id.to_string()).or_insert(ExtInfo { enabled: true, ..Default::default() }).enabled = on;
        self.exts.save(&self.data);
        #[cfg(windows)]
        {
            let wid = self.ext_ids().get(id).cloned().unwrap_or_else(|| id.to_string());
            let p = self.proxy.clone();
            crate::win::enable_extension(&self.ui, &wid, on, move || {
                let _ = p.send_event(Ev::ExtAdded(Ok(String::new())));
            });
        }
        #[cfg(target_os = "macos")]
        self.ext_mac_reload(id);
        self.render_settings();
    }

    pub fn ext_remove(&mut self, folder_or_id: &str) {
        crate::sync::touch();
        let ids = self.ext_ids();
        let folder = ferrow_core::crx::list(&self.ext_root()).into_iter().find(|u| u.id == folder_or_id || ids.get(&u.id).map(String::as_str) == Some(folder_or_id));
        let Some(u) = folder else { return };
        let wid = ids.get(&u.id).cloned().unwrap_or_else(|| u.id.clone());
        self.save_ext_ids(&u.id, None);
        self.exts.file.exts.remove(&u.id);
        self.exts.save(&self.data);
        self.ext_status = format!("{} removed.", u.name);
        let dir = u.dir.clone();
        let data_dir = self.data.join("extension-data").join(&u.id);
        #[cfg(windows)]
        {
            let p = self.proxy.clone();
            crate::win::remove_extension(&self.ui, &wid, move || {
                // WebView2 no longer uses the folder once the extension is removed.
                let _ = std::fs::remove_dir_all(dir);
                let _ = std::fs::remove_dir_all(data_dir);
                let _ = p.send_event(Ev::ExtAdded(Ok(String::new())));
            });
        }
        #[cfg(not(windows))]
        {
            let _ = wid;
            #[cfg(target_os = "macos")]
            self.ext_mac_unload(&u.id);
            let _ = std::fs::remove_dir_all(dir);
            let _ = std::fs::remove_dir_all(data_dir);
        }
        self.render_settings();
    }

    // ---------------------------------------------------------------- updates

    /// Every second: alarms (macOS) and the daily update check.
    pub fn ext_tick(&mut self) {
        if !ON {
            return;
        }
        #[cfg(target_os = "macos")]
        self.ext_alarms_tick();
        if self.smoke.is_some() || self.exts.checking || self.exts.started.elapsed() < Duration::from_secs(60) {
            return;
        }
        if now_ms().saturating_sub(self.exts.file.checked) > DAY.as_millis() as u64 {
            self.ext_check_updates(false);
        }
    }

    pub fn ext_check_updates(&mut self, manual: bool) {
        if self.exts.checking {
            return;
        }
        let list: Vec<(String, String)> = ferrow_core::crx::list(&self.ext_root())
            .into_iter()
            .filter(|u| self.exts.info(&u.id).store || ferrow_core::crx::store_id(&u.id).is_some() && Manifest::load(&u.dir).is_some_and(|m| m.raw.get("key").is_some()))
            .map(|u| (u.id, u.version))
            .collect();
        self.exts.checking = true;
        self.exts.file.checked = now_ms();
        self.exts.save(&self.data);
        if manual {
            self.exts.update_status = "Checking for extension updates…".into();
            self.render_settings();
        }
        let p = self.proxy.clone();
        let major = chrome_major();
        std::thread::spawn(move || {
            let (mut out, mut errors) = (Vec::new(), 0);
            for (id, version) in &list {
                let check = http_get(&fx::update_check_url(id, version, major)).map(|b| String::from_utf8_lossy(&b).into_owned());
                match check {
                    Ok(xml) => {
                        if let Some((v, url)) = fx::parse_update_check(&xml) {
                            if fx::newer(&v, version) {
                                match http_get(&url) {
                                    Ok(b) => out.push((id.clone(), b)),
                                    Err(_) => errors += 1,
                                }
                            }
                        }
                    }
                    Err(_) => errors += 1,
                }
            }
            let status = match (out.len(), errors) {
                (0, 0) => format!("Extensions are up to date ({} checked).", list.len()),
                (n, 0) => format!("{n} extension update(s) downloaded."),
                (n, e) => format!("{n} update(s) downloaded, {e} check(s) failed (offline?)."),
            };
            let _ = p.send_event(Ev::Ext(ExtEv::Updates(out, status)));
        });
    }

    fn ext_apply_updates(&mut self, pkgs: Vec<(String, Vec<u8>)>, status: String) {
        self.exts.checking = false;
        self.exts.update_status = status;
        let root = self.ext_root();
        for (id, bytes) in pkgs {
            let prev = ferrow_core::crx::read(&root.join(&id)).map(|u| u.version);
            let old = Manifest::load(&root.join(&id));
            let res = if cfg!(windows) { ferrow_core::crx::unpack_in_place(&bytes, Some(&id), &root) } else { ferrow_core::crx::unpack(&bytes, Some(&id), &root) };
            match res {
                Ok(u) => {
                    let e = self.exts.file.exts.entry(id.clone()).or_insert(ExtInfo { enabled: true, store: true, ..Default::default() });
                    e.updated = now_ms();
                    e.pending = Some("update".into());
                    e.previous = prev;
                    // More rights than before: off until the user says yes (a sold extension often starts like this).
                    let more = match (old, Manifest::load(&u.dir)) {
                        (Some(old), Some(new)) => new.new_rights(&old),
                        _ => Vec::new(),
                    };
                    let asks = !more.is_empty();
                    if asks {
                        e.enabled = false;
                        for l in more {
                            if !e.asks.contains(&l) {
                                e.asks.push(l);
                            }
                        }
                    }
                    #[cfg(windows)]
                    shield_internal(&u.dir);
                    eprintln!("ferrow: extension {} updated to {}", u.name, u.version);
                    #[cfg(target_os = "macos")]
                    self.ext_mac_reload(&id);
                    #[cfg(windows)]
                    {
                        // Reload the unpacked folder: off and on again.
                        let wid = self.ext_ids().get(&id).cloned().unwrap_or_else(|| id.clone());
                        let (p, w2) = (self.proxy.clone(), wid.clone());
                        let on = !asks && self.exts.info(&id).enabled;
                        crate::win::enable_extension(&self.ui, &wid, false, move || {
                            let _ = p.send_event(if on { Ev::Ext(ExtEv::Reenable(w2)) } else { Ev::ExtAdded(Ok(String::new())) });
                        });
                    }
                }
                Err(e) => eprintln!("ferrow: extension update {id} failed: {e}"),
            }
        }
        self.exts.save(&self.data);
        self.render_settings();
    }

    // ---------------------------------------------------------------- settings page

    /// State of `ferrow://extensions/`: folders on disk with WebView2's or Ferrow's own state.
    pub fn extensions_state(&self) -> Value {
        let on_disk = ferrow_core::crx::list(&self.ext_root());
        let ids = self.ext_ids();
        let mac = cfg!(target_os = "macos");
        let list: Vec<_> = on_disk
            .iter()
            .map(|u| {
                let wid = ids.get(&u.id).cloned().unwrap_or_else(|| u.id.clone());
                let info = self.exts.info(&u.id);
                let (enabled, installed) = if mac {
                    (Some(info.enabled), true)
                } else {
                    let live = self.ext_list.as_ref().and_then(|l| l.iter().find(|(i, _, _)| *i == wid));
                    (live.map(|l| l.2), live.is_some())
                };
                let m = Manifest::load(&u.dir);
                let (level, missing) = m.as_ref().map(fx::support).unwrap_or((fx::Level::NotSupported, vec!["manifest.json is unreadable".into()]));
                let mut missing = missing;
                for api in self.exts.missing.get(&u.id).into_iter().flatten() {
                    missing.push(format!("{api}()"));
                }
                let level = if mac && level == fx::Level::Supported && self.exts.missing.get(&u.id).is_some_and(|v| !v.is_empty()) { fx::Level::Partly } else { level };
                json!({
                    "id": wid, "folder": u.id, "name": u.name, "version": u.version, "description": u.description,
                    "options": u.options, "popup": u.popup, "enabled": enabled, "installed": installed,
                    "store": info.store, "level": if mac { level.key() } else { "engine" }, "levelText": if mac { level.label() } else { "Runs in WebView2" },
                    "missing": if mac { missing } else { Vec::new() },
                    "error": if info.asks.is_empty() { self.exts.errors.get(&u.id).cloned() } else {
                        Some(format!("Turned off: the last update asks for new rights ({}). Turn it on to accept them.", info.asks.join("; ")))
                    },
                })
            })
            .collect();
        json!({
            "list": list, "supported": mac || self.ext_list.is_some() || cfg!(not(any(windows, target_os = "macos"))), "busy": self.ext_busy, "status": self.ext_status,
            "mac": mac, "updateStatus": self.exts.update_status, "checking": self.exts.checking,
            "offers": if self.sync.signed_in() && self.sync.state.kinds.settings {
                self.sync.remote.extensions.iter().filter(|(id, _)| !on_disk.iter().any(|u| &u.id == id)).map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>()
            } else { Vec::new() },
        })
    }

    /// Messages of `ferrow://extensions/` (only from Ferrow's own pages). False = not an extension message.
    pub fn on_ext_page_msg(&mut self, m: &Msg) -> bool {
        match m.t.as_str() {
            "extReady" => {
                self.render_settings();
                self.refresh_extensions();
            }
            "extInstall" => self.ext_install(&m.url, None),
            "extFile" => {
                use base64::Engine as _;
                let b64 = m.data.split_once(',').map(|(_, d)| d).unwrap_or(&m.data);
                match base64::engine::general_purpose::STANDARD.decode(b64) {
                    Ok(b) => self.ext_install(&m.url, Some(b)),
                    Err(_) => {
                        self.ext_status = "Could not read the file.".into();
                        self.render_settings();
                    }
                }
            }
            "extEnable" => {
                let folder = self.ext_folder(&m.ext);
                self.ext_set_enabled(&folder, m.on);
            }
            "extRemove" => {
                let folder = self.ext_folder(&m.ext);
                self.ext_remove(&folder);
            }
            "extPage" => {
                let folder = self.ext_folder(&m.ext);
                if m.k == "options" {
                    self.ext_open_options(&folder);
                } else {
                    self.exts.anchor = None;
                    self.ext_grant_tab(&folder);
                    self.ext_action(&folder);
                }
            }
            "extUpdate" => self.ext_check_updates(true),
            _ => return false,
        }
        true
    }

    /// Folder name of an extension from a folder name or a WebView2 id.
    fn ext_folder(&self, id: &str) -> String {
        let ids = self.ext_ids();
        ids.iter().find(|(_, w)| w.as_str() == id).map(|(f, _)| f.clone()).unwrap_or_else(|| id.to_string())
    }

    /// Path of an extension folder.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn ext_dir(&self, id: &str) -> PathBuf {
        self.ext_root().join(id)
    }

    // ---------------------------------------------------------------- popup window (Windows)

    #[cfg(windows)]
    fn ext_win_popup(&mut self, url: &str, anchor: Option<(i32, i32)>) {
        win_popup::open(&mut self.ctx, url, anchor);
    }
}

/// Window events of the extension windows (popup, options, background host). True = handled.
pub fn window_event(id: tao::window::WindowId, event: &tao::event::WindowEvent) -> bool {
    use tao::event::WindowEvent;
    #[cfg(target_os = "macos")]
    {
        let Some(kind) = rt_mac::window_kind(id) else { return false };
        match (kind, event) {
            (rt_mac::PageKind::Popup, WindowEvent::CloseRequested) => {
                rt_mac::close_popup();
            }
            (rt_mac::PageKind::Options, WindowEvent::CloseRequested) => {
                rt_mac::close_options();
            }
            _ => {}
        }
        true
    }
    #[cfg(windows)]
    {
        if !win_popup::owns(id) {
            return false;
        }
        if matches!(event, WindowEvent::Focused(false) | WindowEvent::CloseRequested) {
            win_popup::close();
        }
        true
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (id, event);
        false
    }
}

/// Creates the hidden extension windows (before the event loop runs; `App` has no window target).
pub fn create_windows(target: &tao::event_loop::EventLoopWindowTarget<Ev>, proxy: &tao::event_loop::EventLoopProxy<Ev>) {
    use tao::dpi::LogicalSize;
    use tao::window::WindowBuilder;
    let popup = WindowBuilder::new()
        .with_title("Extension")
        .with_decorations(false)
        .with_resizable(false)
        .with_visible(false)
        .with_always_on_top(true)
        .with_inner_size(LogicalSize::new(360.0, 240.0));
    #[cfg(target_os = "macos")]
    {
        let Ok(popup) = popup.build(target) else { return };
        let host = WindowBuilder::new().with_title("Ferrow extensions").with_visible(false).with_inner_size(LogicalSize::new(400.0, 300.0)).build(target);
        let options = WindowBuilder::new().with_title("Extension options").with_visible(false).with_inner_size(LogicalSize::new(980.0, 720.0)).build(target);
        if let (Ok(host), Ok(options)) = (host, options) {
            rt_mac::init(proxy.clone(), host, popup, options);
        }
    }
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowBuilderExtWindows;
        let _ = proxy;
        if let Ok(w) = popup.with_skip_taskbar(true).build(target) {
            win_popup::init(w);
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (popup, target, proxy);
}

#[cfg(windows)]
mod win_popup {
    //! Windows: extension popups (`chrome-extension://<id>/popup.html`) in a small borderless
    //! window of the same WebView2 profile, so the popup runs as the extension's own page.
    use std::cell::RefCell;

    use tao::window::Window;
    use wry::{WebContext, WebView, WebViewBuilder};

    thread_local! {
        static W: RefCell<(Option<Window>, Option<WebView>)> = const { RefCell::new((None, None)) };
    }

    pub fn init(w: Window) {
        W.with(|s| s.borrow_mut().0 = Some(w));
    }

    pub fn owns(id: tao::window::WindowId) -> bool {
        W.with(|s| s.borrow().0.as_ref().is_some_and(|w| w.id() == id))
    }

    pub fn open(ctx: &mut WebContext, url: &str, anchor: Option<(i32, i32)>) {
        close();
        W.with(|s| {
            let mut s = s.borrow_mut();
            let Some(win) = s.0.as_ref() else { return };
            win.set_inner_size(tao::dpi::LogicalSize::new(380.0, 520.0));
            if let Some((x, y)) = anchor {
                win.set_outer_position(tao::dpi::PhysicalPosition::new(x, y));
            }
            use wry::WebViewBuilderExtWindows;
            let b = WebViewBuilder::new_with_web_context(ctx).with_browser_extensions_enabled(true).with_url(url);
            match b.build(win) {
                Ok(v) => {
                    win.set_visible(true);
                    win.set_focus();
                    let _ = v.focus();
                    s.1 = Some(v);
                }
                Err(e) => eprintln!("extension popup: {e}"),
            }
        });
    }

    pub fn close() {
        W.with(|s| {
            let mut s = s.borrow_mut();
            s.1 = None;
            if let Some(w) = s.0.as_ref() {
                w.set_visible(false);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_scripts_stay_out_of_ferrows_pages() {
        let root = std::env::temp_dir().join(format!("ferrow-shield-{}", std::process::id()));
        let d = root.join("abc");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("manifest.json"), r#"{"name":"x","content_scripts":[{"matches":["<all_urls>"],"js":["a.js"],"exclude_matches":["*://b.example/*"]}]}"#).unwrap();
        shield_internal(&d);
        let once = std::fs::read_to_string(d.join("manifest.json")).unwrap();
        shield_all(d.parent().unwrap()); // no doubles
        assert_eq!(std::fs::read_to_string(d.join("manifest.json")).unwrap(), once);
        let m: Value = serde_json::from_str(&std::fs::read_to_string(d.join("manifest.json")).unwrap()).unwrap();
        let ex = m["content_scripts"][0]["exclude_matches"].as_array().unwrap();
        assert_eq!(ex.len(), crate::PAGES.len() + 1);
        assert!(ex.contains(&"*://ferrow.passwords/*".into()) && ex.contains(&"*://b.example/*".into()));
        let _ = std::fs::remove_dir_all(root);
    }
}
