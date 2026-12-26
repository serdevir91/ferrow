//! Sync in the window (`impl App`): Settings > Sync, sign-in tab, when to sync, applying merge
//! results to the stores and the look. The engine is `sync.rs`.

use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::{Duration, Instant};

use ferrow_core::drive::Tokens;
use ferrow_core::items::{self, Item, KIND_HOME, KIND_TODO};
use serde_json::{Value, json};

use crate::look::{self, WebPanel};
use crate::sync::{self, Outcome};
use crate::{App, Msg};

/// Every start syncs, this long after the window is up.
const START_AFTER: Duration = Duration::from_secs(2);
/// Regular sync.
const PERIOD: Duration = Duration::from_secs(30 * 60);
/// After a failed sync.
const RETRY: Duration = Duration::from_secs(5 * 60);
/// Local changes are synced this long after the first one.
const DEBOUNCE: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum SyncEv {
    /// Sign-in generation and result.
    SignedIn(u64, Result<Tokens, String>),
    /// A sync finished; the local fingerprint when it started.
    Done(Box<Outcome>, u64),
    SignedOut(Result<(), String>),
    /// The sync passphrase was set (`true`) or removed.
    Pass(Result<bool, String>),
    /// Start the Google sign-in (another profile's menu, or the `--sync-signin` start argument).
    SignInRequest,
}

pub struct SyncUi {
    pub state: sync::State,
    pub tokens: Option<Tokens>,
    pub api: Option<sync::Api>,
    pub remote: sync::Remote,
    busy: bool,
    status: String,
    /// Running sign-in (generation), 0 = none.
    signing: u64,
    generation: u64,
    signin_url: String,
    /// Why the last sign-in failed, in plain words (Settings shows it with "Try again").
    signin_error: String,
    /// The tab that shows Google's sign-in page.
    pub signin_tab: Option<u32>,
    /// Setting the sync passphrase: running, why it failed, how often it worked (closes the form).
    pass_busy: bool,
    pass_error: String,
    pass_done: u64,
    /// Sync at this time (local change or start).
    due: Option<Instant>,
    next: Instant,
    fp: u64,
}

impl SyncUi {
    pub fn load(data: &Path) -> SyncUi {
        let state = sync::State::load(data);
        let api = sync::api();
        let tokens = sync::load_tokens(data);
        SyncUi {
            remote: if tokens.is_some() { sync::Remote::load(data) } else { sync::Remote::default() },
            state,
            tokens,
            api,
            busy: false,
            status: String::new(),
            signing: 0,
            generation: 0,
            signin_url: String::new(),
            signin_error: String::new(),
            signin_tab: None,
            pass_busy: false,
            pass_error: String::new(),
            pass_done: 0,
            due: None,
            next: Instant::now() + PERIOD,
            fp: 0,
        }
    }

    pub fn signed_in(&self) -> bool {
        self.tokens.is_some() && self.api.is_some()
    }

    /// Linked Google account of this profile (empty when signed out).
    pub fn email(&self) -> &str {
        if self.signed_in() { &self.state.email } else { "" }
    }

    /// The account part of the native menus (toolbar menu, profile menu, macOS "Account" menu).
    /// Ids `sync:<action>` go to [`App::sync_action`].
    pub fn menu_lines(&self) -> Vec<Line> {
        let item = |id: &str, text: &str, on: bool| Line::Item(id.into(), text.into(), on);
        if self.api.is_none() {
            return vec![item("sync:settings", "Sync is not available in this build", false)];
        }
        if self.signing != 0 {
            return vec![
                item("sync:none", "Waiting for Google sign-in…", false),
                item("sync:external", "Open sign-in in another browser", true),
                item("sync:cancel", "Cancel sign-in", true),
            ];
        }
        if !self.signed_in() {
            return vec![item("sync:signin", "Sign in to sync…", true)];
        }
        let email = if self.state.email.is_empty() { "your Google account" } else { self.state.email.as_str() };
        if self.state.relink {
            return vec![
                item("sync:none", &format!("{email}: sign-in expired"), false),
                item("sync:signin", "Sign in again…", true),
                item("sync:settings", "Sync settings…", true),
            ];
        }
        vec![
            item("sync:none", &format!("Signed in as {email}"), false),
            item("sync:now", if self.busy { "Syncing…" } else { "Sync now" }, !self.busy),
            item("sync:settings", "Sync settings…", true),
            item("sync:signout", "Sign out", !self.busy),
        ]
    }
}

/// One native menu line (built into muda items by `shell::append_lines`).
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// id, text, enabled.
    Item(String, String, bool),
    /// id, text, checked, enabled.
    Check(String, String, bool, bool),
    Sub(String, Vec<Line>),
    Sep,
}

/// The settings that sync, as items: theme and accent are shared with Android (`common.*`), the
/// rest is the desktop's own (`desktop.*`). Not synced: AI agents (a local server), the default
/// browser question, the download folder (paths differ per computer).
fn look_items(l: &look::Prefs) -> Vec<Item> {
    let d = look::Prefs::default();
    let side = |e: Option<crate::layout::Edge>| match e {
        Some(crate::layout::Edge::Left) => "left",
        Some(crate::layout::Edge::Right) => "right",
        None => "off",
    };
    let tabs = |p: &look::Prefs| serde_json::to_value(p.tabs).unwrap_or(Value::Null);
    let conn = crate::downloads::connections();
    vec![
        Item::setting("common.theme", json!(l.theme), l.theme == d.theme),
        Item::setting("common.accent", json!(l.accent), l.accent == d.accent),
        Item::setting("desktop.chromeBg", json!(l.chrome_bg), l.chrome_bg == d.chrome_bg),
        Item::setting("desktop.tabs", tabs(l), l.tabs == d.tabs),
        Item::setting("desktop.sidebar", json!(side(l.sidebar)), l.sidebar == d.sidebar),
        Item::setting("desktop.webPanels", serde_json::to_value(&l.web_panels).unwrap_or(Value::Null), l.web_panels.is_empty()),
        Item::setting("desktop.glass", json!(l.glass), l.glass == d.glass),
        Item::setting("desktop.askAi", json!(l.ask_ai), l.ask_ai == d.ask_ai),
        Item::setting("desktop.searchEngine", json!(l.search_engine), l.search_engine == d.search_engine),
        Item::setting("desktop.customSearch", json!(l.custom_search), l.custom_search == d.custom_search),
        Item::setting("desktop.panelWidth", json!(l.panel_width.round() as i64), l.panel_width.round() == d.panel_width.round()),
        Item::setting("desktop.tabWidth", json!(l.tab_width.round() as i64), l.tab_width.round() == d.tab_width.round()),
        Item::setting("desktop.connections", json!(conn), conn == 4),
    ]
}

impl App {
    /// After start (not in `--smoke`): finishes merge results a crash left, schedules a sync.
    pub fn sync_init(&mut self) {
        // `--sync-signin`: started from another profile's "Link Google account".
        if std::env::args().any(|a| a == crate::profiles::SIGNIN_ARG) {
            let _ = self.proxy.send_event(crate::Ev::Sync(SyncEv::SignInRequest));
        }
        let signed = self.sync.signed_in();
        self.stores.track_removals(signed);
        if !signed {
            return;
        }
        self.photo_fetch(false);
        let pending = sync::pending(&self.data);
        if !pending.is_empty() {
            self.sync_apply(&pending, None);
            sync::applied(&self.data);
        }
        self.sync.fp = self.sync_fingerprint();
        self.sync.due = Some(Instant::now() + START_AFTER);
    }

    /// Hash of everything that syncs (changes start a sync after [`DEBOUNCE`]).
    fn sync_fingerprint(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.stores.rev.hash(&mut h);
        for (n, u, t) in self.sync_tabs() {
            (n, u, t).hash(&mut h);
        }
        let k = self.sync.state.kinds;
        if k.settings {
            // Extensions are not listed here (a folder scan each second): installing or removing one calls `sync::touch`.
            for i in look_items(&self.look) {
                (i.id, i.data.to_string()).hash(&mut h);
            }
        }
        if k.settings || k.passwords {
            sync::touched().hash(&mut h);
        }
        if k.home {
            self.home.layout.to_string().hash(&mut h);
            self.home.sync_state().todos.to_string().hash(&mut h);
        }
        h.finish()
    }

    /// Settings and installed Web Store extensions as sync items.
    fn sync_items(&self) -> Vec<Item> {
        #[cfg_attr(feature = "mas", allow(unused_mut))]
        let mut v = look_items(&self.look);
        #[cfg(not(feature = "mas"))]
        for u in ferrow_core::crx::list(&self.ext_root()) {
            if self.exts.info(&u.id).store && ferrow_core::crx::store_id(&u.id).as_deref() == Some(u.id.as_str()) {
                v.push(Item::new(items::KIND_EXTENSION, &u.id, json!({"name": u.name})));
            }
        }
        v
    }

    /// This window's tabs that sync: not incognito, not the sign-in tab, http(s) only.
    fn sync_tabs(&self) -> Vec<(u32, String, String)> {
        self.tabs
            .iter()
            .filter(|t| !t.private && Some(t.id) != self.sync.signin_tab && sync::tab_syncable(&t.url))
            .map(|t| (t.id, t.url.clone(), t.title.clone()))
            .collect()
    }

    /// The sign-in tab's pages never go into history.
    pub fn sync_private_tab(&self, id: u32) -> bool {
        self.sync.signin_tab == Some(id)
    }

    /// Once a second.
    pub fn sync_tick(&mut self) {
        if !self.sync.signed_in() || self.smoke.is_some() || self.sync.busy || self.sync.state.relink {
            return;
        }
        let fp = self.sync_fingerprint();
        if fp != self.sync.fp {
            self.sync.fp = fp;
            self.sync.due.get_or_insert(Instant::now() + DEBOUNCE);
        }
        let now = Instant::now();
        if self.sync.due.is_some_and(|d| now >= d) || now >= self.sync.next {
            self.sync_start();
        }
    }

    pub fn sync_start(&mut self) {
        let (Some(api), Some(tokens)) = (self.sync.api.clone(), self.sync.tokens.clone()) else { return };
        if self.sync.busy || self.smoke.is_some() {
            return;
        }
        self.sync.busy = true;
        self.sync.due = None;
        self.sync.next = Instant::now() + PERIOD;
        self.sync.status = "Syncing…".into();
        self.stores.flush(true);
        self.stores.ensure_note_ids();
        let kinds = self.sync.state.kinds;
        let local = sync::Local {
            bookmarks: if kinds.bookmarks { self.stores.bookmarks.clone() } else { Vec::new() },
            history: if kinds.history { self.stores.history.clone() } else { Vec::new() },
            notes: if kinds.notes { self.stores.notes.clone() } else { Vec::new() },
            tabs: if kinds.tabs { self.sync_tabs() } else { Vec::new() },
            items: if kinds.settings { self.sync_items() } else { Vec::new() },
            home: kinds.home.then(|| self.home.sync_state()),
            removed: self.stores.removed.clone().unwrap_or_default(),
        };
        let fp = self.sync_fingerprint();
        self.sync.fp = fp;
        let job = sync::Job {
            data: self.data.clone(),
            api,
            tokens,
            local,
            kinds,
            pass_set: self.sync.state.pass_set,
            device: self.sync.state.device.clone(),
            profile_suffix: (self.profile.id != crate::profiles::DEFAULT_ID).then(|| self.profile.name.clone()),
        };
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            let out = sync::run(job);
            let _ = p.send_event(crate::Ev::Sync(SyncEv::Done(Box::new(out), fp)));
        });
        self.sync_refresh();
    }

    /// Sync state changed: Settings, the toolbar chip and the native account menus.
    fn sync_refresh(&self) {
        self.render_settings();
        self.render();
        self.update_account_menu();
    }

    /// Applies merge results to the stores, the look and the new tab page; refreshes what shows
    /// them. `out` = the sync they come from (`None` for results a crash left in `pending.json`).
    fn sync_apply(&mut self, recs: &[ferrow_core::sync::Record], out: Option<&Outcome>) {
        let ch = sync::apply(&mut self.stores, recs);
        self.stores.save_synced(ch.bookmarks, ch.history, ch.notes);
        let mut look_changed = false;
        // "searchEngine" = "custom" needs the address first.
        let (first, rest): (Vec<_>, Vec<_>) = ch.settings.iter().partition(|(id, _)| id == "desktop.customSearch");
        for (id, v) in first.into_iter().chain(rest) {
            let text = v.as_str().map(str::to_owned).or_else(|| v.as_bool().map(|b| b.to_string()));
            look_changed |= match (id.as_str(), text) {
                ("desktop.webPanels", _) => match serde_json::from_value::<Vec<WebPanel>>(v.clone()) {
                    Ok(p) if p != self.look.web_panels => {
                        self.look.web_panels = p;
                        true
                    }
                    _ => false,
                },
                ("desktop.panelWidth" | "desktop.tabWidth", _) => {
                    let before = self.look.clone();
                    if let Some(w) = v.as_f64() {
                        if id == "desktop.panelWidth" { self.look.panel_width = w } else { self.look.tab_width = w }
                        self.look.sanitize();
                    }
                    self.look != before
                }
                ("desktop.connections", _) => {
                    if let Some(n) = v.as_u64().filter(|n| (1..=16).contains(n)) {
                        crate::downloads::ipc("connections", &n.to_string());
                    }
                    false
                }
                // A phone's pure black is dark here.
                ("common.theme" | "desktop.theme", Some(t)) => {
                    let before = self.look.clone();
                    self.look.set("theme", if t == "black" { "dark" } else { &t }) && self.look != before
                }
                // The engine may arrive before its own address: both are written, then checked.
                ("desktop.customSearch", Some(t)) => {
                    let new = crate::address::custom_template(&t).unwrap_or_default();
                    std::mem::replace(&mut self.look.custom_search, new.clone()) != new
                }
                (k, Some(t)) => match k.strip_prefix("common.").or_else(|| k.strip_prefix("desktop.")) {
                    Some(key @ ("accent" | "chromeBg" | "tabs" | "sidebar" | "glass" | "askAi" | "searchEngine")) => {
                        let before = self.look.clone();
                        self.look.set(key, &t) && self.look != before
                    }
                    _ => false,
                },
                _ => false,
            };
        }
        if look_changed {
            // The open web panel may be gone.
            let panel = self.look.panel.clone();
            if panel.starts_with("web:") && !self.look.web_panels.iter().any(|p| format!("web:{}", p.id) == panel) {
                self.look.panel.clear();
            }
            self.apply_look();
        }
        if recs.iter().any(|r| r.kind == KIND_HOME || r.kind == KIND_TODO) {
            if let Some(r) = recs.iter().find(|r| r.kind == KIND_HOME && r.id == items::HOME_PICTURE) {
                if r.deleted {
                    self.home.sync_picture(None, &Value::Null);
                } else if let Ok(b) = std::fs::read(sync::picture_in(&self.data)) {
                    if self.home.sync_picture(Some(&b), &r.data) {
                        if let (Some(f), Ok(now)) = (r.data["file"].as_str(), std::fs::read(self.data.join("home_bg.jpg"))) {
                            sync::picture_applied(&self.data, f, &now);
                        }
                    }
                    let _ = std::fs::remove_file(sync::picture_in(&self.data));
                }
            }
            let before: Vec<&ferrow_core::sync::Record> = out.map(|o| o.before.iter().collect()).unwrap_or_default();
            let after = out.map(|o| o.item_shadow.as_slice()).unwrap_or(recs);
            let (layout, todos) = items::home_apply(&self.home.sync_state(), recs, &before, after);
            self.home.sync_set(&layout, &todos);
            self.home_push(true, 0);
        }
        if ch.bookmarks || ch.history || ch.notes {
            self.render();
            self.render_panel();
        }
    }

    /// Notes what the stores show now for the applied item records (so it is not sent back as a change).
    fn sync_settle(&mut self, out: &Outcome) {
        if out.item_kinds.is_empty() {
            return;
        }
        let mut its = self.sync_items();
        if out.item_kinds.contains(&KIND_HOME) {
            its.extend(items::home_items(&self.home.sync_state(), &out.item_shadow.iter().collect::<Vec<_>>()));
        }
        its.extend(out.site_items.iter().cloned());
        let st = items::settle(&out.items_state, &its, &out.item_shadow, &out.apply, &out.item_kinds);
        sync::save_items_state(&self.data, &st);
    }

    pub fn on_sync_ev(&mut self, ev: SyncEv) {
        match ev {
            SyncEv::SignedIn(generation, res) => {
                if generation != self.sync.signing {
                    return; // cancelled or replaced
                }
                self.sync.signing = 0;
                let tab = self.sync.signin_tab.take();
                match res {
                    Ok(t) => {
                        // Saved only here, after the generation check: a cancelled sign-in
                        // leaves no tokens behind.
                        if sync::save_tokens(&self.data, &t).is_err() {
                            self.sync.signin_error = "Ferrow could not save the sign-in on this computer. Check the free disk space, then try again.".into();
                            self.sync.status.clear();
                            if let Some(i) = tab.and_then(|id| self.index_of(id)) {
                                self.close_tab(i);
                            }
                            self.open_settings_at("sync");
                            self.sync_refresh();
                            return;
                        }
                        let email = t.email.clone().unwrap_or_default();
                        if !self.sync.state.email.is_empty() && self.sync.state.email != email {
                            // Another account: nothing of the old one may turn into deletions.
                            sync::forget_local(&self.data, true);
                            self.sync.remote = sync::Remote::default();
                        }
                        if self.sync.state.email != email {
                            self.photo_clear();
                        }
                        self.sync.state.email = email;
                        self.sync.state.relink = false;
                        self.sync.state.error.clear();
                        self.sync.signin_error.clear();
                        self.sync.state.save(&self.data);
                        self.sync.tokens = Some(t);
                        self.photo_fetch(true);
                        self.sync.status = "Signed in. Syncing…".into();
                        self.stores.track_removals(true);
                        if let Some(i) = tab.and_then(|id| self.index_of(id)) {
                            self.close_tab(i);
                        }
                        self.open_settings_at("sync");
                        self.sync_start();
                    }
                    Err(e) => {
                        // Plain words from `sync::plain_error`; Settings shows them with "Try again".
                        self.sync.signin_error = e;
                        self.sync.status.clear();
                        if let Some(i) = tab.and_then(|id| self.index_of(id)) {
                            self.close_tab(i);
                        }
                        self.open_settings_at("sync");
                    }
                }
                self.sync_refresh();
            }
            SyncEv::Done(out, fp_start) => {
                self.sync.busy = false;
                if let Some(t) = out.tokens.clone() {
                    if self.sync.tokens.is_some() {
                        self.sync.tokens = Some(t);
                    }
                }
                if self.sync.tokens.is_none() {
                    return; // signed out meanwhile
                }
                match &out.error {
                    None => {
                        let changed_meanwhile = self.sync_fingerprint() != fp_start;
                        self.sync_apply(&out.apply, Some(&out));
                        self.sync_settle(&out);
                        sync::applied(&self.data);
                        self.stores.removals_synced(&out.removed);
                        self.sync.remote = out.remote;
                        self.sync.state.last_sync = sync::now_ms();
                        self.sync.state.error.clear();
                        let n = out.apply.len() + out.pw.applied;
                        self.sync.state.pass_set &= !out.pw.lost;
                        self.sync.state.pw_note = out.pw.note();
                        if out.pw.applied > 0 {
                            self.pw_job(|w| w.push());
                        }
                        self.sync.status = match (n, out.skipped_files) {
                            (0, 0) => "Up to date.".into(),
                            (n, 0) => format!("{n} changes from other devices."),
                            (n, s) => format!("{n} changes from other devices. {s} unreadable sync file(s) skipped (made by a newer Ferrow?)."),
                        };
                        self.sync.fp = self.sync_fingerprint();
                        if changed_meanwhile {
                            self.sync.due = Some(Instant::now() + DEBOUNCE);
                        }
                        if self.look.panel == "history" {
                            self.render_panel();
                        }
                        self.refresh_extensions();
                    }
                    Some(e) => {
                        self.sync.state.error = e.clone();
                        self.sync.state.relink = out.relink;
                        self.sync.status = String::new();
                        self.sync.next = Instant::now() + RETRY;
                    }
                }
                self.sync.state.save(&self.data);
                self.sync_refresh();
            }
            SyncEv::SignedOut(res) => {
                self.sync.busy = false;
                match res {
                    Ok(()) => {
                        self.sync.tokens = None;
                        self.sync.remote = sync::Remote::default();
                        self.sync.state.email.clear();
                        self.sync.state.error.clear();
                        self.sync.state.relink = false;
                        self.sync.state.last_sync = 0;
                        self.sync.state.save(&self.data);
                        self.photo_clear();
                        self.sync.status = "Signed out.".into();
                        self.stores.track_removals(false);
                        self.render_panel();
                    }
                    Err(e) => self.sync.status = e,
                }
                self.sync_refresh();
            }
            SyncEv::Pass(res) => {
                self.sync.pass_busy = false;
                match res {
                    Ok(set) => {
                        self.sync.pass_error.clear();
                        self.sync.pass_done += 1;
                        self.sync.state.pass_set = set;
                        self.sync.state.pw_note.clear();
                        if set {
                            self.sync.state.kinds.passwords = true;
                        }
                        self.sync.state.save(&self.data);
                        if self.sync.signed_in() {
                            self.sync.due = Some(Instant::now());
                        }
                    }
                    Err(e) => self.sync.pass_error = e,
                }
                self.sync_refresh();
            }
            SyncEv::SignInRequest => {
                // Explicit "Link Google account" / "Switch account" from another profile: always
                // a new sign-in (Google shows the account picker); another account replaces the
                // old one in `SignedIn`.
                if self.sync.api.is_none() {
                    self.open_settings_at("sync");
                } else {
                    self.sync_action("signin", "", false);
                }
            }
        }
    }

    /// Settings page messages `{t:'sync', k, ext, on}`.
    pub fn on_sync_msg(&mut self, m: &Msg) {
        self.sync_action(&m.k, &m.ext, m.on);
    }

    /// Native menu picks `sync:<action>` (toolbar menu, profile menu, macOS "Account" menu).
    pub fn on_sync_menu(&mut self, action: &str) {
        match action {
            "settings" => self.open_settings_at("sync"),
            "signout" => self.sync_action("signout", "", false),
            a => self.sync_action(a, "", false),
        }
    }

    /// One sync action from Settings or a menu: `signin`, `external`, `cancel`, `now`, `kind`
    /// (`ext` = kind, `on`), `pass` (`ext` = new sync passphrase), `passoff`, `signout` (`on` = also delete the Drive data).
    pub fn sync_action(&mut self, k: &str, ext: &str, on: bool) {
        match k {
            "signin" => {
                let Some(api) = self.sync.api.clone() else { return };
                if self.sync.signing != 0 {
                    // Already waiting: show the sign-in tab again.
                    if let Some(i) = self.sync.signin_tab.and_then(|id| self.index_of(id)) {
                        self.switch_to(i);
                    }
                    return;
                }
                self.sync.signin_error.clear();
                match sync::begin(&api) {
                    Ok(s) => {
                        self.sync.generation += 1;
                        self.sync.signing = self.sync.generation;
                        let generation = self.sync.signing;
                        self.sync.signin_url = s.url.clone();
                        self.sync.status = "Sign in with Google in the new tab.".into();
                        let p = self.proxy.clone();
                        let url = s.url.clone();
                        std::thread::spawn(move || {
                            let r = sync::finish(&api, s);
                            let _ = p.send_event(crate::Ev::Sync(SyncEv::SignedIn(generation, r)));
                        });
                        let id = self.next_id;
                        self.open_tab(&url, false);
                        self.sync.signin_tab = Some(id);
                    }
                    Err(_) => {
                        self.sync.signin_error = "Ferrow could not start the sign-in (no free local port). Try again.".into();
                        self.open_settings_at("sync");
                    }
                }
            }
            "external" if self.sync.signing != 0 => {
                let url = self.sync.signin_url.clone();
                if open_external(&url).is_err() {
                    self.sync.status = "Ferrow could not open another browser. Finish the sign-in in the Ferrow tab.".into();
                }
            }
            "cancel" => {
                self.sync.signing = 0;
                if let Some(i) = self.sync.signin_tab.take().and_then(|id| self.index_of(id)) {
                    self.close_tab(i);
                }
                self.sync.status.clear();
            }
            "retry" => {
                // "Try again" next to an error: a failed sync runs again, an expired link signs in again.
                if self.sync.signed_in() && !self.sync.state.relink {
                    return self.sync_action("now", "", false);
                }
                return self.sync_action("signin", "", false);
            }
            "now" if self.sync.signed_in() => {
                if !self.sync.busy {
                    self.sync.state.relink = false;
                    sync::pw::ask_again();
                    self.sync_start();
                }
            }
            "kind" => {
                if self.sync.state.kinds.set(ext, on) {
                    self.sync.state.save(&self.data);
                    if self.sync.signed_in() {
                        self.sync.due = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
            }
            // `ext` = the new passphrase (typed twice, compared in the page).
            "pass" => {
                if self.sync.pass_busy {
                    return;
                }
                if let Err(e) = sync::pw::check(ext) {
                    self.sync.pass_error = e;
                    return self.sync_refresh();
                }
                self.sync.pass_busy = true;
                self.sync.pass_error.clear();
                sync::pw::ask_again();
                let (pass, p) = (crate::vault::Secret::new(ext.to_string()), self.proxy.clone());
                self.pw_job(move |w| {
                    // Whoever sets it can read every password from the Drive file.
                    let r = if w.allowed("sync your saved passwords", false) {
                        w.vault().and_then(|v| v.set_sync_pass(Some(&pass)).map_err(|e| e.text())).map(|_| true)
                    } else {
                        Err("Not confirmed. The sync passphrase was not changed.".into())
                    };
                    let _ = p.send_event(crate::Ev::Sync(SyncEv::Pass(r)));
                });
            }
            "passoff" if !self.sync.pass_busy => {
                self.sync.pass_busy = true;
                let p = self.proxy.clone();
                self.pw_job(move |w| {
                    let r = w.vault().and_then(|v| v.set_sync_pass(None).map_err(|e| e.text())).map(|_| false);
                    let _ = p.send_event(crate::Ev::Sync(SyncEv::Pass(r)));
                });
            }
            "signout" if self.sync.signed_in() && !self.sync.busy => {
                self.sync.busy = true;
                self.sync.status = if on { "Deleting sync data from Google Drive…".into() } else { "Signing out…".into() };
                let (api, tokens, data, p, del) = (self.sync.api.clone(), self.sync.tokens.clone(), self.data.clone(), self.proxy.clone(), on);
                std::thread::spawn(move || {
                    let r = sync::sign_out(api.as_ref(), &data, tokens, del);
                    let _ = p.send_event(crate::Ev::Sync(SyncEv::SignedOut(r)));
                });
            }
            _ => return,
        }
        self.sync_refresh();
    }

    /// Settings page state.
    pub fn sync_state(&self) -> Value {
        let s = &self.sync;
        json!({
            "available": s.api.is_some(), "signedIn": s.signed_in(), "email": s.state.email, "busy": s.busy,
            "signing": s.signing != 0, "lastSync": s.state.last_sync, "status": s.status, "error": s.state.error,
            "relink": s.state.relink, "kinds": s.state.kinds, "signinError": s.signin_error,
            "pass": s.state.pass_set, "pwNote": s.state.pw_note, "passBusy": s.pass_busy, "passError": s.pass_error, "passDone": s.pass_done,
        })
    }

    /// Other devices' tabs for the history panel.
    pub fn sync_remote_json(&self) -> Value {
        if !self.sync.signed_in() || !self.sync.state.kinds.tabs {
            return Value::Array(Vec::new());
        }
        self.sync.remote.json(&self.sync.state.device)
    }
}

/// Opens `url` in another browser (Google sign-in fallback).
fn open_external(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        #[cfg(feature = "mas")]
        return if crate::mac::open_in_safari(url) { Ok(()) } else { Err(std::io::Error::other("Safari did not open")) };
        // `open <url>` would come back to Ferrow when it is the default browser.
        #[cfg(not(feature = "mas"))]
        {
        let mut c = std::process::Command::new("/usr/bin/open");
        if crate::system::is_default() {
            c.args(["-b", "com.apple.Safari"]);
        }
        c.arg(url).spawn().map(|_| ())
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Edge is on every Windows 10/11; the protocol form needs no path and no cmd quoting.
        std::process::Command::new("explorer.exe").arg(format!("microsoft-edge:{url}")).creation_flags(0x0800_0000).spawn().map(|_| ())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = url;
        Err(std::io::Error::other("not supported"))
    }
}
