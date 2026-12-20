//! Drives menus and the settings window from a file, for screenshots and checks without touching
//! the mouse. Only with `FERROW_DATA` (a test folder) and `FERROW_UI_TEST=1`: once a second
//! `<data>/ui-test` is read and deleted, one command per line:
//! `ui <JSON>` (toolbar message), `menu <JS>` / `settings-js <JS>` (run in that page),
//! `settings [section]`, `hold` (menus stay open while the window is not active).

use std::sync::OnceLock;
use std::sync::atomic::Ordering;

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
                "hold" => crate::popup::HOLD.store(true, Ordering::Relaxed),
                _ => {}
            }
        }
    }
}
