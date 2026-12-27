//! Passwords and import in the app: the save and fill menus on web pages, the Passwords page
//! (`ferrow://passwords/`) and the Import page (`ferrow://import/`).
//!
//! Rules (same as Android, see AGENTS.md):
//! - The page script only sends. The origin is never taken from a message: it is the live URL of
//!   the tab's webview, and a message from a frame of another origin is dropped.
//! - A password enters a page only after the user picked it in a native menu, in the top frame,
//!   after the origin was checked again here and in the fill script ([`crate::pw_js`]).
//! - Incognito tabs get no page script, no fill and no save question.
//! - Showing, copying and exporting passwords sits behind the system's user check; one password at
//!   a time goes to the Passwords page.
//! - AI agents cannot use the two pages (`agent.rs`), and cannot read a page into which a password
//!   was filled until it loads again ([`App::pw_filled`]).
//!
//! All password work (database, Keychain, dialogs) runs on one worker thread; results come back as
//! [`PwEv`]. Bookmarks, history and notes belong to the event loop, so the importer sends them over
//! and they are merged there.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tao::event_loop::EventLoopProxy;
use wry::WebView;
use zeroize::Zeroize;

use crate::import::{self, Data, FileError};
use crate::secure::{self, Check};
use crate::sidebar::{Entry, HISTORY_MAX};
use crate::sync_ui::Line;
use crate::vault::{self, Imported, KeyError, Secret, Vault};
use crate::{load_target, App, Ev, Msg};

pub const PASSWORDS: &str = "ferrow://passwords/";
pub const IMPORT: &str = "ferrow://import/";

/// An unanswered "Save password?" is forgotten after this time.
const ASK_FOR: Duration = Duration::from_secs(300);
/// After a user check, showing and copying work this long without another one.
const CHECK_FOR: Duration = Duration::from_secs(60);
/// A copied password leaves the clipboard after this time.
const CLIPBOARD_FOR: Duration = Duration::from_secs(60);

/// "Offer to save and fill passwords", known once the worker opened the store.
static ENABLED: AtomicBool = AtomicBool::new(true);

/// The two pages, with headers that keep every other page from framing them.
pub fn serve(uri: &str) -> Option<wry::http::Response<std::borrow::Cow<'static, [u8]>>> {
    let html = match crate::logical_url(uri).as_str() {
        PASSWORDS => include_str!("passwords.html"),
        IMPORT => include_str!("import.html"),
        _ => return None,
    };
    wry::http::Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header("Content-Security-Policy", "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'none'")
        .body(std::borrow::Cow::Owned(crate::look::inject(html).into_bytes()))
        .ok()
}

/// Script for a new tab (None for incognito and while saving is off).
pub fn page_script(private: bool) -> Option<String> {
    (!private && ENABLED.load(Ordering::Relaxed)).then(crate::pw_js::capture)
}

/// What a tab may be offered: login id, menu text.
type Offer = (i64, String);

/// Worker results. Passwords in it are wiped when dropped and never printed.
pub enum PwEv {
    /// State of the Passwords page.
    State(Value),
    /// Status line of the Passwords page.
    Status(String),
    /// The store's key is missing (true) or was refused; what to tell the user.
    Locked(bool, String),
    Reveal(i64, Secret, bool),
    Copy(Secret),
    /// The user check for an export passed.
    Export,
    ClearClipboard(i64),
    /// Logins for a tab's page: (tab, origin, logins, new-password field, open the menu).
    Offers(u32, String, Vec<Offer>, bool, bool),
    /// A typed login is not saved yet: (tab, origin, username, password, is an update).
    Ask(u32, String, String, Secret, bool),
    /// The picked login, ready to fill: (tab, origin, username, password, generated).
    Fill(u32, String, String, Secret, bool),
    /// Answer of the fill script.
    Filled(u32, String),
    /// Short message on the toolbar key.
    Note(u32, String),
    #[cfg_attr(feature = "mas", allow(dead_code))]
    Browsers(Value),
    Progress(String),
    /// One source was read: (name, what it holds, passwords already merged).
    Read(String, Box<Data>, Option<Result<Imported, String>>),
    Failed(String, String),
    /// A Ferrow backup with passwords: (file, the last passphrase was wrong).
    NeedPass(PathBuf, bool),
    ImportDone,
    /// Payment cards and addresses (`forms_ui.rs`).
    Form(crate::forms_ui::FormEv),
    /// Answer to a passkey request: (tab, origin, request, answer, the user refused).
    Passkey(u32, String, u32, Value, bool),
    /// Passkeys of a phone (`hybrid_mac.rs`).
    #[cfg(all(target_os = "macos", feature = "phone"))]
    Phone(crate::hybrid_mac::PhoneEv),
}

impl std::fmt::Debug for PwEv {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("PwEv")
    }
}

/// A typed login waiting for the user's answer; in memory only.
struct Pending {
    origin: String,
    user: String,
    pass: Secret,
    update: bool,
    at: Instant,
}

#[derive(Default)]
struct TabPw {
    /// Page loads started in this tab.
    load: u32,
    /// Load in which a password was filled (agents are kept out until a later one finished).
    filled: Option<u32>,
    origin: String,
    offers: Vec<Offer>,
    new_field: bool,
    /// The menu opened by itself on this page already.
    opened: bool,
    /// Sent to the site, not known to be accepted yet (`update` unused).
    typed: Option<Pending>,
    ask: Option<Pending>,
    note: Option<(String, Instant)>,
    /// Refused passkey prompts on this page.
    pk_no: u32,
    /// A passkey request of this tab is being answered.
    pk_busy: bool,
}

#[derive(Default)]
struct State {
    tabs: HashMap<u32, TabPw>,
    page: Value,
    status: String,
    locked: Option<(bool, String)>,
    clipboard: Option<i64>,
    browsers: Value,
    busy: bool,
    progress: String,
    report: Vec<Value>,
    need_pass: Option<(PathBuf, bool)>,
}

thread_local! {
    static S: RefCell<State> = RefCell::default();
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

// ---------------------------------------------------------------- worker

type Job = Box<dyn FnOnce(&mut Worker) + Send>;
static JOBS: Mutex<Option<mpsc::Sender<Job>>> = Mutex::new(None);

pub struct Worker {
    data: PathBuf,
    vault: Option<Vault>,
    proxy: EventLoopProxy<Ev>,
    pub window: isize,
    checked: Option<Instant>,
}

impl Worker {
    pub fn send(&self, e: PwEv) {
        let _ = self.proxy.send_event(Ev::Pw(e));
    }

    pub fn vault(&mut self) -> Result<&mut Vault, String> {
        if self.vault.is_none() {
            let v = Vault::open(&self.data, secure::keys(&self.data))?;
            ENABLED.store(v.enabled(), Ordering::Relaxed);
            crate::forms_ui::opened(&v);
            self.vault = Some(v);
        }
        Ok(self.vault.as_mut().expect("opened above"))
    }

    /// Asks who is at the computer, unless that was answered a moment ago (`fresh` always asks).
    pub fn allowed(&mut self, why: &str, fresh: bool) -> bool {
        if !fresh && self.checked.is_some_and(|t| t.elapsed() < CHECK_FOR) {
            return true;
        }
        let ok = secure::check_user(why, self.window) == Check::Ok;
        self.checked = (ok && !fresh).then(Instant::now);
        ok
    }

    /// Sends the Passwords page its list (no passwords, no key needed).
    pub fn push(&mut self) {
        let forms = crate::forms_ui::page_state(self);
        let mut v = match self.vault() {
            Ok(v) => match v.rows() {
                Ok(rows) => json!({
                    "rows": rows.iter().map(|r| json!({"id": r.id, "host": vault::host(&r.origin), "origin": r.origin, "username": r.username, "changed": r.changed, "used": r.used})).collect::<Vec<_>>(),
                    "passkeys": v.passkeys(None).unwrap_or_default().iter().map(|p| json!({"id": p.id, "host": p.rp, "username": p.name, "created": p.created})).collect::<Vec<_>>(),
                    "enabled": v.enabled(), "never": v.never(),
                }),
                Err(e) => json!({"error": e}),
            },
            Err(e) => json!({"error": e}),
        };
        v["forms"] = forms;
        self.send(PwEv::State(v));
    }

    /// Why the store does not open, told apart so the page can offer the right way out.
    fn failed(&mut self, e: String) {
        let locked = self.vault().ok().and_then(|v| v.check().err());
        self.send(match locked {
            Some(k) => PwEv::Locked(k == KeyError::Missing, k.text()),
            None => PwEv::Status(e),
        });
    }

    fn offers(&mut self, origin: &str, name: &str) -> Vec<Offer> {
        let Ok(v) = self.vault() else { return Vec::new() };
        if !v.enabled() {
            return Vec::new();
        }
        let label = |r: &vault::Row| {
            let name = if r.username.is_empty() { "(no username)" } else { r.username.as_str() };
            if r.origin == origin { name.to_string() } else { format!("{name}  ·  {}", r.origin.strip_prefix("https://").unwrap_or(&r.origin)) }
        };
        v.for_origin(origin, name).unwrap_or_default().iter().take(20).map(|r| (r.id, label(r))).collect()
    }

    /// Merges what one source holds: passwords here, the rest on the event loop.
    fn deliver(&mut self, name: String, mut d: Data) {
        let logins = std::mem::take(&mut d.logins);
        let pw = (!logins.is_empty()).then(|| {
            self.send(PwEv::Progress(format!("Saving {} passwords…", logins.len())));
            let r = self.vault()?.import(&logins);
            crate::sync::touch();
            r
        });
        self.send(PwEv::Read(name, Box::new(d), pw));
    }

    fn read_file(&mut self, path: &Path, pass: Option<&str>) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.send(PwEv::Progress(format!("Reading {name}…")));
        match import::read_file(path, &self.tmp(), pass) {
            Ok(mut d) => {
                if !d.logins.is_empty() && !name.to_ascii_lowercase().ends_with(".json") {
                    d.notes_for_user.push(format!("{name} holds your passwords as plain text. Delete it now, and empty the {}.", if cfg!(windows) { "Recycle Bin" } else { "Trash" }));
                }
                self.deliver(name, d)
            }
            Err(FileError::NeedsPassphrase) => self.send(PwEv::NeedPass(path.into(), false)),
            Err(FileError::WrongPassphrase) => self.send(PwEv::NeedPass(path.into(), true)),
            Err(FileError::Other(e)) => self.send(PwEv::Failed(name, e)),
        }
    }

    /// Folder for database copies: inside the profile's own data, emptied after every import.
    fn tmp(&self) -> PathBuf {
        self.data.join("import-tmp")
    }

    fn done(&self) {
        let _ = std::fs::remove_dir_all(self.tmp());
        self.send(PwEv::ImportDone);
    }
}

// ---------------------------------------------------------------- event loop side

/// The webview really shows this page now (exact address, not only a look-alike host).
fn shows(v: &WebView, page: &str) -> bool {
    v.url().is_ok_and(|u| u.split('#').next() == Some(load_target(page).as_str()))
}

fn live_origin(v: &WebView) -> Option<String> {
    v.url().ok().and_then(|u| vault::origin(&u)).filter(|o| !crate::is_internal(o))
}

/// Test runs only: menu ids to pick instead of showing the native menu (`FERROW_MENU=pw:fill,pw:save`).
pub fn test_menu() -> Option<String> {
    secure::testing().then(|| std::env::var("FERROW_MENU").ok()).flatten()
}

/// Called once at start: removes copies a killed import left and reads the on/off setting.
pub fn init(app: &App) {
    app.pw_job(|w| {
        let _ = std::fs::remove_dir_all(w.tmp());
        if w.data.join("passwords.db").is_file() {
            let _ = w.vault();
        }
    });
}

impl App {
    pub fn pw_job(&self, f: impl FnOnce(&mut Worker) + Send + 'static) {
        let mut tx = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let tx = tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Job>();
            #[cfg(windows)]
            let window = {
                use tao::platform::windows::WindowExtWindows;
                self.window.hwnd()
            };
            #[cfg(not(windows))]
            let window = 0;
            let mut w = Worker { data: self.data.clone(), vault: None, proxy: self.proxy.clone(), window, checked: None };
            std::thread::spawn(move || {
                secure::init_thread();
                for job in rx {
                    job(&mut w);
                }
            });
            tx
        });
        let _ = tx.send(Box::new(f));
    }

    /// Passkey prompts the user refused since this tab's page loaded; `add` counts one more.
    pub fn pk_refused(&self, tab: u32, add: bool) -> u32 {
        with(|s| {
            let t = s.tabs.entry(tab).or_default();
            t.pk_no += add as u32;
            t.pk_no
        })
    }

    /// Sets whether a passkey request of this tab is open; answers what it was before.
    pub fn pk_busy(&self, tab: u32, on: bool) -> bool {
        with(|s| std::mem::replace(&mut s.tabs.entry(tab).or_default().pk_busy, on))
    }

    /// The tab's webview and the origin it shows now; None for incognito, sleeping or Ferrow pages.
    pub fn pw_tab(&self, tab: u32) -> Option<(&WebView, String)> {
        let t = self.tabs.get(self.index_of(tab)?).filter(|t| !t.private)?;
        let v = t.view.as_ref()?;
        Some((v, live_origin(v)?))
    }

    /// Messages `pw` (any page), `pwPage` and `import` (only the two pages themselves).
    pub fn on_pw_msg(&mut self, tab: u32, mut m: Msg, uri: &str) {
        let page = match m.t.as_str() {
            "pwPage" => PASSWORDS,
            "import" => IMPORT,
            _ => {
                self.on_pw_web(tab, &m, uri);
                m.data.zeroize();
                return;
            }
        };
        let own = self.index_of(tab).and_then(|i| self.tabs.get(i)).filter(|t| !t.private).and_then(|t| t.view.as_ref()).is_some_and(|v| shows(v, page));
        if own && uri.split('#').next() == Some(load_target(page).as_str()) {
            if m.t == "pwPage" { self.on_pw_page(&m) } else { self.on_import(&m) }
        }
        m.data.zeroize();
    }

    /// From the page script: a login field is in use, a login was submitted, or how that ended.
    fn on_pw_web(&mut self, tab: u32, m: &Msg, uri: &str) {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let Some((_, origin)) = self.pw_tab(tab) else { return };
        if vault::origin(uri).as_deref() != Some(origin.as_str()) {
            return; // a frame of another site, or a page that is gone
        }
        match m.k.as_str() {
            "submit" => {
                let Ok([user, pass]) = serde_json::from_str::<[String; 2]>(&m.data) else { return };
                let pass = Secret::new(pass);
                if pass.is_empty() || pass.len() > 1024 || user.len() > 512 {
                    return;
                }
                let user = user.trim().to_string();
                with(|s| s.tabs.entry(tab).or_default().typed = Some(Pending { origin, user, pass, update: false, at: Instant::now() }));
            }
            // How it ended. Only an accepted login is offered for saving, never a mistyped password.
            "settled" => {
                let Some(Pending { origin, user, pass, at, .. }) = with(|s| s.tabs.get_mut(&tab).and_then(|t| t.typed.take())) else { return };
                if !m.on || at.elapsed() > ASK_FOR {
                    return;
                }
                self.pw_job(move |w| {
                    let Ok(v) = w.vault() else { return };
                    if !v.enabled() || v.never().iter().any(|h| h == vault::host(&origin)) {
                        return;
                    }
                    if let Some(update) = v.question(&origin, &user, &pass) {
                        w.send(PwEv::Ask(tab, origin, user, pass, update));
                    }
                });
            }
            "field" => {
                let click = m.ext == "click" || test_menu().is_some();
                let new = m.on;
                let name: String = m.data.chars().take(256).collect();
                self.pw_job(move |w| {
                    let offers = w.offers(&origin, &name);
                    w.send(PwEv::Offers(tab, origin, offers, new, click));
                });
            }
            _ => {}
        }
    }

    /// Something of the user's was put into the page (or, `false`, it was not after all).
    pub fn pw_mark_filled(&self, tab: u32, on: bool) {
        with(|s| {
            let t = s.tabs.entry(tab).or_default();
            t.filled = on.then_some(t.load);
        });
    }

    /// A page load started or finished in a tab.
    pub fn pw_load(&self, tab: u32, finished: bool) {
        if !finished {
            self.form_load(tab);
        }
        with(|s| {
            s.tabs.retain(|id, _| self.index_of(*id).is_some());
            let t = s.tabs.entry(tab).or_default();
            if finished {
                if t.filled.is_some_and(|l| l < t.load) {
                    t.filled = None;
                }
            } else {
                t.load += 1;
                t.offers.clear();
                t.origin.clear();
                t.new_field = false;
                t.opened = false;
                t.pk_no = 0;
            }
        });
    }

    /// A password was filled into the page this tab shows: agents may not look at it.
    pub fn pw_filled(&self, tab: u32) -> bool {
        with(|s| s.tabs.get(&tab).is_some_and(|t| t.filled.is_some()))
    }

    /// Toolbar key for the active tab: a question, a short message, or saved logins for the page.
    pub fn pw_chip(&self) -> Value {
        let Some(t) = self.tabs.get(self.active).filter(|t| !t.private) else { return Value::Null };
        let form = self.form_chip(t.id);
        with(|s| {
            let p = s.tabs.entry(t.id).or_default();
            if p.ask.as_ref().is_some_and(|a| a.at.elapsed() > ASK_FOR) {
                p.ask = None;
            }
            if p.note.as_ref().is_some_and(|n| n.1.elapsed() > Duration::from_secs(8)) {
                p.note = None;
            }
            if let Some((text, _)) = &p.note {
                return json!({"text": text, "title": text, "ask": false});
            }
            if let Some(a) = &p.ask {
                let title = format!("{} on {}", if a.user.is_empty() { "Login" } else { a.user.as_str() }, vault::host(&a.origin));
                return json!({"text": if a.update { "Update password?" } else { "Save password?" }, "title": title, "ask": true});
            }
            if let Some((text, title, true)) = &form {
                return json!({"text": text, "title": title, "ask": true});
            }
            if p.offers.is_empty() && !p.new_field {
                return form.map_or(Value::Null, |(text, title, ask)| json!({"text": text, "title": title, "ask": ask}));
            }
            let title = match p.offers.len() {
                0 => "Passwords: use a strong password".into(),
                1 => "1 saved login for this site".into(),
                n => format!("{n} saved logins for this site"),
            };
            json!({"text": "", "title": title, "ask": false})
        })
    }

    /// Menu of the toolbar key (`anchor`: its place); also opened at the pointer, once per page, by
    /// a click into a login field.
    pub fn pw_menu(&mut self, anchor: crate::popup::Anchor) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some((_, origin)) = self.pw_tab(t.id) else { return };
        let id = t.id;
        let item = |id: String, text: &str| Line::Item(id, text.into(), true);
        let mut lines = Vec::new();
        with(|s| {
            let Some(p) = s.tabs.get(&id) else { return };
            if let Some(a) = &p.ask {
                let who = if a.user.is_empty() { String::new() } else { format!("{}  ·  ", a.user) };
                lines.push(Line::Item("pw:none".into(), format!("{who}{}", vault::host(&a.origin)), false));
                lines.push(item("pw:save".into(), if a.update { "Update password" } else { "Save password" }));
                if !a.update {
                    lines.push(item("pw:never".into(), "Never for this site"));
                }
                lines.push(item("pw:later".into(), "Not now"));
                lines.push(Line::Sep);
            }
            if p.origin == origin {
                for (n, label) in &p.offers {
                    lines.push(item(format!("pw:fill:{n}"), label));
                }
                if p.new_field {
                    lines.push(item("pw:strong".into(), "Use a strong password"));
                }
                if !p.offers.is_empty() || p.new_field {
                    lines.push(Line::Sep);
                }
            }
        });
        lines.extend(self.form_lines(id, &origin));
        lines.push(item("pw:page".into(), "Passwords, cards and addresses…"));
        match test_menu() {
            None => self.show_menu("pw", anchor, lines, Value::Null),
            Some(pick) => {
                let ids: Vec<String> = lines.iter().filter_map(|l| if let Line::Item(id, _, true) = l { Some(id.clone()) } else { None }).collect();
                println!("ferrow-test: password menu {}", ids.join(" "));
                if let Some(id) = pick.split(',').find_map(|p| ids.iter().find(|i| i.starts_with(p))) {
                    self.on_pw_menu(&id.clone()["pw:".len()..]);
                }
            }
        }
    }

    /// A pick from [`App::pw_menu`] (id without `pw:`).
    pub fn on_pw_menu(&mut self, rest: &str) {
        let Some(tab) = self.tabs.get(self.active).map(|t| t.id) else { return };
        if self.on_form_menu(tab, rest) {
            return;
        }
        let take = || with(|s| s.tabs.get_mut(&tab).and_then(|t| t.ask.take()));
        match rest {
            "page" => self.open_page(PASSWORDS),
            "later" => {
                take();
            }
            "save" => {
                if let Some(a) = take() {
                    self.pw_job(move |w| {
                        let r = w.vault().and_then(|v| v.save(&a.origin, &a.user, &a.pass));
                        crate::sync::touch();
                        w.send(PwEv::Note(tab, match r {
                            Ok(_) => if a.update { "Password updated".into() } else { "Password saved".into() },
                            Err(e) => e,
                        }));
                        w.push();
                    });
                }
            }
            "never" => {
                if let Some(a) = take() {
                    self.pw_job(move |w| {
                        if let Ok(v) = w.vault() {
                            let _ = v.set_never(vault::host(&a.origin), true);
                            crate::sync::touch();
                        }
                        w.push();
                    });
                }
            }
            "strong" => {
                if let (Some((_, origin)), Ok(p)) = (self.pw_tab(tab), vault::generate(16)) {
                    self.pw_fill(tab, &origin, "", p, true);
                }
            }
            r => {
                let Some(id) = r.strip_prefix("fill:").and_then(|n| n.parse::<i64>().ok()) else { return };
                let Some((_, origin)) = self.pw_tab(tab) else { return };
                // Only what was offered for the page that is still there.
                if !with(|s| s.tabs.get(&tab).is_some_and(|t| t.origin == origin && t.offers.iter().any(|o| o.0 == id))) {
                    return;
                }
                self.pw_job(move |w| {
                    let r = w.vault().and_then(|v| {
                        let row = v.row(id)?.filter(|r| vault::fit(&origin, &r.origin).is_some()).ok_or("This login no longer exists.")?;
                        Ok((row.username, v.password(id)?))
                    });
                    match r {
                        Ok((user, pass)) => {
                            w.send(PwEv::Fill(tab, origin, user, pass, false));
                            if let Ok(v) = w.vault() {
                                v.mark_used(id);
                            }
                        }
                        Err(e) => w.send(PwEv::Note(tab, e)),
                    }
                });
            }
        }
        self.render();
    }

    /// Puts a login into the top frame if the tab still shows `origin` and is in front.
    fn pw_fill(&mut self, tab: u32, origin: &str, user: &str, pass: Secret, generated: bool) {
        if self.tabs.get(self.active).map(|t| t.id) != Some(tab) {
            return;
        }
        let Some((v, now)) = self.pw_tab(tab) else { return };
        if now != origin {
            return;
        }
        with(|s| {
            let t = s.tabs.entry(tab).or_default();
            t.filled = Some(t.load);
        });
        let p = self.proxy.clone();
        let _ = v.evaluate_script_with_callback(&crate::pw_js::fill(origin, user, &pass, generated), move |r| {
            let _ = p.send_event(Ev::Pw(PwEv::Filled(tab, r.trim_matches('"').to_string())));
        });
        let _ = v.focus();
    }

    pub fn on_pw_ev(&mut self, ev: PwEv) {
        match ev {
            PwEv::Form(e) => self.on_form_ev(e),
            PwEv::Passkey(tab, origin, id, out, said_no) => self.on_pk_done(tab, &origin, id, &out, said_no),
            #[cfg(all(target_os = "macos", feature = "phone"))]
            PwEv::Phone(e) => self.on_phone(e),
            PwEv::State(v) => {
                with(|s| s.page = v);
                self.pw_push();
            }
            PwEv::Status(t) => {
                with(|s| s.status = t);
                self.pw_push();
            }
            PwEv::Locked(missing, t) => {
                with(|s| s.locked = Some((missing, t)));
                self.pw_push();
            }
            PwEv::Reveal(id, p, edit) => {
                let js = Secret::new(format!("window.F&&F.secret({})", json!({"id": id, "password": p.as_str(), "edit": edit})));
                self.pw_eval(PASSWORDS, &js);
            }
            PwEv::Copy(p) => {
                let mark = secure::copy_secret(&self.window, &p);
                with(|s| {
                    s.clipboard = mark;
                    s.status = if mark.is_some() { "Copied. The clipboard is emptied after one minute.".into() } else { "The password could not be copied.".into() };
                });
                if let Some(m) = mark {
                    let px = self.proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(CLIPBOARD_FOR);
                        let _ = px.send_event(Ev::Pw(PwEv::ClearClipboard(m)));
                    });
                }
                self.pw_push();
            }
            PwEv::ClearClipboard(m) => secure::clear_clipboard(&self.window, m),
            PwEv::Export => {
                let Some(path) = secure::pick_save(&self.window, "Ferrow Passwords.csv") else { return };
                self.pw_job(move |w| {
                    let r = w.vault().and_then(|v| v.csv()).and_then(|(text, n)| write_private(&path, text.as_bytes()).map(|_| n));
                    match r {
                        Ok(n) => w.send(PwEv::Status(format!("Exported {n} password{} to {}. The file is not encrypted: delete it when you are done.", if n == 1 { "" } else { "s" }, path.display()))),
                        Err(e) => w.failed(e),
                    }
                });
            }
            PwEv::Offers(tab, origin, offers, new, click) => {
                if self.pw_tab(tab).is_none_or(|(_, o)| o != origin) {
                    return;
                }
                let active = self.tabs.get(self.active).map(|t| t.id) == Some(tab);
                let open = with(|s| {
                    let t = s.tabs.entry(tab).or_default();
                    (t.origin, t.offers) = (origin, offers);
                    t.new_field |= new;
                    let any = !t.offers.is_empty() || new;
                    // Once per page, after a real click, and not while an agent is at work.
                    let open = click && any && !t.opened && active && !crate::agent::active();
                    t.opened |= open;
                    open
                });
                self.render();
                if open {
                    self.pw_menu(crate::popup::Anchor::cursor());
                }
            }
            PwEv::Ask(tab, origin, user, pass, update) => {
                if self.index_of(tab).is_none() {
                    return;
                }
                with(|s| s.tabs.entry(tab).or_default().ask = Some(Pending { origin, user, pass, update, at: Instant::now() }));
                self.render();
                if test_menu().is_some_and(|m| m.contains("pw:save")) {
                    self.pw_menu(crate::popup::Anchor::cursor());
                }
            }
            PwEv::Fill(tab, origin, user, pass, generated) => self.pw_fill(tab, &origin, &user, pass, generated),
            PwEv::Filled(tab, r) => {
                let text = match r.as_str() {
                    "touched" => "Reload the page to fill: an AI agent worked on it",
                    "none" => "No login fields on this page",
                    _ => "",
                };
                with(|s| {
                    let t = s.tabs.entry(tab).or_default();
                    if r != "ok" && r != "user" {
                        t.filled = None; // nothing was filled
                    }
                    if !text.is_empty() {
                        t.note = Some((text.into(), Instant::now()));
                    }
                });
                if secure::testing() {
                    println!("ferrow-test: fill {r}");
                }
                self.render();
            }
            PwEv::Note(tab, text) => {
                with(|s| s.tabs.entry(tab).or_default().note = Some((text, Instant::now())));
                self.render();
            }
            PwEv::Browsers(v) => {
                with(|s| s.browsers = v);
                self.import_push();
            }
            PwEv::Progress(t) => {
                with(|s| s.progress = t);
                self.import_push();
            }
            PwEv::Failed(name, e) => {
                with(|s| s.report.push(json!({"name": name, "error": e})));
                self.import_push();
            }
            PwEv::Read(name, data, pw) => self.import_merge(name, *data, pw),
            PwEv::NeedPass(path, wrong) => {
                with(|s| s.need_pass = Some((path, wrong)));
                self.import_push();
            }
            PwEv::ImportDone => {
                with(|s| {
                    s.busy = false;
                    s.progress.clear();
                });
                self.import_push();
                self.pw_job(|w| w.push());
            }
        }
    }

    /// Runs a script in the open tab that shows `page` (never in another page).
    pub fn pw_eval(&self, page: &str, js: &str) {
        for t in self.tabs.iter().filter(|t| !t.private) {
            if let Some(v) = t.view.as_ref().filter(|v| shows(v, page)) {
                let _ = v.evaluate_script(js);
            }
        }
    }

    /// Empties the clipboard when Ferrow quits before the minute is over.
    pub fn pw_quit(&self) {
        if let Some(m) = with(|s| s.clipboard.take()) {
            secure::clear_clipboard(&self.window, m);
        }
    }

    // ------------------------------------------------------------ Passwords page

    fn pw_push(&self) {
        let v = with(|s| {
            let mut v = s.page.clone();
            if v.is_object() {
                v["status"] = s.status.as_str().into();
                v["locked"] = s.locked.as_ref().map(|(m, t)| json!({"missing": m, "text": t})).unwrap_or_default();
            }
            v
        });
        if v.is_object() {
            self.pw_eval(PASSWORDS, &format!("window.F&&F.state({v})"));
        }
    }

    fn on_pw_page(&mut self, m: &Msg) {
        let id = m.id as i64;
        with(|s| s.status.clear());
        if m.k.starts_with("form") {
            return self.on_form_page(m);
        }
        match m.k.as_str() {
            "ready" => {
                self.pw_job(|w| w.push());
                self.test_page_js();
            }
            "import" => self.open_page(IMPORT),
            "unlock" => {
                with(|s| s.locked = None);
                self.pw_job(|w| {
                    let r = w.vault().and_then(|v| v.check().map_err(|e| e.text()));
                    if let Err(e) = r {
                        w.failed(e);
                    }
                    w.push();
                });
            }
            "reset" => {
                // Only a store without its key can be put aside.
                if !with(|s| s.locked.take().is_some_and(|l| l.0)) {
                    return;
                }
                self.pw_job(|w| {
                    if let Err(e) = w.vault().and_then(|v| if v.check() == Err(KeyError::Missing) { v.reset() } else { Ok(()) }) {
                        w.send(PwEv::Status(e));
                    }
                    crate::sync::pw::replaced();
                    crate::sync::touch();
                    w.push();
                });
            }
            "pkDelete" => self.pw_job(move |w| {
                if let Err(e) = w.vault().and_then(|v| v.passkey_delete(id)) {
                    w.failed(e);
                }
                w.push();
            }),
            "show" | "edit" | "copy" => {
                let k = m.k.clone();
                self.pw_job(move |w| {
                    let why = match k.as_str() {
                        "show" => "show a saved password",
                        "edit" => "change a saved password",
                        _ => "copy a saved password",
                    };
                    if !w.allowed(why, false) {
                        return w.send(PwEv::Status("Not confirmed.".into()));
                    }
                    match w.vault().and_then(|v| v.password(id)) {
                        Ok(p) if k == "copy" => w.send(PwEv::Copy(p)),
                        Ok(p) => w.send(PwEv::Reveal(id, p, k == "edit")),
                        Err(e) => w.failed(e),
                    }
                });
            }
            // `url` = address, `ext` = username, `data` = password (empty: keep it).
            "add" | "update" => {
                let (add, url, user, pass) = (m.k == "add", m.url.clone(), m.ext.trim().to_string(), Secret::new(m.data.clone()));
                self.pw_job(move |w| {
                    if !add && !w.allowed("change a saved password", false) {
                        return w.send(PwEv::Status("Not confirmed.".into()));
                    }
                    let r = w.vault().and_then(|v| if add { v.save(&url, &user, &pass).map(|_| ()) } else { v.update(id, &user, Some(&pass)) });
                    crate::sync::touch();
                    match r {
                        Ok(()) => w.send(PwEv::Status("Saved.".into())),
                        Err(e) => w.failed(e),
                    }
                    w.push();
                });
            }
            "delete" => self.pw_job(move |w| {
                if let Err(e) = w.vault().and_then(|v| v.delete(id)) {
                    w.send(PwEv::Status(e));
                }
                crate::sync::touch();
                w.push();
            }),
            "export" => self.pw_job(|w| {
                if w.allowed("export all saved passwords", true) {
                    w.send(PwEv::Export);
                } else {
                    w.send(PwEv::Status("Not confirmed. Nothing was exported.".into()));
                }
            }),
            "enabled" => {
                let on = m.on;
                self.pw_job(move |w| {
                    if w.vault().and_then(|v| v.set_enabled(on)).is_ok() {
                        ENABLED.store(on, Ordering::Relaxed);
                    }
                    w.push();
                });
            }
            "allowSite" => {
                let host = m.data.clone();
                self.pw_job(move |w| {
                    if let Ok(v) = w.vault() {
                        let _ = v.set_never(&host, false);
                        crate::sync::touch();
                    }
                    w.push();
                });
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ Import page

    fn import_push(&self) {
        let v = with(|s| {
            json!({
                "browsers": s.browsers, "direct": cfg!(not(feature = "mas")), "mac": cfg!(target_os = "macos"), "busy": s.busy, "progress": s.progress, "report": s.report,
                "needPass": s.need_pass.as_ref().map(|(p, wrong)| json!({"name": p.file_name().map(|n| n.to_string_lossy()), "wrong": wrong})),
            })
        });
        self.pw_eval(IMPORT, &format!("window.F&&F.state({v})"));
    }

    fn import_start(&self) {
        with(|s| {
            s.busy = true;
            s.need_pass = None;
        });
        self.import_push();
    }

    fn on_import(&mut self, m: &Msg) {
        if with(|s| s.busy) && m.k != "ready" {
            return;
        }
        match m.k.as_str() {
            "ready" => {
                self.import_push();
                #[cfg(not(feature = "mas"))]
                self.pw_job(|w| w.send(PwEv::Browsers(serde_json::to_value(crate::browsers::installed()).unwrap_or_default())));
                self.test_page_js();
            }
            "passwords" => self.open_page(PASSWORDS),
            // `{from: [[browser, profile folder]], kinds: [..]}`
            #[cfg(not(feature = "mas"))]
            "browsers" => {
                #[derive(serde::Deserialize)]
                struct Pick {
                    from: Vec<(String, String, String)>,
                    kinds: Vec<String>,
                }
                let Ok(p) = serde_json::from_str::<Pick>(&m.data) else { return };
                let has = |k: &str| p.kinds.iter().any(|x| x == k);
                let kinds = crate::browsers::Kinds { bookmarks: has("bookmarks"), history: has("history"), passwords: has("passwords") };
                with(|s| s.report.clear());
                self.import_start();
                self.pw_job(move |w| {
                    let tmp = w.tmp();
                    for (id, dir, name) in p.from {
                        let px = w.proxy.clone();
                        let say = |t: &str| {
                            let _ = px.send_event(Ev::Pw(PwEv::Progress(format!("{name}: {t}"))));
                        };
                        match crate::browsers::read(&id, &dir, kinds, &tmp, &say) {
                            Ok(d) => w.deliver(name, d),
                            Err(e) => w.send(PwEv::Failed(name, e)),
                        }
                    }
                    w.done();
                });
            }
            "files" => {
                let files = secure::pick_files(&self.window);
                if files.is_empty() {
                    return;
                }
                with(|s| s.report.clear());
                self.import_start();
                self.pw_job(move |w| {
                    files.iter().for_each(|f| w.read_file(f, None));
                    w.done();
                });
            }
            // Passphrase of a Ferrow backup; empty = import it without its passwords.
            "pass" => {
                let Some((path, _)) = with(|s| s.need_pass.take()) else { return };
                let pass = Secret::new(m.data.clone());
                self.import_start();
                self.pw_job(move |w| {
                    w.read_file(&path, Some(&pass));
                    w.done();
                });
            }
            "cancel" => {
                with(|s| s.need_pass = None);
                self.import_push();
            }
            _ => {}
        }
    }

    /// Adds one source's bookmarks, history and notes, and its line in the report.
    fn import_merge(&mut self, name: String, d: Data, pw: Option<Result<Imported, String>>) {
        let mut parts = Vec::new();
        let mut notes = d.notes_for_user;
        let line = |kind: &str, c: Counts| json!({"kind": kind, "found": c.found, "added": c.added, "present": c.present, "old": c.old});
        let (bookmarks, history) = (!d.bookmarks.is_empty(), !d.history.is_empty());
        if bookmarks {
            parts.push(line("Bookmarks", merge(&mut self.stores.bookmarks, d.bookmarks, false, usize::MAX)));
        }
        if history {
            let c = merge(&mut self.stores.history, d.history, true, HISTORY_MAX);
            if c.old > 0 {
                notes.push(format!("Ferrow keeps the {} newest history pages; older ones were left out.", thousands(HISTORY_MAX)));
            }
            parts.push(line("History", c));
        }
        if !d.notes.is_empty() {
            let found = d.notes.len();
            let added = crate::profiles::merge_notes(&mut self.stores.notes, d.notes);
            parts.push(line("Notes", Counts { found, added, present: found - added, old: 0 }));
        }
        if !parts.is_empty() {
            self.stores.imported();
            self.render_panel();
            self.render();
        }
        let locked = d.app_bound + d.unreadable;
        match pw {
            Some(Ok(n)) => parts.push(json!({
                "kind": "Passwords", "found": n.added + n.updated + n.present + n.kept + n.skipped + locked,
                "added": n.added, "updated": n.updated, "present": n.present, "kept": n.kept, "locked": locked,
            })),
            Some(Err(e)) => notes.push(format!("Passwords were not saved: {e}")),
            None if locked > 0 => parts.push(json!({"kind": "Passwords", "found": locked, "added": 0, "present": 0, "locked": locked})),
            None => {}
        }
        with(|s| s.report.push(json!({"name": name, "parts": parts, "skipped": d.skipped, "notes": notes})));
        self.import_push();
    }

    /// Test runs only: runs the script `FERROW_PAGE_JS` in a page of this module when it opened.
    fn test_page_js(&self) {
        if !secure::testing() {
            return;
        }
        if let Some(js) = std::env::var_os("FERROW_PAGE_JS").and_then(|f| std::fs::read_to_string(f).ok()) {
            self.pw_eval(PASSWORDS, &js);
            self.pw_eval(IMPORT, &js);
        }
    }
}

// ---------------------------------------------------------------- helpers

struct Counts {
    found: usize,
    added: usize,
    present: usize,
    old: usize,
}

/// Adds the entries of `src` whose page `dst` does not have yet (bookmarks at the end, history by
/// time, cut to `max`). Several visits of one page count once, with the newest time.
fn merge(dst: &mut Vec<Entry>, src: Vec<Entry>, by_time: bool, max: usize) -> Counts {
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut new: Vec<Entry> = Vec::new();
    for e in src {
        match at.get(&e.url) {
            Some(&i) => {
                let n = &mut new[i];
                n.time = n.time.max(e.time);
                if n.title.is_empty() {
                    n.title = e.title;
                }
            }
            None => {
                at.insert(e.url.clone(), new.len());
                new.push(e);
            }
        }
    }
    let found = new.len();
    let have: HashSet<String> = dst.iter().map(|e| e.url.clone()).collect();
    new.retain(|e| !have.contains(&e.url));
    let fresh = new.len();
    dst.append(&mut new);
    if by_time {
        dst.sort_by(|a, b| b.time.cmp(&a.time));
    }
    let old = if dst.len() > max { dst.split_off(max).iter().filter(|e| !have.contains(&e.url)).count() } else { 0 };
    Counts { found, added: fresh - old, present: found - fresh, old }
}

fn thousands(n: usize) -> String {
    if n >= 1000 { format!("{},{:03}", n / 1000, n % 1000) } else { n.to_string() }
}

/// A new file only this user can read.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        o.mode(0o600);
        if path.exists() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    o.open(path).and_then(|mut f| f.write_all(bytes)).map_err(|e| format!("The file could not be written: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(url: &str, time: u64) -> Entry {
        Entry { url: url.into(), title: String::new(), time }
    }

    #[test]
    fn merge_counts() {
        let mut dst = vec![e("a", 50), e("b", 40)];
        let c = merge(&mut dst, vec![e("b", 99), e("c", 45), e("c", 60), e("d", 10), e("f", 5)], true, 4);
        assert_eq!((c.found, c.added, c.present, c.old), (4, 2, 1, 1));
        assert_eq!(dst.iter().map(|e| e.url.as_str()).collect::<Vec<_>>(), ["c", "a", "b", "d"]);
        assert_eq!(thousands(20000), "20,000");
    }

    #[test]
    fn only_the_exact_pages_are_served() {
        for ok in ["ferrow://passwords/", "http://ferrow.passwords/", "ferrow://import/"] {
            let r = serve(ok).unwrap();
            assert!(r.headers()["Content-Security-Policy"].to_str().unwrap().contains("frame-ancestors 'none'"), "{ok}");
        }
        for no in ["ferrow://passwords/x", "ferrow://home/?passwords", "https://passwords/", "ferrow://settings/#passwords"] {
            assert!(serve(no).is_none(), "{no}");
        }
        assert!(page_script(true).is_none(), "incognito gets no script");
    }

    #[test]
    fn events_do_not_print_secrets() {
        let ev = Ev::Pw(PwEv::Copy(Secret::new("made-up-secret".into())));
        assert!(!format!("{ev:?}").contains("made-up-secret"));
    }

    #[test]
    fn fill_script_quotes_values() {
        let js = crate::pw_js::fill("https://a.example", "a\"b", "x');alert(1)//\\", false);
        assert!(js.ends_with(r#"("https://a.example","a\"b","x');alert(1)//\\",false)"#));
    }
}
