//! Window glue for `profiles.html`, the Profiles side panel (`side_panel::Kind::Profiles`): the
//! current profile with its Google account and sync, the other profiles, and quick actions. The
//! actions themselves are the Settings ones (`on_profile_msg`, `sync_action`), so the safety
//! rules (no deleting the default, current or an open profile) are in one place.

use serde_json::Value;

use crate::side_panel::Kind;
use crate::{App, Msg, look, photo, profiles, sync};

impl App {
    /// `{t:'profiles'}` messages from the panel page that are not profile or sync actions.
    pub fn on_profiles_msg(&mut self, m: &Msg) {
        match m.k.as_str() {
            "ready" => {
                self.refresh_profiles();
                self.push_profiles();
            }
            "close" => self.close_side_from_page(),
            "settings" => self.open_settings_at("profiles"),
            "syncSettings" => self.open_settings_at("sync"),
            _ => {}
        }
    }

    fn profiles_panel_state(&self) -> Value {
        let mut s = self.profiles_state();
        let base = profiles::current_base();
        for p in s["list"].as_array_mut().into_iter().flatten() {
            let dir = profiles::dir(&base, p["id"].as_str().unwrap_or_default());
            let current = p["current"] == true;
            let st = if current { self.sync.state.clone() } else { sync::State::load(&dir) };
            let signed = p["email"].as_str().is_some_and(|e| !e.is_empty());
            p["onColor"] = look::on_accent(p["color"].as_str().unwrap_or_default()).into();
            p["photo"] = if signed || st.relink { photo::stamp(&dir) } else { 0 }.into();
            p["lastSync"] = st.last_sync.into();
            p["error"] = st.error.into();
            p["relink"] = st.relink.into();
        }
        s["account"] = self.sync_state();
        s["presets"] = self.look.json()["presets"].take();
        s
    }

    /// Sends the state to the panel page, when the panel webview has it loaded.
    pub fn push_profiles(&self) {
        if !self.panel_holds(Kind::Profiles) {
            return;
        }
        if let Some(v) = &self.views.panel {
            let _ = v.evaluate_script(&format!("window.F&&F.state({})", self.profiles_panel_state()));
        }
    }
}
