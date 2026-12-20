//! Customizable window shell: places every webview from [`crate::layout::compute`], owns the
//! extra chrome webviews (vertical/bottom tab list, sidebar strip, panel), the native tab and
//! panel context menus, tab lock, the sidebar panels and the look settings.
//!
//! Menus: the chrome webviews never overlap the page (no z-order control in wry), so a menu drawn
//! in HTML could not cover the page. Tab and panel menus are native popup menus (`muda`), which
//! the OS draws above every webview. Menu ids are prefixed (`tab:`, `panel:`) and routed by
//! [`App::on_menu`], so other native menus (e.g. a macOS menu bar) can share muda's event channel.

#[cfg(windows)]
use std::sync::atomic::AtomicU32;
#[cfg(windows)]
use std::sync::{Arc, Mutex};

use tao::event_loop::EventLoopProxy;
use tao::window::Window;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::http::Request;
use wry::{NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder};

use crate::layout::{self, Edge, Layout, Px};
use crate::look::{self, WebPanel};
use crate::profiles;
use crate::{App, Ev, Msg};

/// Chrome webviews besides the toolbar, created and dropped as the layout needs them.
#[derive(Default)]
pub struct Views {
    pub tabs: Option<WebView>,
    pub strip: Option<WebView>,
    pub panel: Option<WebView>,
    pub panel_url: String,
    /// Downloads panel docked without the sidebar strip (sidebar off; not saved).
    pub dl_dock: bool,
    panel_edge: Option<Edge>,
    /// Search text of the bookmarks/history panel.
    query: String,
    /// Maximized state last sent to the chrome (window buttons show restore or maximize).
    maxed: bool,
}

pub fn to_rect(p: Px) -> Rect {
    Rect { position: PhysicalPosition::new(p.x, p.y).into(), size: PhysicalSize::new(p.w.max(1), p.h.max(1)).into() }
}

/// A chrome webview running `ui.html` in `role` ("bar", "tabs" or "strip"); messages go to `Ev::Ui`.
pub fn chrome_view(window: &Window, ctx: &mut WebContext, proxy: &EventLoopProxy<Ev>, role: &str, bounds: Rect) -> wry::Result<WebView> {
    let p = proxy.clone();
    let builder = crate::profiles::builder(WebViewBuilder::new_with_web_context(ctx));
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        // Same value on every webview of this data folder (WebView2 requires it).
        builder.with_browser_extensions_enabled(true)
    };
    builder
        .with_bounds(bounds)
        .with_initialization_script(&format!("window.FERROW_ROLE='{role}';"))
        .with_html(crate::UI_HTML)
        .with_ipc_handler(move |req: Request<String>| {
            let _ = p.send_event(Ev::Ui(req.body().clone()));
        })
        .build_as_child(window)
}

/// Resize grip on the page-facing edge of every panel page, web panels included. Pointer capture
/// keeps the drag alive while the pointer is over the page webview.
fn grip_script(edge: Edge) -> String {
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

const INTERNAL_PANELS: [&str; 4] = ["bookmarks", "history", "notes", "add"];

impl App {
    pub fn layout(&self) -> Layout {
        let s = self.window.inner_size();
        let l = &self.look;
        layout::compute(&layout::Input {
            width: s.width,
            height: s.height,
            scale: self.window.scale_factor(),
            tabs: l.tabs,
            sidebar: l.sidebar,
            panel: (self.panel_edge().is_some() && self.panel_url().is_some()).then_some(l.panel_width),
            dock: self.panel_edge().filter(|_| l.sidebar.is_none()),
            tab_width: l.tab_width,
        })
    }

    /// URL of the open panel, `None` when no panel is open.
    fn panel_url(&self) -> Option<String> {
        let k = self.look.panel.as_str();
        if k.is_empty() && self.panel_edge().is_some() && self.look.sidebar.is_none() {
            return Some(crate::dl_panel::PANEL_URL.into());
        }
        if INTERNAL_PANELS.contains(&k) {
            return Some(format!("ferrow://panel/{k}"));
        }
        if k == "downloads" {
            return Some(crate::dl_panel::PANEL_URL.into());
        }
        let id: u32 = k.strip_prefix("web:")?.parse().ok()?;
        self.look.web_panels.iter().find(|p| p.id == id).map(|p| p.url.clone())
    }

    /// Places every webview; creates or drops the tab list, strip and panel webviews as needed.
    /// Windows with tabs on top draws its own frame (Chrome style): no title bar, the window
    /// buttons sit at the end of the tab row, empty tab-row space drags the window. Left, right and
    /// bottom resize use the system's invisible borders (undecorated shadow); the top edge is a
    /// 4 px strip in `ui.html` that calls `drag_resize_window`.
    pub fn frameless(&self) -> bool {
        cfg!(windows) && self.look.tabs == layout::TabSide::Top
    }

    /// Resize, maximize, restore or DPI change.
    pub fn window_changed(&mut self) {
        self.relayout();
        let max = self.window.is_maximized();
        if self.frameless() && max != self.views.maxed {
            self.views.maxed = max;
            self.render();
        }
    }

    pub fn relayout(&mut self) {
        if self.frameless() == self.window.is_decorated() {
            self.window.set_decorations(!self.frameless());
        }
        let l = self.layout();
        let _ = self.ui.set_bounds(to_rect(l.chrome));
        if let Some(v) = self.active_view() {
            let _ = v.set_bounds(to_rect(l.page));
        }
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
        match (l.panel, self.panel_url(), self.panel_edge()) {
            (Some(r), Some(url), Some(edge)) => {
                if self.views.panel_edge != Some(edge) {
                    self.views.panel = None; // the grip side is baked into the init script
                }
                match &self.views.panel {
                    Some(v) => {
                        let _ = v.set_bounds(to_rect(r));
                        if self.views.panel_url != url {
                            self.views.panel_url = url.clone();
                            let _ = v.load_url(&crate::load_target(&url));
                        }
                    }
                    None => match self.build_panel(&url, edge, to_rect(r)) {
                        Ok(v) => {
                            self.views.panel = Some(v);
                            self.views.panel_url = url;
                            self.views.panel_edge = Some(edge);
                        }
                        Err(e) => eprintln!("panel webview: {e}"),
                    },
                }
            }
            _ => {
                self.views.panel = None;
                self.views.panel_url.clear();
            }
        }
    }

    fn build_panel(&mut self, url: &str, edge: Edge, bounds: Rect) -> wry::Result<WebView> {
        let (p1, p2) = (self.proxy.clone(), self.proxy.clone());
        // Web panels hold logins too: the profile's own data store.
        let builder = crate::profiles::builder(WebViewBuilder::new_with_web_context(&mut self.ctx));
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            builder.with_browser_extensions_enabled(true)
        };
        let view = builder
            .with_bounds(bounds)
            .with_custom_protocol("ferrow".into(), crate::serve)
            .with_initialization_script(crate::KEYS_JS)
            .with_initialization_script(&grip_script(edge))
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p1.send_event(Ev::Panel(req.body().clone(), req.uri().to_string()));
            })
            .with_new_window_req_handler(move |url, _| {
                let _ = p2.send_event(Ev::Open(url, 0));
                NewWindowResponse::Deny
            })
            .build_as_child(&self.window)?;
        #[cfg(windows)]
        let _ = crate::win::attach(&view, Arc::new(Mutex::new(String::new())), Arc::new(AtomicU32::new(0)), false);
        view.load_url(&crate::load_target(url))?;
        Ok(view)
    }

    /// Adds the look and the bookmark star to the chrome state.
    pub fn extend_state(&self, state: &mut serde_json::Value) {
        let url = self.tabs.get(self.active).filter(|t| !t.private).map(|t| t.url.as_str()).unwrap_or("");
        state["look"] = self.look.json();
        state["frame"] = self.frameless().into();
        state["max"] = self.window.is_maximized().into();
        state["bookmarked"] = self.stores.is_bookmarked(url).into();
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
            "profileMenu" => self.profile_menu(),
            "win" if self.frameless() => match m.k.as_str() {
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
            "bookmark" => {
                if let Some(t) = self.tabs.get(self.active).filter(|t| !t.private && !crate::is_internal(&t.url)) {
                    let (url, title) = (t.url.clone(), t.title.clone());
                    self.stores.toggle_bookmark(&url, &title);
                    self.render();
                    self.render_panel();
                }
            }
            _ => return false,
        }
        true
    }

    /// Messages from the panel webview. Web panels are untrusted: they may only resize the panel
    /// and forward shortcuts.
    pub fn on_panel_ipc(&mut self, body: &str, uri: &str) {
        let Ok(m) = serde_json::from_str::<Msg>(body) else { return };
        match m.t.as_str() {
            "key" => return self.key(&m.k),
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
        if !crate::is_internal(uri) {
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

    /// Look and web panel changes from the settings page or the panel.
    pub fn on_look_msg(&mut self, m: &Msg) {
        match m.t.as_str() {
            "look" => {
                if !self.look.set(&m.k, &m.data) {
                    return;
                }
                crate::agent::ENABLED.store(self.look.ai_agents, std::sync::atomic::Ordering::Relaxed);
                if self.look.sidebar.is_some() && std::mem::take(&mut self.views.dl_dock) {
                    self.look.panel = "downloads".into(); // the docked panel moves next to the strip
                }
                if self.look.sidebar.is_none() {
                    self.look.panel.clear();
                }
            }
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
            if let (Some(v), true) = (&t.view, crate::is_internal(&t.url)) {
                let _ = v.evaluate_script(&js);
            }
        }
        if let (Some(v), true) = (&self.views.panel, self.views.panel_url.starts_with("ferrow://")) {
            let _ = v.evaluate_script(&js);
        }
        self.relayout();
        self.render();
        self.render_settings();
        self.render_panel();
    }

    fn toggle_panel(&mut self, k: &str) {
        if k == "settings" {
            return self.open_settings();
        }
        self.look.panel = if self.look.panel == k { String::new() } else { k.to_string() };
        if self.look.sidebar.is_none() {
            self.look.panel.clear();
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
        if !INTERNAL_PANELS.contains(&kind) {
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
        if self.index_of(id).is_none() {
            return;
        }
        for t in self.tabs.iter().filter(|t| t.id != id) {
            if let Some(v) = &t.view {
                let _ = v.set_visible(false);
            }
        }
        self.tabs.retain(|t| t.id == id || t.locked);
        self.active = usize::MAX;
        let i = self.index_of(id).unwrap_or(0);
        self.switch_to(i);
    }

    fn tab_menu(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let locked = self.tabs[i].locked;
        let others = self.tabs.iter().any(|t| t.id != id && !t.locked);
        let menu = muda::Menu::new();
        let _ = menu.append_items(&[
            &muda::MenuItem::with_id(format!("tab:{}:{id}", if locked { "unlock" } else { "lock" }), if locked { "Unlock tab" } else { "Lock tab" }, true, None),
            &muda::PredefinedMenuItem::separator(),
            &muda::MenuItem::with_id(format!("tab:close:{id}"), "Close tab", !locked, None),
            &muda::MenuItem::with_id(format!("tab:others:{id}"), "Close other tabs", others, None),
        ]);
        self.popup(&menu);
    }

    fn panel_menu(&mut self, k: &str) {
        let Some(id) = k.strip_prefix("web:").and_then(|s| s.parse::<u32>().ok()) else { return };
        let menu = muda::Menu::new();
        let _ = menu.append_items(&[
            &muda::MenuItem::with_id(format!("panel:open:{id}"), "Open in new tab", true, None),
            &muda::MenuItem::with_id(format!("panel:reload:{id}"), "Reload panel", self.look.panel == k, None),
            &muda::PredefinedMenuItem::separator(),
            &muda::MenuItem::with_id(format!("panel:remove:{id}"), "Remove panel", true, None),
        ]);
        self.popup(&menu);
    }

    /// Shows a native popup menu at the cursor (modal on both platforms), then handles the pick.
    fn popup(&mut self, menu: &muda::Menu) {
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

    /// Handles a native menu pick with a `tab:`, `panel:` or `profile:` id; returns false for other ids.
    pub fn on_menu(&mut self, id: &str) -> bool {
        if let Some(rest) = id.strip_prefix("profile:") {
            self.on_profile_menu(rest);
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
            ("panel", "open") => {
                if let Some(p) = self.look.web_panels.iter().find(|p| p.id == n) {
                    let u = p.url.clone();
                    self.new_tab(&u);
                }
            }
            ("panel", "reload") => {
                if let Some(v) = &self.views.panel {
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
    }

    /// Toolbar profile button: hidden while only the default profile exists.
    pub fn profile_chip(&self) -> serde_json::Value {
        if !self.profile_others || !profiles::supported() {
            return serde_json::json!({"show": false});
        }
        let p = &self.profile;
        let initial: String = p.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        serde_json::json!({"show": true, "name": p.name, "initial": initial, "color": p.color, "onColor": look::on_accent(&p.color)})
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
                serde_json::json!({
                    "id": p.id, "name": p.name, "color": p.color, "default": p.id == profiles::DEFAULT_ID,
                    "current": current, "running": current || crate::agent::running(&profiles::dir(&base, &p.id)),
                })
            })
            .collect();
        serde_json::json!({
            "supported": profiles::supported(), "note": if profiles::supported() { "" } else { profiles::UNSUPPORTED_NOTE },
            "current": profiles::current_id(), "list": list, "status": self.profile_status,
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
                    let s = saved(&reg, format!("Added {}. It opens in its own window.", p.name));
                    if let Err(e) = profiles::open(&p.id) {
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

    fn profile_menu(&mut self) {
        self.refresh_profiles();
        let reg = profiles::Registry::load(&profiles::current_base());
        let ok = profiles::supported();
        let menu = muda::Menu::new();
        for p in &reg.profiles {
            let current = p.id == profiles::current_id();
            let _ = menu.append(&muda::CheckMenuItem::with_id(format!("profile:open:{}", p.id), &p.name, ok, current, None));
        }
        let _ = menu.append_items(&[
            &muda::PredefinedMenuItem::separator(),
            &muda::MenuItem::with_id("profile:add", "Add profile…", ok, None),
            &muda::MenuItem::with_id("profile:manage", "Manage profiles…", true, None),
        ]);
        self.popup(&menu);
    }

    /// `profile:open:<id>`, `profile:add`, `profile:manage`.
    fn on_profile_menu(&mut self, rest: &str) {
        match rest {
            "add" => self.open_settings_at("profiles-add"),
            "manage" => self.open_settings_at("profiles"),
            r => {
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

    /// Opens (or switches to) Settings and scrolls to a section.
    fn open_settings_at(&mut self, section: &str) {
        match self.tabs.iter().position(|t| t.url.starts_with(crate::SETTINGS) && !t.private) {
            Some(i) => {
                self.switch_to(i);
                if let Some(v) = &self.tabs[i].view {
                    let _ = v.evaluate_script(&format!("window.F&&F.goto&&F.goto('{section}')"));
                }
            }
            None => self.new_tab(&format!("{}#{section}", crate::SETTINGS)),
        }
    }
}
