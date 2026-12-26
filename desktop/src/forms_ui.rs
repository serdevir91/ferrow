//! Payment cards and addresses in the app: noticing their forms, the menu that fills one, the
//! question to save one, and their part of the Passwords page. Rules and page scripts are in
//! `ferrow_core::forms`, storage in `vault.rs`, sync in `sync/pw.rs`.
//!
//! Same rules as for passwords (`pw_ui.rs`): the page script only sends, the origin comes from the
//! webview, nothing in incognito tabs, a card or address enters a page only after a menu pick and
//! only in its top frame. A card also asks who is at the computer. The security code is never kept.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ferrow_core::forms::{self, Fields, Question};
use ferrow_core::sync::sealed::{Form, KIND_ADDRESS, KIND_CARD};
use serde_json::{Value, json};

use crate::pw_ui::{PwEv, Worker, test_menu};
use crate::sync_ui::Line;
use crate::vault::{self, Vault};
use crate::{App, Ev, Msg};

/// An unanswered "Save card?" is forgotten after this time.
const ASK_FOR: Duration = Duration::from_secs(300);
/// Rows in the menu.
const MENU: usize = 8;

static CARDS: AtomicBool = AtomicBool::new(true);
static ADDRESSES: AtomicBool = AtomicBool::new(true);

fn flag(kind: &str) -> Option<&'static AtomicBool> {
    match kind {
        KIND_CARD => Some(&CARDS),
        KIND_ADDRESS => Some(&ADDRESSES),
        _ => None,
    }
}

fn on(kind: &str) -> bool {
    flag(kind).is_some_and(|f| f.load(Ordering::Relaxed))
}

/// Reads the switches once the worker opened the store.
pub fn opened(v: &Vault) {
    for k in [KIND_CARD, KIND_ADDRESS] {
        flag(k).expect("known kind").store(v.form_on(k), Ordering::Relaxed);
    }
}

/// Script for a new tab (None for incognito and while both are off).
pub fn page_script(private: bool) -> Option<String> {
    (!private && (on(KIND_CARD) || on(KIND_ADDRESS))).then(|| forms::capture_js("o.t='form';if(window.ipc)window.ipc.postMessage(JSON.stringify(o))"))
}

pub enum FormEv {
    /// For a tab's page: (tab, origin, kind, [(id, menu text)], open the menu).
    Offers(u32, String, String, Vec<(String, String)>, bool),
    /// A form that is not saved yet: (tab, origin, kind, fields, id of an outdated one, menu text).
    Ask(u32, String, String, Fields, Option<String>, String),
    /// The picked one, ready to fill: (tab, origin, form).
    Fill(u32, String, Form),
    Filled(u32, String),
    /// One to edit on the Passwords page.
    Edit(Form),
}

struct Ask {
    kind: String,
    fields: Fields,
    update: Option<String>,
    text: String,
    at: Instant,
}

#[derive(Default)]
struct TabForms {
    origin: String,
    kind: String,
    offers: Vec<(String, String)>,
    /// Kinds whose menu opened by itself on this page already.
    opened: HashSet<String>,
    ask: Option<Ask>,
}

thread_local! {
    static S: RefCell<HashMap<u32, TabForms>> = RefCell::default();
    /// Refused with "Not now": not asked again while Ferrow runs.
    static NO: RefCell<Vec<Fields>> = const { RefCell::new(Vec::new()) };
}

fn with<R>(tab: u32, f: impl FnOnce(&mut TabForms) -> R) -> R {
    S.with(|s| f(s.borrow_mut().entry(tab).or_default()))
}

fn noun(kind: &str) -> &'static str {
    if kind == KIND_CARD { "card" } else { "address" }
}

fn label(f: &Form) -> String {
    let (title, detail) = forms::title(f);
    if detail.is_empty() { title } else { format!("{title}  ·  {detail}") }
}

/// Their part of the Passwords page (no card numbers). Needs the store's key only when there are some.
pub fn page_state(w: &mut Worker) -> Value {
    let v = match w.vault() {
        Ok(v) => v,
        Err(e) => return json!({"error": e}),
    };
    let (list, error) = match v.forms() {
        Ok(l) => (l, Value::Null),
        Err(e) => (Vec::new(), e.into()),
    };
    let of = |kind: &str| -> Vec<Value> {
        let mut l: Vec<&Form> = list.iter().filter(|f| f.kind == kind).collect();
        l.sort_by_key(|f| (f.created, f.id.clone()));
        l.iter().map(|f| { let (t, d) = forms::title(f); json!({"id": f.id, "title": t, "detail": d}) }).collect()
    };
    json!({"card": of(KIND_CARD), "address": of(KIND_ADDRESS), "cardOn": v.form_on(KIND_CARD), "addressOn": v.form_on(KIND_ADDRESS), "error": error})
}

/// Saves a new or changed form; answers its id.
fn save(v: &mut Vault, kind: &str, id: Option<&str>, fields: &Fields) -> Result<(), String> {
    let mut fields = forms::clean(kind, fields)?;
    let now = vault::now_ms();
    let old = id.and_then(|id| v.forms().ok()?.into_iter().find(|f| f.id == id && f.kind == kind));
    let form = match old {
        Some(mut o) => {
            // The page knows no nickname of a card.
            if let (false, Some(l)) = (fields.contains_key("label"), o.fields.get("label")) {
                fields.insert("label".into(), l.clone());
            }
            (o.fields, o.changed) = (fields, now.max(o.changed + 1));
            o
        }
        None => Form { kind: kind.into(), id: vault::random::<12>()?.iter().map(|b| format!("{b:02x}")).collect(), fields, created: now, changed: now },
    };
    v.form_put(&form)?;
    crate::sync::touch();
    Ok(())
}

fn parse(data: &str) -> Option<Fields> {
    (data.len() <= 8_000).then(|| serde_json::from_str::<Fields>(data).ok()).flatten()
}

impl App {
    /// From the page script: a field of such a form is in use, or a filled form was sent.
    pub fn on_form_web(&mut self, tab: u32, m: &Msg, uri: &str) {
        let kind = m.ext.clone();
        if !on(&kind) {
            return;
        }
        let Some((_, origin)) = self.pw_tab(tab) else { return };
        if vault::origin(uri).as_deref() != Some(origin.as_str()) {
            return; // a frame of another site, or a page that is gone
        }
        match m.k.as_str() {
            "used" => {
                let click = m.on || test_menu().is_some();
                self.pw_job(move |w| {
                    let l = w.vault().and_then(|v| v.forms()).unwrap_or_default();
                    let l = l.iter().filter(|f| f.kind == kind).take(MENU).map(|f| (f.id.clone(), label(f))).collect();
                    w.send(PwEv::Form(FormEv::Offers(tab, origin, kind, l, click)));
                });
            }
            "sent" => {
                let Some(fields) = parse(&m.data).and_then(|f| forms::clean(&kind, &f).ok()) else { return };
                if NO.with(|n| n.borrow().contains(&fields)) {
                    return;
                }
                self.pw_job(move |w| {
                    let Ok(v) = w.vault() else { return };
                    if v.never().iter().any(|h| h == vault::host(&origin)) {
                        return;
                    }
                    let Ok(saved) = v.forms() else { return };
                    let update = match forms::question(&kind, &fields, &saved) {
                        Question::Known => return,
                        Question::New => None,
                        Question::Update(id) => Some(id),
                    };
                    let text = label(&Form { kind: kind.clone(), id: String::new(), fields: fields.clone(), created: 0, changed: 0 });
                    w.send(PwEv::Form(FormEv::Ask(tab, origin, kind, fields, update, text)));
                });
            }
            _ => {}
        }
    }

    /// A page load started in a tab: what was offered belongs to the old page. A question stays:
    /// it is asked while the shop already shows the next step.
    pub fn form_load(&self, tab: u32) {
        S.with(|s| s.borrow_mut().retain(|id, _| self.index_of(*id).is_some()));
        with(tab, |t| {
            t.origin.clear();
            t.offers.clear();
            t.opened.clear();
        });
    }

    /// Text of the toolbar key for this tab: (text, title, is a question).
    pub fn form_chip(&self, tab: u32) -> Option<(String, String, bool)> {
        with(tab, |t| {
            if t.ask.as_ref().is_some_and(|a| a.at.elapsed() > ASK_FOR) {
                t.ask = None;
            }
            if let Some(a) = &t.ask {
                return Some((format!("{} {}?", if a.update.is_some() { "Update" } else { "Save" }, noun(&a.kind)), a.text.clone(), true));
            }
            (!t.offers.is_empty()).then(|| (String::new(), format!("Fill in a saved {}", noun(&t.kind)), false))
        })
    }

    /// Their lines of the toolbar key's menu.
    pub fn form_lines(&self, tab: u32, origin: &str) -> Vec<Line> {
        let item = |id: String, text: &str| Line::Item(id, text.into(), true);
        with(tab, |t| {
            let mut l = Vec::new();
            if let Some(a) = &t.ask {
                let n = noun(&a.kind);
                l.push(Line::Item("pw:none".into(), a.text.clone(), false));
                l.push(item("pw:fsave".into(), &format!("{} {n}", if a.update.is_some() { "Update" } else { "Save" })));
                l.push(item("pw:fno".into(), "Not now"));
                l.push(item("pw:foff".into(), if a.kind == KIND_CARD { "Never save cards" } else { "Never save addresses" }));
                l.push(Line::Sep);
            }
            if t.origin == origin && !t.offers.is_empty() {
                l.extend(t.offers.iter().map(|(id, text)| item(format!("pw:form:{id}"), text)));
                l.push(Line::Sep);
            }
            l
        })
    }

    /// A pick from the menu; false when it is not one of these lines.
    pub fn on_form_menu(&mut self, tab: u32, rest: &str) -> bool {
        match rest {
            "fsave" | "fno" | "foff" => {
                let Some(a) = with(tab, |t| t.ask.take()) else { return true };
                match rest {
                    "fsave" => self.pw_job(move |w| {
                        let r = w.vault().and_then(|v| save(v, &a.kind, a.update.as_deref(), &a.fields));
                        w.send(PwEv::Note(tab, match r {
                            Ok(()) => format!("{} saved", if a.kind == KIND_CARD { "Card" } else { "Address" }),
                            Err(e) => e,
                        }));
                        w.push();
                    }),
                    "foff" => self.form_switch(a.kind, false),
                    _ => NO.with(|n| n.borrow_mut().push(a.fields)),
                }
            }
            r => {
                let Some(id) = r.strip_prefix("form:").map(str::to_owned) else { return false };
                let Some((_, origin)) = self.pw_tab(tab) else { return true };
                // Only what was offered for the page that is still there.
                if !with(tab, |t| t.origin == origin && t.offers.iter().any(|o| o.0 == id)) {
                    return true;
                }
                self.pw_job(move |w| {
                    let r = w.vault().and_then(|v| v.forms()).and_then(|l| l.into_iter().find(|f| f.id == id).ok_or_else(|| "It no longer exists.".into()));
                    match r {
                        Ok(f) => {
                            if f.kind == KIND_CARD && !w.allowed("fill in a payment card", false) {
                                return w.send(PwEv::Note(tab, "Not confirmed. Nothing was filled in.".into()));
                            }
                            if let Ok(v) = w.vault() {
                                v.form_used(&f.id);
                            }
                            w.send(PwEv::Form(FormEv::Fill(tab, origin, f)));
                        }
                        Err(e) => w.send(PwEv::Note(tab, e)),
                    }
                });
            }
        }
        self.render();
        true
    }

    fn form_switch(&self, kind: String, on: bool) {
        self.pw_job(move |w| {
            if let (Ok(v), Some(f)) = (w.vault(), flag(&kind)) {
                if v.set_form_on(&kind, on).is_ok() {
                    f.store(on, Ordering::Relaxed);
                }
            }
            w.push();
        });
    }

    pub fn on_form_ev(&mut self, ev: FormEv) {
        match ev {
            FormEv::Offers(tab, origin, kind, offers, click) => {
                if self.pw_tab(tab).is_none_or(|(_, o)| o != origin) {
                    return;
                }
                let front = self.tabs.get(self.active).map(|t| t.id) == Some(tab);
                let open = with(tab, |t| {
                    // Once per page and kind, after a real click, and not while an agent is at work.
                    let open = click && !offers.is_empty() && front && !crate::agent::active() && t.opened.insert(kind.clone());
                    (t.origin, t.kind, t.offers) = (origin, kind, offers);
                    open
                });
                self.render();
                if open {
                    self.pw_menu(crate::popup::Anchor::cursor());
                }
            }
            FormEv::Ask(tab, origin, kind, fields, update, text) => {
                if self.index_of(tab).is_none() {
                    return;
                }
                if crate::secure::testing() {
                    println!("ferrow-test: ask {kind} on {origin}");
                }
                with(tab, |t| t.ask = Some(Ask { kind, fields, update, text, at: Instant::now() }));
                self.render();
                if test_menu().is_some_and(|m| m.contains("pw:fsave")) {
                    self.pw_menu(crate::popup::Anchor::cursor());
                }
            }
            FormEv::Fill(tab, origin, f) => {
                if self.tabs.get(self.active).map(|t| t.id) != Some(tab) {
                    return;
                }
                self.pw_mark_filled(tab, true);
                let Some((v, _)) = self.pw_tab(tab).filter(|(_, o)| *o == origin) else { return self.pw_mark_filled(tab, false) };
                let p = self.proxy.clone();
                let js = zeroize::Zeroizing::new(forms::fill_js(&origin, &f));
                let _ = v.evaluate_script_with_callback(&js, move |r| {
                    let _ = p.send_event(Ev::Pw(PwEv::Form(FormEv::Filled(tab, r.trim_matches('"').to_string()))));
                });
                let _ = v.focus();
            }
            FormEv::Filled(tab, r) => {
                if r != "ok" {
                    self.pw_mark_filled(tab, false);
                    let text = match r.as_str() {
                        "touched" => "Reload the page to fill: an AI agent worked on it",
                        "insecure" => "Cards are only filled on pages with an encrypted connection",
                        _ => "No fields to fill on this page",
                    };
                    self.on_pw_ev(PwEv::Note(tab, text.into()));
                }
                if crate::secure::testing() {
                    println!("ferrow-test: form fill {r}");
                }
                self.render();
            }
            FormEv::Edit(f) => {
                let js = zeroize::Zeroizing::new(format!("window.F&&F.edit({})", f.to_json()));
                self.pw_eval(crate::pw_ui::PASSWORDS, &js);
            }
        }
    }

    /// Messages of the Passwords page about cards and addresses.
    pub fn on_form_page(&mut self, m: &Msg) {
        let id = m.url.clone();
        match m.k.as_str() {
            "formOn" => self.form_switch(m.ext.clone(), m.on),
            // `ext` = kind, `url` = id (empty: new), `data` = fields.
            "formSave" => {
                let (kind, Some(fields)) = (m.ext.clone(), parse(&m.data)) else { return };
                if flag(&kind).is_none() {
                    return;
                }
                self.pw_job(move |w| {
                    if kind == KIND_CARD && !id.is_empty() && !w.allowed("change a saved card", false) {
                        return w.send(PwEv::Status("Not confirmed.".into()));
                    }
                    let r = w.vault().and_then(|v| save(v, &kind, Some(&id).filter(|i| !i.is_empty()).map(String::as_str), &fields));
                    w.send(PwEv::Status(r.err().unwrap_or_else(|| "Saved.".into())));
                    w.push();
                });
            }
            "formDelete" => self.pw_job(move |w| {
                if let Err(e) = w.vault().and_then(|v| v.form_delete(&id)) {
                    w.send(PwEv::Status(e));
                }
                crate::sync::touch();
                w.push();
            }),
            // Shows everything, so a card asks who is at the computer.
            "formEdit" => self.pw_job(move |w| {
                let Some(f) = w.vault().and_then(|v| v.forms()).ok().and_then(|l| l.into_iter().find(|f| f.id == id)) else { return };
                if f.kind == KIND_CARD && !w.allowed("show a saved card", false) {
                    return w.send(PwEv::Status("Not confirmed.".into()));
                }
                w.send(PwEv::Form(FormEv::Edit(f)));
            }),
            _ => {}
        }
    }
}
