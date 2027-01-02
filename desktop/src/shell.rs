//! Customizable window shell: places every webview from [`crate::layout::compute`], owns the
//! extra chrome webviews (vertical/bottom tab list, sidebar strip, panel), the toolbar, tab and
//! panel menus, tab lock, the sidebar panels and the look settings.
//!
//! Menus: the chrome webviews never overlap the page (no z-order control in wry), so a menu drawn
//! in a chrome webview could not cover the page. Menus are lists of [`Line`]s shown by
//! `App::show_menu` (`popup.rs`: own popup window, native `muda` menu as the fallback). Menu ids
//! are prefixed (`tab:`, `panel:`) and routed by [`App::on_menu`], which the macOS menu bar uses too.

use serde_json::{Value, json};
use tao::event_loop::EventLoopProxy;
use tao::window::Window;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::http::Request;
use wry::{Rect, WebContext, WebView, WebViewBuilder};

use crate::layout::{self, Edge, Layout, Px};
use crate::look::{self, WebPanel};
use crate::popup::Anchor;
use crate::profiles;
use crate::side_panel::{self, Kind};
use crate::sync_ui::Line;
use crate::{App, Ev, Msg};

/// Chrome webviews besides the toolbar, created and dropped as the layout needs them.
#[derive(Default)]
pub struct Views {
    pub tabs: Option<WebView>,
    pub strip: Option<WebView>,
    /// Ferrow's own panel pages (`side_panel.rs`); stays alive and hidden while closed.
    pub panel: Option<WebView>,
    /// The open web panel.
    pub web_panel: Option<WebView>,
    /// Panel docked without the sidebar strip (sidebar off; not saved).
    pub dock: Option<side_panel::Kind>,
    pub slot: side_panel::Slot,
    /// Search text of the bookmarks/history panel.
    query: String,
    /// Maximized state last sent to the chrome (window buttons show restore or maximize).
    maxed: bool,
    /// Full-screen state last sent to the chrome (macOS: no window buttons in full screen).
    fs: bool,
    /// Title bar mode applied to the macOS window (`mac::unified_titlebar`), None before the first layout.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    unified: Option<bool>,
}

pub fn to_rect(p: Px) -> Rect {
    Rect { position: PhysicalPosition::new(p.x, p.y).into(), size: PhysicalSize::new(p.w.max(1), p.h.max(1)).into() }
}

/// Native backdrop behind the chrome (macOS vibrancy, Windows 11 Mica), installed once with the
/// first chrome webview. False = the chrome draws its own opaque gradient (older systems, the
/// "Translucent window" setting off, `FERROW_GLASS=0`).
fn native_glass(window: &Window) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let ok = look::glass_wanted() && {
            #[cfg(target_os = "macos")]
            {
                crate::mac::vibrancy(window)
            }
            #[cfg(windows)]
            {
                crate::win::mica(window)
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                let _ = window;
                false
            }
        };
        look::set_native_glass(ok);
        ok
    })
}

/// Whether Ferrow's theme is dark right now ("system" follows the window).
pub fn is_dark(window: &Window) -> bool {
    match look::current_theme().as_str() {
        "light" => false,
        "dark" => true,
        _ => window.theme() == tao::window::Theme::Dark,
    }
}

/// First paint colour of a chrome webview without native glass (no white flash).
fn chrome_paint(window: &Window) -> (u8, u8, u8, u8) {
    if is_dark(window) { (0x15, 0x17, 0x1a, 255) } else { (0xe3, 0xe5, 0xe9, 255) }
}

/// Windows: a page webview starts with the theme colour instead of white; tabs get the normal
/// white base after their first web page (`Ev::Paper`). macOS: see `mac::white_base`.
pub fn first_paint(builder: WebViewBuilder<'_>, dark: bool) -> WebViewBuilder<'_> {
    if cfg!(windows) { builder.with_background_color(crate::settings_win::page_color(dark)) } else { builder }
}

/// Background behind Ferrow's panel pages: their `--bg`, so nothing else shows before the first paint.
pub fn panel_paint(window: &Window) -> (u8, u8, u8, u8) {
    if is_dark(window) { (0x10, 0x12, 0x15, 255) } else { (0xf4, 0xf1, 0xec, 255) }
}

thread_local! {
    /// Theme pref ("system", "light", "dark") as last applied to the window.
    static STYLE_THEME: std::cell::RefCell<String> = std::cell::RefCell::new(String::from("system"));
}

/// Makes the system-drawn parts (title bar, native menus, vibrancy material) follow Ferrow's
/// theme, so they never flash the other theme next to the chrome.
pub fn apply_window_theme(window: &Window, theme: &str) {
    let changed = STYLE_THEME.with(|t| {
        let mut t = t.borrow_mut();
        let c = *t != theme;
        *t = theme.to_string();
        c
    });
    if changed {
        window.set_theme(match theme {
            "light" => Some(tao::window::Theme::Light),
            "dark" => Some(tao::window::Theme::Dark),
            _ => None,
        });
    }
}

/// A chrome webview running `ui.html` in `role` ("bar", "tabs" or "strip"); messages go to `Ev::Ui`.
/// With native glass the webview is transparent and the system backdrop shows through.
pub fn chrome_view(window: &Window, ctx: &mut WebContext, proxy: &EventLoopProxy<Ev>, role: &str, bounds: Rect) -> wry::Result<WebView> {
    let p = proxy.clone();
    let native = native_glass(window);
    let builder = crate::profiles::builder(WebViewBuilder::new_with_web_context(ctx));
    let builder = if native { builder.with_transparent(true) } else { builder.with_background_color(chrome_paint(window)) };
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        // Same value on every webview of this data folder (WebView2 requires it).
        builder.with_browser_extensions_enabled(true)
    };
    builder
        .with_bounds(bounds)
        .with_initialization_script(&format!("window.FERROW_ROLE='{role}';window.FERROW_GLASS='{}';", look::glass_mode()))
        .with_html(crate::UI_HTML)
        .with_ipc_handler(move |req: Request<String>| {
            let _ = p.send_event(Ev::Ui(req.body().clone()));
        })
        .build_as_child(window)
        .inspect(|_v| {
            #[cfg(windows)]
            crate::win::accelerators(_v, proxy);
        })
}

/// Resize grip on the page-facing edge of every panel page, web panels included. Pointer capture
/// keeps the drag alive while the pointer is over the page webview.
pub fn grip_script(edge: Edge) -> String {
    let (side, sign) = match edge {
        Edge::Left => ("right", 1),
        Edge::Right => ("left", -1),
    };
    format!(
        r#"(function(){{if(window.top!==window)return;
const mk=()=>{{if(!document.documentElement||document.getElementById('__ferrow_grip'))return;
const g=document.createElement('div');g.id='__ferrow_grip';g.title='Drag to resize';
g.style.cssText='position:fixed!important;top:0!important;bottom:0!important;{side}:0!important;width:6px!important;margin:0!important;padding:0!important;cursor:col-resize!important;z-index:2147483647!important;background:linear-gradient(to {side},transparent 5px,rgba(128,128,128,.28) 5px)!important;';
let x0=null,w0=0,w=0,raf=0;const post=(fin)=>window.ipc.postMessage(JSON.stringify({{t:'panelWidth',k:String(Math.round(w)),on:fin}}));
g.addEventListener('pointerdown',e=>{{x0=e.screenX;w0=w=window.innerWidth;g.setPointerCapture(e.pointerId);e.preventDefault();e.stopPropagation();}});
g.addEventListener('pointermove',e=>{{if(x0===null)return;w=w0+({sign})*(e.screenX-x0);if(!raf)raf=requestAnimationFrame(()=>{{raf=0;if(x0!==null)post(false);}});}});
const end=()=>{{if(x0===null)return;x0=null;post(true);}};
g.addEventListener('pointerup',end);g.addEventListener('lostpointercapture',end);
document.documentElement.appendChild(g);}};
if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',mk);else mk();
setInterval(mk,2000);}})();"#
    )
}

pub const INTERNAL_PANELS: [&str; 4] = ["bookmarks", "history", "notes", "add"];

impl App {
    /// Places every webview; creates or drops the tab list, strip and panel webviews as needed.
    /// Windows with tabs on top draws its own frame (Chrome style): no title bar, the window
    /// buttons sit at the end of the tab row, empty tab-row space drags the window. Left, right and
    /// bottom resize use the system's invisible borders (undecorated shadow); the top edge is a
    /// 4 px strip in `ui.html` that calls `drag_resize_window`.
    pub fn frameless(&self) -> bool {
        cfg!(windows) && self.look.tabs == layout::TabSide::Top
    }

    /// macOS with tabs on top: transparent title bar, the window buttons sit at the start of the tab row.
    pub fn mac_frame(&self) -> bool {
        cfg!(target_os = "macos") && self.look.tabs == layout::TabSide::Top
    }

    /// Resize, maximize, restore or DPI change.
    pub fn window_changed(&mut self) {
        self.relayout();
        let max = self.window.is_maximized();
        let fs = self.window.fullscreen().is_some();
        if (self.frameless() && max != self.views.maxed) || (self.mac_frame() && fs != self.views.fs) {
            self.views.maxed = max;
            self.views.fs = fs;
            self.render();
        }
    }

    pub fn relayout(&mut self) {
        if self.frameless() == self.window.is_decorated() {
            self.window.set_decorations(!self.frameless());
        }
        #[cfg(target_os = "macos")]
        if self.views.unified != Some(self.mac_frame()) {
            self.views.unified = Some(self.mac_frame());
            crate::mac::unified_titlebar(&self.window, self.mac_frame());
        }
        apply_window_theme(&self.window, &self.look.theme);
        self.sync_slot();
        let l = self.layout();
        self.place_all(&l);
    }

    /// Gives every webview its rect from `l`.
    pub fn place_all(&mut self, l: &Layout) {
        if self.place_full() {
            return;
        }
        let _ = self.ui.set_bounds(to_rect(l.chrome));
        if let Some(v) = self.active_view() {
            let _ = v.set_bounds(to_rect(self.front_place(l.page)));
            #[cfg(target_os = "macos")]
            crate::mac::page_backdrop(v);
        }
        self.agent_relayout();
        for (slot, want, role) in [(0, l.tabs_own.then_some(l.tabs), "tabs"), (1, l.strip, "strip")] {
            let view = if slot == 0 { &mut self.views.tabs } else { &mut self.views.strip };
            match want {
                Some(r) => match view {
                    Some(v) => {
                        let _ = v.set_bounds(to_rect(r));
                    }
                    None => match chrome_view(&self.window, &mut self.ctx, &self.proxy, role, to_rect(r)) {
                        Ok(v) => *view = Some(v),
                        Err(e) => eprintln!("{role} webview: {e}"),
                    },
                },
                None => *view = None,
            }
        }
        self.place_panel(l);
    }

    /// Adds the look and the bookmark star to the chrome state.
    pub fn extend_state(&self, state: &mut serde_json::Value) {
        let url = self.tabs.get(self.active).filter(|t| !t.private).map(|t| t.url.as_str()).unwrap_or("");
        state["look"] = self.look.json();
        state["frame"] = self.frameless().into();
        state["macframe"] = (self.mac_frame() && self.window.fullscreen().is_none()).into();
        state["max"] = self.window.is_maximized().into();
        state["bookmarked"] = self.stores.is_bookmarked(url).into();
        state["glass"] = look::glass_mode().into();
        state["side"] = self.side_open().map(Kind::key).into();
        // Window geometry in CSS px: each chrome webview places the shared background gradient at
        // its own offset, so the gradient runs on seamlessly across toolbar, tab list and strip.
        let l = self.layout();
        let sc = self.window.scale_factor().max(0.1);
        let size = self.window.inner_size();
        let pos = |p: Px| serde_json::json!([f64::from(p.x) / sc, f64::from(p.y) / sc]);
        state["geo"] = serde_json::json!({
            "w": f64::from(size.width) / sc, "h": f64::from(size.height) / sc,
            "bar": pos(l.chrome), "tabs": pos(l.tabs), "strip": l.strip.map(pos),
        });
        #[cfg(target_os = "macos")]
        if !crate::mac::account_menu_ready() {
            self.update_account_menu();
        }
    }

    /// macOS menu bar "Account" menu: same lines as the toolbar profile chip.
    pub fn update_account_menu(&self) {
        #[cfg(target_os = "macos")]
        {
            let mut lines = self.sync.menu_lines();
            lines.push(Line::Sep);
            lines.extend(self.profile_lines());
            crate::mac::set_account_menu(lines);
        }
    }

    /// Runs `js` in every chrome webview (toolbar, tab list, strip).
    pub fn send_chrome(&self, js: &str) {
        let _ = self.ui.evaluate_script(js);
        for v in [&self.views.tabs, &self.views.strip].into_iter().flatten() {
            let _ = v.evaluate_script(js);
        }
    }

    /// Chrome messages for the shell; returns false for messages main.rs handles.
    pub fn on_shell_ui(&mut self, m: &Msg) -> bool {
        match m.t.as_str() {
            "tabMenu" => self.tab_menu(m.id),
            "profiles" => self.toggle_side(Kind::Profiles),
            "photo" => self.send_chip_photo(),
            "profileMenu" => self.profile_menu(&m.data),
            "mainMenu" => self.main_menu(&m.data),
            "win" if self.frameless() || self.mac_frame() => match m.k.as_str() {
                "min" => self.window.set_minimized(true),
                "max" => self.window.set_maximized(!self.window.is_maximized()),
                "close" => {
                    let _ = self.proxy.send_event(Ev::Quit);
                }
                "drag" => {
                    let _ = self.window.drag_window();
                }
                "top" if !self.window.is_maximized() => {
                    let _ = self.window.drag_resize_window(tao::window::ResizeDirection::North);
                }
                _ => {}
            },
            "panel" => self.toggle_panel(&m.k),
            "panelMenu" => self.panel_menu(&m.k),
            "bookmark" => self.toggle_bookmark(),
            "suggest" => self.suggest(&m.data, m.on, &m.k),
            "suggestMark" => self.mark_list(m.id),
            "suggestEnd" => self.suggest_end(),
            "icon" => self.send_icon(m.id),
            "moveTab" => {
                if let (Some(from), Ok(to)) = (self.index_of(m.id), m.k.parse::<usize>()) {
                    self.move_tab(from, to);
                }
            }
            _ => return false,
        }
        true
    }

    pub fn toggle_bookmark(&mut self) {
        let web = |t: &crate::Tab| if crate::is_internal(&t.url) { crate::pdf::source(&t.url).filter(|u| u.starts_with("http")) } else { Some(t.url.clone()) };
        if let Some((url, title)) = self.tabs.get(self.active).filter(|t| !t.private && !t.failed).and_then(|t| Some((web(t)?, t.title.clone()))) {
            self.stores.toggle_bookmark(&url, &title);
            self.render();
            self.render_panel();
        }
    }

    /// Bookmarks or history in the sidebar; turns the sidebar on if it is off.
    pub fn open_list(&mut self, k: &str) {
        if self.look.sidebar.is_none() {
            self.set_look("sidebar", "left");
        }
        if self.look.panel != k {
            self.toggle_panel(k);
        }
    }

    /// Messages from the panel webview. Web panels are untrusted: they may only resize the panel.
    pub fn on_panel_ipc(&mut self, body: &str, uri: &str) {
        let Ok(m) = serde_json::from_str::<Msg>(body) else { return };
        match m.t.as_str() {
            "panelWidth" => {
                if let Ok(w) = m.k.parse::<f64>() {
                    self.look.panel_width = w;
                    self.look.sanitize();
                    self.relayout();
                    if m.on {
                        self.look.save(&self.data.join("ui.json"));
                    }
                }
                return;
            }
            _ => {}
        }
        if !crate::is_internal(uri) || self.on_slot_msg(&m, uri) {
            return;
        }
        match m.t.as_str() {
            "panelReady" => {}
            "panelQuery" => self.views.query = m.k.clone(),
            "panelOpen" => {
                if let Some(u) = crate::normalize(&m.url) {
                    if m.on { self.new_tab(&u) } else { self.load_in_active(&u) }
                }
                return;
            }
            "bmRemove" => {
                self.stores.remove_bookmark(&m.url);
                self.render();
            }
            "histRemove" => self.stores.remove_history(&m.url),
            "histClear" => self.stores.clear_history(),
            "noteAdd" => self.stores.add_note(&m.data),
            "noteSave" => self.stores.edit_note(m.id, &m.data),
            "noteDelete" => self.stores.delete_note(m.id),
            "webPanelAdd" | "webPanelRemove" => return self.on_look_msg(&m),
            // Other internal pages in the panel (e.g. ferrow://downloads) use the tab page messages.
            _ => return self.on_tab_ipc(0, body, uri), // 0 = no tab: the panel
        }
        self.render_panel();
    }

    /// One look setting (`look::Prefs::set`), saved and applied.
    fn set_look(&mut self, key: &str, value: &str) {
        if !self.look.set(key, value) {
            return;
        }
        crate::agent::ENABLED.store(self.look.ai_agents, std::sync::atomic::Ordering::Relaxed);
        if self.look.sidebar.is_some() {
            if let Some(kind) = self.views.dock.take() {
                self.look.panel = kind.key().into(); // the docked panel moves next to the strip
            }
        } else {
            self.look.panel.clear();
        }
        self.apply_look();
    }

    /// Look and web panel changes from the settings page or the panel.
    pub fn on_look_msg(&mut self, m: &Msg) {
        match m.t.as_str() {
            "look" => return self.set_look(&m.k, &m.data),
            "webPanelAdd" => {
                let Some(url) = crate::normalize(&m.url).filter(|u| u.starts_with("http://") || u.starts_with("https://")) else { return };
                let id = self.look.web_panels.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                self.look.web_panels.push(WebPanel { id, url, title: m.data.trim().to_string() });
                if self.look.sidebar.is_none() {
                    self.look.sidebar = Some(Edge::Left);
                }
                self.look.panel = format!("web:{id}");
            }
            "webPanelRemove" => self.remove_web_panel(m.id),
            _ => return,
        }
        self.apply_look();
    }

    fn remove_web_panel(&mut self, id: u32) {
        self.look.web_panels.retain(|p| p.id != id);
        if self.look.panel == format!("web:{id}") {
            self.look.panel.clear();
        }
    }

    /// Saves the look and applies it everywhere: layout, chrome, open internal pages, panel.
    pub fn apply_look(&mut self) {
        self.look.save(&self.data.join("ui.json"));
        look::set_current(&self.look);
        let js = look::apply_script();
        for t in &self.tabs {
            if let (Some(v), true) = (&t.view, t.failed || crate::is_internal(&t.url)) {
                let _ = v.evaluate_script(&js);
            }
        }
        for v in self.tabs.iter().filter_map(|t| t.view.as_ref()) {
            self.apply_dev_tools(v);
        }
        self.relayout();
        self.settings_look(&js);
        self.restyle_panel();
        self.render();
        self.render_settings();
        self.render_panel();
    }

    /// The "Developer tools" setting on a tab's webview.
    pub fn apply_dev_tools(&self, v: &WebView) {
        #[cfg(target_os = "macos")]
        crate::mac::dev_tools(v, self.look.dev_tools);
        #[cfg(windows)]
        crate::win::dev_tools(v, self.look.dev_tools);
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = v;
    }

    fn toggle_panel(&mut self, k: &str) {
        if k == "settings" {
            return self.open_settings();
        }
        self.look.panel = if self.look.panel == k { String::new() } else { k.to_string() };
        if self.look.sidebar.is_none() {
            self.look.panel.clear();
        }
        if self.look.panel.is_empty() {
            self.refocus_page();
        }
        self.views.query.clear();
        self.look.save(&self.data.join("ui.json"));
        self.relayout();
        self.render();
    }

    /// Sends fresh data to an open bookmarks, history, notes or web panel manager page.
    pub fn render_panel(&self) {
        let Some(v) = &self.views.panel else { return };
        let kind = self.look.panel.as_str();
        if !INTERNAL_PANELS.contains(&kind) || self.slot_url() != format!("ferrow://panel/{kind}") {
            return;
        }
        let mut s = self.stores.panel_state(kind, &self.views.query);
        if kind == "history" {
            s["remote"] = self.sync_remote_json();
        }
        s["webPanels"] = serde_json::to_value(&self.look.web_panels).unwrap_or_default();
        let _ = v.evaluate_script(&format!("window.F&&F.state({s})"));
    }

    /// Records a finished page load in the history (never for incognito or internal pages).
    pub fn record_visit(&mut self, idx: usize) {
        let Some(t) = self.tabs.get(idx) else { return };
        if t.private || crate::is_internal(&t.url) || self.sync_private_tab(t.id) {
            return;
        }
        let (url, title) = (t.url.clone(), t.title.clone());
        self.stores.visit(&url, &title);
        if self.look.panel == "history" {
            self.render_panel();
        }
    }

    /// A tab's title changed: keep history and bookmarks titles current.
    pub fn record_title(&mut self, idx: usize) {
        if let Some(t) = self.tabs.get(idx).filter(|t| !t.private && !crate::is_internal(&t.url) && !self.sync_private_tab(t.id)) {
            let (url, title) = (t.url.clone(), t.title.clone());
            self.stores.title(&url, &title);
        }
    }

    pub fn set_locked(&mut self, id: u32, locked: bool) {
        if let Some(i) = self.index_of(id) {
            self.tabs[i].locked = locked;
            self.save_session();
            self.render();
        }
    }

    /// Closes every tab except `id` and locked tabs.
    pub fn close_others(&mut self, id: u32) {
        let gone: Vec<usize> = (0..self.tabs.len()).filter(|i| self.tabs[*i].id != id && !self.tabs[*i].locked).collect();
        if self.index_of(id).is_none() || !self.pdf_leave(&gone) {
            return;
        }
        for t in self.tabs.iter().filter(|t| t.id != id) {
            if let Some(v) = &t.view {
                let _ = v.set_visible(false);
            }
        }
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if t.id != id && !t.locked && !t.private && !self.sync_private_tab(t.id) {
                self.home.remember_closed(&t.url, &t.title);
            }
        }
        self.tabs.retain(|t| t.id == id || t.locked);
        self.active = usize::MAX;
        let i = self.index_of(id).unwrap_or(0);
        self.switch_to(i);
    }

    /// Puts a tab in another place of the strip; the shown tab stays the shown one.
    fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let shown = self.tabs.get(self.active).map(|t| t.id);
        let t = self.tabs.remove(from);
        self.tabs.insert(to, t);
        self.active = shown.and_then(|id| self.index_of(id)).unwrap_or(0);
        self.render();
    }

    /// The same page in a new tab next to it.
    fn duplicate_tab(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let (url, title, private) = (self.tabs[i].url.clone(), self.tabs[i].title.clone(), self.tabs[i].private);
        let mut t = crate::Tab::new(self.next_id, &url, private);
        t.title = title;
        self.next_id += 1;
        self.tabs.insert(i + 1, t);
        if self.active > i {
            self.active += 1;
        }
        self.switch_to(i + 1);
    }

    /// Closes the tabs after this one, except locked ones.
    fn close_after(&mut self, id: u32) {
        let Some(at) = self.index_of(id) else { return };
        let gone: Vec<usize> = (at + 1..self.tabs.len()).filter(|i| !self.tabs[*i].locked).collect();
        if !self.pdf_leave(&gone) {
            return;
        }
        for i in at + 1..self.tabs.len() {
            let t = &self.tabs[i];
            if !t.locked && !t.private && !self.sync_private_tab(t.id) {
                let (url, title) = (t.url.clone(), t.title.clone());
                self.home.remember_closed(&url, &title);
            }
        }
        let shown = self.tabs.get(self.active).map(|t| t.id);
        let mut i = 0;
        self.tabs.retain(|t| {
            i += 1;
            i <= at + 1 || t.locked
        });
        match shown.and_then(|id| self.index_of(id)) {
            Some(i) => {
                self.active = i;
                self.render();
            }
            None => {
                self.active = usize::MAX;
                self.switch_to(at);
            }
        }
    }

    fn tab_menu(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let locked = self.tabs[i].locked;
        let others = self.tabs.iter().any(|t| t.id != id && !t.locked);
        let after = self.tabs[i + 1..].iter().any(|t| !t.locked);
        let lines = vec![
            Line::Item(format!("tab:copy:{id}"), "Duplicate tab".into(), true),
            Line::Item(format!("tab:{}:{id}", if locked { "unlock" } else { "lock" }), if locked { "Unlock tab" } else { "Lock tab" }.into(), true),
            Line::Sep,
            Line::Item(format!("tab:close:{id}"), "Close tab".into(), !locked),
            Line::Item(format!("tab:others:{id}"), "Close other tabs".into(), others),
            Line::Item(format!("tab:after:{id}"), if self.look.tabs.vertical() { "Close tabs below" } else { "Close tabs to the right" }.into(), after),
        ];
        self.show_menu("tab", Anchor::cursor(), lines, Value::Null);
    }

    /// Right click on the sidebar strip; `k` = the web panel under the cursor, or empty.
    fn panel_menu(&mut self, k: &str) {
        let mut lines = Vec::new();
        if let Some(id) = k.strip_prefix("web:").and_then(|s| s.parse::<u32>().ok()) {
            lines.push(Line::Item(format!("panel:open:{id}"), "Open in new tab".into(), true));
            lines.push(Line::Item(format!("panel:reload:{id}"), "Reload panel".into(), self.look.panel == k));
            lines.push(Line::Item(format!("panel:remove:{id}"), "Remove panel".into(), true));
            lines.push(Line::Sep);
        }
        let to = if self.look.sidebar == Some(Edge::Right) { "left" } else { "right" };
        lines.push(Line::Item(format!("side:{to}"), format!("Move sidebar to the {to}"), true));
        lines.push(Line::Item("side:off".into(), "Hide sidebar".into(), true));
        self.show_menu("panel", Anchor::cursor(), lines, Value::Null);
    }

    /// Native popup built from [`Line`]s (when the own popup cannot be used).
    pub fn popup_lines(&mut self, lines: &[Line]) {
        let menu = muda::Menu::new();
        append_lines(&mut |i| {
            let _ = menu.append(i);
        }, lines);
        self.popup(&menu);
    }

    /// The toolbar menu button (⋯): new tabs, the Google account and sync, panels, settings.
    fn main_menu(&mut self, rect: &str) {
        self.refresh_profiles();
        let item = |id: &str, text: &str| Line::Item(format!("main:{id}"), text.into(), true);
        let mut lines = vec![item("new", "New tab"), item("incognito", "New incognito tab"), Line::Sep];
        lines.extend(self.sync.menu_lines());
        if profiles::supported() {
            lines.push(Line::Sub("Profiles".into(), self.profile_lines()));
        }
        lines.push(Line::Sep);
        lines.push(item("panel:bookmarks", "Bookmarks"));
        lines.push(item("panel:history", "History"));
        lines.push(item("panel:notes", "Notes"));
        lines.push(item("downloads", "Downloads"));
        lines.push(item("passwords", "Passwords"));
        lines.push(item("import", "Import bookmarks and passwords…"));
        if cfg!(windows) {
            lines.push(item("extensions", "Extensions"));
        }
        lines.push(item("stats", "Blocking statistics"));
        lines.push(self.ask_ai_line());
        lines.push(Line::Sep);
        lines.push(item("settings", "Settings"));
        self.show_menu("main", self.button_anchor(rect), lines, self.profile_meta());
    }

    fn on_main_menu(&mut self, rest: &str) {
        match rest {
            "new" => self.new_tab(crate::HOME),
            "incognito" => self.open_tab(crate::HOME, true),
            "downloads" => self.open_page(crate::DOWNLOADS),
            "extensions" => self.open_page(crate::EXTENSIONS),
            "stats" => self.open_page(crate::STATS),
            "askai" => self.ask_ai(),
            "passwords" => self.open_page(crate::pw_ui::PASSWORDS),
            "import" => self.open_page(crate::pw_ui::IMPORT),
            "settings" => self.open_settings(),
            r => {
                if let Some(k) = r.strip_prefix("panel:") {
                    self.open_list(k);
                }
            }
        }
    }

    /// Shows a native popup menu at the cursor (modal on both platforms), then handles the pick.
    pub fn popup(&mut self, menu: &muda::Menu) {
        #[cfg(any(windows, target_os = "macos"))]
        use muda::ContextMenu as _;
        // SAFETY: the window handle belongs to the live tao window on the UI thread.
        #[cfg(windows)]
        unsafe {
            use tao::platform::windows::WindowExtWindows;
            menu.show_context_menu_for_hwnd(self.window.hwnd(), None);
        }
        #[cfg(target_os = "macos")]
        unsafe {
            use tao::platform::macos::WindowExtMacOS;
            menu.show_context_menu_for_nsview(self.window.ns_view() as *const _, None);
        }
        while let Ok(e) = muda::MenuEvent::receiver().try_recv() {
            self.on_menu(e.id.as_ref());
        }
    }

    /// Handles a menu pick with a `tab:`, `panel:`, `side:`, `profile:`, `pw:`, `sync:`, `shield:` or `main:` id;
    /// returns false for other ids.
    pub fn on_menu(&mut self, id: &str) -> bool {
        if let Some(rest) = id.strip_prefix("profile:") {
            self.on_profile_menu(rest);
            return true;
        }
        if let Some(rest) = id.strip_prefix("pw:") {
            self.on_pw_menu(rest);
            return true;
        }
        if let Some(rest) = id.strip_prefix("sync:") {
            self.on_sync_menu(rest);
            return true;
        }
        if let Some(rest) = id.strip_prefix("main:") {
            self.on_main_menu(rest);
            return true;
        }
        if let Some(rest) = id.strip_prefix("shield:") {
            self.on_shield_menu(rest);
            return true;
        }
        if let Some(rest) = id.strip_prefix("ext:") {
            self.on_ext_menu(rest);
            return true;
        }
        if let Some(side) = id.strip_prefix("side:") {
            self.set_look("sidebar", side);
            return true;
        }
        let mut it = id.splitn(3, ':');
        let (scope, action, n) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().and_then(|n| n.parse::<u32>().ok()));
        let Some(n) = n else { return false };
        match (scope, action) {
            ("tab", "lock") => self.set_locked(n, true),
            ("tab", "unlock") => self.set_locked(n, false),
            ("tab", "close") => {
                if let Some(i) = self.index_of(n) {
                    self.close_tab(i)
                }
            }
            ("tab", "others") => self.close_others(n),
            ("tab", "copy") => self.duplicate_tab(n),
            ("tab", "after") => self.close_after(n),
            ("panel", "open") => {
                if let Some(p) = self.look.web_panels.iter().find(|p| p.id == n) {
                    let u = p.url.clone();
                    self.new_tab(&u);
                }
            }
            ("panel", "reload") => {
                if let Some(v) = &self.views.web_panel {
                    let _ = v.evaluate_script("location.reload()");
                }
            }
            ("panel", "remove") => {
                self.remove_web_panel(n);
                self.apply_look();
            }
            _ => return false,
        }
        true
    }
}

// ---------------------------------------------------------------- profiles (`profiles.rs`)

impl App {
    /// Re-reads this profile's name/colour and whether other profiles exist.
    pub fn refresh_profiles(&mut self) {
        self.profile_read = std::time::Instant::now();
        let reg = profiles::Registry::load(&profiles::current_base());
        self.profile_others = reg.has_others();
        if let Some(p) = reg.get(profiles::current_id()) {
            self.profile = p.clone();
        }
        // Other profiles may have signed in or out.
        self.update_account_menu();
    }

    /// Toolbar profile/account button: shown when other profiles exist or sync is available
    /// (signed out it is the way to "Sign in to sync").
    pub fn profile_chip(&self) -> serde_json::Value {
        let profiles = self.profile_others && profiles::supported();
        if !profiles && self.sync.api.is_none() {
            return serde_json::json!({"show": false});
        }
        let p = &self.profile;
        let email = self.sync.email();
        // One profile only: the chip is the account (its first letter, or a person icon).
        let name = if profiles { p.name.as_str() } else { email };
        let initial: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let state = if self.sync.api.is_none() || (email.is_empty() && !self.sync.state.relink) {
            "off"
        } else if self.sync.state.relink || !self.sync.state.error.is_empty() {
            "error"
        } else {
            "on"
        };
        let title = match (profiles, email.is_empty()) {
            (true, false) => format!("Profile: {} · {email}", p.name),
            (true, true) => format!("Profile: {}. Click to sign in to sync or switch profiles.", p.name),
            (false, false) => format!("Signed in as {email}"),
            (false, true) => "Sign in to sync".into(),
        };
        serde_json::json!({"show": true, "name": p.name, "initial": initial, "color": p.color, "onColor": look::on_accent(&p.color), "sync": state, "title": title,
            "photo": if email.is_empty() { 0 } else { self.photo }})
    }

    /// Profiles section of the settings page.
    pub fn profiles_state(&self) -> serde_json::Value {
        let base = profiles::current_base();
        let reg = profiles::Registry::load(&base);
        let list: Vec<_> = reg
            .profiles
            .iter()
            .map(|p| {
                let current = p.id == profiles::current_id();
                let email = if current { self.sync.email().to_string() } else { crate::sync::State::load(&profiles::dir(&base, &p.id)).email };
                serde_json::json!({
                    "id": p.id, "name": p.name, "color": p.color, "default": p.id == profiles::DEFAULT_ID,
                    "current": current, "running": current || crate::agent::running(&profiles::dir(&base, &p.id)),
                    "email": email,
                })
            })
            .collect();
        serde_json::json!({
            "supported": profiles::supported(), "note": if profiles::supported() { "" } else { profiles::UNSUPPORTED_NOTE },
            "current": profiles::current_id(), "list": list, "status": self.profile_status, "sync": self.sync.api.is_some(),
        })
    }

    fn profile_status(&mut self, s: String) {
        self.profile_status = s;
        self.refresh_profiles();
        self.render();
        self.render_settings();
    }

    /// Settings page profile actions: `k` = action, `ext` = profile id, `data` = name, colour or
    /// the comma-separated kinds to copy, `url` = colour of a new profile.
    pub fn on_profile_msg(&mut self, m: &Msg) {
        if !profiles::supported() {
            return self.profile_status(profiles::UNSUPPORTED_NOTE.into());
        }
        let base = profiles::current_base();
        let mut reg = profiles::Registry::load(&base);
        let id = m.ext.as_str();
        let saved = |reg: &profiles::Registry, ok: String| match reg.save(&base) {
            Ok(()) => ok,
            Err(e) => format!("Could not save the profile list: {e}"),
        };
        let msg = match m.k.as_str() {
            "add" => match reg.add(&m.data, &m.url) {
                Some(p) => {
                    // `on`: "Link a Google account" was ticked, the new window starts the sign-in.
                    let link = m.on && self.sync.api.is_some();
                    let s = saved(&reg, if link { format!("Added {}. Sign in with Google in its window.", p.name) } else { format!("Added {}. It opens in its own window.", p.name) });
                    if let Err(e) = if link { profiles::open_signin(&p.id) } else { profiles::open(&p.id) } {
                        format!("Added {}. {e}", p.name)
                    } else {
                        s
                    }
                }
                None => "Type a name for the new profile.".into(),
            },
            "open" => match profiles::open(id) {
                Ok(()) => String::new(),
                Err(e) => e,
            },
            // "Link Google account" on a profile row: this window signs in itself, another
            // profile is opened (or brought to the front) and starts its own sign-in.
            "signin" if id == profiles::current_id() => {
                self.sync_action("signin", "", false);
                String::new()
            }
            "signin" => match profiles::open_signin(id) {
                Ok(()) => String::new(),
                Err(e) => e,
            },
            "rename" => {
                if reg.rename(id, &m.data) {
                    saved(&reg, String::new())
                } else {
                    "Type a name.".into()
                }
            }
            "color" => {
                if reg.set_color(id, &m.data) {
                    saved(&reg, String::new())
                } else {
                    String::new()
                }
            }
            "delete" => self.delete_profile(&mut reg, id),
            "copy" => self.copy_profile_data(&reg, id, profiles::Kinds::parse(&m.data)),
            _ => return,
        };
        self.profile_status(msg);
    }

    fn delete_profile(&mut self, reg: &mut profiles::Registry, id: &str) -> String {
        let base = profiles::current_base();
        let Some(p) = reg.get(id).cloned() else { return "That profile no longer exists.".into() };
        if p.id == profiles::DEFAULT_ID {
            return "The default profile cannot be deleted.".into();
        }
        if p.id == profiles::current_id() {
            return "This profile is open in this window. Delete it from another profile.".into();
        }
        let dir = profiles::dir(&base, &p.id);
        if crate::agent::running(&dir) {
            return format!("{} is open. Close its window first.", p.name);
        }
        // Folder first: if it cannot be removed (files in use) the profile stays in the list, so a
        // new profile never adopts the old data.
        let trashed = match profiles::trash(&dir) {
            Ok(t) => t,
            Err(e) => return format!("Could not remove {}: {e}. Try again after closing apps that use its files.", p.name),
        };
        reg.remove(&p.id);
        if let Err(e) = reg.save(&base) {
            return format!("Could not save the profile list: {e}");
        }
        // macOS keeps the profile's cookies and site data in its WKWebsiteDataStore, outside the folder.
        #[cfg(target_os = "macos")]
        if let Some(store) = profiles::store_id(&base, &p) {
            use wry::WebViewExtDarwin;
            let name = p.name.clone();
            <WebView as WebViewExtDarwin>::remove_data_store(&store, move |r| {
                if let Err(e) = r {
                    eprintln!("profile {name}: website data not removed: {e}");
                }
            });
        }
        if trashed {
            format!("Deleted {}. Its folder is in the {}.", p.name, if cfg!(windows) { "Recycle Bin" } else { "Trash" })
        } else {
            format!("Deleted {}.", p.name)
        }
    }

    /// Merges another profile's bookmarks, history, notes, look and web panels into this one.
    fn copy_profile_data(&mut self, reg: &profiles::Registry, id: &str, kinds: profiles::Kinds) -> String {
        let Some(src) = reg.get(id) else { return "Pick a profile to copy from.".into() };
        if src.id == profiles::current_id() {
            return "Pick another profile to copy from.".into();
        }
        if !kinds.any() {
            return "Pick what to copy.".into();
        }
        let dir = profiles::dir(&profiles::current_base(), &src.id);
        let mut done = Vec::new();
        if kinds.bookmarks {
            let n = profiles::merge_entries(&mut self.stores.bookmarks, profiles::read_json(&dir.join("bookmarks.json")), false, usize::MAX);
            done.push(format!("{n} bookmarks"));
        }
        if kinds.history {
            let n = profiles::merge_entries(&mut self.stores.history, profiles::read_json(&dir.join("history.json")), true, crate::sidebar::HISTORY_MAX);
            done.push(format!("{n} history entries"));
        }
        if kinds.notes {
            let n = profiles::merge_notes(&mut self.stores.notes, profiles::read_json(&dir.join("notes.json")));
            done.push(format!("{n} notes"));
        }
        self.stores.save_all();
        let src_look = look::Prefs::load(&dir.join("ui.json"));
        if kinds.look {
            profiles::copy_look(&mut self.look, &src_look);
            done.push("the look".into());
        }
        if kinds.panels {
            let n = profiles::merge_panels(&mut self.look.web_panels, src_look.web_panels.clone());
            done.push(format!("{n} web panels"));
        }
        if kinds.look || kinds.panels {
            self.apply_look();
        }
        self.render_panel();
        format!("Copied {} from {}.", done.join(", "), src.name)
    }

    /// Toolbar profile chip: this profile's Google account and sync, then the profiles.
    fn profile_menu(&mut self, rect: &str) {
        self.refresh_profiles();
        let mut lines = self.sync.menu_lines();
        lines.push(Line::Sep);
        lines.extend(self.profile_lines());
        self.show_menu("profiles", self.button_anchor(rect), lines, self.profile_meta());
    }

    /// Colour dot and letter of every profile for its menu rows (see `menu.html`).
    fn profile_meta(&self) -> Value {
        let mut meta = serde_json::Map::new();
        for p in profiles::Registry::load(&profiles::current_base()).profiles {
            let color = if look::parse_hex(&p.color).is_some() { p.color.as_str() } else { look::DEFAULT_ACCENT };
            let letter = p.name.chars().next().unwrap_or('?').to_uppercase().to_string();
            let dot = json!({"color": color, "onColor": look::on_accent(color), "letter": letter});
            meta.insert(format!("profile:open:{}", p.id), dot.clone());
            meta.insert(format!("profile:signin:{}", p.id), dot);
        }
        meta.into()
    }

    /// Profiles with their linked Google account, "Link a Google account" per other profile
    /// (opens it and starts its sign-in: one profile = one account), add and manage.
    pub fn profile_lines(&self) -> Vec<Line> {
        let base = profiles::current_base();
        let reg = profiles::Registry::load(&base);
        let ok = profiles::supported();
        let email_of = |p: &profiles::Profile| {
            if p.id == profiles::current_id() {
                self.sync.email().to_string()
            } else {
                crate::sync::State::load(&profiles::dir(&base, &p.id)).email
            }
        };
        let mut lines = Vec::new();
        let mut link = Vec::new();
        for p in &reg.profiles {
            let current = p.id == profiles::current_id();
            let email = email_of(p);
            let label = if email.is_empty() { format!("{} · not signed in", p.name) } else { format!("{} · {email}", p.name) };
            lines.push(Line::Check(format!("profile:open:{}", p.id), label, current, ok));
            if !current && ok && self.sync.api.is_some() {
                let text = if email.is_empty() { format!("{}…", p.name) } else { format!("{} (now {email})…", p.name) };
                link.push(Line::Item(format!("profile:signin:{}", p.id), text, true));
            }
        }
        lines.push(Line::Sep);
        if !link.is_empty() {
            lines.push(Line::Sub("Link a Google account to".into(), link));
        }
        lines.push(Line::Item("profile:add".into(), "Add profile…".into(), ok));
        lines.push(Line::Item("profile:manage".into(), "Manage profiles…".into(), true));
        lines
    }

    /// `profile:open:<id>`, `profile:signin:<id>`, `profile:add`, `profile:manage`.
    fn on_profile_menu(&mut self, rest: &str) {
        match rest {
            "add" => self.open_settings_at("profiles-add"),
            "manage" => self.open_settings_at("profiles"),
            r => {
                if let Some(id) = r.strip_prefix("signin:") {
                    let res = if id == profiles::current_id() {
                        self.sync_action("signin", "", false);
                        Ok(())
                    } else {
                        profiles::open_signin(id)
                    };
                    if let Err(e) = res {
                        self.profile_status = e;
                        self.open_settings_at("profiles");
                        self.render_settings();
                    }
                    return;
                }
                let Some(id) = r.strip_prefix("open:") else { return };
                if id == profiles::current_id() {
                    return;
                }
                if let Err(e) = profiles::open(id) {
                    self.profile_status = e;
                    self.open_settings_at("profiles");
                    self.render_settings();
                }
            }
        }
    }
}

/// Adds [`Line`]s to a muda menu or submenu through `add`.
pub fn append_lines(add: &mut dyn FnMut(&dyn muda::IsMenuItem), lines: &[Line]) {
    for l in lines {
        match l {
            Line::Item(id, text, on) => add(&muda::MenuItem::with_id(id.as_str(), text, *on, None)),
            Line::Check(id, text, checked, on) => add(&muda::CheckMenuItem::with_id(id.as_str(), text, *on, *checked, None)),
            Line::Sep => add(&muda::PredefinedMenuItem::separator()),
            Line::Sub(text, inner) => {
                let sub = muda::Submenu::new(text, true);
                append_lines(&mut |i| {
                    let _ = sub.append(i);
                }, inner);
                add(&sub);
            }
        }
    }
}
