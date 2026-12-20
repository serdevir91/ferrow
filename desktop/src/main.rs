//! Ferrow for Windows (WebView2) and macOS (WKWebView, see `mac.rs`): tabs with the Rust core for ad blocking.
//! The browser chrome (tab strip + toolbar) is its own small HTML webview; every tab is a child
//! webview below it. Inactive tabs drop to WebView2's low-memory mode; beyond `MAX_LIVE` they are
//! closed and reloaded on demand.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod agent;
mod blocking;
mod layout;
mod look;
mod profiles;
mod shell;
mod sidebar;
mod dl_panel;
mod downloads;
#[cfg(target_os = "macos")]
mod mac;
mod stats;
mod sync;
mod sync_ui;
mod system;
mod update;
#[cfg(windows)]
mod win;

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
use wry::http::{Request, Response};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};

const VERSION: &str = "0.0.20-beta";
const MAX_LIVE: usize = 6;
const HOME: &str = "ferrow://home/";
const HOME_PRIVATE: &str = "ferrow://home/?incognito";
const SETTINGS: &str = "ferrow://settings/";
const STATS: &str = "ferrow://stats/";
const EXTENSIONS: &str = "ferrow://extensions/";
const DOWNLOADS: &str = "ferrow://downloads/";
const RELEASES: &str = "https://github.com/serdevir91/ferrow/releases";

const UI_HTML: &str = include_str!("ui.html");
const HOME_HTML: &str = include_str!("../../android/app/src/main/assets/home.html");
const SETTINGS_HTML: &str = include_str!("settings.html");
const STATS_HTML: &str = include_str!("stats.html");
const EXTENSIONS_HTML: &str = include_str!("extensions.html");
const DOWNLOADS_HTML: &str = include_str!("downloads.html");

/// Forwards browser shortcuts from web pages to the shell (pages may only send these keys).
const KEYS_JS: &str = r#"document.addEventListener('keydown',e=>{const c=e.ctrlKey||e.metaKey;let k=null;
if(c&&e.shiftKey&&(e.key==='N'||e.key==='n'))k='n';else if(c&&e.key==='t')k='t';else if(c&&!e.shiftKey&&e.key==='j')k='j';else if(c&&e.key==='w')k='w';else if(c&&e.key==='l')k='l';
else if(c&&e.key==='Tab')k=e.shiftKey?'stab':'tab';else if(e.altKey&&e.key==='ArrowLeft')k='back';
else if(e.altKey&&e.key==='ArrowRight')k='fwd';
if(k&&window.ipc){e.preventDefault();window.ipc.postMessage(JSON.stringify({t:'key',k}))}},true);"#;

#[derive(Debug)]
enum Ev {
    Ui(String),
    /// The custom window frame's close button (same path as `CloseRequested`).
    Quit,
    /// IPC from a tab: (tab id, body, page URL).
    TabIpc(u32, String, String),
    Load(u32, bool, String),
    Title(u32, String),
    /// A page asked for a new window: (url, opener tab id).
    Open(String, u32),
    /// A tab started a download: (tab id, url, file name the webview suggested).
    Download(u32, String, String),
    /// Downloads changed (`downloads::poll`): new page state JSON, toolbar badge changed.
    Downloads(Option<String>, bool),
    /// An extension package was downloaded and unpacked (or failed).
    ExtUnpacked(Result<ferrow_core::crx::Unpacked, String>),
    /// WebView2 finished installing an extension.
    ExtAdded(Result<String, String>),
    /// The profile's extensions as (id, name, enabled); `None` = no extension support.
    ExtList(Option<Vec<(String, String, bool)>>),
    /// Smoke test: the test extension was installed (WebView2 id) or failed.
    SmokeExt(Result<String, String>),
    /// Smoke test: whether the test extension's content script ran on the page.
    SmokeExtRan(bool),
    /// Message from the sidebar panel webview: (body, page URL).
    Panel(String, String),
    Lists(bool),
    Update(Option<update::Release>, bool),
    UpdateReady(Result<PathBuf, String>, String),
    Tick,
    SmokeDone,
    #[cfg(target_os = "macos")]
    Mac(mac::MacEv),
    /// An AI agent's request (`agent.rs`) and where its answer goes.
    Agent(agent::Cmd, agent::Reply),
    /// A second launch handed over URLs or files; `true` = only bring the window to the front
    /// (another profile switched to this one).
    External(Vec<String>, bool),
    /// Once after start: offer to become the default browser.
    AskDefault,
    /// Result line of an "Add to Claude" button.
    AgentStatus(String),
    /// Google Drive sync (`sync_ui.rs`).
    Sync(sync_ui::SyncEv),
}

#[derive(Deserialize)]
struct Msg {
    t: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    id: u32,
    #[serde(default)]
    k: String,
    #[serde(default)]
    ext: String,
    #[serde(default)]
    #[cfg_attr(not(windows), allow(dead_code))]
    on: bool,
    #[serde(default)]
    data: String,
}

#[derive(Serialize, Deserialize, Default)]
struct Session {
    tabs: Vec<String>,
    active: usize,
    /// Lock flag per entry of `tabs` (missing in older files).
    #[serde(default)]
    locked: Vec<bool>,
}

struct Tab {
    id: u32,
    url: String,
    title: String,
    view: Option<WebView>,
    last: Instant,
    blocked: Arc<AtomicU32>,
    #[cfg_attr(not(windows), allow(dead_code))]
    page: Arc<Mutex<String>>,
    /// Incognito (WebView2 InPrivate): no session, history or stats; data gone with the last such tab.
    private: bool,
    /// Locked tabs cannot be closed until unlocked.
    locked: bool,
}

impl Tab {
    fn new(id: u32, url: &str, private: bool) -> Self {
        Tab {
            id,
            url: url.to_string(),
            title: String::new(),
            view: None,
            last: Instant::now(),
            blocked: Arc::new(AtomicU32::new(0)),
            page: Arc::new(Mutex::new(String::new())),
            private,
            locked: false,
        }
    }
}

/// Smoke test progress (`--smoke <url>`).
struct Smoke {
    tab: u32,
    started: Instant,
    /// Test extension: None = not installed yet, Some(Err) = install failed.
    ext: Option<Result<String, String>>,
    ext_ran: Option<bool>,
    private_tab: Option<u32>,
    loaded: bool,
}

struct App {
    window: Window,
    ui: WebView,
    ctx: WebContext,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u32,
    proxy: EventLoopProxy<Ev>,
    data: PathBuf,
    update: Option<update::Release>,
    updating: bool,
    status: String,
    smoke: Option<Smoke>,
    exit_code: i32,
    /// Last extension list from WebView2 (None = unknown or not supported).
    ext_list: Option<Vec<(String, String, bool)>>,
    ext_status: String,
    ext_busy: bool,
    stats_saved: Instant,
    look: look::Prefs,
    views: shell::Views,
    stores: sidebar::Stores,
    /// Agents waiting for a page load.
    agent_waits: agent::Waits,
    /// Result line of the last "Add to Claude" button in Settings.
    agent_status: String,
    /// This process's profile (name and colour re-read from `profiles.json` now and then).
    profile: profiles::Profile,
    /// More profiles than the default one exist (toolbar button).
    profile_others: bool,
    profile_read: Instant,
    /// Result line of the last profile action in Settings.
    profile_status: String,
    /// Google Drive sync of this profile.
    sync: sync_ui::SyncUi,
}


/// URL a webview actually loads for an internal page (WebView2 serves custom schemes as http://<scheme>.<host>/).
fn load_target(url: &str) -> String {
    if cfg!(windows) {
        if let Some(rest) = url.strip_prefix("ferrow://") {
            return format!("http://ferrow.{rest}");
        }
    }
    url.to_string()
}

/// Inverse of [`load_target`]: maps what a webview reports back to Ferrow's own URL.
fn logical_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("http://ferrow.") {
        return format!("ferrow://{rest}");
    }
    url.to_string()
}

fn is_internal(url: &str) -> bool {
    logical_url(url).starts_with("ferrow://")
}

fn serve(_: wry::WebViewId, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let uri = req.uri().to_string();
    if uri.starts_with("ferrow://file/") || uri.starts_with("http://ferrow.file/") {
        return match system::serve_file(&uri) {
            Some((ctype, bytes)) => Response::builder().header("Content-Type", ctype).header("Cache-Control", "no-store").body(Cow::Owned(bytes)).unwrap(),
            None => Response::builder().status(404).header("Content-Type", "text/plain").body(Cow::Borrowed(&b"This file is no longer open. Open it again from your files."[..])).unwrap(),
        };
    }
    if uri.contains("downloads") {
        // The page reads its state once, then gets pushes (`dl_panel.rs`); actions go over IPC.
        let (ctype, body) = if uri.contains("state.json") {
            ("application/json", Cow::Owned(downloads::view_state().to_string().into_bytes()))
        } else {
            ("text/html; charset=utf-8", Cow::Owned(look::inject(DOWNLOADS_HTML).into_bytes()))
        };
        return Response::builder().header("Content-Type", ctype).header("Cache-Control", "no-store").body(body).unwrap();
    }
    let body = if let Some(page) = sidebar::page(&uri) {
        page
    } else if uri.contains("settings") {
        SETTINGS_HTML
    } else if uri.contains("stats") {
        STATS_HTML
    } else if uri.contains("extensions") {
        EXTENSIONS_HTML
    } else {
        HOME_HTML
    };
    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .body(Cow::Owned(look::inject(body).into_bytes()))
        .unwrap()
}

fn normalize(input: &str) -> Option<String> {
    let t = input.trim();
    if t.is_empty() {
        return None;
    }
    Some(if t.contains("://") || t.starts_with("about:") {
        t.to_string()
    } else if t.contains('.') && !t.contains(' ') {
        format!("https://{t}")
    } else {
        let q: String = t
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                b' ' => "+".to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect();
        format!("https://www.google.com/search?q={q}")
    })
}

impl App {
    fn content_rect(&self) -> Rect {
        shell::to_rect(self.layout().page)
    }

    fn build_view(&mut self, idx: usize) -> wry::Result<WebView> {
        let id = self.tabs[idx].id;
        let private = self.tabs[idx].private;
        let bounds = self.content_rect();
        let (p1, p2, p3, p4, p5) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let builder = profiles::builder(WebViewBuilder::new_with_web_context(&mut self.ctx)).with_incognito(private);
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            // Same value on every webview of this data folder (WebView2 requires it).
            builder.with_browser_extensions_enabled(true)
        };
        #[cfg(target_os = "macos")]
        let builder = mac::tab_builder(builder);
        let view = builder
            .with_bounds(bounds)
            .with_custom_protocol("ferrow".into(), serve)
            .with_initialization_script(KEYS_JS)
            .with_initialization_script(agent::HOOK_JS)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p1.send_event(Ev::TabIpc(id, req.body().clone(), req.uri().to_string()));
            })
            .with_on_page_load_handler(move |e, url| {
                let _ = p2.send_event(Ev::Load(id, matches!(e, PageLoadEvent::Finished), url));
            })
            .with_document_title_changed_handler(move |t| {
                let _ = p3.send_event(Ev::Title(id, t));
            })
            .with_new_window_req_handler(move |url, _| {
                let _ = p4.send_event(Ev::Open(url, id));
                NewWindowResponse::Deny
            })
            .with_download_started_handler(move |url, path| {
                // http(s) goes to Ferrow's engine (cookies are read in the event loop, not here).
                downloads::intercept(&url, path, |hint| {
                    let _ = p5.send_event(Ev::Download(id, url.clone(), hint));
                })
            })
            .build_as_child(&self.window)?;
        #[cfg(windows)]
        {
            let t = &self.tabs[idx];
            let _ = win::attach(&view, t.page.clone(), t.blocked.clone(), t.private);
        }
        #[cfg(target_os = "macos")]
        mac::attach_rules(&view);
        // Load only after the hooks are in place so the first page is filtered too.
        view.load_url(&load_target(&self.tabs[idx].url))?;
        Ok(view)
    }

    fn new_tab(&mut self, url: &str) {
        self.open_tab(url, false);
    }

    fn open_tab(&mut self, url: &str, private: bool) {
        let id = self.next_id;
        self.next_id += 1;
        let url = if private && url == HOME { HOME_PRIVATE } else { url };
        self.tabs.push(Tab::new(id, url, private));
        self.switch_to(self.tabs.len() - 1);
    }

    fn active_private(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.private)
    }

    fn switch_to(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        if let Some(v) = self.tabs.get(self.active).and_then(|t| t.view.as_ref()) {
            if self.active != idx {
                let _ = v.set_visible(false);
                #[cfg(windows)]
                {
                    use wry::WebViewExtWindows;
                    let _ = v.set_memory_usage_level(wry::MemoryUsageLevel::Low);
                }
            }
        }
        self.active = idx;
        self.tabs[idx].last = Instant::now();
        if self.tabs[idx].view.is_none() {
            match self.build_view(idx) {
                Ok(v) => self.tabs[idx].view = Some(v),
                Err(e) => eprintln!("webview: {e}"),
            }
        }
        let bounds = self.content_rect();
        if let Some(v) = &self.tabs[idx].view {
            let _ = v.set_bounds(bounds);
            let _ = v.set_visible(true);
            #[cfg(windows)]
            {
                use wry::WebViewExtWindows;
                let _ = v.set_memory_usage_level(wry::MemoryUsageLevel::Normal);
            }
            if !is_internal(&self.tabs[idx].url) {
                let _ = v.focus();
            }
        }
        self.enforce_live_limit();
        self.render();
    }

    fn enforce_live_limit(&mut self) {
        // Incognito tabs are never put to sleep: reloading from the URL would lose their session.
        let mut live: Vec<usize> =
            (0..self.tabs.len()).filter(|&i| self.tabs[i].view.is_some() && i != self.active && !self.tabs[i].private).collect();
        live.sort_by_key(|&i| self.tabs[i].last);
        while live.len() + 1 > MAX_LIVE {
            let i = live.remove(0);
            self.tabs[i].view = None; // drop closes the webview; it reloads from its URL when shown again
        }
    }

    fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() || self.tabs[idx].locked {
            return;
        }
        #[cfg(target_os = "macos")]
        mac::remember_closed(&self.tabs[idx].url, self.tabs[idx].private);
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.active = 0;
            self.new_tab(HOME);
            return;
        }
        if idx < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        let a = self.active.min(self.tabs.len() - 1);
        self.active = usize::MAX; // nothing to hide: the closed view is gone
        self.switch_to(a);
    }

    fn index_of(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn active_view(&self) -> Option<&WebView> {
        self.tabs.get(self.active).and_then(|t| t.view.as_ref())
    }

    fn render(&self) {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let title = if !t.title.is_empty() {
                    t.title.clone()
                } else if t.url.starts_with("ferrow://file/") {
                    system::file_name(&t.url)
                } else if t.url.starts_with(HOME) {
                    if t.private { "Incognito tab".into() } else { "New tab".into() }
                } else {
                    t.url.clone()
                };
                serde_json::json!({"id": t.id, "title": title, "active": i == self.active, "sleeping": t.view.is_none(), "private": t.private, "locked": t.locked})
            })
            .collect();
        let (url, blocked) = self
            .tabs
            .get(self.active)
            .map(|t| (if is_internal(&t.url) { String::new() } else { t.url.clone() }, t.blocked.load(Ordering::Relaxed)))
            .unwrap_or_default();
        let store = ferrow_core::crx::store_id(&url).is_some();
        // Extensions need WebView2: no store chip or extensions button on Mac.
        let mac = cfg!(target_os = "macos");
        let mut state = serde_json::json!({
            "tabs": tabs, "url": url, "blocked": blocked, "private": self.active_private(), "store": store && !self.ext_busy && !mac, "mac": mac,
            "adblock": blocking::enabled(), "update": self.update.as_ref().map(|r| r.tag.clone()), "updating": self.updating,
            "downloads": downloads::badge(), "agent": agent::active(), "profile": self.profile_chip(),
        });
        self.extend_state(&mut state);
        self.send_chrome(&format!("window.F&&F.render({state})"));
        // Non-default profiles: "<page> - Ferrow (<profile>)"; CI looks for "Ferrow" in the title.
        let app = if self.profile.id == profiles::DEFAULT_ID { "Ferrow".to_string() } else { format!("Ferrow ({})", self.profile.name) };
        self.window.set_title(&match self.tabs.get(self.active) {
            Some(t) if !t.title.is_empty() => format!("{} - {app}", t.title),
            _ => app,
        });
    }

    /// Sends fresh state to every open settings, stats and extensions page.
    fn render_settings(&self) {
        let settings = serde_json::json!({
            "version": VERSION, "lists": blocking::info(), "adblock": blocking::enabled(), "status": self.status,
            "look": self.look.json(), "isDefault": system::is_default(), "mcp": agent::config_json(),
            "agentStatus": self.agent_status, "profiles": self.profiles_state(), "sync": self.sync_state(),
        });
        let stats = serde_json::json!({
            "stats": stats::snapshot(), "lists": blocking::info(), "adblock": blocking::enabled(), "status": self.status,
        });
        let exts = self.extensions_state();
        for t in &self.tabs {
            let state = if t.url.starts_with(SETTINGS) {
                &settings
            } else if t.url.starts_with(STATS) {
                &stats
            } else if t.url.starts_with(EXTENSIONS) {
                &exts
            } else {
                continue;
            };
            if let Some(v) = &t.view {
                let _ = v.evaluate_script(&format!("window.F&&F.state({state})"));
            }
        }
    }

    fn ext_root(&self) -> PathBuf {
        let d = self.data.join("extensions");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    /// Installed extensions: folders on disk merged with what WebView2 reports.
    fn extensions_state(&self) -> serde_json::Value {
        let on_disk = ferrow_core::crx::list(&self.ext_root());
        let ids = self.ext_ids();
        let list: Vec<_> = on_disk
            .iter()
            .map(|u| {
                let wid = ids.get(&u.id).cloned().unwrap_or_else(|| u.id.clone());
                let live = self.ext_list.as_ref().and_then(|l| l.iter().find(|(i, _, _)| *i == wid));
                serde_json::json!({
                    "id": wid, "folder": u.id, "name": u.name, "version": u.version, "description": u.description,
                    "options": u.options, "popup": u.popup,
                    "enabled": live.map(|l| l.2), "installed": live.is_some(),
                })
            })
            .collect();
        serde_json::json!({
            "list": list, "supported": self.ext_list.is_some() || cfg!(not(any(windows, target_os = "macos"))), "busy": self.ext_busy, "status": self.ext_status,
            "note": EXTENSIONS_NOTE,
        })
    }

    /// Asks WebView2 for the installed extensions (answer arrives as `Ev::ExtList`).
    fn refresh_extensions(&self) {
        #[cfg(windows)]
        {
            let p = self.proxy.clone();
            win::extensions(&self.ui, move |l| {
                let _ = p.send_event(Ev::ExtList(l.map(|v| v.into_iter().map(|e| (e.id, e.name, e.enabled)).collect())));
            });
        }
        #[cfg(not(windows))]
        let _ = self.proxy.send_event(Ev::ExtList(None));
    }

    /// Downloads (Web Store link or id, .crx / .zip URL) or takes `bytes`, then unpacks off the UI thread.
    fn install_extension(&mut self, source: &str, bytes: Option<Vec<u8>>) {
        if self.ext_busy {
            return;
        }
        let store = ferrow_core::crx::store_id(source);
        if bytes.is_none() && store.is_none() && !source.starts_with("http") {
            self.ext_status = "Paste a Chrome Web Store link or extension id.".into();
            self.render_settings();
            return;
        }
        self.ext_busy = true;
        self.ext_status = "Downloading extension…".into();
        self.render_settings();
        self.render();
        let (p, root, source) = (self.proxy.clone(), self.ext_root(), source.to_string());
        std::thread::spawn(move || {
            let bytes = match bytes {
                Some(b) => Ok(b),
                None => {
                    let url = store.as_deref().map(ferrow_core::crx::download_url).unwrap_or(source);
                    ureq::get(&url)
                        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
                        .call()
                        .map_err(|e| format!("Download failed: {e}"))
                        .and_then(|mut r| r.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| format!("Download failed: {e}")))
                }
            };
            let res = bytes.and_then(|b| ferrow_core::crx::unpack(&b, store.as_deref(), &root));
            let _ = p.send_event(Ev::ExtUnpacked(res));
        });
    }

    /// Extension folder name to WebView2 extension id (they differ for packages without a key).
    fn ext_ids(&self) -> std::collections::HashMap<String, String> {
        std::fs::read_to_string(self.data.join("extensions.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    fn save_ext_ids(&self, folder: &str, wid: Option<&str>) {
        let path = self.data.join("extensions.json");
        let mut ids = self.ext_ids();
        match wid {
            Some(w) => ids.insert(folder.to_string(), w.to_string()),
            None => ids.remove(folder),
        };
        if let Ok(j) = serde_json::to_string(&ids) {
            let _ = std::fs::write(path, j);
        }
    }

    fn open_page(&mut self, url: &str) {
        if let Some(i) = self.tabs.iter().position(|t| t.url.starts_with(url) && !t.private) {
            self.switch_to(i);
        } else {
            self.new_tab(url);
        }
    }

    fn eval_active(&self, js: &str) {
        if let Some(v) = self.active_view() {
            let _ = v.evaluate_script(js);
        }
    }

    fn key(&mut self, k: &str) {
        match k {
            "t" => {
                let p = self.active_private();
                self.open_tab(HOME, p)
            }
            "n" => self.open_tab(HOME, true),
            "w" => self.close_tab(self.active),
            "l" => {
                let _ = self.ui.focus();
                let _ = self.ui.evaluate_script("F.focusAddress()");
            }
            "tab" if !self.tabs.is_empty() => self.switch_to((self.active + 1) % self.tabs.len()),
            "stab" if !self.tabs.is_empty() => self.switch_to((self.active + self.tabs.len() - 1) % self.tabs.len()),
            "r" => self.eval_active("location.reload()"),
            "back" => self.eval_active("history.back()"),
            "fwd" => self.eval_active("history.forward()"),
            "j" => self.toggle_downloads(),
            _ => {}
        }
    }

    fn toggle_adblock(&mut self) {
        blocking::set_enabled(!blocking::enabled());
        #[cfg(target_os = "macos")]
        self.mac_apply_rules();
        self.eval_active("location.reload()");
        self.render();
        self.render_settings();
    }

    fn open_settings(&mut self) {
        self.open_page(SETTINGS);
    }

    fn load_in_active(&mut self, url: &str) {
        if self.tabs.is_empty() {
            self.new_tab(url);
            return;
        }
        let a = self.active;
        self.tabs[a].url = url.to_string();
        match &self.tabs[a].view {
            Some(v) => {
                let _ = v.load_url(&load_target(url));
                let _ = v.focus();
            }
            None => self.switch_to(a),
        }
        self.render();
    }

    fn on_ui(&mut self, body: &str) {
        let Ok(m) = serde_json::from_str::<Msg>(body) else { return };
        if self.on_shell_ui(&m) {
            return;
        }
        match m.t.as_str() {
            "ready" => {
                // The chrome reports the webviews' user agent; the download engine sends it too.
                downloads::set_user_agent(&m.data);
                self.render()
            }
            "new" => self.new_tab(HOME),
            "close" => {
                if let Some(i) = self.index_of(m.id) {
                    self.close_tab(i)
                }
            }
            "switch" => {
                if let Some(i) = self.index_of(m.id) {
                    self.switch_to(i)
                }
            }
            "nav" => {
                if let Some(u) = normalize(&m.url) {
                    self.load_in_active(&u)
                }
            }
            "back" => self.key("back"),
            "fwd" => self.key("fwd"),
            "reload" => self.key("r"),
            "home" => {
                let h = if self.active_private() { HOME_PRIVATE } else { HOME };
                self.load_in_active(h)
            }
            "incognito" => self.open_tab(HOME, true),
            "stats" => self.open_page(STATS),
            "extensions" => self.open_page(EXTENSIONS),
            "downloads" => self.toggle_downloads(),
            "storeInstall" => {
                let url = self.tabs.get(self.active).map(|t| t.url.clone()).unwrap_or_default();
                self.install_extension(&url, None);
            }
            "settings" => self.open_settings(),
            "adblock" => self.toggle_adblock(),
            "openUpdate" => {
                let Some(rel) = self.update.clone() else { return };
                if self.updating {
                    return;
                }
                if !update::installed() {
                    // Portable copy: the setup would install a second Ferrow, so show the download page.
                    self.new_tab(&format!("{RELEASES}/tag/{}", rel.tag));
                    return;
                }
                self.updating = true;
                self.render();
                let p = self.proxy.clone();
                std::thread::spawn(move || {
                    let _ = p.send_event(Ev::UpdateReady(update::download(&rel), rel.tag.clone()));
                });
            }
            "key" => self.key(&m.k),
            _ => {}
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    fn on_tab_ipc(&mut self, tab: u32, body: &str, uri: &str) {
        let Ok(m) = serde_json::from_str::<Msg>(body) else { return };
        if m.t == "key" {
            self.key(&m.k);
            return;
        }
        #[cfg(target_os = "macos")]
        if m.t == "req" {
            self.mac_requests(tab, &m.data);
            return;
        }
        // Everything else only from Ferrow's own pages.
        if !is_internal(uri) {
            return;
        }
        match m.t.as_str() {
            "settingsReady" | "statsReady" => self.render_settings(),
            "extReady" => {
                self.render_settings();
                self.refresh_extensions();
            }
            "statsReset" => {
                stats::reset();
                self.render_settings();
            }
            "open" => {
                if let Some(u) = normalize(&m.url) {
                    self.new_tab(&u)
                }
            }
            "openExtensions" => self.open_page(EXTENSIONS),
            "look" | "webPanelAdd" | "webPanelRemove" => self.on_look_msg(&m),
            "openDownloads" => self.open_page(DOWNLOADS),
            "profile" => self.on_profile_msg(&m),
            "sync" => self.on_sync_msg(&m),
            "dl" => self.on_dl_msg(&m),
            "extInstall" => self.install_extension(&m.url, None),
            "extFile" => {
                use base64::Engine as _;
                let b64 = m.data.split_once(',').map(|(_, d)| d).unwrap_or(&m.data);
                match base64::engine::general_purpose::STANDARD.decode(b64) {
                    Ok(b) => self.install_extension(&m.url, Some(b)),
                    Err(_) => {
                        self.ext_status = "Could not read the file.".into();
                        self.render_settings();
                    }
                }
            }
            "extEnable" => {
                #[cfg(windows)]
                {
                    let p = self.proxy.clone();
                    let ui = &self.ui;
                    win::enable_extension(ui, &m.ext, m.on, move || {
                        let _ = p.send_event(Ev::ExtAdded(Ok(String::new())));
                    });
                }
            }
            "extRemove" => {
                let ids = self.ext_ids();
                let folder = ferrow_core::crx::list(&self.ext_root()).into_iter().find(|u| u.id == m.ext || ids.get(&u.id) == Some(&m.ext));
                let dir = folder.as_ref().map(|u| u.dir.clone());
                if let Some(u) = &folder {
                    self.save_ext_ids(&u.id, None);
                }
                self.ext_status = "Extension removed.".into();
                #[cfg(windows)]
                {
                    let p = self.proxy.clone();
                    win::remove_extension(&self.ui, &m.ext, move || {
                        // WebView2 no longer uses the folder once the extension is removed.
                        if let Some(d) = dir {
                            let _ = std::fs::remove_dir_all(d);
                        }
                        let _ = p.send_event(Ev::ExtAdded(Ok(String::new())));
                    });
                }
                #[cfg(not(windows))]
                if let Some(d) = dir {
                    let _ = std::fs::remove_dir_all(d);
                }
                self.render_settings();
            }
            "extPage" => {
                // Options or popup page of an extension, in a normal tab.
                if !m.ext.is_empty() && !m.url.is_empty() {
                    let url = format!("chrome-extension://{}/{}", m.ext, m.url.trim_start_matches('/'));
                    self.new_tab(&url);
                }
            }
            "adblock" => self.toggle_adblock(),
            "makeDefault" => {
                system::make_default();
                self.render_settings();
            }
            "aiConnect" => {
                self.agent_status = "Adding Ferrow…".into();
                self.render_settings();
                let p = self.proxy.clone();
                let desktop = m.k == "desktop";
                std::thread::spawn(move || {
                    let msg = if desktop { agent::connect_claude_desktop() } else { agent::connect_claude_code() };
                    let _ = p.send_event(Ev::AgentStatus(msg));
                });
            }
            "updateLists" => {
                self.status = "Downloading filter lists…".into();
                self.render_settings();
                let (p, d) = (self.proxy.clone(), self.data.clone());
                std::thread::spawn(move || {
                    let changed = blocking::refresh(&d, true);
                    if changed {
                        blocking::build(&d);
                    }
                    let _ = p.send_event(Ev::Lists(changed));
                });
            }
            "checkUpdate" => {
                self.status = "Checking for updates…".into();
                self.render_settings();
                let p = self.proxy.clone();
                std::thread::spawn(move || {
                    let _ = p.send_event(Ev::Update(update::newer_release(VERSION), true));
                });
            }
            _ => {}
        }
    }

    fn save_session(&self) {
        if self.smoke.is_some() {
            return;
        }
        // Incognito tabs are never saved, nor files opened on macOS (their token ends with this run).
        let normal: Vec<&Tab> = self.tabs.iter().filter(|t| !t.private && !t.url.starts_with("ferrow://file/")).collect();
        let active = self.tabs.get(self.active).and_then(|a| normal.iter().position(|t| t.id == a.id)).unwrap_or(0);
        let s = Session { tabs: normal.iter().map(|t| t.url.clone()).collect(), active, locked: normal.iter().map(|t| t.locked).collect() };
        if let Ok(json) = serde_json::to_string(&s) {
            let _ = std::fs::write(self.data.join("session.json"), json);
        }
    }

    /// Smoke test exit codes: 4 page did not load, 3 nothing blocked, 7 test extension did not
    /// install, 8 its content script did not run, 9 the incognito tab did not load.
    fn finish_smoke(&mut self) -> i32 {
        let Some(s) = self.smoke.take() else { return 0 };
        let blocked = self.tabs.iter().find(|t| t.id == s.tab).map(|t| t.blocked.load(Ordering::Relaxed)).unwrap_or(0);
        let private_ok = s.private_tab.is_some_and(|id| self.tabs.iter().any(|t| t.id == id && t.private && t.view.is_some()));
        let ext = match &s.ext {
            Some(Ok(id)) => format!("ok:{id}"),
            Some(Err(e)) => format!("fail:{e}"),
            None => "none".into(),
        };
        #[cfg(target_os = "macos")]
        let extra = mac::smoke_report();
        #[cfg(not(target_os = "macos"))]
        let extra = String::new();
        let report = format!(
            "loaded={} blocked={} engine={} ext={} ext_ran={} incognito={} stats_total={}{extra}\n",
            s.loaded as u8,
            blocked,
            blocking::info(),
            ext,
            s.ext_ran.unwrap_or(false) as u8,
            private_ok as u8,
            stats::snapshot()["total"],
        );
        let _ = std::fs::write(self.data.join("smoke.txt"), &report);
        print!("{report}");
        if !s.loaded {
            4
        } else if cfg!(windows) && blocked == 0 {
            3
        } else if cfg!(target_os = "macos") && blocked == 0 && !mac_probe_blocked() {
            3
        } else if cfg!(windows) && !matches!(s.ext, Some(Ok(_))) {
            7
        } else if cfg!(windows) && s.ext_ran != Some(true) {
            8
        } else if !private_ok {
            9
        } else {
            0
        }
    }
}

/// Smoke test: writes a tiny unpacked extension (a content script that marks every page) and
/// installs it before the test page loads.
fn smoke_install_extension(app: &App) {
    let dir = app.ext_root().join("smoke-test");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        dir.join("manifest.json"),
        r#"{"manifest_version":3,"name":"Ferrow smoke test","version":"1.0","content_scripts":[{"matches":["<all_urls>"],"js":["c.js"],"run_at":"document_end"}]}"#,
    );
    let _ = std::fs::write(dir.join("c.js"), "document.documentElement.dataset.ferrowSmoke='ok';");
    #[cfg(windows)]
    {
        let p = app.proxy.clone();
        win::add_extension(&app.ui, &dir, move |r| {
            let _ = p.send_event(Ev::SmokeExt(r.map(|e| e.id)));
        });
    }
    // Mac: the test page opens once the content rule lists are attached (`MacEv::RulesReady`).
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = app.proxy.send_event(Ev::SmokeExt(Err("extensions need Windows".into())));
}

#[cfg(target_os = "macos")]
const EXTENSIONS_NOTE: &str = mac::EXTENSIONS_NOTE;
#[cfg(not(target_os = "macos"))]
const EXTENSIONS_NOTE: &str = "";

#[cfg(target_os = "macos")]
fn mac_probe_blocked() -> bool {
    mac::smoke_probe_blocked()
}

#[cfg(not(target_os = "macos"))]
fn mac_probe_blocked() -> bool {
    false
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // `--profile <id>`: that profile's data folder (default profile = the usual one).
    let data = match profiles::init(&args) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("ferrow: {e}");
            std::process::exit(2);
        }
    };
    if args.iter().any(|a| a == "--mcp") {
        std::process::exit(agent::stdio(&data));
    }
    let smoke_url = args.iter().position(|a| a == "--smoke").and_then(|i| args.get(i + 1)).cloned();
    // URLs and files to open: arguments that are not flags or flag values.
    let mut targets = Vec::new();
    let mut skip = false;
    for a in args.iter().skip(1) {
        if skip {
            skip = false;
        } else if a == "--smoke" || a == "--update-test" || a == "--update-marker" || a == "--profile" {
            skip = true;
        } else if !a.starts_with("--") && !a.starts_with("-psn_") {
            targets.push(a.clone());
        }
    }
    // One Ferrow per data folder: a second launch hands its targets over and exits. Not the Mac
    // updater's new app (`--update-marker`): the old one still runs until the new one has started.
    if smoke_url.is_none() && !args.iter().any(|a| a == "--new-instance" || a == "--update-test" || a == "--update-marker") && agent::forward(&data, &targets) {
        return;
    }
    if let Some(v) = args.iter().position(|a| a == "--update-test").and_then(|i| args.get(i + 1)) {
        std::process::exit(update::self_test(v, &data));
    }
    if args.iter().any(|a| a == "--no-adblock") {
        blocking::set_enabled(false);
    }
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    #[cfg(target_os = "macos")]
    mac::init(proxy.clone(), &data);

    stats::init(data.join("stats.json"));
    downloads::init(&data);
    if smoke_url.is_some() {
        let _ = std::fs::remove_file(data.join("stats.json"));
        stats::init(data.join("stats.json"));
        let _texts = blocking::build(&data); // smoke test measures blocking, so the engine must be ready first
        #[cfg(target_os = "macos")]
        let _ = proxy.send_event(Ev::Mac(mac::MacEv::Rules(mac::prepare(&data, &_texts, false))));
    } else {
        let d = data.clone();
        #[cfg(target_os = "macos")]
        let p = proxy.clone();
        std::thread::spawn(move || {
            let _texts = blocking::build(&d);
            #[cfg(target_os = "macos")]
            let _ = p.send_event(Ev::Mac(mac::MacEv::Rules(mac::prepare(&d, &_texts, false))));
            if blocking::refresh(&d, false) {
                let _texts = blocking::build(&d);
                #[cfg(target_os = "macos")]
                let _ = p.send_event(Ev::Mac(mac::MacEv::Rules(mac::prepare(&d, &_texts, false))));
            }
        });
    }
    let look = look::Prefs::load(&data.join("ui.json"));
    let window = WindowBuilder::new()
        .with_title("Ferrow")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(480.0, 320.0));
    // Ferrow has its own tabs: no macOS window tabs ("Show Tab Bar").
    #[cfg(target_os = "macos")]
    let window = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        window.with_automatic_window_tabbing(false)
    };
    // Tabs on top: Chrome-style frame, the window buttons sit in the tab row (`shell::frameless`).
    #[cfg(windows)]
    let window = {
        use tao::platform::windows::WindowBuilderExtWindows;
        window.with_decorations(look.tabs != layout::TabSide::Top).with_undecorated_shadow(true)
    };
    let window = window
        .build(&event_loop)
        .expect("window");

    let mut ctx = WebContext::new(Some(data.join("WebView2")));
    look::set_current(&look);
    let ui = shell::chrome_view(&window, &mut ctx, &proxy, "bar", shell::to_rect(layout::Px { x: 0, y: 0, w: 1, h: 1 })).expect("ui webview");
    #[cfg(target_os = "macos")]
    mac::startup_marker(&args);

    let mut app = App {
        window,
        ui,
        ctx,
        tabs: Vec::new(),
        active: 0,
        next_id: 1,
        proxy: proxy.clone(),
        data: data.clone(),
        update: None,
        updating: false,
        status: String::new(),
        smoke: None,
        exit_code: 0,
        ext_list: None,
        ext_status: String::new(),
        ext_busy: false,
        stats_saved: Instant::now(),
        look,
        views: shell::Views::default(),
        stores: sidebar::Stores::load(&data),
        agent_waits: agent::Waits::default(),
        agent_status: String::new(),
        profile: profiles::current_profile(),
        profile_others: profiles::Registry::load(&profiles::current_base()).has_others(),
        profile_read: Instant::now(),
        profile_status: String::new(),
        sync: sync_ui::SyncUi::load(&data),
    };
    app.relayout();

    let mut smoke_url = smoke_url;
    // A smoke run never writes the session, not even when NSApp ends the loop.
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    let smoke_run = smoke_url.is_some();
    if smoke_url.is_some() {
        // The test page opens once the test extension is installed (Ev::SmokeExt).
        app.smoke = Some(Smoke { tab: 0, started: Instant::now(), ext: None, ext_ran: None, private_tab: None, loaded: false });
        smoke_install_extension(&app);
    } else {
        let session: Session = std::fs::read_to_string(data.join("session.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        for (i, url) in session.tabs.iter().enumerate() {
            let id = app.next_id;
            app.next_id += 1;
            app.tabs.push(Tab::new(id, url, false));
            app.tabs[i].locked = session.locked.get(i).copied().unwrap_or(false);
        }
        if app.tabs.is_empty() {
            app.new_tab(HOME);
        } else {
            app.active = usize::MAX;
            app.switch_to(session.active.min(app.tabs.len() - 1));
        }
        for t in &targets {
            if let Some(u) = system::target_url(t) {
                app.new_tab(&u);
            }
        }
        app.sync_init();
        agent::ENABLED.store(app.look.ai_agents, Ordering::Relaxed);
        agent::start(&data, proxy.clone());
        std::thread::spawn(system::refresh_registration);
        // Tests and CI never see the default-browser question.
        // Asked by the default profile only (a new profile has a fresh ui.json).
        if !app.look.default_asked && profiles::is_default() && std::env::var_os("FERROW_DATA").is_none() && std::env::var_os("CI").is_none() {
            let p = proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                let _ = p.send_event(Ev::AskDefault);
            });
        }
        // Automatic update check: soon after start, then every 12 hours.
        let p = proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            loop {
                if p.send_event(Ev::Update(update::newer_release(VERSION), false)).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_secs(12 * 3600));
            }
        });
    }

    let p = proxy.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if p.send_event(Ev::Tick).is_err() {
                break;
            }
        }
    });

    // Downloads: push changes to the panel/full view (about 4/s while something runs).
    let p = proxy.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(downloads::interval());
            let c = downloads::poll();
            if (c.state.is_some() || c.badge) && p.send_event(Ev::Downloads(c.state, c.badge)).is_err() {
                break;
            }
        }
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            #[cfg(target_os = "macos")]
            Event::NewEvents(tao::event::StartCause::Init) => mac::build_menu(),
            // Dock "Quit" and Apple Events end NSApp without CloseRequested.
            #[cfg(target_os = "macos")]
            Event::LoopDestroyed if !smoke_run => {
                app.save_session();
                stats::save();
                agent::shutdown(&app.data);
            }
            #[cfg(target_os = "macos")]
            Event::Opened { urls } => {
                for u in urls {
                    if let Some(t) = system::target_url(u.as_str()) {
                        app.new_tab(&t);
                    }
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } | Event::UserEvent(Ev::Quit) => {
                app.save_session();
                stats::save();
                app.stores.flush(true);
                downloads::shutdown();
                if app.smoke.is_none() {
                    agent::shutdown(&app.data);
                }
                *control_flow = ControlFlow::ExitWithCode(app.exit_code);
            }
            Event::WindowEvent { event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }, .. } => app.window_changed(),
            Event::UserEvent(ev) => match ev {
                Ev::Quit => {} // handled with CloseRequested above
                Ev::Ui(body) => app.on_ui(&body),
                Ev::TabIpc(id, body, uri) => app.on_tab_ipc(id, &body, &uri),
                Ev::Panel(body, uri) => app.on_panel_ipc(&body, &uri),
                Ev::Load(id, finished, url) => {
                    if let Some(i) = app.index_of(id) {
                        app.tabs[i].url = logical_url(&url);
                        // Mac counts blocked requests per page (Windows resets at NavigationStarting).
                        #[cfg(target_os = "macos")]
                        if !finished {
                            app.tabs[i].blocked.store(0, Ordering::Relaxed);
                        }
                        if finished {
                            downloads::page_loaded(id, &url);
                            app.agent_waits.loaded(id);
                        }
                        if finished && !is_internal(&url) && blocking::enabled() {
                            if let (Some(engine), Some(v)) = (blocking::current(), &app.tabs[i].view) {
                                let js = engine.page_script(&url);
                                if !js.is_empty() {
                                    let _ = v.evaluate_script(&js);
                                }
                            }
                        }
                        if finished {
                            app.record_visit(i);
                            if let Some(s) = app.smoke.as_mut() {
                                if s.tab == id && !s.loaded {
                                    s.loaded = true;
                                    let p = app.proxy.clone();
                                    std::thread::spawn(move || {
                                        std::thread::sleep(Duration::from_secs(6));
                                        let _ = p.send_event(Ev::SmokeDone);
                                    });
                                } else if s.private_tab == Some(id) {
                                    let code = app.finish_smoke();
                                    *control_flow = ControlFlow::ExitWithCode(code);
                                    return;
                                }
                            }
                        }
                        app.render();
                    }
                }
                Ev::Title(id, title) => {
                    if let Some(i) = app.index_of(id) {
                        app.tabs[i].title = title;
                        app.record_title(i);
                        app.render();
                    }
                }
                Ev::Open(url, opener) => {
                    // Links from an incognito tab stay incognito.
                    let private = app.index_of(opener).is_some_and(|i| app.tabs[i].private);
                    app.open_tab(&url, private)
                }
                Ev::Download(id, url, hint) => {
                    if let Some(i) = app.index_of(id) {
                        let t = &app.tabs[i];
                        downloads::download(t.view.as_ref(), &url, &downloads::referer(id), &hint, t.private);
                        app.render();
                    }
                }
                Ev::Downloads(state, badge) => {
                    if let Some(s) = state {
                        app.push_downloads(&s);
                    }
                    if badge {
                        app.render();
                    }
                }
                Ev::ExtUnpacked(res) => match res {
                    Ok(u) => {
                        app.ext_status = format!("Installing {}…", u.name);
                        app.render_settings();
                        #[cfg(windows)]
                        {
                            let (p, folder) = (app.proxy.clone(), u.id.clone());
                            win::add_extension(&app.ui, &u.dir, move |r| {
                                let _ = p.send_event(Ev::ExtAdded(r.map(|e| format!("{folder}\n{}\n{}", e.id, e.name))));
                            });
                        }
                        #[cfg(not(windows))]
                        {
                            let _ = app.proxy.send_event(Ev::ExtAdded(Ok(format!("{}\n{}\n{}", u.id, u.id, u.name))));
                        }
                    }
                    Err(e) => {
                        app.ext_busy = false;
                        app.ext_status = e;
                        app.render_settings();
                        app.render();
                    }
                },
                Ev::ExtAdded(res) => {
                    match res {
                        // Install result: "folder\nwebview2 id\nname". Enable/remove results are empty.
                        Ok(s) if !s.is_empty() => {
                            let mut it = s.splitn(3, '\n');
                            let (folder, wid, name) = (it.next().unwrap_or_default(), it.next().unwrap_or_default(), it.next().unwrap_or_default());
                            app.save_ext_ids(folder, Some(wid));
                            app.ext_status = format!("{name} is installed. Reload open pages to use it.");
                            app.ext_busy = false;
                            app.open_page(EXTENSIONS);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            app.ext_busy = false;
                            app.ext_status = format!("WebView2 could not install it: {e}");
                        }
                    }
                    app.refresh_extensions();
                    app.render();
                }
                Ev::ExtList(list) => {
                    app.ext_list = list;
                    app.render_settings();
                }
                Ev::SmokeExt(r) => {
                    if let Some(url) = smoke_url.take() {
                        let id = app.next_id;
                        app.new_tab(&url);
                        if let Some(s) = app.smoke.as_mut() {
                            s.tab = id;
                            s.ext = Some(r);
                        }
                    }
                }
                Ev::SmokeExtRan(ran) => {
                    if let Some(s) = app.smoke.as_mut() {
                        s.ext_ran = Some(ran);
                    }
                    // Last check: an incognito tab must open and load.
                    let id = app.next_id;
                    app.open_tab(HOME, true);
                    if let Some(s) = app.smoke.as_mut() {
                        s.private_tab = Some(id);
                    }
                }
                Ev::Lists(changed) => {
                    // Mac: WebKit rule lists follow the new lists (recompiled on the main thread).
                    #[cfg(target_os = "macos")]
                    if changed {
                        mac::prepare_async(app.data.clone(), false);
                    }
                    app.status = if changed { format!("Filter lists updated: {}", blocking::info()) } else { "No update (offline?)".into() };
                    app.render_settings();
                }
                Ev::Update(tag, manual) => {
                    if manual {
                        app.status = match &tag {
                            Some(r) => format!("Ferrow {} is available. Click \"Update to {}\" in the toolbar to install it.", r.tag, r.tag),
                            None if update::store_package() => "Microsoft Store keeps Ferrow up to date.".into(),
                            None => "Ferrow is up to date.".into(),
                        };
                        app.render_settings();
                    }
                    if tag.is_some() {
                        app.update = tag;
                        app.render();
                    }
                }
                Ev::UpdateReady(res, tag) => {
                    // Save first: the installer closes every running ferrow.exe.
                    app.save_session();
                    // Mac: the new Ferrow starts while this one waits hidden for it (update.rs).
                    #[cfg(target_os = "macos")]
                    {
                        stats::save();
                        app.window.set_visible(false);
                    }
                    match res.and_then(|path| update::run_installer(&path)) {
                        Ok(()) => *control_flow = ControlFlow::ExitWithCode(0),
                        Err(e) => {
                            app.window.set_visible(true);
                            app.updating = false;
                            app.status = format!("Update failed: {e}");
                            app.new_tab(&format!("{RELEASES}/tag/{tag}"));
                            app.render();
                        }
                    }
                }
                Ev::Agent(cmd, tx) => app.on_agent(cmd, tx),
                Ev::Sync(ev) => app.on_sync_ev(ev),
                Ev::AgentStatus(msg) => {
                    app.agent_status = msg;
                    app.render_settings();
                }
                Ev::External(targets, focus_only) => {
                    let mut opened = false;
                    for t in &targets {
                        if let Some(u) = system::target_url(t) {
                            app.new_tab(&u);
                            opened = true;
                        }
                    }
                    if !opened && targets.is_empty() && !focus_only {
                        app.new_tab(HOME);
                    }
                    app.window.set_minimized(false);
                    app.window.set_visible(true);
                    app.window.set_focus();
                    app.render();
                }
                Ev::AskDefault => {
                    // Not while an agent works (a modal question would block its first run); asked next start.
                    if !app.look.default_asked && !agent::active() {
                        app.look.default_asked = true;
                        app.look.save(&app.data.join("ui.json"));
                        if !system::is_default() && system::ask(&app.window) {
                            system::make_default();
                        }
                    }
                }
                Ev::Tick => {
                    app.sync_tick();
                    if app.profile_read.elapsed() > Duration::from_secs(5) {
                        // Another profile's settings may have renamed or recoloured this one.
                        app.refresh_profiles();
                        // Open/closed state of the other profiles on an open settings page.
                        app.render_settings();
                    }
                    app.render();
                    app.stores.flush(false);
                    if app.stats_saved.elapsed() > Duration::from_secs(30) {
                        app.stats_saved = Instant::now();
                        stats::save();
                        if app.tabs.get(app.active).is_some_and(|t| t.url.starts_with(STATS)) {
                            app.render_settings();
                        }
                    }
                    if app.smoke.as_ref().is_some_and(|s| s.started.elapsed() > Duration::from_secs(90)) {
                        let code = app.finish_smoke();
                        *control_flow = ControlFlow::ExitWithCode(code);
                    }
                }
                #[cfg(target_os = "macos")]
                Ev::SmokeDone => app.mac_smoke_probe(),
                #[cfg(target_os = "macos")]
                Ev::Mac(ev) => {
                    if let Some(code) = app.mac_event(ev) {
                        *control_flow = ControlFlow::ExitWithCode(code);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                Ev::SmokeDone => {
                    // Did the test extension's content script mark the page?
                    let p = app.proxy.clone();
                    let tab = app.smoke.as_ref().map(|s| s.tab).and_then(|id| app.index_of(id));
                    match tab.and_then(|i| app.tabs[i].view.as_ref()) {
                        Some(v) => {
                            let _ = v.evaluate_script_with_callback("document.documentElement.dataset.ferrowSmoke||''", move |r| {
                                let _ = p.send_event(Ev::SmokeExtRan(r.contains("ok")));
                            });
                        }
                        None => {
                            let _ = p.send_event(Ev::SmokeExtRan(false));
                        }
                    }
                }
            },
            _ => {}
        }
    });
}
