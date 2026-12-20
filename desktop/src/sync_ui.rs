//! Sync in the window (`impl App`): Settings > Sync, sign-in tab, when to sync, applying merge
//! results to the stores and the look. The engine is `sync.rs`.

use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::{Duration, Instant};

use ferrow_core::drive::Tokens;
use serde_json::{Value, json};

use crate::look::{self, WebPanel};
use crate::sync::{self, Outcome};
use crate::{App, Msg};

/// Sync when the last one is older than this at start.
const START_AFTER: i64 = 15 * 60 * 1000;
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
    /// The tab that shows Google's sign-in page.
    pub signin_tab: Option<u32>,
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
            signin_tab: None,
            due: None,
            next: Instant::now() + PERIOD,
            fp: 0,
        }
    }

    pub fn signed_in(&self) -> bool {
        self.tokens.is_some() && self.api.is_some()
    }
}

/// The look settings that sync (`desktop.<key>`), with "is default".
fn look_settings(l: &look::Prefs) -> Vec<(String, Value, bool)> {
    let d = look::Prefs::default();
    let side = |e: Option<crate::layout::Edge>| match e {
        Some(crate::layout::Edge::Left) => "left",
        Some(crate::layout::Edge::Right) => "right",
        None => "off",
    };
    let tabs = |p: &look::Prefs| serde_json::to_value(p.tabs).unwrap_or(Value::Null);
    let panels = |p: &look::Prefs| serde_json::to_value(&p.web_panels).unwrap_or(Value::Null);
    vec![
        ("desktop.theme".into(), json!(l.theme), l.theme == d.theme),
        ("desktop.accent".into(), json!(l.accent), l.accent == d.accent),
        ("desktop.chromeBg".into(), json!(l.chrome_bg), l.chrome_bg == d.chrome_bg),
        ("desktop.tabs".into(), tabs(l), l.tabs == d.tabs),
        ("desktop.sidebar".into(), json!(side(l.sidebar)), l.sidebar == d.sidebar),
        ("desktop.webPanels".into(), panels(l), l.web_panels.is_empty()),
    ]
}

impl App {
    /// After start (not in `--smoke`): finishes merge results a crash left, schedules a sync.
    pub fn sync_init(&mut self) {
        let signed = self.sync.signed_in();
        self.stores.track_removals(signed);
        if !signed {
            return;
        }
        let pending = sync::pending(&self.data);
        if !pending.is_empty() {
            self.sync_apply(&pending);
            sync::applied(&self.data);
        }
        self.sync.fp = self.sync_fingerprint();
        if sync::now_ms() - self.sync.state.last_sync > START_AFTER {
            self.sync.due = Some(Instant::now() + Duration::from_secs(5));
        }
    }

    /// Hash of everything that syncs (changes start a sync after [`DEBOUNCE`]).
    fn sync_fingerprint(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.stores.rev.hash(&mut h);
        for (n, u, t) in self.sync_tabs() {
            (n, u, t).hash(&mut h);
        }
        if self.sync.state.kinds.settings {
            serde_json::to_string(&look_settings(&self.look).iter().map(|s| &s.1).collect::<Vec<_>>()).unwrap_or_default().hash(&mut h);
        }
        h.finish()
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
            settings: if kinds.settings { look_settings(&self.look) } else { Vec::new() },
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
            device: self.sync.state.device.clone(),
            profile_suffix: (self.profile.id != crate::profiles::DEFAULT_ID).then(|| self.profile.name.clone()),
        };
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            let out = sync::run(job);
            let _ = p.send_event(crate::Ev::Sync(SyncEv::Done(Box::new(out), fp)));
        });
        self.render_settings();
    }

    /// Applies merge results to the stores and the look; refreshes what shows them.
    fn sync_apply(&mut self, recs: &[ferrow_core::sync::Record]) {
        let ch = sync::apply(&mut self.stores, recs);
        self.stores.save_synced(ch.bookmarks, ch.history, ch.notes);
        let mut look_changed = false;
        for (k, v) in &ch.settings {
            look_changed |= match (k.as_str(), v) {
                ("webPanels", v) => match serde_json::from_value::<Vec<WebPanel>>(v.clone()) {
                    Ok(p) if p != self.look.web_panels => {
                        self.look.web_panels = p;
                        true
                    }
                    _ => false,
                },
                (k @ ("theme" | "accent" | "chromeBg" | "tabs" | "sidebar"), Value::String(s)) => {
                    let before = self.look.clone();
                    self.look.set(k, s) && self.look != before
                }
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
        if ch.bookmarks || ch.history || ch.notes {
            self.render();
            self.render_panel();
        }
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
                        if let Err(e) = sync::save_tokens(&self.data, &t) {
                            self.sync.status = format!("Could not save the sign-in: {e}");
                            self.render_settings();
                            return;
                        }
                        let email = t.email.clone().unwrap_or_default();
                        if !self.sync.state.email.is_empty() && self.sync.state.email != email {
                            // Another account: nothing of the old one may turn into deletions.
                            sync::forget_local(&self.data, true);
                            self.sync.remote = sync::Remote::default();
                        }
                        self.sync.state.email = email;
                        self.sync.state.relink = false;
                        self.sync.state.error.clear();
                        self.sync.state.save(&self.data);
                        self.sync.tokens = Some(t);
                        self.sync.status = "Signed in. Syncing…".into();
                        self.stores.track_removals(true);
                        if let Some(i) = tab.and_then(|id| self.index_of(id)) {
                            self.close_tab(i);
                        }
                        self.open_page(crate::SETTINGS);
                        self.sync_start();
                    }
                    Err(e) => {
                        self.sync.status = e;
                    }
                }
                self.render_settings();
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
                        self.sync_apply(&out.apply);
                        sync::applied(&self.data);
                        self.stores.removals_synced(&out.removed);
                        self.sync.remote = out.remote;
                        self.sync.state.last_sync = sync::now_ms();
                        self.sync.state.error.clear();
                        let n = out.apply.len();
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
                    }
                    Some(e) => {
                        self.sync.state.error = e.clone();
                        self.sync.state.relink = out.relink;
                        self.sync.status = String::new();
                        self.sync.next = Instant::now() + RETRY;
                    }
                }
                self.sync.state.save(&self.data);
                self.render_settings();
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
                        self.sync.status = "Signed out.".into();
                        self.stores.track_removals(false);
                        self.render_panel();
                    }
                    Err(e) => self.sync.status = e,
                }
                self.render_settings();
            }
        }
    }

    /// Settings page messages `{t:'sync', k, ext, on}`.
    pub fn on_sync_msg(&mut self, m: &Msg) {
        match m.k.as_str() {
            "signin" => {
                let Some(api) = self.sync.api.clone() else { return };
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
                    Err(e) => self.sync.status = format!("Could not start sign-in: {e}"),
                }
            }
            "external" if self.sync.signing != 0 => {
                let url = self.sync.signin_url.clone();
                if let Err(e) = open_external(&url) {
                    self.sync.status = format!("Could not open another browser: {e}");
                }
            }
            "cancel" => {
                self.sync.signing = 0;
                if let Some(i) = self.sync.signin_tab.take().and_then(|id| self.index_of(id)) {
                    self.close_tab(i);
                }
                self.sync.status.clear();
            }
            "now" if self.sync.signed_in() => {
                if !self.sync.busy {
                    self.sync.state.relink = false;
                    self.sync_start();
                }
            }
            "kind" => {
                if self.sync.state.kinds.set(&m.ext, m.on) {
                    self.sync.state.save(&self.data);
                    if self.sync.signed_in() {
                        self.sync.due = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
            }
            "signout" if self.sync.signed_in() && !self.sync.busy => {
                self.sync.busy = true;
                self.sync.status = if m.on { "Deleting sync data from Google Drive…".into() } else { "Signing out…".into() };
                let (api, tokens, data, p, del) = (self.sync.api.clone(), self.sync.tokens.clone(), self.data.clone(), self.proxy.clone(), m.on);
                std::thread::spawn(move || {
                    let r = sync::sign_out(api.as_ref(), &data, tokens, del);
                    let _ = p.send_event(crate::Ev::Sync(SyncEv::SignedOut(r)));
                });
            }
            _ => return,
        }
        self.render_settings();
    }

    /// Settings page state.
    pub fn sync_state(&self) -> Value {
        let s = &self.sync;
        json!({
            "available": s.api.is_some(), "signedIn": s.signed_in(), "email": s.state.email, "busy": s.busy,
            "signing": s.signing != 0, "lastSync": s.state.last_sync, "status": s.status, "error": s.state.error,
            "relink": s.state.relink, "kinds": s.state.kinds,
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
        // `open <url>` would come back to Ferrow when it is the default browser.
        let mut c = std::process::Command::new("/usr/bin/open");
        if crate::system::is_default() {
            c.args(["-b", "com.apple.Safari"]);
        }
        c.arg(url).spawn().map(|_| ())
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
