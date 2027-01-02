//! UI checks: the smoke test's menu and settings step, and menus and the settings window driven
//! from a file, for screenshots and checks without touching the mouse. Only with `FERROW_DATA` (a test folder) and `FERROW_UI_TEST=1`: once a second
//! `<data>/ui-test` is read and deleted, one command per line:
//! `ui <JSON>` (toolbar message), `bar-js <JS>` / `menu <JS>` / `settings-js <JS>` (run in that page),
//! `settings [section]`, `pointer x,y` (right-click menus open there, CSS px in the toolbar view),
//! `dl-js <JS>` (downloads panel and page), `get bar|panel|tab|settings <JS>` (its value as JSON in `<data>/ui-out`),
//! `key <command>` (`nav.rs`), `press <letter>` (macOS: Cmd + it, a capital with Shift, as if typed: menu bar first), `hold` (menus stay open while the window is not active), `size w,h` (main window).

use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::App;

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FERROW_DATA").is_some() && std::env::var("FERROW_UI_TEST").is_ok_and(|v| v == "1"))
}

impl App {
    pub fn ui_test_tick(&mut self) {
        if !on() {
            return;
        }
        let file = self.data.join("ui-test");
        let Ok(text) = std::fs::read_to_string(&file) else { return };
        let _ = std::fs::remove_file(&file);
        for line in text.lines() {
            let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
            match cmd {
                "ui" => self.on_ui(arg),
                "bar-js" => drop(self.ui.evaluate_script(arg)),
                "dl-js" => self.downloads_js(arg),
                "get" => {
                    let (from, js) = arg.split_once(' ').unwrap_or((arg, ""));
                    let view = match from {
                        "bar" => Some(&self.ui),
                        "panel" => self.views.panel.as_ref(),
                        _ => self.active_view(),
                    };
                    let out = self.data.join("ui-out");
                    if let ("settings", Some(w)) = (from, &self.settings) {
                        w.get(js, out);
                        continue;
                    }
                    if let Some(v) = view {
                        let _ = v.evaluate_script_with_callback(js, move |r| drop(std::fs::write(&out, r)));
                    }
                }
                "menu" => {
                    if let Some(p) = &self.popup {
                        p.eval(arg);
                    }
                }
                "settings" => self.open_settings_at(arg),
                "settings-js" => {
                    if let Some(w) = &self.settings {
                        w.eval(arg);
                    }
                }
                "pointer" => {
                    let at = self.button_anchor(&format!("{arg},0,0")).rect;
                    if let Ok(mut p) = crate::popup::POINTER.lock() {
                        *p = Some((at.x, at.y));
                    }
                }
                "size" => {
                    if let Some((w, h)) = arg.split_once(',').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))) {
                        self.window.set_inner_size(tao::dpi::LogicalSize::<f64>::new(w, h));
                    }
                }
                "key" => self.key(Box::leak(arg.to_string().into_boxed_str())),
                #[cfg(target_os = "macos")]
                "press" => crate::mac::press(&self.window, arg),
                "hold" => crate::popup::HOLD.store(true, Ordering::Relaxed),
                _ => {}
            }
        }
    }
}

/// Smoke test: the toolbar menu and the settings window open once. Both report from their page,
/// so a blank window does not count.
#[derive(Default)]
pub struct UiCheck {
    pub menu: bool,
    pub settings: bool,
    step: Option<(Step, Instant)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Menu,
    Settings,
}

impl App {
    pub fn smoke_ui_start(&mut self) {
        crate::popup::HOLD.store(true, Ordering::Relaxed); // the test window may not be active
        self.on_ui(r#"{"t":"mainMenu"}"#);
        if let Some(s) = &mut self.smoke {
            s.ui.step = Some((Step::Menu, Instant::now()));
        }
    }

    /// Next step once the window reported, or after 5 s without it.
    pub fn smoke_ui_tick(&mut self) {
        let Some((step, since)) = self.smoke.as_ref().and_then(|s| s.ui.step) else { return };
        let ok = match step {
            Step::Menu => self.popup.as_ref().is_some_and(|p| p.shown > 0),
            Step::Settings => self.settings.as_ref().is_some_and(|s| s.shown > 0),
        };
        if !ok && since.elapsed() < Duration::from_secs(5) {
            return;
        }
        match step {
            Step::Menu => {
                self.close_menu();
                self.open_settings_at("appearance");
            }
            Step::Settings => {
                self.close_settings();
                // Last check: an incognito tab must open and load.
                let id = self.next_id;
                self.open_tab(crate::HOME, true);
                if let Some(s) = &mut self.smoke {
                    s.private_tab = Some(id);
                }
            }
        }
        if let Some(s) = &mut self.smoke {
            match step {
                Step::Menu => {
                    s.ui.menu = ok;
                    s.ui.step = Some((Step::Settings, Instant::now()));
                }
                Step::Settings => {
                    s.ui.settings = ok;
                    s.ui.step = None;
                }
            }
        }
    }
}
