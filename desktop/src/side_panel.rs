//! The side panel slot: one place next to the page shared by the sidebar panels (bookmarks,
//! history, notes, web panels) and by the [`Kind`] panels, which also open with the sidebar off
//! (docked right, `Views::dock`, not saved). One panel at a time: opening another replaces it,
//! its button again closes it.
//!
//! Adding a panel (the AI chat, say): a new [`Kind`] with its `key`, `url` and full page (`open_side`), the
//! page in `serve()`, and its pushes in [`App::fill_panel`]. Opening, closing, motion, resizing
//! and the narrow-window fallback come with the slot.
//!
//! Motion without flashes:
//! - Ferrow's own panel pages share one webview that is built hidden soon after start and stays
//!   alive while closed, so an open is a show, not a page load. Its background is the theme's page
//!   colour (`shell::panel_paint`), never the engine's white.
//! - A page starts in its "out" state (`look::panel_page`, `.fpanel` in `motion.css`). The slot
//!   takes its space from the page once, when the panel is loaded and filled, then the content
//!   slides in by CSS; closing runs the other way round (`PANEL_JS`). The web page beside it is
//!   laid out once per open and once per close, not per frame.
//! - `ready`, `out` and timer answers carry the page URL or a generation, so a late answer of an
//!   earlier open or close does nothing.
//!
//! Web panels are untrusted pages: they get their own webview without Ferrow's protocol, dropped
//! on close, and appear when the site has loaded.

#[cfg(windows)]
use std::sync::atomic::AtomicU32;
#[cfg(windows)]
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wry::http::Request;
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebView, WebViewBuilder};

use crate::layout::{self, Edge, Layout, Px};
use crate::shell::to_rect;
use crate::{App, DOWNLOADS, Ev, Msg, look, profiles};

/// Show a panel that has not reported ready after this long (slow site, broken page).
const READY_TIMEOUT: Duration = Duration::from_millis(1200);
/// Finish a close whose page did not answer (its slide takes 180 ms).
const OUT_TIMEOUT: Duration = Duration::from_millis(400);

/// Panels that do not need the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Downloads,
    Profiles,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Downloads, Kind::Profiles];

    /// Name in `look.panel` and in messages.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Downloads => "downloads",
            Kind::Profiles => "profiles",
        }
    }

    pub fn url(self) -> &'static str {
        match self {
            Kind::Downloads => "ferrow://downloads/?panel",
            Kind::Profiles => "ferrow://profiles/?panel",
        }
    }

    pub fn from_key(k: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|x| x.key() == k)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Closed,
    /// The page loads hidden.
    Loading,
    Open,
    /// The content slides out; the space is still reserved.
    Closing,
}

/// State of the slot (in `Views`).
#[derive(Default)]
pub struct Slot {
    phase: Phase,
    /// Counts opens and closes; answers for another generation are late.
    generation: u32,
    /// URL being loaded or shown.
    url: String,
    /// The panel has its space in the layout.
    reserved: bool,
    /// Edge the webviews were built for (the resize grip's side is in their init script).
    edge: Option<Edge>,
    /// Ferrow page the warm webview has loaded and that reported ready.
    warm_url: String,
    /// Give the keyboard back to the page when the close is done (closed from inside the panel).
    refocus: bool,
}

#[derive(Debug)]
pub enum SlotEv {
    /// Timer of a generation.
    Timeout(u32),
    /// A web panel finished loading.
    WebLoaded(u32),
}

/// Runs in Ferrow's panel pages: reports ready and plays the slide (`.fpanel` in motion.css).
const PANEL_JS: &str = r#"(function(){if(window.top!==window)return;
const post=o=>window.ipc.postMessage(JSON.stringify(o)),root=()=>document.documentElement,calm=matchMedia('(prefers-reduced-motion:reduce)');let n=0;
window.__fp={
in(edge){n++;const c=root().classList;if(c.contains('left')!==(edge==='left')){c.add('cut');c.toggle('left');void document.body.offsetWidth;c.remove('cut');}void document.body.offsetWidth;c.remove('out');c.add('in');dispatchEvent(new Event('ferrow-panel-open'));},
out(g){const m=++n,c=root().classList;c.remove('in');c.add('out');const done=()=>{if(m===n)post({t:'panelOut',id:g})};calm.matches?done():setTimeout(done,185);}};
addEventListener('DOMContentLoaded',()=>post({t:'panelLoaded'}));})();"#;

fn internal(url: &str) -> bool {
    url.starts_with("ferrow://")
}

fn edge_name(e: Edge) -> &'static str {
    match e {
        Edge::Left => "left",
        Edge::Right => "right",
    }
}

impl App {
    /// Edge for a panel: the sidebar's, or the right edge for a docked one.
    fn panel_edge(&self) -> Option<Edge> {
        self.look.sidebar.or(self.views.dock.map(|_| Edge::Right))
    }

    /// URL the slot should show by the look and the dock, `None` = no panel.
    fn panel_want(&self) -> Option<String> {
        if self.look.sidebar.is_none() {
            return self.views.dock.map(|k| k.url().into());
        }
        let k = self.look.panel.as_str();
        if let Some(kind) = Kind::from_key(k) {
            return Some(kind.url().into());
        }
        if crate::shell::INTERNAL_PANELS.contains(&k) {
            return Some(format!("ferrow://panel/{k}"));
        }
        let id: u32 = k.strip_prefix("web:")?.parse().ok()?;
        self.look.web_panels.iter().find(|p| p.id == id).map(|p| p.url.clone())
    }

    fn layout_with(&self, panel: Option<Edge>) -> Layout {
        let s = self.window.inner_size();
        let l = &self.look;
        layout::compute(&layout::Input {
            width: s.width,
            height: s.height,
            scale: self.window.scale_factor(),
            tabs: l.tabs,
            sidebar: l.sidebar,
            panel: panel.map(|_| l.panel_width),
            dock: panel.filter(|_| l.sidebar.is_none()),
            tab_width: l.tab_width,
        })
    }

    /// All webview rects now. The panel has a rect while its space is reserved.
    pub fn layout(&self) -> Layout {
        self.layout_with(self.views.slot.edge.filter(|_| self.views.slot.reserved))
    }

    /// Where the panel goes when it opens; `None` = the window is too narrow for one.
    fn panel_rect(&self, edge: Edge) -> Option<Px> {
        self.layout_with(Some(edge)).panel
    }

    /// The open [`Kind`] panel (the toolbar marks its button).
    pub fn side_open(&self) -> Option<Kind> {
        let want = self.panel_want()?;
        Kind::ALL.into_iter().find(|k| k.url() == want)
    }

    /// Opens a panel, or closes it when it is the open one.
    pub fn toggle_side(&mut self, kind: Kind) {
        // One key press may arrive twice (menu key equivalent and the page's key forwarder).
        static LAST: std::sync::Mutex<Option<(Kind, std::time::Instant)>> = std::sync::Mutex::new(None);
        if let Ok(mut l) = LAST.lock() {
            if l.is_some_and(|(k, t)| k == kind && t.elapsed() < Duration::from_millis(250)) {
                return;
            }
            *l = Some((kind, std::time::Instant::now()));
        }
        if self.side_open() == Some(kind) { self.close_side() } else { self.open_side(kind) }
    }

    pub fn open_side(&mut self, kind: Kind) {
        if self.panel_rect(self.look.sidebar.unwrap_or(Edge::Right)).is_none() {
            // Window too narrow for a panel: the full page instead.
            return match kind {
                Kind::Downloads => self.open_page(DOWNLOADS),
                Kind::Profiles => self.open_settings_at("profiles"),
            };
        }
        if self.look.sidebar.is_some() {
            self.views.dock = None;
            if self.look.panel != kind.key() {
                self.look.panel = kind.key().into();
                self.look.save(&self.data.join("ui.json"));
            }
        } else {
            self.views.dock = Some(kind);
        }
        self.relayout();
        self.render();
    }

    /// Closes the open [`Kind`] panel.
    pub fn close_side(&mut self) {
        self.views.dock = None;
        if Kind::from_key(&self.look.panel).is_some() {
            self.look.panel.clear();
            self.look.save(&self.data.join("ui.json"));
        }
        self.relayout();
        self.render();
    }

    /// Close button or Esc inside the panel.
    pub fn close_side_from_page(&mut self) {
        self.views.slot.refocus = true;
        self.close_side();
    }

    /// Moves the slot towards the wanted panel. Called first in `relayout`, which then places
    /// every webview from [`App::layout`].
    pub fn sync_slot(&mut self) {
        let edge = self.panel_edge();
        let want = self.panel_want().filter(|_| edge.is_some_and(|e| self.panel_rect(e).is_some()));
        let edge = edge.unwrap_or(Edge::Right);
        if want.is_some() && self.views.slot.edge != Some(edge) {
            // The other side: new webviews (grip). The page takes the old space at once and the
            // panel opens anew, so no empty space shows while its page loads.
            self.views.panel = None;
            self.views.web_panel = None;
            let s = &mut self.views.slot;
            s.edge = Some(edge);
            s.reserved = false;
            s.warm_url.clear();
            s.phase = Phase::Closed;
        }
        let phase = self.views.slot.phase;
        match want {
            Some(url) if url == self.views.slot.url => match phase {
                Phase::Loading | Phase::Open => {}
                Phase::Closing => self.reveal(), // opened again while it slid out
                Phase::Closed => self.load_panel(url, edge),
            },
            Some(url) => match phase {
                Phase::Open => self.slide_out(),
                Phase::Closing => {} // `panel_out` loads the wanted one
                Phase::Loading | Phase::Closed => self.load_panel(url, edge),
            },
            None => match phase {
                Phase::Open => self.slide_out(),
                Phase::Loading => self.hide_panel(),
                Phase::Closing | Phase::Closed => {}
            },
        }
    }

    /// Places the panel webviews. Only `relayout` calls it.
    pub fn place_panel(&mut self, l: &Layout) {
        if self.views.slot.reserved && l.panel.is_none() {
            self.hide_panel(); // the window became too narrow
            return;
        }
        // While the page loads its webview is hidden but already has its size.
        let Some(r) = l.panel.or_else(|| self.views.slot.edge.filter(|_| self.views.slot.phase == Phase::Loading).and_then(|e| self.panel_rect(e))) else { return };
        for v in [&self.views.panel, &self.views.web_panel].into_iter().flatten() {
            let _ = v.set_bounds(to_rect(r));
        }
    }

    /// Loads `url` hidden; `reveal` shows it. A space that is already reserved stays.
    fn load_panel(&mut self, url: String, edge: Edge) {
        let Some(bounds) = self.panel_rect(edge).map(to_rect) else { return };
        let s = &mut self.views.slot;
        s.generation = s.generation.wrapping_add(1);
        s.phase = Phase::Loading;
        s.edge = Some(edge);
        s.url = url.clone();
        let generation = s.generation;
        if internal(&url) {
            self.views.web_panel = None;
            if self.views.slot.warm_url == url && self.views.panel.is_some() {
                return self.reveal();
            }
            self.load_warm(&url, edge, bounds);
            if self.views.slot.reserved {
                // Swap: the "out" state (plain background) fills the space until the page is ready.
                if let Some(v) = &self.views.panel {
                    let _ = v.set_visible(true);
                }
            }
        } else {
            match self.build_web_panel(&url, edge, bounds, generation) {
                Ok(v) => self.views.web_panel = Some(v),
                Err(e) => eprintln!("web panel: {e}"),
            }
        }
        self.slot_timer(READY_TIMEOUT);
    }

    fn load_warm(&mut self, url: &str, edge: Edge, bounds: Rect) {
        self.views.slot.warm_url.clear();
        if self.views.panel.is_none() {
            match self.build_panel(edge, bounds) {
                Ok(v) => self.views.panel = Some(v),
                Err(e) => return eprintln!("panel webview: {e}"),
            }
        }
        if let Some(v) = &self.views.panel {
            let _ = v.load_url(&crate::load_target(url));
        }
    }

    /// Builds the hidden panel webview ahead of the first open (from the tick after start).
    pub fn prewarm_panel(&mut self) {
        if self.views.panel.is_some() || self.views.slot.phase != Phase::Closed {
            return;
        }
        let edge = self.look.sidebar.unwrap_or(Edge::Right);
        let Some(bounds) = self.panel_rect(edge).map(to_rect) else { return };
        self.views.slot.edge = Some(edge);
        self.load_warm(Kind::Downloads.url(), edge, bounds);
    }

    /// Panel page loaded: gives the panel its space, shows it and starts the slide.
    fn reveal(&mut self) {
        let web = !internal(&self.views.slot.url);
        let s = &mut self.views.slot;
        s.phase = Phase::Open;
        s.reserved = true;
        s.refocus = false;
        s.generation = s.generation.wrapping_add(1);
        let edge = s.edge.unwrap_or(Edge::Right);
        if !web {
            self.fill_panel();
        }
        let l = self.layout();
        self.place_all(&l);
        if web {
            if let Some(v) = &self.views.panel {
                let _ = v.set_visible(false); // same rect: never both
            }
            if let Some(v) = &self.views.web_panel {
                let _ = v.set_visible(true);
            }
        } else if let Some(v) = &self.views.panel {
            #[cfg(windows)]
            {
                use wry::WebViewExtWindows;
                let _ = v.set_memory_usage_level(wry::MemoryUsageLevel::Normal);
            }
            let _ = v.set_visible(true);
            let _ = v.evaluate_script(&format!("window.__fp&&__fp.in('{}')", edge_name(edge)));
        }
    }

    /// Current data for the page in the panel webview, shown or about to be.
    fn fill_panel(&self) {
        match Kind::ALL.into_iter().find(|k| k.url() == self.views.slot.url) {
            Some(Kind::Downloads) => {
                crate::downloads::kick();
                self.push_downloads(&crate::downloads::view_state().to_string());
            }
            Some(Kind::Profiles) => self.push_profiles(),
            None => self.render_panel(),
        }
    }

    fn slide_out(&mut self) {
        let s = &mut self.views.slot;
        s.generation = s.generation.wrapping_add(1);
        s.phase = Phase::Closing;
        let generation = s.generation;
        if self.views.web_panel.is_some() {
            return self.panel_out(generation); // a site's page is not animated
        }
        if let Some(v) = &self.views.panel {
            let _ = v.evaluate_script(&format!("window.__fp&&__fp.out({generation})"));
        }
        self.slot_timer(OUT_TIMEOUT);
    }

    /// The content is out: loads the panel that was opened meanwhile, or gives the space back.
    fn panel_out(&mut self, generation: u32) {
        if self.views.slot.phase != Phase::Closing || self.views.slot.generation != generation {
            return;
        }
        self.views.web_panel = None;
        match (self.panel_want(), self.panel_edge()) {
            (Some(url), Some(edge)) if self.panel_rect(edge).is_some() => self.load_panel(url, edge),
            _ => self.hide_panel(),
        }
    }

    /// Hides the panel at once and gives its space back.
    fn hide_panel(&mut self) {
        let s = &mut self.views.slot;
        s.phase = Phase::Closed;
        s.generation = s.generation.wrapping_add(1);
        s.url.clear();
        s.reserved = false;
        if !Kind::ALL.iter().any(|k| k.url() == s.warm_url) {
            s.warm_url.clear(); // bookmarks, history and notes start fresh (search text, drafts)
        }
        let refocus = std::mem::take(&mut s.refocus);
        self.views.web_panel = None;
        if let Some(v) = &self.views.panel {
            let _ = v.set_visible(false);
            let _ = v.evaluate_script("document.documentElement.classList.remove('in');document.documentElement.classList.add('out')");
            #[cfg(windows)]
            {
                use wry::WebViewExtWindows;
                let _ = v.set_memory_usage_level(wry::MemoryUsageLevel::Low);
            }
        }
        let l = self.layout();
        self.place_all(&l);
        if refocus {
            if let Some(v) = self.active_view() {
                let _ = v.focus();
            }
        }
    }

    fn slot_timer(&self, after: Duration) {
        let (p, generation) = (self.proxy.clone(), self.views.slot.generation);
        std::thread::spawn(move || {
            std::thread::sleep(after);
            let _ = p.send_event(Ev::Slot(SlotEv::Timeout(generation)));
        });
    }

    pub fn on_slot_ev(&mut self, ev: SlotEv) {
        let (SlotEv::Timeout(generation) | SlotEv::WebLoaded(generation)) = ev;
        if generation != self.views.slot.generation {
            return;
        }
        match self.views.slot.phase {
            Phase::Loading => self.reveal(),
            Phase::Closing => self.panel_out(generation),
            Phase::Open | Phase::Closed => {}
        }
    }

    /// Slot messages of `PANEL_JS` (Ferrow's own pages only, checked by the caller).
    pub fn on_slot_msg(&mut self, m: &Msg, uri: &str) -> bool {
        match m.t.as_str() {
            "panelLoaded" => {
                let url = crate::logical_url(uri);
                let same = |a: &str| a.trim_end_matches('/') == url.trim_end_matches('/');
                if self.views.slot.phase == Phase::Loading {
                    if same(&self.views.slot.url) {
                        self.views.slot.warm_url = self.views.slot.url.clone();
                        self.reveal();
                    }
                } else if let Some(k) = Kind::ALL.into_iter().find(|k| same(k.url())) {
                    self.views.slot.warm_url = k.url().into(); // the prewarmed page
                }
            }
            "panelOut" => self.panel_out(m.id),
            _ => return false,
        }
        true
    }

    /// True while the panel webview holds this page (shown, or warm and hidden).
    pub fn panel_holds(&self, kind: Kind) -> bool {
        self.views.panel.is_some() && (self.views.slot.warm_url == kind.url() || self.views.slot.url == kind.url())
    }

    /// URL the slot loads or shows (empty = closed).
    pub fn slot_url(&self) -> &str {
        &self.views.slot.url
    }

    /// The webview of Ferrow's own panel pages: hidden until `reveal`, kept while closed.
    fn build_panel(&mut self, edge: Edge, bounds: Rect) -> wry::Result<WebView> {
        let (p1, p2) = (self.proxy.clone(), self.proxy.clone());
        let builder = profiles::builder(WebViewBuilder::new_with_web_context(&mut self.ctx));
        let builder = builder.with_background_color(crate::shell::panel_paint(&self.window));
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            builder.with_browser_extensions_enabled(true)
        };
        let view = builder
            .with_bounds(bounds)
            .with_visible(false)
            .with_custom_protocol("ferrow".into(), crate::serve)
            .with_initialization_script(crate::KEYS_JS)
            .with_initialization_script(&crate::shell::grip_script(edge))
            .with_initialization_script(PANEL_JS)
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
        Ok(view)
    }

    /// A web panel's own webview: no Ferrow protocol, and its messages never count as Ferrow's.
    fn build_web_panel(&mut self, url: &str, edge: Edge, bounds: Rect, generation: u32) -> wry::Result<WebView> {
        let (p1, p2, p3) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        // Web panels hold logins too: the profile's own data store.
        let builder = profiles::builder(WebViewBuilder::new_with_web_context(&mut self.ctx));
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            builder.with_browser_extensions_enabled(true)
        };
        let view = builder
            .with_bounds(bounds)
            .with_visible(false)
            .with_initialization_script(crate::KEYS_JS)
            .with_initialization_script(&crate::shell::grip_script(edge))
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p1.send_event(Ev::Panel(req.body().clone(), String::new()));
            })
            .with_on_page_load_handler(move |e, _| {
                if matches!(e, PageLoadEvent::Finished) {
                    let _ = p3.send_event(Ev::Slot(SlotEv::WebLoaded(generation)));
                }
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

    /// Theme or accent changed: the warm page follows, shown or not.
    pub fn restyle_panel(&self) {
        if let Some(v) = &self.views.panel {
            let _ = v.evaluate_script(&look::apply_script());
            let _ = v.set_background_color(crate::shell::panel_paint(&self.window));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_have_their_own_keys_and_panel_urls() {
        for k in Kind::ALL {
            assert_eq!(Kind::from_key(k.key()), Some(k));
            assert!(k.url().starts_with(&format!("ferrow://{}/", k.key())) && k.url().ends_with("?panel"));
            assert!(!crate::shell::INTERNAL_PANELS.contains(&k.key()));
        }
        assert_eq!(Kind::from_key("bookmarks"), None);
        assert_eq!(Kind::from_key(""), None);
    }
}
