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
//!   slides in by CSS (`PANEL_JS`). Closing is one movement of the edge between page and panel
//!   (`close_frame`): the page grows frame by frame while the panel's content, kept at its full
//!   width, leaves with the edge. Giving the space back in one step looked like a jump.
//!   On macOS the page is laid out once, covered by its own picture (`panel_close_mac.rs`).
//!   Opened again meanwhile, the movement turns around where it is (`reopen`); another panel waits
//!   for its end.
//! - `ready`, `out` and timer answers carry the page URL or a generation, so a late answer of an
//!   earlier open or close does nothing.
//!
//! Web panels are untrusted pages: they get their own webview without Ferrow's protocol, dropped
//! on close, and appear when the site has loaded. While one replaces another the space shows Ferrow's own
//! panel page in its "out" state (`show_backing`), never a hole and never a white rectangle.

#[cfg(windows)]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wry::http::Request;
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebView, WebViewBuilder};

use crate::layout::{self, Edge, Layout, Px};
use crate::shell::to_rect;
#[cfg(target_os = "macos")]
use crate::panel_close_mac as mac;
use crate::{App, DOWNLOADS, Ev, Msg, look, profiles};

/// Show a panel that has not reported ready after this long (slow site, broken page).
const READY_TIMEOUT: Duration = Duration::from_millis(1200);
/// Finish a close whose page did not answer (its slide takes 180 ms).
const OUT_TIMEOUT: Duration = Duration::from_millis(400);
/// How long the page takes to grow into the space of a closing panel.
const CLOSE_TIME: Duration = Duration::from_millis(240);
/// Time between two steps of it. A step is only sent when the one before it was handled.
const CLOSE_STEP: Duration = Duration::from_millis(if cfg!(windows) { 14 } else { 8 });
/// macOS: longest waits for the page's picture and for its first paint at the new size.
#[cfg(target_os = "macos")]
const PICTURE_TIMEOUT: Duration = Duration::from_millis(150);
#[cfg(target_os = "macos")]
const PAINT_TIMEOUT: Duration = Duration::from_millis(220);
/// macOS: a web panel's page fades in and out.
#[cfg(target_os = "macos")]
const FADE_IN: f64 = 0.2;
#[cfg(target_os = "macos")]
const FADE_OUT: f64 = 0.16;
/// Time between a web panel's first page and its white base (same as `Ev::Paper` for tabs).
const PAPER_AFTER: Duration = Duration::from_millis(300);
static STEP_WAITS: AtomicBool = AtomicBool::new(false);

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
    /// Another panel was opened: the content slides out, the space stays reserved.
    Swapping,
    /// The page grows into the panel's space (`Slot::closing`).
    Closing,
    /// Opened again while it closed: the same movement runs back.
    Reopening,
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
    /// The movement of the edge that runs now.
    closing: Option<Run>,
    /// Generation the web panel was built in, and whether it has the white base that pages
    /// without their own background expect. Until then the theme's colour shows, not white.
    web_gen: u32,
    papered: bool,
    /// macOS: the picture of the page that a close needs, then the cover made of it.
    #[cfg(target_os = "macos")]
    picture: Option<mac::Picture>,
    #[cfg(target_os = "macos")]
    cover: Option<mac::Cover>,
    /// Give the keyboard back to the page when the close is done (closed from inside the panel).
    refocus: bool,
}

impl Slot {
    /// Forgets a close that runs; the cover goes away at once.
    fn end_close(&mut self) {
        self.closing = None;
        #[cfg(target_os = "macos")]
        {
            self.picture = None;
            self.cover = None;
        }
    }
}

/// The edge between page and panel on its way out, or back in (`back`).
#[derive(Clone, Copy)]
struct Run {
    start: Instant,
    back: bool,
    /// Share of the panel's width that is left now.
    left: f64,
}

impl Run {
    fn new() -> Run {
        Run { start: Instant::now(), back: false, left: 1.0 }
    }

    /// The same way in the other direction, from where the edge is now.
    fn turned(self, now: Instant) -> Run {
        let done = (now.saturating_duration_since(self.start).as_secs_f64() / CLOSE_TIME.as_secs_f64()).clamp(0.0, 1.0);
        let start = now.checked_sub(CLOSE_TIME.mul_f64(1.0 - done)).unwrap_or(now);
        Run { start, back: !self.back, left: self.left }
    }

    /// Share of the width at `now`; `None` = arrived.
    fn at(self, now: Instant) -> Option<f64> {
        let t = now.saturating_duration_since(self.start).as_secs_f64() / CLOSE_TIME.as_secs_f64();
        (t < 1.0).then(|| if self.back { width_left(1.0 - t) } else { width_left(t) })
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SlotEv {
    /// Timer of a generation.
    Timeout(u32),
    /// A web panel finished loading.
    WebLoaded(u32),
    /// A web panel's page has been on the screen for a moment (`Slot::papered`).
    WebPaper(u32),
    /// Next step of a close.
    Step(u32),
    /// macOS: the page's picture was taken.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Picture(u32),
    /// macOS: the page below the cover has painted its new size.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Painted(u32),
}

/// Runs in Ferrow's panel pages: reports ready and plays the slide (`.fpanel` in motion.css).
const PANEL_JS: &str = r#"(function(){if(window.top!==window)return;
const post=o=>window.ipc.postMessage(JSON.stringify(o)),root=()=>document.documentElement,calm=matchMedia('(prefers-reduced-motion:reduce)');let n=0;
const free=()=>{root().classList.remove('closing','back');document.body.style.width='';};
window.__fp={
in(edge){n++;const c=root().classList;free();if(c.contains('left')!==(edge==='left')){c.add('cut');c.toggle('left');void document.body.offsetWidth;c.remove('cut');}void document.body.offsetWidth;c.remove('out');c.add('in');dispatchEvent(new Event('ferrow-panel-open'));},
out(g){const m=++n,c=root().classList;c.remove('in');c.add('out');const done=()=>{if(m===n)post({t:'panelOut',id:g})};calm.matches?done():setTimeout(done,185);},
back(){root().classList.add('back');},
away(){root().classList.remove('back');},
free(){n++;free();},
close(g){n++;if(calm.matches)return post({t:'panelOut',id:g});document.body.style.width=innerWidth+'px';root().classList.add('closing');},
hide(){n++;const c=root().classList;c.add('cut');free();c.remove('in');c.add('out');void document.body.offsetWidth;c.remove('cut');}};
addEventListener('DOMContentLoaded',()=>post({t:'panelLoaded'}));})();"#;

/// Share of the panel's width left after `t` (0 to 1) of the close: slow start, soft stop.
fn width_left(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 1.0 - 4.0 * t * t * t } else { (2.0 - 2.0 * t).powi(3) / 2.0 }
}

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

    fn layout_with(&self, panel: Option<Edge>, shown: f64) -> Layout {
        let s = self.window.inner_size();
        let l = &self.look;
        layout::compute(&layout::Input {
            width: s.width,
            height: s.height,
            scale: self.window.scale_factor(),
            tabs: l.tabs,
            sidebar: l.sidebar,
            panel: panel.map(|_| l.panel_width),
            panel_shown: shown,
            dock: panel.filter(|_| l.sidebar.is_none()),
            tab_width: l.tab_width,
        })
    }

    /// All webview rects now. The panel has a rect while its space is reserved.
    pub fn layout(&self) -> Layout {
        let s = &self.views.slot;
        self.layout_with(s.edge.filter(|_| s.reserved), s.closing.map_or(1.0, |c| c.left))
    }

    /// Where the panel goes when it opens; `None` = the window is too narrow for one.
    fn panel_rect(&self, edge: Edge) -> Option<Px> {
        self.layout_with(Some(edge), 1.0).panel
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
            if l.is_some_and(|(k, t)| k == kind && t.elapsed() < Duration::from_millis(100)) {
                return;
            }
            *l = Some((kind, std::time::Instant::now()));
        }
        if self.side_open() != Some(kind) {
            self.open_side(kind);
        } else {
            self.refocus_page();
            self.close_side();
        }
    }

    /// The closing panel gives the keyboard to the page, or to the address bar on a new tab.
    pub fn refocus_page(&mut self) {
        if self.tabs.get(self.active).is_some_and(|t| t.url.starts_with(crate::HOME)) {
            self.focus_address("");
        } else {
            self.views.slot.refocus = true;
        }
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

    /// Closed by the user (toolbar button, shortcut, close button or Esc in the panel): the page
    /// gets the keyboard back.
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
            s.end_close();
            s.warm_url.clear();
            s.phase = Phase::Closed;
        }
        let phase = self.views.slot.phase;
        match want {
            Some(url) if url == self.views.slot.url => match phase {
                Phase::Loading | Phase::Open | Phase::Reopening => {}
                Phase::Swapping => self.reveal(), // opened again while it left
                Phase::Closing => self.reopen(),
                Phase::Closed => self.load_panel(url, edge),
            },
            Some(url) => match phase {
                Phase::Open => self.slide_out(),
                Phase::Swapping => {} // `panel_out` loads the wanted one
                Phase::Closing | Phase::Reopening => {} // after the movement (`closed`, `reopened`)
                Phase::Loading | Phase::Closed => self.load_panel(url, edge),
            },
            None => match phase {
                Phase::Open | Phase::Swapping => self.start_close(),
                Phase::Loading => self.hide_panel(),
                Phase::Reopening => self.close_again(),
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
            if self.views.slot.reserved {
                // Swap: Ferrow's own panel page in its "out" state is the plain background until the site is there.
                if self.views.panel.is_none() {
                    self.load_warm(Kind::Downloads.url(), edge, bounds);
                }
                self.show_backing(true);
            }
            let s = &mut self.views.slot;
            (s.web_gen, s.papered) = (generation, false);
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
        #[cfg(target_os = "macos")]
        let new = s.phase != Phase::Swapping;
        s.phase = Phase::Open;
        s.end_close();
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
            // macOS: the site fades in over the plain background, which leaves right after.
            #[cfg(target_os = "macos")]
            if let Some(v) = self.views.web_panel.as_ref().filter(|_| !mac::reduced_motion()) {
                self.show_backing(true);
                let _ = v.set_visible(true);
                mac::fade(v, new.then_some(0.0), 1.0, FADE_IN);
                return self.slot_timer(Duration::from_secs_f64(FADE_IN) + Duration::from_millis(20));
            }
            self.show_backing(false); // same rect: never both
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

    /// Ferrow's own panel page in its "out" state (plain background) behind a web panel.
    fn show_backing(&self, on: bool) {
        if let Some(v) = &self.views.panel {
            if on {
                let _ = v.evaluate_script("window.__fp&&__fp.hide()");
            }
            let _ = v.set_visible(on);
        }
    }

    /// The web panel's page is on the screen: sites without a background expect white below them.
    fn web_paper(&mut self) {
        if std::mem::replace(&mut self.views.slot.papered, true) {
            return;
        }
        if let Some(v) = &self.views.web_panel {
            #[cfg(target_os = "macos")]
            crate::mac::white_base(v, true);
            #[cfg(not(target_os = "macos"))]
            let _ = v.set_background_color((255, 255, 255, 255));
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
        s.phase = Phase::Swapping;
        let generation = s.generation;
        if let Some(_v) = &self.views.web_panel {
            #[cfg(target_os = "macos")]
            if self.views.panel.is_some() && !mac::reduced_motion() {
                self.show_backing(true);
                mac::fade(_v, None, 0.0, FADE_OUT);
                return self.slot_timer(Duration::from_secs_f64(FADE_OUT));
            }
            return self.panel_out(generation);
        }
        if let Some(v) = &self.views.panel {
            let _ = v.evaluate_script(&format!("window.__fp&&__fp.out({generation})"));
        }
        self.slot_timer(OUT_TIMEOUT);
    }

    /// Starts to give the panel's space back to the page.
    fn start_close(&mut self) {
        let s = &mut self.views.slot;
        s.generation = s.generation.wrapping_add(1);
        s.phase = Phase::Closing;
        let generation = s.generation;
        if self.views.web_panel.is_some() {
            self.show_backing(false);
        }
        #[cfg(target_os = "macos")]
        {
            if mac::reduced_motion() {
                return self.hide_panel();
            }
            // A vertical tab list between page and panel moves too, which a picture of the page cannot show.
            let l = self.layout();
            let beside = !l.tabs_own || l.panel.is_some_and(|p| p.x + p.w as i32 == l.page.x || l.page.x + l.page.w as i32 == p.x);
            if let Some(v) = self.active_view().filter(|_| beside) {
                let p = self.proxy.clone();
                let pic = mac::picture(v, move || {
                    let _ = p.send_event(Ev::Slot(SlotEv::Picture(generation)));
                });
                self.views.slot.picture = Some(pic);
                return self.send_after(PICTURE_TIMEOUT, SlotEv::Picture(generation));
            }
        }
        self.move_edge(generation);
    }

    /// The close that resizes the page step by step (`close_frame`).
    fn move_edge(&mut self, generation: u32) {
        self.views.slot.closing = Some(Run::new());
        if let Some(v) = &self.views.web_panel {
            let _ = v.evaluate_script("document.documentElement.style.cssText+=';overflow:hidden!important;width:'+innerWidth+'px!important'");
        } else if let Some(v) = &self.views.panel {
            let _ = v.evaluate_script(&format!("window.__fp&&__fp.close({generation})"));
        }
        self.steps(generation);
    }

    /// Sends `Step`s until a movement of the edge is over, then its `Timeout`.
    fn steps(&self, generation: u32) {
        let p = self.proxy.clone();
        STEP_WAITS.store(false, Ordering::Relaxed);
        std::thread::spawn(move || {
            let t0 = Instant::now();
            while t0.elapsed() < CLOSE_TIME + Duration::from_millis(40) {
                std::thread::sleep(CLOSE_STEP);
                if !STEP_WAITS.swap(true, Ordering::Relaxed) && p.send_event(Ev::Slot(SlotEv::Step(generation))).is_err() {
                    return;
                }
            }
            let _ = p.send_event(Ev::Slot(SlotEv::Timeout(generation)));
        });
    }

    /// The picture is there: covers the page with it and gives the page its full width below.
    #[cfg(target_os = "macos")]
    fn cover_page(&mut self, generation: u32) {
        let Some(pic) = self.views.slot.picture.take() else { return };
        let pic = pic.borrow_mut().take();
        let panel = self.views.web_panel.as_ref().or(self.views.panel.as_ref());
        let cover = match (&pic, self.active_view(), panel) {
            (Some(i), Some(page), Some(panel)) => mac::Cover::new(page, panel, self.views.strip.as_ref(), i),
            _ => None,
        };
        if cover.is_none() {
            return self.move_edge(generation);
        }
        self.views.slot.cover = cover;
        self.views.slot.reserved = false;
        let l = self.layout();
        self.place_all(&l);
        self.when_painted(generation);
    }

    /// `Painted` when the page below the cover has drawn its new size, or after a while.
    #[cfg(target_os = "macos")]
    fn when_painted(&self, generation: u32) {
        if let Some(v) = self.active_view() {
            let p = self.proxy.clone();
            mac::painted(v, move || {
                let _ = p.send_event(Ev::Slot(SlotEv::Painted(generation)));
            });
        }
        self.send_after(PAINT_TIMEOUT, SlotEv::Painted(generation));
    }

    /// The page is ready: the panel leaves.
    #[cfg(target_os = "macos")]
    fn uncover_page(&mut self) {
        self.move_cover(false);
    }

    /// Slides the panel under the cover out, or back in; its `Timeout` comes when it has arrived.
    #[cfg(target_os = "macos")]
    fn move_cover(&mut self, back: bool) {
        let s = &mut self.views.slot;
        let Some(c) = &s.cover else { return };
        let secs = c.slide(s.edge == Some(Edge::Left), back, CLOSE_TIME.as_secs_f64());
        // A new generation: the second `Painted` does nothing.
        s.generation = s.generation.wrapping_add(1);
        self.slot_timer(Duration::from_secs_f64(secs) + Duration::from_millis(10));
    }

    /// The panel is wanted again while it closes: everything goes back from where it is now.
    fn reopen(&mut self) {
        let s = &mut self.views.slot;
        s.refocus = false;
        #[cfg(target_os = "macos")]
        if s.cover.is_some() {
            s.phase = Phase::Reopening;
            return self.move_cover(true);
        }
        let Some(run) = s.closing else {
            // Nothing has moved yet (macOS: the picture is still being taken).
            s.generation = s.generation.wrapping_add(1);
            s.end_close();
            s.phase = Phase::Open;
            return;
        };
        s.phase = Phase::Reopening;
        self.turn_edge(run, "back()");
    }

    /// Closed once more while it came back.
    fn close_again(&mut self) {
        let s = &mut self.views.slot;
        #[cfg(target_os = "macos")]
        if s.cover.is_some() && !s.reserved {
            s.phase = Phase::Closing;
            return self.move_cover(false);
        }
        let Some(run) = s.closing else {
            s.end_close();
            return self.start_close();
        };
        s.phase = Phase::Closing;
        self.turn_edge(run, "away()");
    }

    /// Turns the edge around; `js` = what Ferrow's own panel page does with its content.
    fn turn_edge(&mut self, run: Run, js: &str) {
        let s = &mut self.views.slot;
        s.closing = Some(run.turned(Instant::now()));
        s.generation = s.generation.wrapping_add(1);
        let generation = s.generation;
        if let Some(v) = self.views.panel.as_ref().filter(|_| self.views.web_panel.is_none()) {
            let _ = v.evaluate_script(&format!("window.__fp&&__fp.{js}"));
        }
        self.steps(generation);
    }

    /// The panel has its full width again.
    fn reopened(&mut self) {
        #[cfg(target_os = "macos")]
        if self.views.slot.cover.is_some() && !self.views.slot.reserved {
            // The page gets its narrow size below the cover, which leaves when that is painted.
            self.views.slot.reserved = true;
            let l = self.layout();
            self.place_all(&l);
            return self.when_painted(self.views.slot.generation);
        }
        let s = &mut self.views.slot;
        s.generation = s.generation.wrapping_add(1);
        s.end_close();
        s.phase = Phase::Open;
        if let Some(v) = &self.views.web_panel {
            let _ = v.evaluate_script("['overflow','width'].forEach(p=>document.documentElement.style.removeProperty(p))");
        } else if let Some(v) = &self.views.panel {
            let _ = v.evaluate_script("window.__fp&&__fp.free()");
        }
        self.relayout(); // full width, and what was asked for meanwhile
    }

    /// The panel is gone: gives its space back and opens what was asked for meanwhile.
    fn closed(&mut self) {
        self.hide_panel();
        if self.panel_want().is_some() {
            self.relayout();
        }
    }

    /// One step of the edge, placed by the time that has passed.
    fn close_frame(&mut self) {
        let Some(run) = self.views.slot.closing else { return };
        let Some(left) = run.at(Instant::now()) else {
            return if run.back { self.reopened() } else { self.closed() };
        };
        self.views.slot.closing = Some(Run { left, ..run });
        let l = self.layout();
        self.place_all(&l);
    }

    /// The content is out: loads the panel that was opened meanwhile, or gives the space back.
    fn panel_out(&mut self, generation: u32) {
        if !matches!(self.views.slot.phase, Phase::Swapping | Phase::Closing) || self.views.slot.generation != generation {
            return;
        }
        if self.views.slot.phase == Phase::Closing {
            return self.closed();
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
        s.closing = None;
        if !Kind::ALL.iter().any(|k| k.url() == s.warm_url) {
            s.warm_url.clear(); // bookmarks, history and notes start fresh (search text, drafts)
        }
        let refocus = std::mem::take(&mut s.refocus);
        self.views.web_panel = None;
        if let Some(v) = &self.views.panel {
            let _ = v.set_visible(false);
            let _ = v.evaluate_script("window.__fp&&__fp.hide()");
            #[cfg(windows)]
            {
                use wry::WebViewExtWindows;
                let _ = v.set_memory_usage_level(wry::MemoryUsageLevel::Low);
            }
        }
        let l = self.layout();
        self.place_all(&l);
        self.views.slot.end_close();
        // Full width again while hidden: the next open shows it without a new layout.
        if let (Some(v), Some(r)) = (&self.views.panel, self.views.slot.edge.and_then(|e| self.panel_rect(e))) {
            let _ = v.set_bounds(to_rect(r));
        }
        if refocus {
            if let Some(v) = self.active_view() {
                let _ = v.focus();
            }
        }
    }

    fn slot_timer(&self, after: Duration) {
        self.send_after(after, SlotEv::Timeout(self.views.slot.generation));
    }

    fn send_after(&self, after: Duration, ev: SlotEv) {
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            let _ = p.send_event(Ev::Slot(ev));
        });
    }

    pub fn on_slot_ev(&mut self, ev: SlotEv) {
        if let SlotEv::Step(_) = ev {
            STEP_WAITS.store(false, Ordering::Relaxed);
        }
        // The page of a web panel, whatever the slot does meanwhile.
        if let SlotEv::WebLoaded(g) | SlotEv::WebPaper(g) = ev {
            if g == self.views.slot.web_gen {
                self.web_paper();
                if self.views.slot.phase == Phase::Open && self.views.web_panel.is_some() {
                    self.show_backing(false);
                }
            }
            if matches!(ev, SlotEv::WebPaper(_)) {
                return;
            }
        }
        let (SlotEv::Timeout(generation)
        | SlotEv::WebLoaded(generation)
        | SlotEv::WebPaper(generation)
        | SlotEv::Step(generation)
        | SlotEv::Picture(generation)
        | SlotEv::Painted(generation)) = ev;
        if generation != self.views.slot.generation {
            return;
        }
        match self.views.slot.phase {
            Phase::Closing | Phase::Reopening if matches!(ev, SlotEv::Step(_)) => self.close_frame(),
            #[cfg(target_os = "macos")]
            Phase::Closing if matches!(ev, SlotEv::Picture(_)) => self.cover_page(generation),
            #[cfg(target_os = "macos")]
            Phase::Closing if matches!(ev, SlotEv::Painted(_)) => self.uncover_page(),
            Phase::Loading => self.reveal(),
            Phase::Swapping | Phase::Closing => self.panel_out(generation),
            Phase::Reopening => self.reopened(),
            // A web panel has faded in.
            Phase::Open if self.views.web_panel.is_some() && self.views.slot.papered => self.show_backing(false),
            Phase::Open | Phase::Closed => {}
        }
    }

    /// Slot messages of `PANEL_JS` (Ferrow's own pages only, checked by the caller).
    pub fn on_slot_msg(&mut self, m: &Msg, uri: &str) -> bool {
        match m.t.as_str() {
            "panelLoaded" => {
                let url = crate::logical_url(uri);
                let same = |a: &str| a.trim_end_matches('/') == url.trim_end_matches('/');
                if self.views.slot.phase == Phase::Loading && same(&self.views.slot.url) {
                    self.views.slot.warm_url = self.views.slot.url.clone();
                    self.reveal();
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
            .with_focused(!cfg!(windows)) // Windows: a hidden panel must not take the keyboard from the page
            .with_custom_protocol("ferrow".into(), crate::serve)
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
        crate::win::accelerators(&view, &self.proxy);
        #[cfg(windows)]
        let _ = crate::win::attach(&view, Arc::new(Mutex::new(String::new())), Arc::new(AtomicU32::new(0)), false);
        Ok(view)
    }

    /// A web panel's own webview: no Ferrow protocol, and its messages never count as Ferrow's.
    fn build_web_panel(&mut self, url: &str, edge: Edge, bounds: Rect, generation: u32) -> wry::Result<WebView> {
        let (p1, p2, p3) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let dark = crate::shell::is_dark(&self.window);
        // Web panels hold logins too: the profile's own data store.
        let builder = profiles::builder(WebViewBuilder::new_with_web_context(&mut self.ctx));
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            builder.with_browser_extensions_enabled(true)
        };
        let view = crate::shell::first_paint(builder, dark)
            .with_bounds(bounds)
            .with_visible(false)
            .with_focused(!cfg!(windows)) // Windows: a hidden panel must not take the keyboard from the page
            .with_permission_handler(|_| wry::PermissionResponse::Default)
            .with_initialization_script(&crate::shell::grip_script(edge))
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p1.send_event(Ev::Panel(req.body().clone(), String::new()));
            })
            .with_on_page_load_handler(move |e, _| {
                if matches!(e, PageLoadEvent::Finished) {
                    let _ = p3.send_event(Ev::Slot(SlotEv::WebLoaded(generation)));
                    return;
                }
                let p = p3.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(PAPER_AFTER);
                    let _ = p.send_event(Ev::Slot(SlotEv::WebPaper(generation)));
                });
            })
            .with_new_window_req_handler(move |url, _| {
                let _ = p2.send_event(Ev::Open(url, 0));
                NewWindowResponse::Deny
            })
            .build_as_child(&self.window)?;
        #[cfg(windows)]
        crate::win::accelerators(&view, &self.proxy);
        #[cfg(windows)]
        let _ = crate::win::attach(&view, Arc::new(Mutex::new(String::new())), Arc::new(AtomicU32::new(0)), false);
        #[cfg(target_os = "macos")]
        crate::mac::white_base(&view, false);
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
    fn a_close_runs_from_the_full_width_to_none() {
        assert_eq!((width_left(0.0), width_left(0.5), width_left(1.0), width_left(7.0)), (1.0, 0.5, 0.0, 0.0));
        assert!((0..100).all(|i| width_left(f64::from(i) / 100.0) > width_left(f64::from(i + 1) / 100.0)));
    }

    #[test]
    fn a_turned_close_goes_back_from_where_it_is() {
        let t0 = Instant::now();
        let mid = t0 + CLOSE_TIME.mul_f64(0.6);
        let out = Run { start: t0, back: false, left: 1.0 };
        let back = out.turned(mid);
        let (a, b) = (out.at(mid).unwrap(), back.at(mid).unwrap());
        assert!((a - b).abs() < 1e-6 && back.back, "{a} {b}");
        assert!(back.at(mid + CLOSE_TIME.mul_f64(0.3)).unwrap() > b);
        assert!(back.at(mid + CLOSE_TIME.mul_f64(0.61)).is_none(), "takes as long as it was away");
        assert!((back.turned(mid).at(mid).unwrap() - a).abs() < 1e-6);
    }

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
