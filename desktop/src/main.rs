//! Ferrow for Windows (WebView2) and macOS (WKWebView, see `mac.rs`): tabs with the Rust core for ad blocking.
//! The browser chrome (tab strip + toolbar) is its own small HTML webview; every tab is a child
//! webview below it. Inactive tabs drop to WebView2's low-memory mode; beyond `App::max_live` they are
//! closed and reloaded on demand.

#![recursion_limit = "256"] // the tool list of agent.rs is one json!
#![cfg_attr(windows, windows_subsystem = "windows")]

/// A page of `src/` as this build ships it (`build.rs`: the Mac App Store build leaves some parts out).
macro_rules! page {
    ($name:literal) => {
        include_str!(concat!(env!("OUT_DIR"), "/pages/", $name))
    };
}

mod address;
mod agent;
mod ask_ai;
mod blocking;
mod clear;
mod connect;
mod favicon;
mod frames;
mod home;
#[cfg(all(target_os = "macos", feature = "phone"))]
mod hybrid;
#[cfg(all(target_os = "macos", feature = "phone"))]
mod hybrid_mac;
mod https_first;
mod layout;
mod loading;
mod keys;
mod look;
mod nav;
#[cfg(target_os = "macos")]
mod nav_mac;
#[cfg(all(target_os = "macos", not(feature = "mas")))]
mod page_keys;
mod pdf;
mod photo;
mod popup;
mod profiles;
mod profiles_panel;
mod screen;
mod settings_win;
mod shell;
mod side_panel;
mod sidebar;
mod dl_panel;
mod downloads;
mod ext;
#[cfg(target_os = "macos")]
mod input_mac;
#[cfg(windows)]
mod input_win;
#[cfg(target_os = "macos")]
mod mac;
mod stats;
mod suggest;
mod sync;
mod sync_ui;
mod system;
#[cfg(feature = "torrent")]
mod torrents;
#[cfg(not(feature = "torrent"))]
#[path = "torrents_off.rs"]
mod torrents;
mod ui_script;
mod ui_test;
#[cfg(not(feature = "mas"))]
mod update;
#[cfg(feature = "mas")]
#[path = "update_off.rs"]
mod update;
mod vault;
mod secure;
mod import;
#[cfg(not(feature = "mas"))]
mod browsers;
mod page_popup;
mod passkey;
#[cfg(target_os = "macos")]
mod panel_close_mac;
mod forms_ui;
mod pw_js;
mod pw_ui;
mod web_engine;
mod window_state;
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
use wry::{PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};

#[cfg(not(feature = "mas"))]
const VERSION: &str = "0.0.41-beta";
/// The App Store has its own version numbers (no "beta"): scripts/build_mas.sh sets it.
#[cfg(feature = "mas")]
const VERSION: &str = env!("FERROW_MAS_VERSION");
/// Live tabs per 8 GB of memory; more go to sleep.
const MAX_LIVE: u64 = 6;
const HOME: &str = "ferrow://home/";
const HOME_PRIVATE: &str = "ferrow://home/?incognito";
const SETTINGS: &str = "ferrow://settings/";
const STATS: &str = "ferrow://stats/";
const EXTENSIONS: &str = "ferrow://extensions/";
const DOWNLOADS: &str = "ferrow://downloads/";
const RELEASES: &str = "https://github.com/serdevir91/ferrow/releases";

const UI_HTML: &str = page!("ui.html");
const SETTINGS_HTML: &str = page!("settings.html");
const STATS_HTML: &str = page!("stats.html");
const EXTENSIONS_HTML: &str = page!("extensions.html");
const DOWNLOADS_HTML: &str = page!("downloads.html");
const PROFILES_HTML: &str = page!("profiles.html");
const ERROR_HTML: &str = page!("error.html");

#[derive(Debug)]
enum Ev {
    Ui(String),
    /// The custom window frame's close button (same path as `CloseRequested`).
    Quit,
    /// IPC from a tab: (tab id, body, page URL).
    TabIpc(u32, String, String),
    Load(u32, bool, String),
    /// A tab started (true) or stopped loading; last flag = one of Ferrow's own pages (`loading.rs`).
    Loading(u32, bool, bool),
    Title(u32, String),
    /// A page asked for a new window: (url, opener tab id).
    Open(String, u32),
    /// A popup window of a page was closed (`page_popup.rs`).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    PopupClosed,
    /// Message of a popup window's page (page_popup.rs).
    #[cfg(target_os = "macos")]
    PopupIpc(u32, String, String),
    /// A tab started a download: (tab id, url, file name the webview suggested).
    Download(u32, String, String),
    /// Passwords and import (`pw_ui.rs`).
    Pw(pw_ui::PwEv),
    /// Downloads changed (`downloads::poll`): new page state JSON, toolbar badge changed.
    Downloads(Option<String>, bool),
    /// A downloaded `.torrent` file was opened (`torrents::watch`).
    Torrent,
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
    /// Text of the page for "Ask AI about this page" (`ask_ai.rs`): tab, JSON.
    AskAi(u32, String),
    /// Once after start: offer to become the default browser.
    AskDefault,
    /// `web_engine::check` is done.
    WebEngine,
    /// Result line of an "Add to ..." button of the AI agents section.
    AgentStatus(String),
    /// Google Drive sync (`sync_ui.rs`).
    Sync(sync_ui::SyncEv),
    /// Account photo downloaded (`photo.rs`): account email, image bytes.
    Photo(String, Vec<u8>),
    /// Side panel timers and loads (`side_panel.rs`).
    Slot(side_panel::SlotEv),
    /// Chrome extensions (`ext/`).
    Ext(ext::ExtEv),
    /// Message of the menu popup (`popup.rs`).
    Popup(String),
    /// Message of the settings window: (body, page URL).
    Settings(String, String),
    /// The tab's first web page has painted: its base colour becomes white.
    Paper(u32),
    /// New tab page (`home.rs`).
    Home(home::HomeEv),
    /// Failed and crashed pages, other apps, shortcuts, full screen (`nav.rs`).
    Nav(nav::NavEv),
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
    /// Page titles, for tabs that have not loaded yet (missing in older files).
    #[serde(default)]
    titles: Vec<String>,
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
    /// The view has no white base yet (`shell::first_paint`, `mac::white_base`).
    themed: bool,
    /// A web page is on its way (`loading.rs`).
    loading: bool,
    /// Ferrow's "did not load" page is shown for `url` (`nav.rs`).
    failed: bool,
    /// Address the user typed without a scheme, until it has loaded.
    typed: Option<String>,
    /// Crashes of the page's process in a row, and the last one.
    crashes: (u32, Instant),
    /// The PDF that loads here was just left in Ferrow's viewer (`pdf.rs`).
    pdf_passed: bool,
    /// Site icon: its number (0 = none) and the site it belongs to (`favicon.rs`).
    icon: (u32, String),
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
            themed: true,
            loading: false,
            failed: false,
            typed: None,
            crashes: (0, Instant::now()),
            pdf_passed: false,
            icon: (0, String::new()),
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
    /// Menu popup and settings window check (`ui_test.rs`).
    ui: ui_test::UiCheck,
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
    /// Started with `--automation`: the session is neither opened nor saved.
    automation: bool,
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
    /// Tabs AI agents work in.
    agent_waits: agent::Waits,
    /// Result line of the last "Add to ..." button of the AI agents section.
    agent_status: String,
    /// This process's profile (name and colour re-read from `profiles.json` now and then).
    profile: profiles::Profile,
    /// More profiles than the default one exist (toolbar button).
    profile_others: bool,
    profile_read: Instant,
    /// Change time of the cached account photo, 0 = none (`photo.rs`).
    photo: u64,
    /// Result line of the last profile action in Settings.
    profile_status: String,
    /// Google Drive sync of this profile.
    sync: sync_ui::SyncUi,
    /// Chrome extensions: install/update state, macOS runtime state.
    exts: ext::Exts,
    /// Own menus (`popup.rs`); `None` = native menus.
    popup: Option<popup::Popup>,
    settings: Option<settings_win::SettingsWin>,
    /// When the main window was created; `None` once it is on screen.
    hidden: Option<Instant>,
    /// Its size and place, as saved.
    place: window_state::Saved,
    /// New tab page: layout, to-dos, closed tabs, weather.
    home: home::Home,
    nav: nav::Nav,
    icons: favicon::Icons,
    started: Instant,
    /// Tabs that keep their page, by this computer's memory (`MAX_LIVE`).
    max_live: usize,
    /// `session.json` as last written.
    saved_session: std::cell::RefCell<String>,
}


/// URL a webview actually loads for an internal page (WebView2 serves custom schemes as http://<scheme>.<host>/).
fn load_target(url: &str) -> String {
    if cfg!(windows) {
        if let Some(rest) = url.strip_prefix("ferrow://") {
            return format!("http://ferrow.{rest}");
        }
    }
    parseable(url)
}

/// wry unwraps `NSURL(string:)`, so one address macOS cannot parse (`https://a:b.c`, typed as `a:b.c`) would
/// end the whole browser. Such an address gets its odd characters escaped; if that does not help, an empty page loads.
#[cfg(target_os = "macos")]
fn parseable(url: &str) -> String {
    use objc2_foundation::{NSString, NSURL};
    let ok = |u: &str| NSURL::URLWithString(&NSString::from_str(u)).is_some();
    if ok(url) {
        return url.to_string();
    }
    let mut out = String::with_capacity(url.len() + 16);
    for b in url.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~:/?#@!$&'()*+,;=%".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    if ok(&out) { out } else { "about:blank".into() }
}

#[cfg(not(target_os = "macos"))]
fn parseable(url: &str) -> String {
    url.to_string()
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn broken_addresses_do_not_crash() {
    for same in ["https://example.com/a?b=%20c#d", "ferrow://home/", "data:text/html,hi"] {
        assert_eq!(load_target(same), same);
    }
    for bad in ["http://[bad/", "http://exa mple.com/", "https://data:text/html,<p>a</p>", "https://a:b.c", ""] {
        let u = load_target(bad);
        assert!(u == "about:blank" || objc2_foundation::NSURL::URLWithString(&objc2_foundation::NSString::from_str(&u)).is_some(), "{bad}");
    }
    assert_eq!(load_target("https://a:b.c"), "about:blank");
}

/// Ferrow's own pages (`ferrow://<page>/`, on Windows `http://ferrow.<page>/`).
pub const PAGES: [&str; 12] = ["pdf", "home", "settings", "stats", "extensions", "downloads", "panel", "file", "profiles", "passwords", "import", "error"];

/// Messages a page of Ferrow may send. A script that gets into one page (an opened file, a title on the
/// downloads page) must not reach what belongs to the others.
fn page_may(uri: &str, t: &str) -> bool {
    let u = logical_url(uri);
    let page = u.strip_prefix("ferrow://").and_then(|r| r.split(['/', '?', '#']).next()).unwrap_or("");
    match page {
        "settings" => matches!(
            t,
            "adblock" | "adblockSite" | "aiConnect" | "checkUpdate" | "dl" | "engineUpdate" | "engineRestart" | "engine" | "look" | "makeDefault" | "open" | "openDownloads" | "openExtensions" | "openImport" | "openPasswords" | "profile" | "profiles" | "settingsReady" | "sync"
                | "updateLists" | "webPanelAdd" | "webPanelRemove" | "clearData"
        ),
        "stats" => matches!(t, "adblock" | "openExtensions" | "statsReady" | "statsReset" | "updateLists"),
        "extensions" => t.starts_with("ext") || t == "open",
        "downloads" => t == "dl",
        "home" => t == "home",
        "profiles" => matches!(t, "profile" | "profiles" | "sync"),
        "passwords" => t == "pwPage",
        "pdf" => t == "pdf",
        "import" => t == "import",
        // `ui_script.rs`, only with FERROW_DATA and FERROW_UI_TEST.
        "ui-test" => ui_script::on(),
        _ => false,
    }
}

/// Inverse of [`load_target`]: maps what a webview reports back to Ferrow's own URL.
fn logical_url(url: &str) -> String {
    // Only Ferrow's own pages: `http://ferrow.<any site>/` is a web page on the internet.
    if let Some(rest) = url.strip_prefix("http://ferrow.").filter(|_| cfg!(any(windows, test))) {
        if PAGES.contains(&rest.split(['/', '?', '#']).next().unwrap_or("")) {
            return format!("ferrow://{rest}");
        }
    }
    url.to_string()
}

fn is_internal(url: &str) -> bool {
    logical_url(url).starts_with("ferrow://")
}

fn serve(id: wry::WebViewId, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let own_policy = req.uri().to_string();
    let mut r = serve_page(id, req);
    let html = r.headers().get("Content-Type").and_then(|c| c.to_str().ok()).unwrap_or("").to_string();
    let h = r.headers_mut();
    let val = wry::http::HeaderValue::from_static;
    h.insert("X-Content-Type-Options", val("nosniff"));
    h.insert("X-Frame-Options", val("DENY"));
    h.insert("Referrer-Policy", val("no-referrer"));
    if logical_url(&own_policy).starts_with("ferrow://file/") {
        // A file of the user is a web page like any other: its own origin, no access to Ferrow's pages.
        if html.starts_with("text/html") || html.starts_with("image/svg") {
            h.insert("Content-Security-Policy", val("sandbox allow-scripts allow-forms allow-popups allow-modals allow-downloads; frame-ancestors 'none'"));
        }
    } else if !h.contains_key("Content-Security-Policy") {
        h.insert("Content-Security-Policy", val("frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'none'"));
    }
    r
}

fn serve_page(_: wry::WebViewId, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let uri = req.uri().to_string();
    if logical_url(&uri).starts_with(HOME) {
        return home::serve(&uri);
    }
    if logical_url(&uri).starts_with("ferrow://pdf/") {
        return pdf::serve(req);
    }
    if uri.starts_with("ferrow://file/") || uri.starts_with("http://ferrow.file/") {
        return match system::serve_file(&uri) {
            Some((ctype, bytes)) => Response::builder().header("Content-Type", ctype).header("Cache-Control", "no-store").body(Cow::Owned(bytes)).unwrap(),
            None => Response::builder().status(404).header("Content-Type", "text/plain").body(Cow::Borrowed(&b"This file is no longer open. Open it again from your files."[..])).unwrap(),
        };
    }
    if logical_url(&uri).starts_with("ferrow://profiles/") {
        if uri.contains("/avatar/") {
            return match photo::serve(&uri) {
                Some((ctype, bytes)) => Response::builder().header("Content-Type", ctype).header("X-Content-Type-Options", "nosniff").header("Cache-Control", "no-store").body(Cow::Owned(bytes)).unwrap(),
                None => Response::builder().status(404).body(Cow::Borrowed(&b""[..])).unwrap(),
            };
        }
        return Response::builder().header("Content-Type", "text/html; charset=utf-8").header("Cache-Control", "no-store").body(Cow::Owned(look::panel_page(PROFILES_HTML).into_bytes())).unwrap();
    }
    if let Some(r) = pw_ui::serve(&uri) {
        return r;
    }
    if uri.contains("downloads") {
        // The page reads its state once, then gets pushes (`dl_panel.rs`); actions go over IPC.
        let (ctype, body) = if uri.contains("state.json") {
            ("application/json", Cow::Owned(downloads::view_state().to_string().into_bytes()))
        } else if let Some((_, id)) = uri.split_once("files.json?id=") {
            ("application/json", Cow::Owned(torrents::files(id).to_string().into_bytes()))
        } else {
            ("text/html; charset=utf-8", Cow::Owned(if uri.contains("?panel") { look::panel_page(DOWNLOADS_HTML) } else { look::inject(DOWNLOADS_HTML) }.into_bytes()))
        };
        return Response::builder().header("Content-Type", ctype).header("Cache-Control", "no-store").body(body).unwrap();
    }
    if logical_url(&uri).starts_with(nav::ERROR) {
        return Response::builder().header("Content-Type", "text/html; charset=utf-8").header("Cache-Control", "no-store").body(Cow::Owned(look::inject(ERROR_HTML).into_bytes())).unwrap();
    }
    if let Some(page) = sidebar::page(&uri) {
        return Response::builder().header("Content-Type", "text/html; charset=utf-8").body(Cow::Owned(look::panel_page(page).into_bytes())).unwrap();
    }
    let body = if uri.contains("settings") {
        SETTINGS_HTML
    } else if uri.contains("stats") {
        STATS_HTML
    } else if ext::ON && uri.contains("extensions") {
        EXTENSIONS_HTML
    } else {
        return Response::builder().status(404).header("Content-Type", "text/plain").body(Cow::Borrowed(&b"No such page."[..])).unwrap();
    };
    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .body(Cow::Owned(look::inject(body).into_bytes()))
        .unwrap()
}

/// Address or search for what the user typed ([`address::normalize`]) with the chosen search engine.
fn normalize(input: &str) -> Option<String> {
    address::normalize(input, &look::search_template())
}

impl App {
    fn content_rect(&self) -> Rect {
        shell::to_rect(self.layout().page)
    }

    fn build_view(&mut self, idx: usize) -> wry::Result<WebView> {
        let id = self.tabs[idx].id;
        let private = self.tabs[idx].private;
        let bounds = self.content_rect();
        let dark = shell::is_dark(&self.window);
        let (p1, p2, p3, p4, p5) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let builder = profiles::builder(WebViewBuilder::new_with_web_context(&mut self.ctx)).with_incognito(private);
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            // Same value on every webview of this data folder (WebView2 requires it).
            let builder = builder.with_browser_extensions_enabled(true);
            // WebView2 shows this colour until the first paint: no white flash before Ferrow's own
            // pages. `Ev::Load` sets it per page (sites without a background expect white).
            if is_internal(&self.tabs[idx].url) { builder.with_background_color(shell::panel_paint(&self.window)) } else { builder }
        };
        #[cfg(target_os = "macos")]
        let builder = ext::rt_mac::tab_builder(mac::tab_builder(builder));
        #[cfg(target_os = "macos")]
        let builder = {
            use wry::WebViewBuilderExtDarwin;
            let p = self.proxy.clone();
            builder.with_on_web_content_process_terminate_handler(move || {
                let _ = p.send_event(Ev::Nav(nav::NavEv::Crashed(id)));
            })
        };
        let builder = match pw_ui::page_script(private) {
            Some(js) => builder.with_initialization_script_for_main_only(js, true),
            None => builder,
        };
        let builder = match forms_ui::page_script(private) {
            Some(js) => builder.with_initialization_script_for_main_only(js, true),
            None => builder,
        };
        let builder = match passkey::page_script(private) {
            Some(js) => builder.with_initialization_script_for_main_only(js, true),
            None => builder,
        };
        let builder = match page_popup::page_script() {
            Some(js) => builder.with_initialization_script_for_main_only(js, true),
            None => builder,
        };
        // The new tab page is shown once it is painted (`home_hold`).
        let builder = builder.with_visible(idx == self.active && !self.tabs[idx].url.starts_with(HOME));
        let view = shell::first_paint(builder, dark)
            .with_bounds(bounds)
            .with_custom_protocol("ferrow".into(), if private { home::serve_private } else { serve })
            .with_hotkeys_zoom(cfg!(windows)) // macOS: menu bar
            // Camera, microphone, location…: the engine asks the user, per site.
            .with_permission_handler(|_| wry::PermissionResponse::Default)
            .with_initialization_script(agent::HOOK_JS)
            .with_initialization_script_for_main_only(if ext::ON { ext::STORE_JS } else { "" }, true)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p1.send_event(Ev::TabIpc(id, req.body().clone(), req.uri().to_string()));
            })
            .with_on_page_load_handler(move |e, url| {
                let _ = p2.send_event(Ev::Load(id, matches!(e, PageLoadEvent::Finished), url));
            })
            .with_document_title_changed_handler(move |t| {
                let _ = p3.send_event(Ev::Title(id, t));
            })
            .with_new_window_req_handler(move |url, f| page_popup::request(&p4, id, url, &f))
            .with_download_started_handler(move |url, path| {
                // http(s) goes to Ferrow's engine (cookies are read in the event loop, not here).
                downloads::intercept(&url, path, |hint| {
                    let _ = p5.send_event(Ev::Download(id, url.clone(), hint));
                })
            })
            .with_download_completed_handler(|url, path, ok| {
                if ok {
                    downloads::saved_by_webview(&url, path);
                }
            })
            .build_as_child(&self.window)?;
        #[cfg(windows)]
        {
            let t = &self.tabs[idx];
            let _ = win::attach(&view, t.page.clone(), t.blocked.clone(), t.private);
            win::follow(&view, id, &self.proxy);
            win::accelerators(&view, &self.proxy);
        }
        #[cfg(target_os = "macos")]
        {
            mac::white_base(&view, false);
            mac::attach_rules(&view, &self.tabs[idx].url, private);
            ext::rt_mac::attach_tab(&view, id, private);
        }
        self.apply_dev_tools(&view);
        loading::attach(&view, id, &self.proxy);
        #[cfg(target_os = "macos")]
        nav_mac::attach(&view, id, &self.proxy);
        // Load only after the hooks are in place so the first page is filtered too.
        view.load_url(&load_target(&self.tabs[idx].url))?;
        Ok(view)
    }

    fn new_tab(&mut self, url: &str) {
        self.open_tab(url, false);
    }

    fn open_tab(&mut self, url: &str, private: bool) {
        if let Some(section) = settings_win::section_of(url) {
            return self.open_settings_at(section);
        }
        if self.take_magnet(url, private) {
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        let url = if private && url == HOME { HOME_PRIVATE } else { url };
        self.tabs.push(Tab::new(id, &pdf::adopt(url, private), private));
        self.switch_to(self.tabs.len() - 1);
    }

    /// Opens a launch argument or what the system hands over: an address, a file, a magnet link or a
    /// `.torrent` file. False = nothing Ferrow opens.
    fn open_target(&mut self, arg: &str) -> bool {
        if let Some(p) = system::target_path(arg).filter(|p| torrents::is_file(p)) {
            return self.take_torrent_file(&p);
        }
        if self.take_magnet(arg, false) {
            return true;
        }
        let Some(u) = system::target_url(arg) else { return false };
        self.new_tab(&u);
        true
    }

    fn active_private(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.private)
    }

    fn switch_to(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        self.home_reveal(None);
        let home = self.tabs[idx].url.starts_with(HOME);
        if home && !self.tabs[idx].private {
            self.home_publish();
        }
        let hold = home && self.tabs[idx].view.is_none();
        let old = std::mem::replace(&mut self.active, idx);
        if old != idx {
            // The tab before a new home tab stays in view until that page is painted.
            if !hold {
                self.park(old);
            }
            #[cfg(windows)]
            if let Some(v) = self.tabs.get(old).filter(|t| !self.leased(t.id)).and_then(|t| t.view.as_ref()) {
                use wry::WebViewExtWindows;
                let _ = v.set_memory_usage_level(wry::MemoryUsageLevel::Low);
            }
        }
        if hold {
            let old = self.tabs.get(old).filter(|_| old != idx).map(|t| t.id);
            self.home_hold(self.tabs[idx].id, old);
        }
        self.tabs[idx].last = Instant::now();
        if old != idx && matches!(self.nav.full, nav::Full::Page(_)) {
            self.set_full(nav::Full::No);
        }
        if self.tabs[idx].view.is_none() {
            self.tabs[idx].failed = false;
            self.tabs[idx].themed = true;
            self.tabs[idx].loading = false;
            match self.build_view(idx) {
                Ok(v) => self.tabs[idx].view = Some(v),
                Err(e) => eprintln!("webview: {e}"),
            }
        }
        let bounds = self.content_rect();
        if let Some(v) = &self.tabs[idx].view {
            let _ = v.set_bounds(bounds);
            let _ = v.set_visible(!hold);
            #[cfg(windows)]
            {
                use wry::WebViewExtWindows;
                let _ = v.set_memory_usage_level(wry::MemoryUsageLevel::Normal);
            }
            if !is_internal(&self.tabs[idx].url) {
                agent::by_owner(|| drop(v.focus()));
                // A new tab before this one may have put the cursor into the address bar.
                let _ = self.ui.evaluate_script("window.F&&F.leaveAddress&&F.leaveAddress()");
            }
        }
        self.enforce_live_limit();
        self.render();
        if home {
            self.focus_address("");
        }
    }

    /// The keyboard goes to the address bar, as on a new tab. `typed` = a key that was already pressed.
    fn focus_address(&self, typed: &str) {
        if self.smoke.is_some() || agent::AUTOMATION.load(Ordering::Relaxed) {
            return;
        }
        agent::by_owner(|| drop(self.ui.focus()));
        let _ = self.ui.evaluate_script(&format!("window.F&&F.typeHere&&F.typeHere({})", serde_json::Value::from(typed)));
    }

    /// Background tabs that may sleep, the longest unused first.
    /// Incognito tabs never do: reloading from the URL would lose their session.
    fn sleepers(&self) -> Vec<usize> {
        let mut live: Vec<usize> =
            (0..self.tabs.len()).filter(|&i| self.tabs[i].view.is_some() && i != self.active && !self.tabs[i].private && !self.leased(self.tabs[i].id)).collect();
        live.sort_by_key(|&i| self.tabs[i].last);
        live
    }

    /// Too many live tabs: asks the oldest whether anything would be lost. Each answers with
    /// [`nav::NavEv::Idle`] unless it plays something or holds a half-filled form.
    fn enforce_live_limit(&mut self) {
        let live = self.sleepers();
        if live.len() < self.max_live {
            return;
        }
        for i in live {
            let (id, p) = (self.tabs[i].id, self.proxy.clone());
            if let Some(v) = &self.tabs[i].view {
                let _ = v.evaluate_script_with_callback(nav::IDLE_JS, move |r| {
                    if r.trim() == "true" {
                        let _ = p.send_event(Ev::Nav(nav::NavEv::Idle(id)));
                    }
                });
            }
        }
    }

    fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() || self.tabs[idx].locked || !self.pdf_leave(&[idx]) {
            return;
        }
        if !self.tabs[idx].private && !self.sync_private_tab(self.tabs[idx].id) {
            let url = pdf::source(&self.tabs[idx].url).unwrap_or_else(|| self.tabs[idx].url.clone());
            self.home.remember_closed(&url, &self.tabs[idx].title);
        }
        if self.tabs.remove(idx).private && !self.tabs.iter().any(|t| t.private) {
            blocking::forget_private();
        }
        self.pdf_forget();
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
        page_popup::FRONT.store(self.tabs.get(self.active).map_or(u32::MAX, |t| t.id), std::sync::atomic::Ordering::Relaxed);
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
                serde_json::json!({"id": t.id, "title": title, "active": i == self.active, "sleeping": t.view.is_none(), "loading": t.loading && t.view.is_some(), "private": t.private, "locked": t.locked, "icon": t.icon.0})
            })
            .collect();
        let (url, blocked) = self
            .tabs
            .get(self.active)
            .map(|t| (if is_internal(&t.url) { pdf::source(&t.url).unwrap_or_default() } else { t.url.clone() }, t.blocked.load(Ordering::Relaxed)))
            .unwrap_or_default();
        // The store page has its own "Add to Ferrow" button; the toolbar chip stays as a fallback.
        let store = ext::store_page_id(&url).is_some();
        let mut state = serde_json::json!({
            "tabs": tabs, "url": url, "blocked": blocked, "private": self.active_private(), "store": store && !self.ext_busy && !self.active_private(),
            "adblock": blocking::enabled(), "siteOff": blocking::off_on_site(&url, self.active_private()), "update": self.update.as_ref().map(|r| r.tag.clone()), "updating": self.updating,
            "downloads": downloads::badge(), "agent": agent::active(), "profile": self.profile_chip(), "noExt": !ext::ON,
            "failed": self.tabs.get(self.active).is_some_and(|t| t.failed),
        });
        state["pw"] = self.pw_chip();
        self.extend_state(&mut state);
        self.send_chrome(&format!("window.F&&F.render({state})"));
        // Non-default profiles: "<page> - Ferrow (<profile>)"; CI looks for "Ferrow" in the title.
        let app = if self.profile.id == profiles::DEFAULT_ID { "Ferrow".to_string() } else { format!("Ferrow ({})", self.profile.name) };
        self.window.set_title(&match self.tabs.get(self.active) {
            Some(t) if !t.title.is_empty() => format!("{} - {app}", t.title),
            _ => app,
        });
    }

    /// Sends fresh state to the settings window and every open stats and extensions page.
    fn render_settings(&self) {
        let settings = serde_json::json!({
            "version": VERSION, "lists": blocking::info(), "adblock": blocking::enabled(), "adOff": blocking::off_sites(), "status": self.status,
            "look": self.look.json(), "isDefault": system::is_default(), "mcp": agent::config_json(),
            "agentStatus": self.agent_status, "agents": agent::settings_json(), "profiles": self.profiles_state(), "sync": self.sync_state(), "dl": downloads::settings_state(), "web": web_engine::json(),
        });
        if let Some(w) = &self.settings {
            w.eval(&format!("window.F&&F.state({settings})"));
        }
        let stats = serde_json::json!({
            "stats": stats::snapshot(), "lists": blocking::info(), "adblock": blocking::enabled(), "status": self.status,
        });
        self.push_profiles();
        let exts = self.extensions_state();
        for t in &self.tabs {
            let state = if t.url.starts_with(STATS) {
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
            let _ = system::write_atomic(&path, j.as_bytes());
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

    /// Ad blocking off, or on again, for the site of the active tab.
    fn toggle_site(&mut self) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let (private, off) = (t.private, blocking::off_on_site(&t.url, t.private));
        let Some(site) = blocking::site(&t.url) else { return };
        blocking::set_site(&site, !off, private);
        self.eval_active("location.reload()");
        self.render();
        self.render_settings();
    }

    /// Click on the shield: the switch for this site first, then the one for all and the statistics.
    fn shield_menu(&mut self, rect: &str) {
        let line = |id: &str, text: String| sync_ui::Line::Item(format!("shield:{id}"), text, true);
        let mut lines = Vec::new();
        if let Some(t) = self.tabs.get(self.active)
            && let Some(site) = blocking::site(&t.url)
            && blocking::enabled()
        {
            let off = blocking::off_on_site(&t.url, t.private);
            lines.push(line("site", format!("Turn {} ad blocker on {site}", if off { "on" } else { "off" })));
            lines.push(sync_ui::Line::Sep);
        }
        lines.push(line("all", if blocking::enabled() { "Turn off on all sites" } else { "Turn on ad blocker" }.into()));
        lines.push(line("stats", "Blocking statistics".into()));
        self.show_menu("shield", self.button_anchor(rect), lines, serde_json::Value::Null);
    }

    fn on_shield_menu(&mut self, id: &str) {
        match id {
            "site" => self.toggle_site(),
            "all" => self.toggle_adblock(),
            _ => self.open_page(STATS),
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
        self.open_settings_at("");
    }

    /// White base below a tab's page (sites without a background expect it), or the theme's colour.
    fn paper(&mut self, idx: usize, white: bool) {
        self.tabs[idx].themed = !white;
        if let Some(v) = &self.tabs[idx].view {
            #[cfg(target_os = "macos")]
            mac::white_base(v, white);
            #[cfg(not(target_os = "macos"))]
            let _ = v.set_background_color(if white { (255, 255, 255, 255) } else { shell::panel_paint(&self.window) });
        }
    }

    fn load_in_active(&mut self, url: &str) {
        if let Some(section) = settings_win::section_of(url) {
            return self.open_settings_at(section);
        }
        if self.tabs.is_empty() {
            self.new_tab(url);
            return;
        }
        if self.take_magnet(url, self.active_private()) {
            return;
        }
        let a = self.active;
        if nav::other_app(url) {
            // Another app's link: the page stays (macOS: `NavEv::App`, Windows: WebView2 asks).
            self.eval_active(&format!("location.href={}", serde_json::Value::from(url)));
            return;
        }
        if !self.pdf_leave(&[a]) {
            return self.render(); // the bar shows the old address again
        }
        let url = &pdf::adopt(url, self.tabs[a].private);
        self.tabs[a].url = url.to_string();
        self.tabs[a].failed = false;
        if loading::own_page(url) && !self.tabs[a].themed {
            self.paper(a, false); // no white flash before Ferrow's page
        }
        match &self.tabs[a].view {
            Some(v) => {
                let _ = v.load_url(&load_target(url));
                agent::by_owner(|| drop(v.focus()));
            }
            None => self.switch_to(a),
        }
        self.render();
        if url.starts_with(HOME) {
            self.focus_address("");
        }
    }

    /// Shows the main window, with its first picture ready (no white or empty window at start).
    fn show_window(&mut self) {
        if self.hidden.take().is_some() {
            self.window.set_visible(true);
            self.restore_maximized();
            self.window.set_focus();
        }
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
                ext::set_user_agent(&m.data);
                self.render();
                // Runs after the state above was drawn.
                let _ = self.ui.evaluate_script("window.ipc.postMessage('{\"t\":\"painted\"}')");
            }
            "painted" => {
                self.show_window();
                if self.tabs.get(self.active).is_some_and(|t| t.url.starts_with(HOME)) {
                    self.focus_address("");
                } else if let Some(v) = self.active_view().filter(|_| self.smoke.is_none() && !agent::AUTOMATION.load(Ordering::Relaxed)) {
                    // Started with a file or an address: on Windows the webview made last had the keyboard.
                    agent::by_owner(|| drop(v.focus()));
                }
                self.popup_prewarm();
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
                    self.load_in_active(&u);
                    let guessed = !m.url.contains("://") && u.starts_with("https://");
                    if let Some(t) = self.tabs.get_mut(self.active).filter(|t| guessed && t.url == u) {
                        t.typed = Some(u);
                    }
                }
            }
            "back" => self.key("back"),
            "fwd" => self.key("fwd"),
            "reload" => self.key("r"),
            "stop" => {
                if let Some(v) = self.active_view() {
                    loading::stop(v);
                }
            }
            "home" => self.key("home"),
            "incognito" => self.open_tab(HOME, true),
            "stats" => self.open_page(STATS),
            "shieldMenu" => self.shield_menu(&m.data),
            "extensions" => self.open_page(EXTENSIONS),
            "extMenu" => self.ext_menu(&m.data),
            "downloads" => self.toggle_downloads(),
            "storeInstall" => {
                if let Some(id) = self.tabs.get(self.active).map(|t| t.id) {
                    self.ext_store_add(id);
                }
            }
            "pwMenu" => {
                let at = self.button_anchor(&m.data);
                self.pw_menu(at)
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
            // Windows: the toolbar's keys arrive as `NavEv::Key` too.
            "key" if !cfg!(windows) => self.key(&m.k),
            _ => {}
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    fn on_tab_ipc(&mut self, tab: u32, body: &str, uri: &str) {
        let Ok(m) = serde_json::from_str::<Msg>(body) else { return };
        if m.t == "pw" {
            return self.on_pw_msg(tab, m, uri);
        }
        if m.t == "form" {
            return self.on_form_web(tab, &m, uri);
        }
        if m.t == "pk" {
            return self.on_pk_msg(tab, &m.k, m.id, &m.data, uri);
        }
        #[cfg(target_os = "macos")]
        if m.t == "req" {
            self.mac_requests(tab, &m.data);
            return;
        }
        // "Add to Ferrow" on a Chrome Web Store page (the id comes from the tab's URL).
        if m.t == "storeAdd" && ext::store_page_id(&logical_url(uri)).is_some() {
            self.ext_store_add(tab);
            return;
        }
        // Everything else only from Ferrow's own pages, each its own messages.
        if !page_may(uri, &m.t) {
            return;
        }
        if matches!(m.t.as_str(), "pwPage" | "import") {
            return self.on_pw_msg(tab, m, uri);
        }
        if self.on_ext_page_msg(&m) {
            return;
        }
        match m.t.as_str() {
            "settingsReady" | "statsReady" => self.render_settings(),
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
            "openPasswords" => self.open_page(pw_ui::PASSWORDS),
            "openImport" => self.open_page(pw_ui::IMPORT),
            "profile" => self.on_profile_msg(&m),
            "profiles" => self.on_profiles_msg(&m),
            "sync" => self.on_sync_msg(&m),
            "dl" => self.on_dl_msg(&m),
            "home" => self.on_home_msg(tab, &m, uri),
            "pdf" => self.on_pdf_msg(tab, &m, uri),
            "adblock" => self.toggle_adblock(),
            "adblockSite" => {
                blocking::set_site(&m.k, false, false);
                self.render();
                self.render_settings();
            }
            "makeDefault" => {
                system::make_default();
                self.render_settings();
            }
            "aiConnect" => {
                self.agent_status = "Adding Ferrow…".into();
                self.render_settings();
                let p = self.proxy.clone();
                let id = m.k.clone();
                std::thread::spawn(move || {
                    let s = agent::server();
                    let _ = p.send_event(Ev::AgentStatus(if id == "all" { connect::connect_all(&s) } else { connect::connect(&id, &s) }));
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
                    web_engine::check();
                    let _ = p.send_event(Ev::WebEngine);
                });
            }
            "clearData" => self.clear_data(&m.k, &m.data),
            "engineUpdate" => {
                if let Some(url) = web_engine::open_update() {
                    self.open_tab(url, false);
                }
            }
            "engineRestart" => {
                if self.start_again() {
                    let _ = self.proxy.send_event(Ev::Quit);
                }
            }
            _ => {}
        }
    }

    fn save_session(&self) {
        if self.smoke.is_some() || self.automation {
            return;
        }
        // Incognito tabs are never saved, nor files opened on macOS (their token ends with this run).
        // An open PDF is kept as the address it came from.
        let keep = |t: &Tab| if pdf::is_viewer(&t.url) { pdf::lasting(&t.url) } else { (!t.url.starts_with("ferrow://file/")).then(|| t.url.clone()) };
        let (normal, urls): (Vec<&Tab>, Vec<String>) = self.tabs.iter().filter(|t| !t.private).filter_map(|t| Some((t, keep(t)?))).unzip();
        let active = self.tabs.get(self.active).and_then(|a| normal.iter().position(|t| t.id == a.id)).unwrap_or(0);
        let s = Session { tabs: urls, active, titles: normal.iter().map(|t| t.title.clone()).collect(), locked: normal.iter().map(|t| t.locked).collect() };
        if let Ok(json) = serde_json::to_string(&s) {
            let path = self.data.join("session.json");
            // Also saved every second (`Ev::Tick`): only when it changed.
            if self.saved_session.replace(json.clone()) != json {
                let _ = system::write_atomic(&path, json.as_bytes());
            }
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
            "loaded={} blocked={} engine={} ext={} ext_ran={} incognito={} popup={} settings={} stats_total={}{extra}\n",
            s.loaded as u8,
            blocked,
            blocking::info(),
            ext,
            s.ext_ran.unwrap_or(false) as u8,
            private_ok as u8,
            s.ui.menu as u8,
            s.ui.settings as u8,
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
        } else if cfg!(target_os = "macos") && !(s.ui.menu && s.ui.settings) {
            10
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
    let _ = app.proxy.send_event(Ev::SmokeExt(Err("no extension support on this platform".into())));
}

#[cfg(target_os = "macos")]
fn mac_probe_blocked() -> bool {
    mac::smoke_probe_blocked()
}

#[cfg(not(target_os = "macos"))]
fn mac_probe_blocked() -> bool {
    false
}

/// Shows the window behind all others without activating Ferrow (`--automation`).
fn show_behind(window: &Window) {
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::WindowExtMacOS;
        // SAFETY: tao's own live NSWindow on the main thread.
        unsafe { &*(window.ns_window() as *const objc2_app_kit::NSWindow) }.orderBack(None);
    }
    #[cfg(windows)]
    win::show_behind(window);
    #[cfg(not(any(windows, target_os = "macos")))]
    window.set_visible(true);
}

fn import_logins(data: &std::path::Path, file: &std::path::Path) -> Result<String, String> {
    let d = import::read_file(file, &data.join("import-tmp"), None).map_err(|e| match e {
        import::FileError::Other(e) => e,
        _ => "only CSV files work here".to_string(),
    })?;
    let mut v = vault::Vault::open(data, secure::keys(data))?;
    let n = v.import(&d.logins)?;
    Ok(format!("added {}, updated {}, already there {}, kept {}, skipped {}", n.added, n.updated, n.present, n.kept, n.skipped + d.skipped))
}

fn main() {
    #[cfg(all(target_os = "macos", feature = "phone"))]
    if std::env::args().nth(1).as_deref() == Some("--ble-scan") {
        std::process::exit(hybrid_mac::helper());
    }
    #[cfg_attr(not(feature = "mas"), allow(unused_mut))]
    let mut args: Vec<String> = std::env::args().collect();
    #[cfg(feature = "mas")]
    if !args.iter().any(|a| a.starts_with("--profile") || a == "--mcp") {
        args.extend(profiles::handed_over_args());
    }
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
    // `--connect [all | list | <assistant>]`: adds Ferrow to the AI assistants on this computer (`connect.rs`).
    if let Some(i) = args.iter().position(|a| a == "--connect") {
        #[cfg(windows)]
        win::console();
        std::process::exit(connect::command(args.get(i + 1).map_or("all", |a| a), &agent::server()));
    }
    if args.iter().any(|a| a == "--quit") {
        std::process::exit(agent::quit(&data));
    }
    // `--import-logins <file.csv>`: adds another browser's password export to this profile. Prints counts only.
    if let Some(f) = args.iter().position(|a| a == "--import-logins").and_then(|i| args.get(i + 1)) {
        std::process::exit(match import_logins(&data, std::path::Path::new(f)) {
            Ok(n) => {
                println!("{n}");
                0
            }
            Err(e) => {
                eprintln!("ferrow: {e}");
                1
            }
        });
    }
    // `--automation`: a script starts, drives and ends this Ferrow. Behind other windows, no
    // questions, no session (neither opened nor saved), AI agent bridge on.
    let automation = args.iter().any(|a| a == "--automation");
    if automation {
        if let Some(code) = agent::automation_running(&data) {
            std::process::exit(code);
        }
        if !look::Prefs::load(&data.join("ui.json")).ai_agents {
            eprintln!("ferrow: AI agent access is turned off in this profile (Settings > AI agents)");
            std::process::exit(agent::EXIT_AI_OFF);
        }
    }
    let smoke_url = args.iter().position(|a| a == "--smoke").and_then(|i| args.get(i + 1)).cloned();
    // URLs and files to open: arguments that are not flags or flag values.
    let mut targets = Vec::new();
    let mut skip = false;
    for a in args.iter().skip(1) {
        if skip {
            skip = false;
        } else if a == "--smoke" || a == "--update-test" || a == "--update-marker" || a == "--profile" || a == "--after" {
            skip = true;
        } else if !a.starts_with("--") && !a.starts_with("-psn_") {
            targets.push(a.clone());
        }
    }
    // Started by a Ferrow that is about to end: its webviews must be gone first.
    if let Some(pid) = args.iter().position(|a| a == "--after").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while agent::alive(pid) && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_secs(if cfg!(windows) { 2 } else { 0 })); // WebView2's own processes
    }
    // One Ferrow per data folder: a second launch hands its targets over and exits. Not the Mac
    // updater's new app (`--update-marker`): the old one still runs until the new one has started.
    if smoke_url.is_none() && !args.iter().any(|a| a == "--new-instance" || a == "--update-test" || a == "--update-marker") && agent::forward(&data, &targets) {
        return;
    }
    #[cfg(not(feature = "mas"))]
    if let Some(v) = args.iter().position(|a| a == "--update-test").and_then(|i| args.get(i + 1)) {
        std::process::exit(update::self_test(v, &data));
    }
    if args.iter().any(|a| a == "--no-adblock") {
        blocking::set_enabled(false);
    }
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    #[cfg(target_os = "macos")]
    if automation {
        use tao::platform::macos::EventLoopExtMacOS;
        event_loop.set_activate_ignoring_other_apps(false);
    }
    let proxy = event_loop.create_proxy();
    #[cfg(target_os = "macos")]
    mac::init(proxy.clone(), &data);

    blocking::init_sites(&data);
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
        .with_visible(false) // shown once the toolbar has painted (`show_window`)
        // Scripts get a large page: dashboards switch to their narrow layout below about 1300 px.
        .with_inner_size(if automation { LogicalSize::new(1400.0, 950.0) } else { LogicalSize::new(1280.0, 820.0) })
        .with_min_inner_size(LogicalSize::new(480.0, 320.0))
        .with_visible(!automation)
        .with_focused(!automation);
    // Alt+Tab and the taskbar: the icon in ferrow.exe (`build.rs`).
    #[cfg(windows)]
    let window = {
        use tao::platform::windows::IconExtWindows;
        window.with_window_icon(tao::window::Icon::from_resource(1, None).ok())
    };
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

    // Extension popup (and on macOS the options and hidden background windows).
    ext::create_windows(&event_loop, &proxy);
    let place = if automation || smoke_url.is_some() { window_state::Saved::default() } else { window_state::restore(&window, &data) };
    let popup = popup::Popup::create(&event_loop, &window);
    let settings = settings_win::SettingsWin::create(&event_loop, &window);
    // Extensions from before Ferrow shut them out of its own pages: WebView2 reads the manifests when it starts.
    #[cfg(windows)]
    ext::shield_all(&data.join("extensions"));
    let mut ctx = WebContext::new(Some(data.join("WebView2")));
    look::set_current(&look);
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    page_keys::init(&data);
    let ui = shell::chrome_view(&window, &mut ctx, &proxy, "bar", shell::to_rect(layout::Px { x: 0, y: 0, w: 1, h: 1 })).expect("ui webview");
    #[cfg(target_os = "macos")]
    mac::startup_marker(&args);

    // Before the first tab: its page script depends on it (`page_popup::page_script`).
    agent::AUTOMATION.store(automation, Ordering::Relaxed);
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
        automation,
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
        photo: photo::stamp(&data),
        profile_status: String::new(),
        sync: sync_ui::SyncUi::load(&data),
        exts: ext::Exts::load(&data),
        popup,
        settings,
        hidden: Some(Instant::now()),
        place,
        home: home::Home::open(&data),
        nav: nav::Nav::default(),
        icons: favicon::Icons::default(),
        started: Instant::now(),
        max_live: (MAX_LIVE * system::memory_gb() / 8).clamp(4, 48) as usize,
        saved_session: std::cell::RefCell::default(),
    };
    app.relayout();
    // Extensions first, so the session's tabs get their scripts from the first page load.
    #[cfg(target_os = "macos")]
    if smoke_url.is_none() {
        app.ext_start();
    }

    let mut smoke_url = smoke_url;
    // A smoke run never writes the session, not even when NSApp ends the loop.
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    let smoke_run = smoke_url.is_some();
    if smoke_url.is_some() {
        // The test page opens once the test extension is installed (Ev::SmokeExt).
        app.smoke = Some(Smoke { tab: 0, started: Instant::now(), ext: None, ext_ran: None, private_tab: None, ui: ui_test::UiCheck::default(), loaded: false });
        smoke_install_extension(&app);
    } else {
        let session: Session = std::fs::read_to_string(data.join("session.json"))
            .ok()
            .filter(|_| !automation)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Older versions kept settings in a tab: those open nothing.
        let (saved, active) = settings_win::session_tabs(&session);
        for (url, title, locked) in &saved {
            let mut t = Tab::new(app.next_id, &pdf::adopt(url, false), false);
            t.title = title.clone();
            t.locked = *locked;
            app.next_id += 1;
            app.tabs.push(t);
        }
        if app.tabs.is_empty() {
            app.new_tab(HOME);
        } else {
            app.active = usize::MAX;
            app.switch_to(active);
        }
        for t in &targets {
            app.open_target(t);
        }
        pw_ui::init(&app);
        app.sync_init();
        ui_script::start(proxy.clone());
        agent::ENABLED.store(app.look.ai_agents, Ordering::Relaxed);
        if automation {
            show_behind(&app.window);
        }
        agent::start(&data, proxy.clone());
        std::thread::spawn(system::refresh_registration);
        // Tests and CI never see the default-browser question.
        // Asked by the default profile only (a new profile has a fresh ui.json).
        if !automation && !app.look.default_asked && profiles::is_default() && std::env::var_os("FERROW_DATA").is_none() && std::env::var_os("CI").is_none() {
            let p = proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                let _ = p.send_event(Ev::AskDefault);
            });
        }
        // Automatic update check: soon after start, then every 12 hours (not while a script runs).
        let p = proxy.clone();
        std::thread::spawn(move || {
            if automation {
                return;
            }
            std::thread::sleep(Duration::from_secs(3));
            loop {
                if p.send_event(Ev::Update(update::newer_release(VERSION), false)).is_err() {
                    break;
                }
                web_engine::check();
                let _ = p.send_event(Ev::WebEngine);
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
            if c.torrent && p.send_event(Ev::Torrent).is_err() {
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
                app.stores.flush(true);
                app.pw_quit();
                torrents::shutdown();
                agent::shutdown(&app.data);
            }
            #[cfg(target_os = "macos")]
            Event::Opened { urls } => {
                let targets: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
                // macOS hands links to any running Ferrow; they belong in the default profile.
                #[cfg(target_os = "macos")]
                if !profiles::is_default() {
                    profiles::open_in_default(targets);
                    return;
                }
                for t in &targets {
                    app.open_target(t);
                }
            }
            // Extension windows (popup, options, background host) are not the browser window.
            Event::WindowEvent { window_id, ref event, .. } if ext::window_event(window_id, event) => {}
            // Nor the menu popup and the settings window; some main window events close an open menu.
            Event::WindowEvent { window_id, ref event, .. } if app.popup_window_event(window_id, event) || app.settings_window_event(window_id, event) => {}
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } | Event::UserEvent(Ev::Quit) => {
                if !app.pdf_leave_all() {
                    return;
                }
                app.save_session();
                stats::save();
                app.stores.flush(true);
                app.pw_quit();
                downloads::shutdown();
                app.save_settings_frame();
                app.save_place();
                if app.smoke.is_none() {
                    agent::shutdown(&app.data);
                }
                *control_flow = ControlFlow::ExitWithCode(app.exit_code);
            }
            Event::WindowEvent { event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }, .. } => app.window_changed(),
            Event::UserEvent(ev) => match ev {
                Ev::Quit => {} // handled with CloseRequested above
                Ev::Ui(body) => app.on_ui(&body),
                Ev::Popup(body) => app.on_popup(&body),
                Ev::Paper(id) => {
                    // Pages without their own background expect white.
                    if let Some(i) = app.index_of(id).filter(|i| !loading::own_page(&app.tabs[*i].url)) {
                        app.paper(i, true);
                    }
                }
                Ev::Settings(body, uri) => app.on_settings_ipc(&body, &uri),
                Ev::TabIpc(id, body, uri) => app.on_tab_ipc(id, &body, &uri),
                Ev::Panel(body, uri) => app.on_panel_ipc(&body, &uri),
                Ev::Loading(id, on, own) => {
                    if let Some(i) = app.index_of(id) {
                        // Also by link, back and forward: Ferrow's own page gets its colour before it paints.
                        if on && own && !app.tabs[i].themed {
                            app.paper(i, false);
                        }
                        if std::mem::replace(&mut app.tabs[i].loading, on && !own) != (on && !own) {
                            app.render();
                        }
                    }
                }
                Ev::Load(id, finished, url) => {
                    if let Some(i) = app.index_of(id) {
                        let (now, failed) = nav::shown(&url);
                        if !finished {
                            // "Back" from Ferrow's PDF viewer leads to the PDF itself: it is not shown a second time.
                            app.tabs[i].pdf_passed = pdf::source(&app.tabs[i].url).is_some_and(|u| u == now);
                        }
                        app.tabs[i].url = now;
                        app.tabs[i].failed = failed;
                        // Windows says "finished" for pages that failed too: there `NavEv::Loaded` ends it.
                        https_first::arrived(id, finished && !cfg!(windows));
                        app.icon_leave(i);
                        #[cfg(target_os = "macos")]
                        if let Some(v) = app.tabs[i].view.as_ref().filter(|_| !finished) {
                            nav_mac::page_started(v);
                        }
                        if finished {
                            app.tabs[i].loading &= app.tabs[i].view.as_ref().is_some_and(loading::busy);
                        }
                        if !finished && (!is_internal(&url) || logical_url(&url).starts_with("ferrow://file/")) && std::mem::take(&mut app.tabs[i].themed) {
                            let p = app.proxy.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(Duration::from_millis(300));
                                let _ = p.send_event(Ev::Paper(id));
                            });
                        }
                        app.pw_load(id, finished);
                        #[cfg(all(target_os = "macos", feature = "phone"))]
                        if !finished {
                            app.phone_gone(id, None);
                        }
                        // Mac counts blocked requests per page (Windows resets at NavigationStarting).
                        #[cfg(target_os = "macos")]
                        if !finished {
                            app.tabs[i].blocked.store(0, Ordering::Relaxed);
                            // A load that was given up (a download) may have changed the rules for a site that never came.
                            if let Some(v) = &app.tabs[i].view {
                                mac::follow_tab(v, &url);
                            }
                        }
                        if finished {
                            app.home_reveal(Some(id));
                            downloads::page_loaded(id, &url);
                        }
                        if finished && !is_internal(&url) && blocking::active(&url, app.tabs[i].private) {
                            if let (Some(engine), Some(v)) = (blocking::current(), &app.tabs[i].view) {
                                let js = engine.page_script(&url);
                                if !js.is_empty() {
                                    let _ = v.evaluate_script(&js);
                                }
                            }
                        }
                        if finished {
                            // Windows: `NavEv::Loaded`, only when it did load.
                            if !failed && !cfg!(windows) {
                                app.tab_loaded(i);
                            }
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
                        if i == app.active {
                            app.follow_address();
                        }
                        app.render();
                    }
                }
                Ev::Nav(ev) => {
                    app.on_nav_ev(ev);
                }
                Ev::PopupClosed => {
                    #[cfg(all(target_os = "macos", feature = "phone"))]
                    app.phone_sweep();
                    page_popup::sweep();
                }
                #[cfg(target_os = "macos")]
                Ev::PopupIpc(id, body, uri) => app.on_popup_ipc(id, &body, &uri),
                Ev::Open(url, opener) => {
                    // Links from an incognito tab stay incognito.
                    let private = app.index_of(opener).is_some_and(|i| app.tabs[i].private);
                    // An agent's tab in the background opens its windows in the background too.
                    if app.leased(opener) && app.index_of(opener) != Some(app.active) {
                        let _ = app.open_behind(&url, private);
                    } else {
                        if app.settings_focused() {
                            app.window.set_focus(); // a link in the settings window
                        }
                        app.open_tab(&url, private)
                    }
                }
                Ev::Download(id, url, hint) => {
                    if let Some(i) = app.index_of(id) {
                        let t = &app.tabs[i];
                        downloads::download(t.view.as_ref(), &url, &downloads::referer(id), &hint, t.private);
                        app.render();
                    }
                }
                Ev::Pw(ev) => app.on_pw_ev(ev),
                Ev::Torrent => app.show_torrents(),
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
                            let wid = app.ext_ids().get(&u.id).cloned();
                            let live = wid.as_ref().is_some_and(|w| app.ext_list.as_ref().is_some_and(|l| l.iter().any(|(i, _, _)| i == w)));
                            match wid.filter(|_| live) {
                                // Already in WebView2 (reinstall / update in place): off and on reloads the folder.
                                Some(w) => {
                                    let (p2, name, w2) = (p.clone(), u.name.clone(), w.clone());
                                    win::enable_extension(&app.ui, &w, false, move || {
                                        let _ = p2.send_event(Ev::Ext(ext::ExtEv::Reenable(w2.clone())));
                                        let _ = p2.send_event(Ev::ExtAdded(Ok(format!("{folder}\n{w2}\n{name}"))));
                                    });
                                }
                                None => win::add_extension(&app.ui, &u.dir, move |r| {
                                    let _ = p.send_event(Ev::ExtAdded(r.map(|e| format!("{folder}\n{}\n{}", e.id, e.name))));
                                }),
                            }
                        }
                        #[cfg(not(windows))]
                        {
                            app.ext_installed(&u.id);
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
                            app.render();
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
                    // Then the menu popup and the settings window, last an incognito tab.
                    app.smoke_ui_start();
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
                            None if cfg!(feature = "mas") => "The App Store keeps Ferrow up to date.".into(),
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
                Ev::WebEngine => app.web_engine_checked(),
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
                Ev::Ext(ev) => app.on_ext_ev(ev),
                Ev::Photo(email, bytes) => app.on_photo(&email, &bytes),
                Ev::Slot(ev) => app.on_slot_ev(ev),
                Ev::AskAi(id, text) => app.on_ask_ai(id, &text),
                Ev::Home(ev) => app.on_home_ev(ev),
                Ev::AgentStatus(msg) => {
                    agent::forget_states();
                    app.agent_status = msg;
                    app.render_settings();
                }
                Ev::External(targets, focus_only) => {
                    // The owner opened this profile: from now on only the owner closes it.
                    agent::AUTOMATION.store(false, Ordering::Relaxed);
                    let mut opened = false;
                    for t in &targets {
                        opened |= app.open_target(t);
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
                    app.popup_tick();
                    app.settings_tick();
                    if app.hidden.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
                        app.show_window(); // the toolbar page did not report
                    }
                    app.ui_test_tick();
                    app.sync_tick();
                    app.ext_tick();
                    if app.smoke.is_none() {
                        app.prewarm_panel();
                    }
                    app.agent_tick();
                    app.home_tick();
                    for t in app.tabs.iter_mut().filter(|t| t.loading) {
                        t.loading = t.view.as_ref().is_some_and(loading::busy); // a crashed page reports nothing
                    }
                    app.follow_address();
                    app.save_session();
                    app.save_place();
                    #[cfg(windows)]
                    page_popup::forget_clicks();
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
                    app.smoke_ui_tick();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_page_may_send_a_message() {
        assert!(page_may("ferrow://settings/", "look") && page_may("ferrow://passwords/", "pwPage"));
        assert!(!page_may("ferrow://stats/", "pwPage") && !page_may("ferrow://home/", "look"));
        for (page, msg) in [("https://a.example/", "look"), ("http://ferrow.example.com/", "look"), ("ferrow://error/?u=x", "open"), ("", "look")] {
            assert!(!page_may(page, msg), "{page}");
        }
    }

    #[test]
    fn ferrow_hosts_of_the_web_are_not_ferrows() {
        assert_eq!(logical_url("http://ferrow.settings/#x"), "ferrow://settings/#x");
        assert_eq!(logical_url("http://ferrow.settings.example/"), "http://ferrow.settings.example/");
    }
}
