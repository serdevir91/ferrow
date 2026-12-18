//! Ferrow for Windows: tabs on WebView2 (Chromium) with the Rust core for ad blocking.
//! The browser chrome (tab strip + toolbar) is its own small HTML webview; every tab is a child
//! webview below it. Inactive tabs drop to WebView2's low-memory mode; beyond `MAX_LIVE` they are
//! closed and reloaded on demand.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod blocking;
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
use wry::dpi::{LogicalPosition, LogicalSize as WryLogicalSize};
use wry::http::{Request, Response};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};

const VERSION: &str = "0.0.3-beta";
const UI_HEIGHT: f64 = 88.0;
const MAX_LIVE: usize = 6;
const HOME: &str = "ferrow://home/";
const SETTINGS: &str = "ferrow://settings/";
const RELEASES: &str = "https://github.com/serdevir91/ferrow/releases";

const UI_HTML: &str = include_str!("ui.html");
const HOME_HTML: &str = include_str!("../../android/app/src/main/assets/home.html");
const SETTINGS_HTML: &str = include_str!("settings.html");

/// Forwards browser shortcuts from web pages to the shell (pages may only send these keys).
const KEYS_JS: &str = r#"document.addEventListener('keydown',e=>{const c=e.ctrlKey||e.metaKey;let k=null;
if(c&&e.key==='t')k='t';else if(c&&e.key==='w')k='w';else if(c&&e.key==='l')k='l';
else if(c&&e.key==='Tab')k=e.shiftKey?'stab':'tab';else if(e.altKey&&e.key==='ArrowLeft')k='back';
else if(e.altKey&&e.key==='ArrowRight')k='fwd';
if(k&&window.ipc){e.preventDefault();window.ipc.postMessage(JSON.stringify({t:'key',k}))}},true);"#;

#[derive(Debug)]
enum Ev {
    Ui(String),
    TabIpc(String, String),
    Load(u32, bool, String),
    Title(u32, String),
    Open(String),
    Lists(bool),
    Update(Option<update::Release>, bool),
    UpdateReady(Result<PathBuf, String>, String),
    Tick,
    SmokeDone,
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
}

#[derive(Serialize, Deserialize, Default)]
struct Session {
    tabs: Vec<String>,
    active: usize,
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
    smoke: Option<(u32, Instant)>,
    exit_code: i32,
}

fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join("Ferrow");
    let _ = std::fs::create_dir_all(&d);
    d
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
    let body = if uri.contains("settings") { SETTINGS_HTML } else { HOME_HTML };
    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .body(Cow::Borrowed(body.as_bytes()))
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
    fn size(&self) -> (f64, f64) {
        let s = self.window.inner_size().to_logical::<f64>(self.window.scale_factor());
        (s.width, s.height)
    }

    fn ui_rect(&self) -> Rect {
        let (w, _) = self.size();
        Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: WryLogicalSize::new(w, UI_HEIGHT).into() }
    }

    fn content_rect(&self) -> Rect {
        let (w, h) = self.size();
        Rect {
            position: LogicalPosition::new(0.0, UI_HEIGHT).into(),
            size: WryLogicalSize::new(w, (h - UI_HEIGHT).max(1.0)).into(),
        }
    }

    fn build_view(&mut self, idx: usize) -> wry::Result<WebView> {
        let id = self.tabs[idx].id;
        let bounds = self.content_rect();
        let (p1, p2, p3, p4) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let view = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_bounds(bounds)
            .with_custom_protocol("ferrow".into(), serve)
            .with_initialization_script(KEYS_JS)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p1.send_event(Ev::TabIpc(req.body().clone(), req.uri().to_string()));
            })
            .with_on_page_load_handler(move |e, url| {
                let _ = p2.send_event(Ev::Load(id, matches!(e, PageLoadEvent::Finished), url));
            })
            .with_document_title_changed_handler(move |t| {
                let _ = p3.send_event(Ev::Title(id, t));
            })
            .with_new_window_req_handler(move |url, _| {
                let _ = p4.send_event(Ev::Open(url));
                NewWindowResponse::Deny
            })
            .build_as_child(&self.window)?;
        #[cfg(windows)]
        {
            let t = &self.tabs[idx];
            let _ = win::attach(&view, t.page.clone(), t.blocked.clone());
        }
        // Load only after the hooks are in place so the first page is filtered too.
        view.load_url(&load_target(&self.tabs[idx].url))?;
        Ok(view)
    }

    fn new_tab(&mut self, url: &str) {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            url: url.to_string(),
            title: String::new(),
            view: None,
            last: Instant::now(),
            blocked: Arc::new(AtomicU32::new(0)),
            page: Arc::new(Mutex::new(String::new())),
        });
        self.switch_to(self.tabs.len() - 1);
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
        let mut live: Vec<usize> = (0..self.tabs.len()).filter(|&i| self.tabs[i].view.is_some() && i != self.active).collect();
        live.sort_by_key(|&i| self.tabs[i].last);
        while live.len() + 1 > MAX_LIVE {
            let i = live.remove(0);
            self.tabs[i].view = None; // drop closes the webview; it reloads from its URL when shown again
        }
    }

    fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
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
                } else if t.url == HOME {
                    "New tab".into()
                } else {
                    t.url.clone()
                };
                serde_json::json!({"id": t.id, "title": title, "active": i == self.active, "sleeping": t.view.is_none()})
            })
            .collect();
        let (url, blocked) = self
            .tabs
            .get(self.active)
            .map(|t| (if is_internal(&t.url) { String::new() } else { t.url.clone() }, t.blocked.load(Ordering::Relaxed)))
            .unwrap_or_default();
        let state = serde_json::json!({
            "tabs": tabs, "url": url, "blocked": blocked,
            "adblock": blocking::enabled(), "update": self.update.as_ref().map(|r| r.tag.clone()), "updating": self.updating,
        });
        let _ = self.ui.evaluate_script(&format!("window.F&&F.render({state})"));
        self.window.set_title(&match self.tabs.get(self.active) {
            Some(t) if !t.title.is_empty() => format!("{} - Ferrow", t.title),
            _ => "Ferrow".into(),
        });
    }

    fn render_settings(&self) {
        let state = serde_json::json!({
            "version": VERSION, "lists": blocking::info(), "adblock": blocking::enabled(), "status": self.status,
        });
        for t in &self.tabs {
            if t.url.starts_with(SETTINGS) {
                if let Some(v) = &t.view {
                    let _ = v.evaluate_script(&format!("window.F&&F.state({state})"));
                }
            }
        }
    }

    fn eval_active(&self, js: &str) {
        if let Some(v) = self.active_view() {
            let _ = v.evaluate_script(js);
        }
    }

    fn key(&mut self, k: &str) {
        match k {
            "t" => self.new_tab(HOME),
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
            _ => {}
        }
    }

    fn toggle_adblock(&mut self) {
        blocking::set_enabled(!blocking::enabled());
        self.eval_active("location.reload()");
        self.render();
        self.render_settings();
    }

    fn open_settings(&mut self) {
        if let Some(i) = self.tabs.iter().position(|t| t.url.starts_with(SETTINGS)) {
            self.switch_to(i);
        } else {
            self.new_tab(SETTINGS);
        }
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
        match m.t.as_str() {
            "ready" => self.render(),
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
            "home" => self.load_in_active(HOME),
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

    fn on_tab_ipc(&mut self, body: &str, uri: &str) {
        let Ok(m) = serde_json::from_str::<Msg>(body) else { return };
        if m.t == "key" {
            self.key(&m.k);
            return;
        }
        // Everything else only from Ferrow's own pages.
        if !is_internal(uri) {
            return;
        }
        match m.t.as_str() {
            "settingsReady" => self.render_settings(),
            "adblock" => self.toggle_adblock(),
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
        let s = Session { tabs: self.tabs.iter().map(|t| t.url.clone()).collect(), active: self.active };
        if let Ok(json) = serde_json::to_string(&s) {
            let _ = std::fs::write(self.data.join("session.json"), json);
        }
    }

    fn finish_smoke(&mut self, loaded: bool) -> i32 {
        let blocked = self.tabs.first().map(|t| t.blocked.load(Ordering::Relaxed)).unwrap_or(0);
        let report = format!("loaded={} blocked={} engine={}\n", loaded as u8, blocked, blocking::info());
        let _ = std::fs::write(self.data.join("smoke.txt"), &report);
        print!("{report}");
        if !loaded {
            4
        } else if cfg!(windows) && blocked == 0 {
            3
        } else {
            0
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let smoke_url = args.iter().position(|a| a == "--smoke").and_then(|i| args.get(i + 1)).cloned();
    let open_url = args.iter().skip(1).find(|a| a.starts_with("http")).cloned();
    let data = data_dir();
    if let Some(v) = args.iter().position(|a| a == "--update-test").and_then(|i| args.get(i + 1)) {
        std::process::exit(update::self_test(v, &data));
    }

    if smoke_url.is_some() {
        blocking::build(&data); // smoke test measures blocking, so the engine must be ready first
    } else {
        let d = data.clone();
        std::thread::spawn(move || {
            blocking::build(&d);
            if blocking::refresh(&d, false) {
                blocking::build(&d);
            }
        });
    }

    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Ferrow")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(480.0, 320.0))
        .build(&event_loop)
        .expect("window");

    let mut ctx = WebContext::new(Some(data.join("WebView2")));
    let p = proxy.clone();
    let (w, _) = {
        let s = window.inner_size().to_logical::<f64>(window.scale_factor());
        (s.width, s.height)
    };
    let ui = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_bounds(Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: WryLogicalSize::new(w, UI_HEIGHT).into() })
        .with_html(UI_HTML)
        .with_ipc_handler(move |req: Request<String>| {
            let _ = p.send_event(Ev::Ui(req.body().clone()));
        })
        .build_as_child(&window)
        .expect("ui webview");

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
    };

    if let Some(url) = smoke_url {
        app.new_tab(&url);
        app.smoke = Some((app.tabs[0].id, Instant::now()));
    } else {
        let session: Session = std::fs::read_to_string(data.join("session.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        for url in &session.tabs {
            let id = app.next_id;
            app.next_id += 1;
            app.tabs.push(Tab {
                id,
                url: url.clone(),
                title: String::new(),
                view: None,
                last: Instant::now(),
                blocked: Arc::new(AtomicU32::new(0)),
                page: Arc::new(Mutex::new(String::new())),
            });
        }
        if app.tabs.is_empty() {
            app.new_tab(HOME);
        } else {
            app.active = usize::MAX;
            app.switch_to(session.active.min(app.tabs.len() - 1));
        }
        if let Some(u) = open_url {
            app.new_tab(&u);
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

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                app.save_session();
                *control_flow = ControlFlow::ExitWithCode(app.exit_code);
            }
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                let _ = app.ui.set_bounds(app.ui_rect());
                let r = app.content_rect();
                if let Some(v) = app.active_view() {
                    let _ = v.set_bounds(r);
                }
            }
            Event::UserEvent(ev) => match ev {
                Ev::Ui(body) => app.on_ui(&body),
                Ev::TabIpc(body, uri) => app.on_tab_ipc(&body, &uri),
                Ev::Load(id, finished, url) => {
                    if let Some(i) = app.index_of(id) {
                        app.tabs[i].url = logical_url(&url);
                        if finished && !is_internal(&url) && blocking::enabled() {
                            if let (Some(engine), Some(v)) = (blocking::current(), &app.tabs[i].view) {
                                let js = engine.page_script(&url);
                                if !js.is_empty() {
                                    let _ = v.evaluate_script(&js);
                                }
                            }
                        }
                        if finished && app.smoke.is_some_and(|(sid, _)| sid == id) {
                            let p = app.proxy.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(Duration::from_secs(6));
                                let _ = p.send_event(Ev::SmokeDone);
                            });
                        }
                        app.render();
                    }
                }
                Ev::Title(id, title) => {
                    if let Some(i) = app.index_of(id) {
                        app.tabs[i].title = title;
                        app.render();
                    }
                }
                Ev::Open(url) => app.new_tab(&url),
                Ev::Lists(changed) => {
                    app.status = if changed { format!("Filter lists updated: {}", blocking::info()) } else { "No update (offline?)".into() };
                    app.render_settings();
                }
                Ev::Update(tag, manual) => {
                    if manual {
                        app.status = match &tag {
                            Some(r) => format!("Ferrow {} is available. Click \"Update to {}\" in the toolbar to install it.", r.tag, r.tag),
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
                    match res.and_then(|path| update::run_installer(&path)) {
                        Ok(()) => *control_flow = ControlFlow::ExitWithCode(0),
                        Err(e) => {
                            app.updating = false;
                            app.status = format!("Update failed: {e}");
                            app.new_tab(&format!("{RELEASES}/tag/{tag}"));
                            app.render();
                        }
                    }
                }
                Ev::Tick => {
                    app.render();
                    if let Some((_, started)) = app.smoke {
                        if started.elapsed() > Duration::from_secs(90) {
                            let code = app.finish_smoke(false);
                            *control_flow = ControlFlow::ExitWithCode(code);
                        }
                    }
                }
                Ev::SmokeDone => {
                    let code = app.finish_smoke(true);
                    *control_flow = ControlFlow::ExitWithCode(code);
                }
            },
            _ => {}
        }
    });
}
