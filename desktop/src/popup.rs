//! Ferrow's own popup menus (toolbar `⋯`, tabs, web panels, extensions, profiles and sync).
//!
//! One borderless, transparent child window holds one small webview (`menu.html`) that is loaded
//! once after start and stays hidden. A menu is a list of [`Line`]s with the same item ids as the
//! native menus had; a pick goes through [`App::on_menu`], so only the presentation differs.
//! Opening: Rust sends the lines, the page measures them (`size`), [`place`] puts menu and
//! submenus next to the button or cursor inside the monitor's work area, the window is shown and
//! the page fades the menu in. The window covers the menu, its submenus and room for the shadow,
//! and is never resized while it is open.
//!
//! macOS: the popup never takes key status (the page keeps its focus, the chrome does not turn
//! grey), so keys and the pointer reach it through `NSEvent` monitors; the glass is an
//! `NSVisualEffectView` under each menu. Windows: the popup takes the focus (WebView2 gets keys no
//! other way), the main window keeps its active look, a check of the foreground window closes it.
//! When the popup cannot be used the native `muda` menu is shown instead.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tao::event::WindowEvent;
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder, WindowId};
use wry::http::Request;
use wry::{WebContext, WebView, WebViewBuilder};

use crate::screen::{self, R, Screen};
use crate::sync_ui::Line;
use crate::{App, Ev, look};

const MENU_HTML: &str = include_str!("menu.html");

/// Transparent room around the menus for their shadow (CSS px, same as `--pad` in menu.html).
const PAD: f64 = 36.0;
/// Between the button and its menu, a menu and its submenu, a menu and the screen edge.
const GAP: f64 = 6.0;
const SUB_GAP: f64 = 4.0;
const EDGE: f64 = 8.0;
/// Inner padding of a menu: a submenu's first row lines up with the row that opens it.
const INSET: f64 = 6.0;

/// The open popup is the address suggestions list.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
static LIST: AtomicBool = AtomicBool::new(false);
const LIST_KEY: &str = "suggest";

/// A menu is open (read by the event monitors).
static OPEN: AtomicBool = AtomicBool::new(false);
/// Counts opened menus, so late messages and timers of an older one are ignored.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Tests: the menu stays open when the window is not active.
pub static HOLD: AtomicBool = AtomicBool::new(false);
/// Tests: right-click menus open here instead of at the real pointer.
pub static POINTER: std::sync::Mutex<Option<(f64, f64)>> = std::sync::Mutex::new(None);

/// Where a menu opens: a toolbar button or the pointer. Units of [`screen`].
#[derive(Clone, Copy, Debug)]
pub struct Anchor {
    pub rect: R,
    pub button: bool,
}

impl Anchor {
    pub fn cursor() -> Anchor {
        let (x, y) = POINTER.lock().ok().and_then(|p| *p).unwrap_or_else(screen::cursor);
        Anchor { rect: R::new(x, y, 0.0, 0.0), button: false }
    }
}

/// Sizes the page measured, CSS px. `subs`: top of the row that opens it (in the menu), w, h.
#[derive(Debug, Default, PartialEq)]
pub struct Measure {
    pub w: f64,
    pub h: f64,
    pub subs: Vec<(f64, f64, f64)>,
}

#[derive(Debug, PartialEq)]
pub struct Placed {
    /// Popup window in screen units.
    pub win: R,
    /// Menus inside the window, CSS px.
    pub main: R,
    pub subs: Vec<R>,
    pub subs_left: bool,
    /// Corner next to the anchor (the menu grows from there).
    pub from_right: bool,
    pub from_bottom: bool,
}

/// Places a menu and its submenus on one monitor (pure, tested).
pub fn place(anchor: &Anchor, m: &Measure, scr: &Screen) -> Placed {
    let a = anchor.rect.scaled(1.0 / scr.scale);
    let full = scr.work.scaled(1.0 / scr.scale);
    let work = R::new(full.x + EDGE, full.y + EDGE, (full.w - 2.0 * EDGE).max(50.0), (full.h - 2.0 * EDGE).max(50.0));
    let (w, h) = (m.w.min(work.w), m.h.min(work.h));
    let (mut x, y, from_right, from_bottom);
    if anchor.button {
        // Lined up with the button's edge that is nearer to the side of the screen.
        from_right = a.x + a.w / 2.0 > work.x + work.w / 2.0 || a.x + w > work.right();
        x = if from_right { a.right() - w } else { a.x };
        let (below, above) = (work.bottom() - a.bottom() - GAP, a.y - GAP - work.y);
        from_bottom = h > below && h <= above;
        y = if from_bottom { a.y - GAP - h } else { a.bottom() + GAP };
    } else {
        from_right = a.x + w > work.right();
        x = if from_right { a.x - w } else { a.x };
        from_bottom = a.y + h > work.bottom() && a.y - h >= work.y;
        y = if from_bottom { a.y - h } else { a.y };
    }
    x = x.clamp(work.x, work.right() - w);
    let main = R::new(x, y.clamp(work.y, work.bottom() - h), w, h);
    // All submenus open on the same side: right, or left when one of them does not fit.
    let widest = m.subs.iter().map(|s| s.1).fold(0.0, f64::max).min(work.w);
    let room_right = work.right() - main.right() - SUB_GAP;
    let subs_left = widest > room_right && main.x - SUB_GAP - work.x > room_right;
    let subs: Vec<R> = m
        .subs
        .iter()
        .map(|&(top, sw, sh)| {
            let (sw, sh) = (sw.min(work.w), sh.min(work.h));
            let sx = if subs_left { main.x - SUB_GAP - sw } else { main.right() + SUB_GAP };
            R::new(sx.clamp(work.x, work.right() - sw), (main.y + top - INSET).clamp(work.y, work.bottom() - sh), sw, sh)
        })
        .collect();
    let (mut l, mut t, mut r, mut b) = (main.x, main.y, main.right(), main.bottom());
    for s in &subs {
        (l, t, r, b) = (l.min(s.x), t.min(s.y), r.max(s.right()), b.max(s.bottom()));
    }
    let (ox, oy) = ((l - PAD).floor(), (t - PAD).floor());
    let win = R::new(ox, oy, (r + PAD - ox).ceil(), (b + PAD - oy).ceil());
    let inside = |q: R| R::new(q.x - ox, q.y - oy, q.w, q.h);
    Placed { win: win.scaled(scr.scale), main: inside(main), subs: subs.into_iter().map(inside).collect(), subs_left, from_right, from_bottom }
}

/// Menu lines as the page reads them. `meta` by item id (`sub:<first item id>` for a submenu):
/// `{icon, color, onColor, letter}`.
fn lines_json(lines: &[Line], meta: &Value) -> Value {
    Value::Array(
        lines
            .iter()
            .map(|l| match l {
                Line::Item(id, text, on) => json!({"t": "item", "id": id, "text": text, "on": on, "meta": meta.get(id)}),
                Line::Check(id, text, checked, on) => json!({"t": "check", "id": id, "text": text, "on": on, "checked": checked, "meta": meta.get(id)}),
                Line::Sep => json!({"t": "sep"}),
                Line::Sub(text, inner) => {
                    // A submenu has no id: it takes the picture of its first item (an extension's icon).
                    let first = inner.iter().find_map(|l| match l {
                        Line::Item(id, ..) | Line::Check(id, ..) => Some(id.as_str()),
                        _ => None,
                    });
                    json!({"t": "sub", "first": first, "text": text, "on": true, "meta": first.and_then(|f| meta.get(format!("sub:{f}"))), "items": submenu_json(inner, meta)})
                }
            })
            .collect(),
    )
}

/// Submenus are one level deep: a submenu inside one becomes a caption with its items below.
fn submenu_json(lines: &[Line], meta: &Value) -> Value {
    let mut out = Vec::new();
    for l in lines {
        if let Line::Sub(text, inner) = l {
            out.push(json!({"t": "title", "text": text}));
            out.extend(submenu_json(inner, meta).as_array().cloned().unwrap_or_default());
            out.push(json!({"t": "sep"}));
        } else {
            out.extend(lines_json(std::slice::from_ref(l), meta).as_array().cloned().unwrap_or_default());
        }
    }
    out.into()
}

/// A row of the address suggestions (`suggest.rs`).
pub struct Row {
    pub url: String,
    pub text: String,
    /// Shown at the end of the row: the address, or what Enter does.
    pub note: String,
    /// Icon name in `menu.html`.
    pub pic: &'static str,
}

fn rows_json(rows: &[Row]) -> Value {
    rows.iter().enumerate().map(|(i, r)| json!({"t": "item", "id": format!("go:{i}"), "on": true, "text": r.text, "note": r.note, "pic": r.pic})).collect()
}

struct Open {
    anchor: Anchor,
    lines: Vec<Line>,
    started: Instant,
    placed: bool,
}

pub struct Popup {
    win: Window,
    view: Option<WebView>,
    /// The page is loaded and answers.
    ready: bool,
    open: Option<Open>,
    closing: Option<Instant>,
    /// Which menu is open or was closed last (its button toggles it).
    key: String,
    closed_at: Option<Instant>,
    /// Addresses of the suggestion rows.
    rows: Vec<String>,
    /// Menus shown since start (smoke test).
    pub shown: u32,
    #[cfg(target_os = "macos")]
    glass: Vec<mac::Glass>,
}

impl Popup {
    /// The hidden window (before the event loop runs; `App` has no window target).
    pub fn create(target: &EventLoopWindowTarget<Ev>, main: &Window) -> Option<Popup> {
        // A see-through webview needs a private WebKit key: the App Store build has native menus.
        if cfg!(feature = "mas") || std::env::var("FERROW_NATIVE_MENUS").is_ok_and(|v| v == "1") {
            return None;
        }
        let b = WindowBuilder::new()
            .with_title("Menu")
            .with_decorations(false)
            .with_resizable(false)
            .with_visible(false)
            .with_transparent(true)
            .with_inner_size(tao::dpi::LogicalSize::new(360.0, 420.0));
        #[cfg(target_os = "macos")]
        let b = {
            use tao::platform::macos::WindowBuilderExtMacOS;
            let _ = main;
            b.with_has_shadow(false).with_focused(false).with_focusable(false).with_automatic_window_tabbing(false)
        };
        #[cfg(windows)]
        let b = {
            use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
            b.with_owner_window(main.hwnd()).with_skip_taskbar(true).with_undecorated_shadow(false)
        };
        let win = match b.build(target) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("ferrow: menu window: {e}");
                return None;
            }
        };
        #[cfg(windows)]
        win::plain_frame(&win);
        Some(Popup {
            win,
            view: None,
            ready: false,
            open: None,
            closing: None,
            key: String::new(),
            closed_at: None,
            rows: Vec::new(),
            shown: 0,
            #[cfg(target_os = "macos")]
            glass: Vec::new(),
        })
    }

    /// Loads the menu page into the hidden window (once, after the chrome is up).
    pub fn prewarm(&mut self, ctx: &mut WebContext, proxy: &EventLoopProxy<Ev>) {
        if self.view.is_some() {
            return;
        }
        let p = proxy.clone();
        let b = crate::profiles::builder(WebViewBuilder::new_with_web_context(ctx));
        #[cfg(windows)]
        let b = {
            use wry::WebViewBuilderExtWindows;
            // Same value on every webview of this data folder (WebView2 requires it).
            b.with_browser_extensions_enabled(true)
        };
        #[cfg(target_os = "macos")]
        let b = {
            use wry::WebViewBuilderExtDarwin;
            let p = proxy.clone();
            b.with_on_web_content_process_terminate_handler(move || {
                let _ = p.send_event(Ev::Popup(r#"{"t":"gone"}"#.into()));
            })
        };
        let built = b
            .with_transparent(true)
            .with_focused(false)
            .with_accept_first_mouse(true)
            .with_html(MENU_HTML)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p.send_event(Ev::Popup(req.body().clone()));
            })
            .build(&self.win);
        match built {
            Ok(v) => self.view = Some(v),
            Err(e) => return eprintln!("ferrow: menu webview: {e}"),
        }
        #[cfg(target_os = "macos")]
        {
            mac::monitors(&self.win, proxy.clone());
            if look::glass_mode() == "native" {
                self.glass = (0..2).filter_map(|_| mac::Glass::new(&self.win)).collect();
            }
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn eval(&self, js: &str) {
        if let Some(v) = &self.view {
            let _ = v.evaluate_script(js);
        }
    }

    /// Starts closing: the page fades the menu out and answers `closed`.
    pub fn close(&mut self) {
        if self.open.take().is_some() {
            OPEN.store(false, Ordering::Relaxed);
            self.closing = Some(Instant::now());
            self.closed_at = Some(Instant::now());
            self.eval("M.close()");
            #[cfg(target_os = "macos")]
            self.glass.iter_mut().for_each(|g| g.set(None, &self.win));
        }
    }

    fn hide(&mut self) {
        self.closing = None;
        #[cfg(target_os = "macos")]
        {
            self.glass.iter_mut().for_each(mac::Glass::hide);
            mac::order_out(&self.win);
        }
        #[cfg(not(target_os = "macos"))]
        self.win.set_visible(false);
    }

    /// The button of the open menu was clicked again: the mouse press already closed the menu, so
    /// the click must not open it once more.
    fn toggled(&mut self, key: &str) -> bool {
        if self.key != key {
            return false;
        }
        if self.open.is_some() {
            self.close();
            return true;
        }
        self.closed_at.take().is_some_and(|t| t.elapsed() < Duration::from_millis(350))
    }
}

impl App {
    /// Loads the menu page once the toolbar is up.
    pub fn popup_prewarm(&mut self) {
        if let Some(p) = &mut self.popup {
            p.prewarm(&mut self.ctx, &self.proxy);
        }
    }

    /// Anchor of a toolbar button: `rect` = its box in the toolbar webview ("x,y,w,h", CSS px);
    /// the pointer when there is none.
    pub fn button_anchor(&self, rect: &str) -> Anchor {
        let r: Vec<f64> = rect.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        let &[x, y, w, h] = r.as_slice() else { return Anchor::cursor() };
        let (win, css) = (screen::content(&self.window), screen::css(&self.window));
        // Layout rects are physical px of the window.
        let unit = css / self.window.scale_factor().max(0.1);
        let bar = self.layout().chrome;
        Anchor { rect: R::new(win.x + f64::from(bar.x) * unit + x * css, win.y + f64::from(bar.y) * unit + y * css, w * css, h * css), button: true }
    }

    /// Opens a menu. `key` names it (its own button closes it again); picks go to [`App::on_menu`].
    pub fn show_menu(&mut self, key: &str, anchor: Anchor, lines: Vec<Line>, meta: Value) {
        let dark = crate::shell::is_dark(&self.window);
        let Some(p) = self.popup.as_mut().filter(|p| p.ready) else { return self.native_menu(&lines) };
        // Only buttons toggle; a right click always opens.
        if anchor.button && p.toggled(key) {
            return;
        }
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let data = json!({
            "gen": generation, "items": lines_json(&lines, &meta), "dark": dark, "look": self.look.json(),
            "glass": cfg!(target_os = "macos") && look::glass_mode() == "native", "mac": cfg!(target_os = "macos"),
        });
        p.key = key.to_string();
        LIST.store(false, Ordering::Relaxed);
        p.closing = None;
        p.eval(&format!("M.open({data})"));
        p.open = Some(Open { anchor, lines, started: Instant::now(), placed: false });
    }

    /// Address suggestions below the field at `rect`. The field keeps the keyboard: the list only
    /// shows rows, so it needs a window that never takes the focus (macOS).
    pub fn show_list(&mut self, rect: &str, rows: Vec<Row>, max: usize) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let (dark, anchor) = (crate::shell::is_dark(&self.window), self.button_anchor(rect));
        let width = anchor.rect.w / screen::css(&self.window);
        let Some(p) = self.popup.as_mut().filter(|p| p.ready && anchor.button) else { return };
        p.rows = rows.iter().map(|r| r.url.clone()).collect();
        if p.key == LIST_KEY && p.open.is_some() {
            return p.eval(&format!("M.list({})", rows_json(&rows)));
        }
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let data = json!({
            "gen": generation, "items": rows_json(&rows), "list": {"w": width, "max": max}, "dark": dark, "look": self.look.json(),
            "glass": look::glass_mode() == "native", "mac": true,
        });
        p.key = LIST_KEY.into();
        LIST.store(true, Ordering::Relaxed);
        p.closing = None;
        p.eval(&format!("M.open({data})"));
        p.open = Some(Open { anchor, lines: Vec::new(), started: Instant::now(), placed: false });
    }

    /// The row the toolbar's arrow keys are on.
    pub fn mark_list(&self, row: u32) {
        if let Some(p) = self.popup.as_ref().filter(|p| p.key == LIST_KEY && p.open.is_some()) {
            p.eval(&format!("M.mark({row})"));
        }
    }

    pub fn close_list(&mut self) {
        if let Some(p) = self.popup.as_mut().filter(|p| p.key == LIST_KEY) {
            p.close();
        }
    }

    /// Fallback. Native menus are modal: a smoke run, where nobody picks, would hang in one.
    fn native_menu(&mut self, lines: &[Line]) {
        if self.smoke.is_none() {
            self.popup_lines(lines);
        }
    }

    /// Messages of the menu page and the event monitors.
    pub fn on_popup(&mut self, body: &str) {
        let Ok(m) = serde_json::from_str::<Value>(body) else { return };
        let Some(p) = &mut self.popup else { return };
        let generation = m["gen"].as_u64().unwrap_or(0);
        let current = generation == GENERATION.load(Ordering::Relaxed);
        match m["t"].as_str().unwrap_or("") {
            "ready" => p.ready = true,
            // The web process ended: native menus until the page is loaded again.
            "gone" => {
                p.ready = false;
                p.open = None;
                OPEN.store(false, Ordering::Relaxed);
                p.hide();
                if let Some(v) = &p.view {
                    let _ = v.load_html(MENU_HTML);
                }
            }
            "size" if current => {
                let Some(o) = p.open.as_mut().filter(|o| !o.placed) else { return };
                o.placed = true;
                let n = |v: &Value| v.as_f64().unwrap_or(0.0);
                let measure = Measure {
                    w: n(&m["w"]),
                    h: n(&m["h"]),
                    subs: m["subs"].as_array().into_iter().flatten().map(|s| (n(&s[0]), n(&s[1]), n(&s[2]))).collect(),
                };
                let a = o.anchor;
                let pl = place(&a, &measure, &screen::at(a.rect.x + a.rect.w / 2.0, a.rect.y + a.rect.h / 2.0));
                screen::set_frame(&p.win, pl.win);
                OPEN.store(true, Ordering::Relaxed);
                #[cfg(target_os = "macos")]
                mac::order_front(&p.win, &self.window);
                #[cfg(not(target_os = "macos"))]
                p.win.set_visible(true);
                #[cfg(windows)]
                {
                    p.win.set_focus();
                    if let Some(v) = &p.view {
                        let _ = v.focus();
                    }
                    win::keep_active_look(&self.window, true);
                    win::watch_foreground(&p.win, self.proxy.clone());
                }
                let arr = |r: &R| json!([r.x, r.y, r.w, r.h]);
                let css = screen::at(a.rect.x, a.rect.y).scale;
                p.eval(&format!(
                    "M.show({})",
                    json!({"gen": generation, "win": pl.win.w / css, "main": arr(&pl.main), "subs": pl.subs.iter().map(arr).collect::<Vec<_>>(), "left": pl.subs_left, "right": pl.from_right, "bottom": pl.from_bottom})
                ));
            }
            "shown" if current => p.shown += 1,
            // Boxes of the visible menus: the glass follows them.
            #[cfg(target_os = "macos")]
            "glass" if current && p.open.is_some() => {
                let rects: Vec<R> = serde_json::from_value::<Vec<[f64; 4]>>(m["rects"].clone()).unwrap_or_default().iter().map(|r| R::new(r[0], r[1], r[2], r[3])).collect();
                for (i, g) in p.glass.iter_mut().enumerate() {
                    g.set(rects.get(i).copied(), &p.win);
                }
            }
            #[cfg(target_os = "macos")]
            "move" if p.open.is_some() => {
                mac::MOVED.store(false, Ordering::Relaxed);
                let (w, at) = (screen::frame(&p.win), Anchor::cursor().rect);
                p.eval(&format!("M.point({},{})", at.x - w.x, at.y - w.y));
            }
            "key" if p.open.is_some() => p.eval(&format!("M.key({})", m["k"])),
            "dismiss" if !HOLD.load(Ordering::Relaxed) || m["force"] == true => p.close(),
            "closed" if current => {
                let id = m["id"].as_str().map(str::to_string);
                p.open = None;
                OPEN.store(false, Ordering::Relaxed);
                p.closed_at.get_or_insert(Instant::now());
                p.hide();
                #[cfg(windows)]
                self.popup_give_back_focus(id.is_some() || m["esc"] == true);
                if let Some(id) = id {
                    self.popup_pick(&id);
                }
            }
            _ => {}
        }
    }

    fn popup_pick(&mut self, id: &str) {
        if let Some(p) = &mut self.popup {
            p.closed_at = None; // a pick is not a toggle
            if let Some(n) = id.strip_prefix("go:") {
                let url = n.parse().ok().and_then(|n: usize| p.rows.get(n).cloned());
                return url.into_iter().for_each(|u| self.suggest_pick(&u));
            }
        }
        self.on_menu(id);
    }

    #[cfg(windows)]
    fn popup_give_back_focus(&mut self, by_user: bool) {
        win::keep_active_look(&self.window, false);
        if by_user {
            self.window.set_focus();
            if let Some(v) = self.active_view().filter(|_| self.tabs.get(self.active).is_some_and(|t| !crate::is_internal(&t.url))) {
                let _ = v.focus();
            }
        }
    }

    /// Closes an open menu (window moved, resized or not active any more).
    pub fn close_menu(&mut self) {
        if let Some(p) = &mut self.popup {
            p.close();
        }
    }

    /// Window events: claims the popup's own ones and closes the menu on events of the main
    /// window that end it. True = not an event of the main window.
    pub fn popup_window_event(&mut self, id: WindowId, event: &WindowEvent) -> bool {
        let Some(p) = &self.popup else { return false };
        if p.win.id() == id {
            return true;
        }
        let ends = match event {
            WindowEvent::Moved(_) | WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => true,
            // Windows: the popup has the focus while it is open (see `win::watch_foreground`).
            WindowEvent::Focused(false) => cfg!(target_os = "macos") && !HOLD.load(Ordering::Relaxed),
            _ => false,
        };
        if ends && p.is_open() {
            self.close_menu();
        }
        false
    }

    /// Once a second: a page that does not answer must not leave a dead menu behind.
    pub fn popup_tick(&mut self) {
        let Some(p) = &mut self.popup else { return };
        if p.closing.is_some_and(|t| t.elapsed() > Duration::from_millis(700)) {
            p.hide();
        }
        if p.open.as_ref().is_some_and(|o| !o.placed && o.started.elapsed() > Duration::from_millis(900)) {
            p.ready = false;
            if let Some(o) = p.open.take() {
                eprintln!("ferrow: the menu page does not answer, using native menus");
                if let Some(v) = &p.view {
                    let _ = v.load_html(MENU_HTML); // `ready` switches the own menus on again
                }
                if !o.lines.is_empty() {
                    self.native_menu(&o.lines);
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::atomic::{AtomicBool, Ordering};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, class, msg_send};
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use tao::event_loop::EventLoopProxy;
    use tao::window::Window;

    use super::{LIST, OPEN};
    use crate::Ev;
    use crate::screen::{self, R};

    /// A pointer move is on its way to the page (moves are not queued up).
    pub static MOVED: AtomicBool = AtomicBool::new(false);

    /// Blurred system material under one menu.
    pub struct Glass {
        view: Retained<NSVisualEffectView>,
        on: Option<R>,
    }

    impl Glass {
        pub fn new(win: &Window) -> Option<Glass> {
            let mtm = MainThreadMarker::new()?;
            let parent = screen::ns(win)?.contentView()?;
            let fx = NSVisualEffectView::initWithFrame(mtm.alloc(), NSRect::ZERO);
            fx.setMaterial(NSVisualEffectMaterial::Menu);
            fx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            fx.setState(NSVisualEffectState::Active);
            fx.setWantsLayer(true);
            // SAFETY: plain CALayer setters of the view's own layer, on the main thread.
            unsafe {
                let layer: Option<Retained<AnyObject>> = msg_send![&fx, layer];
                if let Some(l) = layer {
                    let _: () = msg_send![&l, setCornerRadius: 10.0f64];
                    let _: () = msg_send![&l, setMasksToBounds: true];
                }
            }
            fx.setHidden(true);
            fx.setAlphaValue(0.0);
            parent.addSubview_positioned_relativeTo(&fx, NSWindowOrderingMode::Below, None);
            Some(Glass { view: fx, on: None })
        }

        pub fn fade(&self, to: f64, seconds: f64) {
            // SAFETY: the standard AppKit animation calls on the main thread.
            unsafe {
                let ctx = class!(NSAnimationContext);
                let _: () = msg_send![ctx, beginGrouping];
                let cur: Retained<AnyObject> = msg_send![ctx, currentContext];
                let _: () = msg_send![&cur, setDuration: seconds];
                let anim: Retained<AnyObject> = msg_send![&self.view, animator];
                let _: () = msg_send![&anim, setAlphaValue: to];
                let _: () = msg_send![ctx, endGrouping];
            }
        }

        /// Puts the glass under a menu box (CSS px in the popup window), or fades it out.
        pub fn set(&mut self, r: Option<R>, win: &Window) {
            let Some(r) = r else {
                if self.on.take().is_some() {
                    self.fade(0.0, 0.09);
                }
                return;
            };
            if self.on == Some(r) {
                return; // already there (only the submenu changed)
            }
            let h = screen::frame(win).h;
            self.view.setFrame(NSRect::new(NSPoint::new(r.x, h - r.y - r.h), NSSize::new(r.w, r.h)));
            self.view.setHidden(false);
            self.view.setAlphaValue(0.0);
            self.on = Some(r);
            self.fade(1.0, 0.13);
        }

        pub fn hide(&mut self) {
            self.on = None;
            self.view.setHidden(true);
            self.view.setAlphaValue(0.0);
        }
    }

    /// Shows the popup over the main window without taking key status. As its child window it
    /// follows the main window into a full-screen space.
    pub fn order_front(win: &Window, main: &Window) {
        if let (Some(w), Some(m)) = (screen::ns(win), screen::ns(main)) {
            // SAFETY: both windows live as long as the app; removed again in `order_out`.
            unsafe { m.addChildWindow_ordered(w, NSWindowOrderingMode::Above) };
            w.orderFront(None);
        }
    }

    pub fn order_out(win: &Window) {
        if let Some(w) = screen::ns(win) {
            if let Some(p) = w.parentWindow() {
                p.removeChildWindow(w);
            }
            w.orderOut(None);
        }
    }

    /// Keys, pointer moves and outside clicks while a menu is open. The popup is never the key
    /// window, so WebKit gets neither keys nor hover for it.
    pub fn monitors(win: &Window, proxy: EventLoopProxy<Ev>) {
        let Some(num) = screen::ns(win).map(|w| w.windowNumber()) else { return };
        let p = proxy.clone();
        let send = move |p: &EventLoopProxy<Ev>, s: String| {
            let _ = p.send_event(Ev::Popup(s));
        };
        let block = RcBlock::new(move |e: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            let pass = e.as_ptr();
            if !OPEN.load(Ordering::Relaxed) {
                return pass;
            }
            // SAFETY: AppKit passes a valid event for the duration of the call.
            let ev = unsafe { e.as_ref() };
            let kind = ev.r#type();
            // Suggestions: the address field has the keys and closes the list itself.
            if kind == NSEventType::KeyDown && LIST.load(Ordering::Relaxed) {
                return pass;
            }
            if kind == NSEventType::KeyDown {
                if ev.modifierFlags().contains(NSEventModifierFlags::Command) {
                    send(&p, r#"{"t":"dismiss"}"#.into()); // a shortcut ends the menu and still works
                    return pass;
                }
                let k = match ev.keyCode() {
                    125 => "ArrowDown".to_string(),
                    126 => "ArrowUp".into(),
                    123 => "ArrowLeft".into(),
                    124 => "ArrowRight".into(),
                    36 | 76 => "Enter".into(),
                    49 => " ".into(),
                    53 => "Escape".into(),
                    115 => "Home".into(),
                    119 => "End".into(),
                    48 => "Tab".into(),
                    _ => ev.charactersIgnoringModifiers().map(|s| s.to_string()).unwrap_or_default(),
                };
                send(&p, serde_json::json!({"t": "key", "k": k}).to_string());
                return std::ptr::null_mut();
            }
            if kind == NSEventType::MouseMoved {
                if !MOVED.swap(true, Ordering::Relaxed) {
                    send(&p, r#"{"t":"move"}"#.into());
                }
            } else if ev.windowNumber() != num {
                send(&p, r#"{"t":"dismiss"}"#.into());
            }
            pass
        });
        let down = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        if let Some(m) = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(down | NSEventMask::KeyDown | NSEventMask::MouseMoved, &block) } {
            std::mem::forget(m);
        }
        let outside = RcBlock::new(move |_e: std::ptr::NonNull<NSEvent>| {
            if OPEN.load(Ordering::Relaxed) {
                let _ = proxy.send_event(Ev::Popup(r#"{"t":"dismiss"}"#.into()));
            }
        });
        if let Some(m) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(down, &outside) {
            std::mem::forget(m);
        }
    }
}

#[cfg(windows)]
mod win {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use tao::event_loop::EventLoopProxy;
    use tao::platform::windows::WindowExtWindows;
    use tao::window::Window;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SendMessageW, WM_NCACTIVATE};

    use super::{GENERATION, OPEN};
    use crate::Ev;

    /// The page draws corners and shadow itself: no Windows 11 rounding and border on the
    /// (transparent) window. Older Windows does not know the attributes and ignores them.
    pub fn plain_frame(w: &Window) {
        let hwnd = HWND(w.hwnd() as _);
        unsafe {
            let corner = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const _, size_of_val(&corner) as u32);
            let none = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const _ as *const _, size_of_val(&none) as u32);
        }
    }

    /// The main window lost the activation to its own menu: it keeps the active frame and Mica.
    /// `on` = false after the menu closed: the real state again.
    pub fn keep_active_look(main: &Window, on: bool) {
        let hwnd = HWND(main.hwnd() as _);
        unsafe {
            let active = on || GetForegroundWindow() == hwnd;
            SendMessageW(hwnd, WM_NCACTIVATE, Some(WPARAM(active as usize)), Some(LPARAM(0)));
        }
    }

    /// Closes the menu when another window becomes active. tao's focus events cannot tell: they
    /// also fire when the popup's own webview takes the keyboard focus.
    pub fn watch_foreground(popup: &Window, proxy: EventLoopProxy<Ev>) {
        let hwnd = popup.hwnd();
        let generation = GENERATION.load(Ordering::Relaxed);
        std::thread::spawn(move || {
            let (mut seen, mut waited) = (false, 0);
            while OPEN.load(Ordering::Relaxed) && GENERATION.load(Ordering::Relaxed) == generation {
                std::thread::sleep(Duration::from_millis(40));
                waited += 40;
                let front = unsafe { GetForegroundWindow() }.0 as isize == hwnd as isize;
                seen |= front;
                if !front && (seen || waited > 600) {
                    let _ = proxy.send_event(Ev::Popup(r#"{"t":"dismiss"}"#.into()));
                    break;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Screen = Screen { work: R { x: 0.0, y: 25.0, w: 1920.0, h: 1000.0 }, scale: 1.0 };

    fn size(w: f64, h: f64, subs: &[(f64, f64, f64)]) -> Measure {
        Measure { w, h, subs: subs.to_vec() }
    }

    fn button(x: f64, y: f64) -> Anchor {
        Anchor { rect: R::new(x, y, 34.0, 34.0), button: true }
    }

    fn cursor(x: f64, y: f64) -> Anchor {
        Anchor { rect: R::new(x, y, 0.0, 0.0), button: false }
    }

    /// Menu box on the screen, CSS px.
    fn on_screen(p: &Placed, scr: &Screen) -> R {
        let w = p.win.scaled(1.0 / scr.scale);
        R::new(w.x + p.main.x, w.y + p.main.y, p.main.w, p.main.h)
    }

    #[test]
    fn button_menu_hangs_under_the_button_edge() {
        let p = place(&button(1500.0, 90.0), &size(260.0, 400.0, &[]), &HD);
        assert_eq!(on_screen(&p, &HD), R::new(1534.0 - 260.0, 130.0, 260.0, 400.0));
        assert!(p.from_right && !p.from_bottom);
        // Left half of the screen: left edges line up.
        let p = place(&button(100.0, 90.0), &size(260.0, 400.0, &[]), &HD);
        assert_eq!(on_screen(&p, &HD).x, 100.0);
        // Window low on the screen: above the button.
        let p = place(&button(1500.0, 900.0), &size(260.0, 400.0, &[]), &HD);
        assert_eq!(on_screen(&p, &HD).bottom(), 894.0);
        assert!(p.from_bottom);
    }

    #[test]
    fn cursor_menu_flips_and_stays_inside() {
        assert_eq!(on_screen(&place(&cursor(400.0, 300.0), &size(220.0, 150.0, &[]), &HD), &HD), R::new(400.0, 300.0, 220.0, 150.0));
        let p = place(&cursor(1900.0, 1000.0), &size(220.0, 150.0, &[]), &HD);
        assert_eq!(on_screen(&p, &HD), R::new(1680.0, 850.0, 220.0, 150.0));
        assert!(p.from_right && p.from_bottom);
        // Taller than the screen: the page scrolls inside the work area.
        let b = on_screen(&place(&cursor(10.0, 500.0), &size(220.0, 3000.0, &[]), &HD), &HD);
        assert_eq!((b.y, b.h), (33.0, 984.0));
    }

    #[test]
    fn submenus_open_on_the_side_with_room_and_inside_the_window() {
        let m = size(260.0, 400.0, &[(100.0, 300.0, 200.0), (380.0, 200.0, 900.0)]);
        let p = place(&cursor(400.0, 100.0), &m, &HD);
        assert!(!p.subs_left);
        assert_eq!(p.subs[0].x, p.main.right() + 4.0);
        assert_eq!(p.subs[0].y, p.main.y + 94.0);
        let p = place(&button(1850.0, 90.0), &m, &HD);
        assert!(p.subs_left);
        assert_eq!(p.subs[0].right(), p.main.x - 4.0);
        for q in [&p.main, &p.subs[0], &p.subs[1]] {
            assert!(q.x >= PAD - 1.0 && q.y >= PAD - 1.0 && q.right() + PAD <= p.win.w + 1.0 && q.bottom() + PAD <= p.win.h + 1.0, "{q:?} {p:?}");
        }
        // The long one is pushed up to fit the work area.
        assert!(p.win.y + p.subs[1].bottom() <= HD.work.bottom() - 8.0 + 0.1);
    }

    #[test]
    fn second_monitor_with_its_own_scale() {
        // Windows: a 4K monitor at 200 % left of the primary one, physical px.
        let scr = Screen { work: R::new(-3840.0, 0.0, 3840.0, 2080.0), scale: 2.0 };
        let a = Anchor { rect: R::new(-200.0, 100.0, 68.0, 68.0), button: true };
        let p = place(&a, &size(260.0, 400.0, &[]), &scr);
        let b = on_screen(&p, &scr);
        assert_eq!(b.right() * 2.0, -132.0);
        assert_eq!(b.y * 2.0, 180.0);
        assert_eq!(p.win.w, (260.0 + 2.0 * PAD) * 2.0);
    }

    #[test]
    fn lines_keep_ids_states_and_order() {
        let l = [
            Line::Item("main:new".into(), "New tab".into(), true),
            Line::Sep,
            Line::Check("profile:open:work".into(), "Work".into(), true, false),
            Line::Sub("uBO".into(), vec![Line::Item("ext:action:abc".into(), "Open".into(), true)]),
        ];
        let j = lines_json(&l, &json!({"sub:ext:action:abc": {"letter": "u"}}));
        assert_eq!(j[0]["id"], "main:new");
        assert_eq!(j[1]["t"], "sep");
        assert_eq!((j[2]["checked"].as_bool(), j[2]["on"].as_bool()), (Some(true), Some(false)));
        assert_eq!(j[3]["items"][0]["id"], "ext:action:abc");
        assert_eq!(j[3]["meta"]["letter"], "u");
        // A submenu in a submenu: caption and items in place.
        let l = [Line::Sub("Profiles".into(), vec![Line::Sub("Link to".into(), vec![Line::Item("profile:signin:w".into(), "Work".into(), true)]), Line::Item("profile:add".into(), "Add".into(), true)])];
        let j = lines_json(&l, &Value::Null);
        let kinds: Vec<_> = j[0]["items"].as_array().unwrap().iter().map(|i| i["t"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["title", "item", "sep", "item"]);
        assert_eq!(j[0]["items"][1]["id"], "profile:signin:w");
    }
}
