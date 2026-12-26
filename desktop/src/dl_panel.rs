//! Window glue for `downloads.html`: the side panel (`side_panel::Kind::Downloads`, compact mode,
//! `?panel`) and the full view (a tab). Opened from the sidebar icon, the toolbar download button,
//! Ctrl/Cmd+J and the macOS View menu. State reaches the page only by push
//! ([`App::push_downloads`], driven by `downloads::poll`).

use crate::side_panel::Kind;
use crate::{App, DOWNLOADS, Msg, downloads};

impl App {
    /// Opens the downloads panel, or closes it when it is open (toolbar button, Ctrl/Cmd+J, menu).
    pub fn toggle_downloads(&mut self) {
        self.toggle_side(Kind::Downloads);
    }

    /// `{t:'dl'}` messages from the downloads page (panel or full view).
    pub fn on_dl_msg(&mut self, m: &Msg) {
        match m.k.as_str() {
            "panelClose" => self.close_side_from_page(),
            "fullView" => {
                self.close_side();
                self.open_page(DOWNLOADS);
            }
            "ready" => {
                downloads::kick();
                self.push_downloads(&downloads::view_state().to_string());
            }
            _ if self.on_torrent_msg(m) => {}
            _ => {
                if let Some(p) = downloads::program(&m.k, &m.data) {
                    return self.ask_run(p);
                }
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
        self.downloads_js(&format!("window.F&&F.state({state})"));
        // Toolbar ring: eases between these updates.
        let _ = self.ui.evaluate_script(&format!("window.F&&F.dl&&F.dl({})", downloads::badge()));
    }

    /// Runs `js` in the panel and in every open full view.
    pub fn downloads_js(&self, js: &str) {
        if self.panel_holds(Kind::Downloads) {
            if let Some(v) = &self.views.panel {
                let _ = v.evaluate_script(js);
            }
        }
        for t in self.tabs.iter().filter(|t| t.url.starts_with(DOWNLOADS)) {
            if let Some(v) = &t.view {
                let _ = v.evaluate_script(js);
            }
        }
    }
}
