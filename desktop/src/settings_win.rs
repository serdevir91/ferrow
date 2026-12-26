//! The settings window: one per profile (one process = one profile), opened from the menus,
//! Cmd/Ctrl+comma and every "open settings at …" link. It shows `ferrow://settings/`
//! (`settings.html`); the page's messages take the same path as before ([`App::on_tab_ipc`]).
//!
//! The window is created hidden at start (`App` has no window target later) and its webview when
//! settings open; it is shown when the page has its first state (`settingsShown`), so it never
//! appears empty or white. Closing hides the window and drops the webview.

use std::path::Path;
use std::time::{Duration, Instant};

use tao::event::WindowEvent;
use tao::event_loop::EventLoopWindowTarget;
use tao::window::{Theme, Window, WindowBuilder, WindowId};
use wry::http::Request;
use wry::{NewWindowResponse, WebView, WebViewBuilder};

use crate::screen::{self, R};
use crate::{App, Ev, Msg, SETTINGS, Session, look};

/// First size and smallest size, CSS px.
const SIZE: (f64, f64) = (1020.0, 700.0);
const MIN: (f64, f64) = (640.0, 420.0);

pub struct SettingsWin {
    win: Window,
    view: Option<WebView>,
    /// Waiting for the page's first state since.
    opening: Option<Instant>,
    /// Section to open once the page is ready.
    section: String,
    /// Moved or resized since the last save.
    dirty: bool,
    /// Times the page reported its first state (smoke test).
    pub shown: u32,
}

impl SettingsWin {
    pub fn create(target: &EventLoopWindowTarget<Ev>, main: &Window) -> Option<SettingsWin> {
        let b = WindowBuilder::new()
            .with_title("Settings")
            .with_visible(false)
            .with_inner_size(tao::dpi::LogicalSize::new(SIZE.0, SIZE.1))
            .with_min_inner_size(tao::dpi::LogicalSize::new(MIN.0, MIN.1));
        #[cfg(target_os = "macos")]
        let b = {
            use tao::platform::macos::WindowBuilderExtMacOS;
            let _ = main;
            b.with_focused(false).with_automatic_window_tabbing(false).with_titlebar_transparent(true).with_title_hidden(true).with_fullsize_content_view(true)
        };
        // Owned by the main window: above it, no own taskbar button, minimized with it.
        #[cfg(windows)]
        let b = {
            use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
            b.with_owner_window(main.hwnd())
        };
        let win = b.build(target).map_err(|e| eprintln!("ferrow: settings window: {e}")).ok()?;
        #[cfg(target_os = "macos")]
        if let Some(w) = screen::ns(&win) {
            use objc2_app_kit::{NSWindowAnimationBehavior, NSWindowCollectionBehavior};
            // The system's own open and close animation; opens in the main window's space, also
            // over a full-screen one.
            w.setAnimationBehavior(NSWindowAnimationBehavior::DocumentWindow);
            w.setCollectionBehavior(NSWindowCollectionBehavior::MoveToActiveSpace | NSWindowCollectionBehavior::FullScreenAuxiliary);
        }
        Some(SettingsWin { win, view: None, opening: None, section: String::new(), dirty: false, shown: 0 })
    }

    pub fn eval(&self, js: &str) {
        if let Some(v) = &self.view {
            let _ = v.evaluate_script(js);
        }
    }

    /// The value of `js` as JSON into a file (`ui_test.rs`).
    pub fn get(&self, js: &str, out: std::path::PathBuf) {
        if let Some(v) = &self.view {
            let _ = v.evaluate_script_with_callback(js, move |r| drop(std::fs::write(&out, r)));
        }
    }

    pub fn is_open(&self) -> bool {
        self.view.is_some()
    }

    fn visible(&self) -> bool {
        self.view.is_some() && self.opening.is_none()
    }
}

/// Saved window position, screen units.
fn load_frame(data: &Path) -> Option<R> {
    let r: R = serde_json::from_slice(&std::fs::read(data.join("settings-window.json")).ok()?).ok()?;
    (r.w >= 200.0 && r.h >= 200.0 && [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite())).then_some(r)
}

/// Section of a `ferrow://settings/#section` address; `None` for other pages.
pub fn section_of(url: &str) -> Option<&str> {
    let rest = url.strip_prefix(SETTINGS.trim_end_matches('/'))?;
    if !rest.is_empty() && !rest.starts_with(['/', '#', '?']) {
        return None;
    }
    let s = rest.split_once('#').map(|(_, s)| s).unwrap_or("");
    Some(if s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') { s } else { "" })
}

/// Saved tabs as (address, title, locked) without old settings tabs, and the tab to activate.
pub fn session_tabs(s: &Session) -> (Vec<(String, String, bool)>, usize) {
    let keep = |u: &str| section_of(u).is_none();
    let active = s.tabs.iter().take(s.active).filter(|u| keep(u)).count();
    let tabs: Vec<_> = s.tabs.iter().enumerate().filter(|(_, u)| keep(u)).map(|(i, u)| (u.clone(), s.titles.get(i).cloned().unwrap_or_default(), s.locked.get(i).copied().unwrap_or(false))).collect();
    let active = active.min(tabs.len().saturating_sub(1));
    (tabs, active)
}

impl App {
    /// Opens the settings window at a section ("" = where it is), or brings it to the front.
    pub fn open_settings_at(&mut self, section: &str) {
        self.close_menu();
        let dark = crate::shell::is_dark(&self.window);
        let Some(s) = &mut self.settings else { return };
        if s.view.is_some() {
            if s.opening.is_some() {
                s.section = section.to_string();
            } else {
                if !section.is_empty() {
                    s.eval(&format!("window.F&&F.goto('{section}')"));
                }
                s.win.set_minimized(false);
                s.win.set_focus();
            }
            return;
        }
        // Where it was, or centred over the main window; always fully on a monitor.
        let main = screen::frame(&self.window);
        let r = load_frame(&self.data).unwrap_or_else(|| {
            let css = screen::css(&self.window);
            screen::centred(SIZE.0 * css, SIZE.1 * css, main)
        });
        let scr = screen::at(r.x + r.w / 2.0, r.y + r.h / 2.0);
        screen::set_frame(&s.win, screen::clamp_into(r, scr.work));
        s.section = section.to_string();
        s.dirty = false;
        s.paint(dark);
        let (p, p2, p3) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let b = crate::profiles::builder(WebViewBuilder::new_with_web_context(&mut self.ctx));
        #[cfg(windows)]
        let b = {
            use wry::WebViewBuilderExtWindows;
            // Same value on every webview of this data folder (WebView2 requires it).
            b.with_browser_extensions_enabled(true)
        };
        let glass = cfg!(target_os = "macos") && look::glass_mode() == "native";
        let b = if glass { b.with_transparent(true) } else { b.with_background_color(page_color(dark)) };
        let built = b
            .with_custom_protocol("ferrow".into(), crate::serve)
            .with_initialization_script(&format!("window.FERROW_SETTINGS={{glass:{glass},mac:{},mas:{},store:{}}};", cfg!(target_os = "macos"), cfg!(feature = "mas"), crate::update::store_package()))
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p.send_event(Ev::Settings(req.body().clone(), req.uri().to_string()));
            })
            // Only the settings page lives here: links open as tabs.
            .with_navigation_handler(move |url| {
                let own = section_of(&crate::logical_url(&url)).is_some() || url.starts_with("about:");
                if !own {
                    let _ = p2.send_event(Ev::Open(url, 0));
                }
                own
            })
            .with_new_window_req_handler(move |url, _| {
                let _ = p3.send_event(Ev::Open(url, 0));
                NewWindowResponse::Deny
            })
            .with_url(crate::load_target(SETTINGS))
            .build(&s.win);
        match built {
            Ok(v) => {
                s.view = Some(v);
                s.opening = Some(Instant::now());
                #[cfg(target_os = "macos")]
                if glass {
                    backdrop(&s.win);
                }
            }
            Err(e) => eprintln!("ferrow: settings webview: {e}"),
        }
    }

    /// The settings window is the active one (its shortcuts must not reach the tabs).
    pub fn settings_focused(&self) -> bool {
        self.settings.as_ref().is_some_and(|s| s.visible() && s.win.is_focused())
    }

    pub fn close_settings(&mut self) {
        self.save_settings_frame();
        let Some(s) = &mut self.settings else { return };
        let was = s.visible();
        s.win.set_visible(false);
        s.view = None;
        s.opening = None;
        if was {
            self.window.set_focus();
        }
    }

    pub fn save_settings_frame(&mut self) {
        let Some(s) = self.settings.as_mut().filter(|s| s.dirty && s.visible()) else { return };
        s.dirty = false;
        if s.win.is_minimized() || s.win.is_maximized() || s.win.fullscreen().is_some() {
            return;
        }
        if let Ok(j) = serde_json::to_string(&screen::frame(&s.win)) {
            let _ = crate::system::write_atomic(&self.data.join("settings-window.json"), j.as_bytes());
        }
    }

    /// Messages of the settings page.
    pub fn on_settings_ipc(&mut self, body: &str, uri: &str) {
        let Ok(m) = serde_json::from_str::<Msg>(body) else { return };
        if section_of(&crate::logical_url(uri)).is_none() {
            return;
        }
        match m.t.as_str() {
            "settingsReady" => {
                if let Some(s) = self.settings.as_mut().filter(|s| !s.section.is_empty()) {
                    let js = format!("F.goto('{}',true)", std::mem::take(&mut s.section));
                    s.eval(&js);
                }
                self.render_settings();
            }
            "settingsShown" => {
                if let Some(s) = &mut self.settings {
                    s.shown += 1;
                }
                self.show_settings();
            }
            "winClose" => self.close_settings(),
            "winDrag" => {
                if let Some(s) = &self.settings {
                    let _ = s.win.drag_window();
                }
            }
            "winMax" => {
                if let Some(s) = &self.settings {
                    s.win.set_maximized(!s.win.is_maximized());
                }
            }
            _ => {
                let before = (self.tabs.len(), self.tabs.get(self.active).map(|t| t.id));
                self.on_tab_ipc(0, body, uri);
                if m.t == "dl" {
                    self.render_settings(); // the new folder or number of connections
                }
                // The click opened or switched to a tab: bring it to the front.
                if before != (self.tabs.len(), self.tabs.get(self.active).map(|t| t.id)) {
                    self.window.set_focus();
                }
            }
        }
    }

    fn show_settings(&mut self) {
        let Some(s) = self.settings.as_mut().filter(|s| s.opening.is_some()) else { return };
        s.opening = None;
        s.win.set_visible(true);
        s.win.set_focus();
        if let Some(v) = &s.view {
            let _ = v.focus();
        }
        s.eval("F.shown()");
    }

    /// Window events; true = it was the settings window (closing it never quits Ferrow).
    pub fn settings_window_event(&mut self, id: WindowId, event: &WindowEvent) -> bool {
        let Some(s) = self.settings.as_mut().filter(|s| s.win.id() == id) else { return false };
        match event {
            WindowEvent::CloseRequested => self.close_settings(),
            WindowEvent::Moved(_) | WindowEvent::Resized(_) => s.dirty |= s.visible(),
            _ => {}
        }
        true
    }

    /// Once a second: save a new position; show the window even if the page did not report.
    pub fn settings_tick(&mut self) {
        self.save_settings_frame();
        if self.settings.as_ref().is_some_and(|s| s.opening.is_some_and(|t| t.elapsed() > Duration::from_secs(2))) {
            self.show_settings();
        }
    }

    /// Applies a changed look to the open window.
    pub fn settings_look(&self, js: &str) {
        if let Some(s) = self.settings.as_ref().filter(|s| s.is_open()) {
            s.eval(js);
            s.paint(crate::shell::is_dark(&self.window));
        }
    }
}

impl SettingsWin {
    /// Title bar theme and the colour behind the page.
    fn paint(&self, dark: bool) {
        // macOS: the theme is set for the whole app (`shell::apply_window_theme`).
        if !cfg!(target_os = "macos") {
            self.win.set_theme(Some(if dark { Theme::Dark } else { Theme::Light }));
        }
        self.win.set_background_color(Some(page_color(dark)));
        if cfg!(windows) {
            if let Some(v) = &self.view {
                let _ = v.set_background_color(page_color(dark));
            }
        }
    }
}

/// `--bg` of the internal pages (`look::page_css`).
pub fn page_color(dark: bool) -> (u8, u8, u8, u8) {
    if dark { (0x10, 0x12, 0x15, 255) } else { (0xf4, 0xf1, 0xec, 255) }
}

/// Blurred desktop behind the section list (the page is transparent there).
#[cfg(target_os = "macos")]
fn backdrop(win: &Window) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode};
    let (Some(mtm), Some(view)) = (MainThreadMarker::new(), screen::ns(win).and_then(|w| w.contentView())) else { return };
    let fx = NSVisualEffectView::initWithFrame(mtm.alloc(), view.bounds());
    fx.setMaterial(NSVisualEffectMaterial::Sidebar);
    fx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    fx.setState(NSVisualEffectState::FollowsWindowActiveState);
    fx.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    view.addSubview_positioned_relativeTo(&fx, NSWindowOrderingMode::Below, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_addresses() {
        assert_eq!(section_of("ferrow://settings/"), Some(""));
        assert_eq!(section_of("ferrow://settings"), Some(""));
        assert_eq!(section_of("ferrow://settings/#profiles-add"), Some("profiles-add"));
        assert_eq!(section_of("ferrow://settings/#x');alert(1)//"), Some(""));
        assert_eq!(section_of("ferrow://settingsx/"), None);
        assert_eq!(section_of("https://example.com/#ferrow://settings/"), None);
    }

    #[test]
    fn old_settings_tabs_are_dropped_from_a_session() {
        let s = |tabs: &[&str], active, locked: &[bool]| Session { tabs: tabs.iter().map(|t| t.to_string()).collect(), active, titles: Vec::new(), locked: locked.to_vec() };
        let a = "https://a.example/";
        let b = "https://b.example/";
        let set = "ferrow://settings/#sync";
        // The active tab stays the same tab; lock flags stay with their tabs.
        assert_eq!(session_tabs(&s(&[set, a, b], 2, &[false, false, true])), (vec![(a.into(), String::new(), false), (b.into(), String::new(), true)], 1));
        // The settings tab itself was active: its neighbour.
        assert_eq!(session_tabs(&s(&[a, set], 1, &[])), (vec![(a.into(), String::new(), false)], 0));
        assert_eq!(session_tabs(&s(&[set, a, b], 0, &[])).1, 0);
        // Nothing but settings: no tabs (a new tab opens).
        assert_eq!(session_tabs(&s(&["ferrow://settings/"], 0, &[true])), (vec![], 0));
        assert_eq!(session_tabs(&s(&[a, b], 9, &[])).1, 1);
    }
}
