//! Downloads side panel: window glue for `downloads.html` in the sidebar panel webview.
//!
//! The panel shows `ferrow://downloads/?panel` (the same page as the full view, compact mode).
//! It opens from the sidebar icon, the toolbar download button, Ctrl/Cmd+J and the macOS
//! View menu. With the sidebar on it is the normal `downloads` panel (`look.panel`); with the
//! sidebar off it docks on the right without the strip (`Views::dl_dock`, not saved), placed by
//! `layout::compute` like every other panel. State reaches the page only by push
//! ([`App::push_downloads`], driven by `downloads::poll`).

use crate::layout::Edge;
use crate::{App, DOWNLOADS, Msg, downloads};

/// What the panel webview loads.
pub const PANEL_URL: &str = "ferrow://downloads/?panel";

impl App {
    /// Edge of the open panel: the sidebar's, or the right edge for the docked downloads panel.
    pub fn panel_edge(&self) -> Option<Edge> {
        self.look.sidebar.or(self.views.dl_dock.then_some(Edge::Right))
    }

    /// True while the panel shows the downloads list.
    fn downloads_shown(&self) -> bool {
        self.views.panel.is_some() && self.views.panel_url == PANEL_URL
    }

    /// Opens the downloads panel, or closes it when it is open (toolbar button, Ctrl/Cmd+J, menu).
    pub fn toggle_downloads(&mut self) {
        // One key press may arrive twice (menu key equivalent and the page's key forwarder).
        static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        if let Ok(mut l) = LAST.lock() {
            if l.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(250)) {
                return;
            }
            *l = Some(std::time::Instant::now());
        }
        if self.downloads_shown() { self.close_downloads() } else { self.open_downloads() }
    }

    pub fn open_downloads(&mut self) {
        if self.look.sidebar.is_some() {
            self.views.dl_dock = false;
            if self.look.panel != "downloads" {
                self.look.panel = "downloads".into();
                self.look.save(&self.data.join("ui.json"));
            }
        } else {
            self.views.dl_dock = true;
        }
        self.relayout();
        self.render();
        if self.views.panel.is_none() {
            // Window too narrow for a panel: the full view instead.
            self.views.dl_dock = false;
            self.open_page(DOWNLOADS);
        }
    }

    fn close_downloads(&mut self) {
        self.views.dl_dock = false;
        if self.look.panel == "downloads" {
            self.look.panel.clear();
            self.look.save(&self.data.join("ui.json"));
        }
        self.relayout();
        self.render();
    }

    /// `{t:'dl'}` messages from the downloads page (panel or full view).
    pub fn on_dl_msg(&mut self, m: &Msg) {
        match m.k.as_str() {
            "panelClose" => self.close_downloads(),
            "fullView" => {
                self.close_downloads();
                self.open_page(DOWNLOADS);
            }
            "ready" => {
                downloads::kick();
                self.push_downloads(&downloads::view_state().to_string());
            }
            _ => {
                downloads::ipc(&m.k, &m.data);
                // Show the result now, not at the push thread's next (up to 1 s) wake.
                let c = downloads::poll();
                if let Some(s) = c.state {
                    self.push_downloads(&s);
                }
                if c.badge {
                    self.render();
                }
            }
        }
    }

    /// Sends the downloads state to the panel and to every open full view.
    pub fn push_downloads(&self, state: &str) {
        let js = format!("window.F&&F.state({state})");
        if self.downloads_shown() {
            if let Some(v) = &self.views.panel {
                let _ = v.evaluate_script(&js);
            }
        }
        for t in self.tabs.iter().filter(|t| t.url.starts_with(DOWNLOADS)) {
            if let Some(v) = &t.view {
                let _ = v.evaluate_script(&js);
            }
        }
        // Toolbar ring: eases between these updates.
        let _ = self.ui.evaluate_script(&format!("window.F&&F.dl&&F.dl({})", downloads::badge()));
    }
}
