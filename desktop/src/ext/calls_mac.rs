//! The `chrome.*` calls of Ferrow's macOS extension runtime, on the event loop (they need the
//! tabs): messaging and ports, storage, tabs, alarms, action, scripting, native fetch, and the
//! lifecycle (load, background start, onInstalled/onStartup, declarativeNetRequest rules).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use ferrow_core::extension as fx;
use serde_json::{Map, Value, json};

use super::rt_mac::{self, Ctx, Loaded, PageKind};
use super::{ExtEv, now_ms};
use crate::{App, Ev};

const NO_RECEIVER: &str = "Could not establish connection. Receiving end does not exist.";

#[derive(Debug, Clone, PartialEq)]
enum End {
    Page(PageKind),
    Frame(u32, u32),
}

struct Pending {
    ext: String,
    caller: u64,
    left: usize,
    listened: bool,
}

struct PortRec {
    ext: String,
    opener: End,
    others: Vec<End>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Alarm {
    name: String,
    #[serde(rename = "scheduledTime")]
    scheduled: f64,
    #[serde(rename = "periodInMinutes", skip_serializing_if = "Option::is_none")]
    period: Option<f64>,
}

#[derive(Default)]
pub struct MacState {
    storage: HashMap<String, Value>,
    session: HashMap<String, Map<String, Value>>,
    pending: HashMap<u64, Pending>,
    next: u64,
    ports: HashMap<String, PortRec>,
    alarms: HashMap<String, Vec<Alarm>>,
    started: HashSet<String>,
    /// Tabs at the last tick: (id, url, title) and the active id, for tabs.onUpdated/onRemoved/onActivated.
    last_tabs: Vec<(u32, String, String)>,
    last_active: Option<u32>,
    rules_hash: HashMap<String, String>,
    /// `activeTab`: extension -> (tab, origin) the user picked it on.
    pub granted: HashMap<String, (u32, String)>,
}

/// `https://host:port` of an address (what an `activeTab` grant is tied to).
pub fn origin_of(url: &str) -> String {
    url::Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default()
}

fn ext_data(app: &App, id: &str) -> PathBuf {
    let d = app.data.join("extension-data").join(id);
    let _ = std::fs::create_dir_all(&d);
    d
}

impl App {
    // ---------------------------------------------------------------- lifecycle

    /// At start: loads every enabled extension (before the session's tabs are built).
    pub fn ext_start(&mut self) {
        for u in ferrow_core::crx::list(&self.ext_root()) {
            if u.id == "smoke-test" || !self.exts.enabled(&u.id) {
                continue;
            }
            self.ext_mac_load(&u.id);
        }
    }

    fn ext_mac_load(&mut self, id: &str) {
        let dir = self.ext_dir(id);
        // Registered content scripts survive restarts unless registered with persistAcrossSessions: false.
        let mut dynamic = self.ext_registered(id);
        let n = dynamic.len();
        dynamic.retain(|c| c.get("persistAcrossSessions").and_then(Value::as_bool) != Some(false));
        if dynamic.len() != n {
            self.ext_save_registered(id, &dynamic);
        }
        match rt_mac::load(id, dir, &dynamic) {
            Ok(l) => {
                self.exts.errors.remove(id);
                if let Err(e) = rt_mac::start_background(id) {
                    self.exts.errors.insert(id.to_string(), e);
                }
                self.ext_load_rules(&l);
                self.ext_load_alarms(id);
            }
            Err(e) => {
                self.exts.errors.insert(id.to_string(), e);
            }
        }
    }

    /// Takes an extension out and loads it again if it is on (install, update, on/off).
    pub fn ext_mac_reload(&mut self, id: &str) {
        self.ext_mac_unload(id);
        if self.exts.enabled(id) && self.ext_dir(id).join("manifest.json").exists() {
            self.ext_mac_load(id);
        }
        self.ext_sync_tabs();
    }

    pub fn ext_mac_unload(&mut self, id: &str) {
        rt_mac::unload(id);
        let had_rules = self.exts.mac.rules_hash.remove(id).is_some();
        self.exts.mac.ports.retain(|_, p| p.ext != id);
        self.exts.mac.pending.retain(|_, p| p.ext != id);
        self.exts.mac.started.remove(id);
        self.exts.mac.alarms.remove(id);
        self.exts.mac.session.remove(id);
        self.exts.mac.storage.remove(id);
        self.ext_sync_tabs();
        if had_rules {
            self.mac_apply_rules();
        }
    }

    fn ext_sync_tabs(&self) {
        for t in &self.tabs {
            if let (Some(v), false) = (&t.view, t.private) {
                rt_mac::sync_tab(v);
            }
        }
    }

    // ---------------------------------------------------------------- declarativeNetRequest

    fn ext_load_rules(&mut self, l: &Loaded) {
        let sets: Vec<PathBuf> = l.m.rulesets.iter().filter(|r| r.enabled).filter_map(|r| fx::resolve(&l.dir, &r.path)).collect();
        if sets.is_empty() {
            return;
        }
        let (p, id) = (self.proxy.clone(), l.id.clone());
        std::thread::spawn(move || {
            let (mut lines, mut skipped) = (Vec::new(), 0);
            for s in &sets {
                if let Ok(t) = std::fs::read_to_string(s) {
                    let (l, k) = fx::dnr_ruleset(&t);
                    lines.extend(l);
                    skipped += k;
                }
            }
            let text = lines.join("\n");
            use sha2::Digest;
            let hash = format!("{:x}", sha2::Sha256::digest(text.as_bytes()))[..12].to_string();
            let rules = ferrow_core::webkit::convert([text.as_str()]);
            let chunks = rules.chunks(50_000);
            eprintln!("ferrow: extension {id}: {} rules -> {} WebKit rules in {} lists, {skipped} not mappable", lines.len(), rules.blocks.len() + rules.tail.len(), chunks.len());
            let _ = p.send_event(Ev::Ext(ExtEv::Rules(id, hash, chunks, skipped)));
        });
    }

    pub fn ext_rules_ready(&mut self, id: String, hash: String, chunks: Vec<String>, skipped: usize) {
        if rt_mac::get(&id).is_none() {
            return; // turned off meanwhile
        }
        self.exts.mac.rules_hash.insert(id.clone(), hash.clone());
        let p = self.proxy.clone();
        let ext = id.clone();
        rt_mac::compile_rules(&self.data, &id, &hash, chunks, move |ok, failed| {
            eprintln!("ferrow: extension {ext}: {ok} rule lists ready, {failed} failed, {skipped} rules skipped");
            let _ = p.send_event(Ev::Mac(crate::mac::MacEv::RulesReady));
        });
    }

    // ---------------------------------------------------------------- endpoints

    fn ctx_end(ctx: &Ctx) -> End {
        match ctx {
            Ctx::Content { tab, frame, .. } => End::Frame(*tab, *frame),
            Ctx::Page { kind, .. } => End::Page(*kind),
        }
    }

    fn deliver(&self, ext: &str, end: &End, evt: &Value) -> bool {
        match end {
            End::Page(kind) => rt_mac::deliver_page(ext, *kind, evt),
            End::Frame(tab, frame) => {
                let Some(i) = self.index_of(*tab) else { return false };
                let Some(v) = &self.tabs[i].view else { return false };
                rt_mac::eval_frames(v, ext, Some(*frame), &format!("globalThis.__ferrowExt&&__ferrowExt.deliver({evt})")) > 0
            }
        }
    }

    /// Every context of an extension (pages and content frames) gets an event.
    fn broadcast(&self, ext: &str, name: &str, args: Value, content_too: bool) {
        let evt = json!({"k": "event", "name": name, "args": args});
        for k in rt_mac::pages_of(ext) {
            rt_mac::deliver_page(ext, k, &evt);
        }
        if content_too {
            let js = format!("globalThis.__ferrowExt&&__ferrowExt.deliver({evt})");
            for t in &self.tabs {
                if let (Some(v), false) = (&t.view, t.private) {
                    rt_mac::eval_frames(v, ext, None, &js);
                }
            }
        }
    }

    fn to_background(&self, ext: &str, name: &str, args: Value) {
        rt_mac::deliver_page(ext, PageKind::Background, &json!({"k": "event", "name": name, "args": args}));
    }

    /// The user picked this extension on tab `i`, which is still on the same site (`activeTab`).
    fn ext_picked(&self, i: usize, l: &Loaded) -> bool {
        l.m.permissions.iter().any(|p| p == "activeTab")
            && self.exts.mac.granted.get(&l.id).is_some_and(|(tab, origin)| *tab == self.tabs[i].id && *origin == origin_of(&self.tabs[i].url))
    }

    fn tab_json(&self, i: usize, l: &Loaded) -> Value {
        let t = &self.tabs[i];
        let show = l.m.permissions.iter().any(|p| p == "tabs") || l.m.has_host(&t.url) || self.ext_picked(i, l);
        let mut o = json!({
            "id": t.id, "index": i, "windowId": 1, "active": i == self.active, "highlighted": i == self.active, "selected": i == self.active,
            "pinned": t.locked, "incognito": t.private, "discarded": t.view.is_none(), "autoDiscardable": true, "status": "complete",
            "groupId": -1, "audible": false, "mutedInfo": {"muted": false}, "frozen": false, "lastAccessed": now_ms() as f64,
        });
        if show {
            o["url"] = t.url.clone().into();
            o["title"] = (if t.title.is_empty() { t.url.clone() } else { t.title.clone() }).into();
        }
        o
    }

    fn sender(&self, ctx: &Ctx, l: &Loaded) -> Value {
        match ctx {
            Ctx::Content { tab, frame, url, .. } => {
                let tab = self.index_of(*tab).map(|i| self.tab_json(i, l));
                let origin = url.split('/').take(3).collect::<Vec<_>>().join("/");
                json!({"id": l.id, "url": url, "origin": origin, "frameId": frame, "tab": tab, "documentLifecycle": "active"})
            }
            Ctx::Page { url, .. } => json!({"id": l.id, "url": url, "origin": format!("ferrow-ext://{}", l.id)}),
        }
    }

    /// Message targets: the extension's pages, except the sender's own page.
    fn page_targets(ctx: &Ctx) -> Vec<End> {
        let own = match ctx {
            Ctx::Page { kind, .. } => Some(*kind),
            _ => None,
        };
        rt_mac::pages_of(ctx.ext()).into_iter().filter(|k| Some(*k) != own).map(End::Page).collect()
    }

    fn frame_targets(&self, ext: &str, tab: u32, frame: Option<u32>) -> Vec<End> {
        let Some(i) = self.index_of(tab) else { return Vec::new() };
        let Some(v) = &self.tabs[i].view else { return Vec::new() };
        let mut f: Vec<End> = rt_mac::frames(v, ext).into_iter().filter(|(id, _)| frame.is_none_or(|x| x == *id)).map(|(id, _)| End::Frame(tab, id)).collect();
        f.dedup();
        f
    }

    // ---------------------------------------------------------------- calls

    pub fn ext_call(&mut self, ctx: Ctx, v: Value, rid: u64) {
        let ext = ctx.ext().to_string();
        let Some(l) = rt_mac::get(&ext) else { return rt_mac::reply(rid, Err("This extension is off.".into())) };
        let t = v.get("t").and_then(Value::as_str).unwrap_or_default().to_string();
        let res: Result<Value, String> = match t.as_str() {
            "hello" => Ok(match &ctx {
                Ctx::Content { frame, .. } => json!({ "frameId": frame }),
                _ => Value::Null,
            }),
            "ready" => {
                if let Ctx::Page { kind, .. } = &ctx {
                    rt_mac::page_ready(&ext, *kind);
                    if *kind == PageKind::Background {
                        self.ext_background_started(&ext);
                    }
                }
                Ok(Value::Null)
            }
            "missing" => {
                let api = v.get("api").and_then(Value::as_str).unwrap_or_default().to_string();
                let list = self.exts.missing.entry(ext.clone()).or_default();
                if !api.is_empty() && !list.contains(&api) {
                    eprintln!("ferrow: extension {} called {api}, which Ferrow for Mac does not have", l.name());
                    list.push(api);
                }
                Ok(Value::Null)
            }
            "bgError" => {
                let m = v.get("message").and_then(Value::as_str).unwrap_or("error").to_string();
                self.exts.errors.insert(ext.clone(), format!("Background script error: {m}"));
                Ok(Value::Null)
            }
            "send" => {
                let targets = Self::page_targets(&ctx);
                return self.ext_send(&ctx, &l, targets, v.get("msg").cloned().unwrap_or(Value::Null), rid);
            }
            "tabSend" => {
                let tab = v.get("tab").and_then(Value::as_u64).unwrap_or(0) as u32;
                let frame = v.get("frameId").and_then(Value::as_u64).map(|f| f as u32);
                let targets = self.frame_targets(&ext, tab, frame);
                return self.ext_send(&ctx, &l, targets, v.get("msg").cloned().unwrap_or(Value::Null), rid);
            }
            "reply" => {
                self.ext_reply(&v);
                Ok(Value::Null)
            }
            "connect" => {
                self.ext_connect(&ctx, &l, &v);
                Ok(Value::Null)
            }
            "portMsg" => {
                self.ext_port_msg(&ctx, &v);
                Ok(Value::Null)
            }
            "portClose" => {
                let port = v.get("port").and_then(Value::as_str).unwrap_or_default().to_string();
                self.ext_port_close(&port, &Self::ctx_end(&ctx));
                Ok(Value::Null)
            }
            "storage" => self.ext_storage(&ext, &v),
            "tabs" => self.ext_tabs(&ctx, &l, &v),
            "alarm" => self.ext_alarm(&ext, &v),
            "action" => self.ext_action_call(&ext, &v),
            "options" => {
                self.ext_open_options(&ext);
                Ok(Value::Null)
            }
            "exec" | "css" => return self.ext_exec(&ctx, &l, &v, rid),
            "regCS" => self.ext_register_scripts(&l, &v),
            "fetch" => return self.ext_fetch(&l, &v, rid),
            "size" => {
                if let Ctx::Page { kind: PageKind::Popup, .. } = ctx {
                    rt_mac::popup_size(v.get("w").and_then(Value::as_f64).unwrap_or(360.0), v.get("h").and_then(Value::as_f64).unwrap_or(240.0));
                }
                Ok(Value::Null)
            }
            "closePopup" => {
                rt_mac::close_popup();
                Ok(Value::Null)
            }
            "dnr" => Ok(json!(l.m.rulesets.iter().filter(|r| r.enabled).map(|r| r.id.clone()).collect::<Vec<_>>())),
            "reload" => {
                let _ = rt_mac::start_background(&ext);
                Ok(Value::Null)
            }
            other => Err(format!("Ferrow does not know the call {other}.")),
        };
        rt_mac::reply(rid, res);
    }

    // ---------------------------------------------------------------- scripting.registerContentScripts

    fn ext_registered(&self, id: &str) -> Vec<Value> {
        std::fs::read_to_string(ext_data(self, id).join("scripts.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    fn ext_save_registered(&self, id: &str, list: &[Value]) {
        let p = ext_data(self, id).join("scripts.json");
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, Value::from(list.to_vec()).to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    /// `{op: register|get|unregister|update, scripts | ids}` (Chrome's checks and error texts).
    fn ext_register_scripts(&mut self, l: &Loaded, v: &Value) -> Result<Value, String> {
        if !l.m.permissions.iter().any(|p| p == "scripting") {
            return Err("The \"scripting\" permission is required.".into());
        }
        let id_of = |c: &Value| c.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
        let mut list = self.ext_registered(&l.id);
        let scripts: Vec<Value> = v.get("scripts").and_then(Value::as_array).cloned().unwrap_or_default();
        let ids: Option<Vec<String>> = v.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
        match v.get("op").and_then(Value::as_str).unwrap_or_default() {
            "get" => return Ok(Value::from(list.into_iter().filter(|c| ids.as_ref().is_none_or(|i| i.contains(&id_of(c)))).collect::<Vec<_>>())),
            "register" => {
                for c in &scripts {
                    let id = id_of(c);
                    if id.is_empty() || id.starts_with('_') {
                        return Err(format!("Script's ID '{id}' must not be empty or start with '_'."));
                    }
                    if list.iter().chain(scripts.iter().take_while(|x| !std::ptr::eq(*x, c))).any(|x| id_of(x) == id) {
                        return Err(format!("Duplicate script ID '{id}'"));
                    }
                    let has = |k: &str| c.get(k).and_then(Value::as_array).is_some_and(|a| !a.is_empty());
                    if !has("matches") {
                        return Err(format!("Script with ID '{id}' must specify 'matches'."));
                    }
                    if !has("js") && !has("css") {
                        return Err(format!("Script with ID '{id}' must specify at least one js or css file."));
                    }
                }
                list.extend(scripts);
            }
            "update" => {
                for c in &scripts {
                    let id = id_of(c);
                    let Some(old) = list.iter_mut().find(|x| id_of(x) == id) else { return Err(format!("Script with ID '{id}' does not exist.")) };
                    if let (Some(o), Some(n)) = (old.as_object_mut(), c.as_object()) {
                        for (k, val) in n {
                            o.insert(k.clone(), val.clone());
                        }
                    }
                }
            }
            "unregister" => match ids {
                Some(ids) => {
                    if let Some(bad) = ids.iter().find(|i| !list.iter().any(|c| &id_of(c) == *i)) {
                        return Err(format!("Nonexistent script ID '{bad}'"));
                    }
                    list.retain(|c| !ids.contains(&id_of(c)));
                }
                None => list.clear(),
            },
            other => return Err(format!("Ferrow does not know scripting call {other}.")),
        }
        self.ext_save_registered(&l.id, &list);
        rt_mac::set_dynamic(&l.id, &list);
        self.ext_sync_tabs();
        Ok(Value::Null)
    }

    fn ext_background_started(&mut self, ext: &str) {
        let info = self.exts.info(ext);
        if let Some(reason) = info.pending.clone() {
            let mut d = json!({ "reason": reason });
            if let Some(p) = info.previous.clone().filter(|_| reason == "update") {
                d["previousVersion"] = p.into();
            }
            self.to_background(ext, "runtime.onInstalled", json!([d]));
            if let Some(e) = self.exts.file.exts.get_mut(ext) {
                e.pending = None;
            }
            self.exts.save(&self.data);
        } else if self.exts.mac.started.insert(ext.to_string()) {
            self.to_background(ext, "runtime.onStartup", json!([]));
        }
        self.exts.mac.started.insert(ext.to_string());
    }

    fn ext_send(&mut self, ctx: &Ctx, l: &Loaded, targets: Vec<End>, msg: Value, rid: u64) {
        if targets.is_empty() {
            return rt_mac::reply(rid, Err(NO_RECEIVER.into()));
        }
        self.exts.mac.next += 1;
        let mid = self.exts.mac.next;
        let evt = json!({"k": "msg", "msg": msg, "sender": self.sender(ctx, l), "rid": mid});
        let mut sent = 0;
        for t in &targets {
            if self.deliver(&l.id, t, &evt) {
                sent += 1;
            }
        }
        if sent == 0 {
            return rt_mac::reply(rid, Err(NO_RECEIVER.into()));
        }
        self.exts.mac.pending.insert(mid, Pending { ext: l.id.clone(), caller: rid, left: sent, listened: false });
    }

    fn ext_reply(&mut self, v: &Value) {
        let mid = v.get("rid").and_then(Value::as_u64).unwrap_or(0);
        let kind = v.get("kind").and_then(Value::as_str).unwrap_or_default();
        let Some(p) = self.exts.mac.pending.get_mut(&mid) else { return };
        match kind {
            "value" => {
                let caller = p.caller;
                self.exts.mac.pending.remove(&mid);
                let undef = v.get("undef").and_then(Value::as_bool).unwrap_or(false);
                rt_mac::reply_raw(caller, json!({"value": v.get("value").cloned().unwrap_or(Value::Null), "undef": undef}));
            }
            k => {
                p.left = p.left.saturating_sub(1);
                p.listened |= k == "undefined";
                if p.left == 0 {
                    let (caller, listened) = (p.caller, p.listened);
                    self.exts.mac.pending.remove(&mid);
                    rt_mac::reply(caller, if listened { Ok(Value::Null) } else { Err(NO_RECEIVER.into()) });
                }
            }
        }
    }

    fn ext_connect(&mut self, ctx: &Ctx, l: &Loaded, v: &Value) {
        let port = v.get("port").and_then(Value::as_str).unwrap_or_default().to_string();
        let name = v.get("name").cloned().unwrap_or(Value::String(String::new()));
        let opener = Self::ctx_end(ctx);
        let targets = match v.get("tab").and_then(Value::as_u64) {
            Some(tab) => self.frame_targets(&l.id, tab as u32, v.get("frameId").and_then(Value::as_u64).map(|f| f as u32)),
            None => Self::page_targets(ctx),
        };
        let evt = json!({"k": "port-open", "port": port, "name": name, "sender": self.sender(ctx, l)});
        let others: Vec<End> = targets.into_iter().filter(|t| self.deliver(&l.id, t, &evt)).collect();
        if others.is_empty() {
            self.deliver(&l.id, &opener, &json!({"k": "port-close", "port": port, "error": NO_RECEIVER}));
            return;
        }
        self.exts.mac.ports.insert(port, PortRec { ext: l.id.clone(), opener, others });
    }

    fn ext_port_msg(&mut self, ctx: &Ctx, v: &Value) {
        let port = v.get("port").and_then(Value::as_str).unwrap_or_default();
        let from = Self::ctx_end(ctx);
        let Some(p) = self.exts.mac.ports.get(port) else { return };
        if p.ext != ctx.ext() {
            return;
        }
        let evt = json!({"k": "port-msg", "port": port, "msg": v.get("msg").cloned().unwrap_or(Value::Null)});
        let targets: Vec<End> = if from == p.opener { p.others.clone() } else { vec![p.opener.clone()] };
        let ext = p.ext.clone();
        for t in &targets {
            self.deliver(&ext, t, &evt);
        }
    }

    fn ext_port_close(&mut self, port: &str, from: &End) {
        let Some(p) = self.exts.mac.ports.get_mut(port) else { return };
        let ext = p.ext.clone();
        let evt = json!({"k": "port-close", "port": port});
        if *from == p.opener {
            let others = p.others.clone();
            self.exts.mac.ports.remove(port);
            for t in &others {
                self.deliver(&ext, t, &evt);
            }
        } else {
            p.others.retain(|e| e != from);
            if p.others.is_empty() {
                let opener = p.opener.clone();
                self.exts.mac.ports.remove(port);
                self.deliver(&ext, &opener, &evt);
            }
        }
    }

    /// Ports whose page or frame is gone are closed at the other end.
    fn ext_ports_gc(&mut self) {
        let alive = |app: &App, ext: &str, e: &End| match e {
            End::Page(k) => rt_mac::has_page(ext, *k),
            End::Frame(tab, f) => app.index_of(*tab).and_then(|i| app.tabs[i].view.as_ref()).is_some_and(|v| rt_mac::frames(v, ext).iter().any(|(id, _)| id == f)),
        };
        let mut dead: Vec<(String, End)> = Vec::new();
        for (id, p) in &self.exts.mac.ports {
            for e in std::iter::once(&p.opener).chain(p.others.iter()) {
                if !alive(self, &p.ext, e) {
                    dead.push((id.clone(), e.clone()));
                }
            }
        }
        for (id, e) in dead {
            self.ext_port_close(&id, &e);
        }
    }

    // ---------------------------------------------------------------- storage

    fn storage_file(&self, ext: &str) -> PathBuf {
        ext_data(self, ext).join("storage.json")
    }

    fn storage_area(&mut self, ext: &str, area: &str) -> Map<String, Value> {
        if area == "session" {
            return self.exts.mac.session.get(ext).cloned().unwrap_or_default();
        }
        if !self.exts.mac.storage.contains_key(ext) {
            let v = std::fs::read_to_string(self.storage_file(ext)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}));
            self.exts.mac.storage.insert(ext.to_string(), v);
        }
        self.exts.mac.storage.get(ext).and_then(|s| s.get(area)).and_then(Value::as_object).cloned().unwrap_or_default()
    }

    fn storage_save(&mut self, ext: &str, area: &str, map: Map<String, Value>) {
        if area == "session" {
            self.exts.mac.session.insert(ext.to_string(), map);
            return;
        }
        let all = self.exts.mac.storage.entry(ext.to_string()).or_insert(json!({}));
        all[area] = Value::Object(map);
        let text = all.to_string();
        let p = self.storage_file(ext);
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    fn ext_storage(&mut self, ext: &str, v: &Value) -> Result<Value, String> {
        let area = v.get("area").and_then(Value::as_str).unwrap_or("local");
        if !matches!(area, "local" | "sync" | "session" | "managed") {
            return Err("Unknown storage area.".into());
        }
        let op = v.get("op").and_then(Value::as_str).unwrap_or_default();
        let map = if area == "managed" { Map::new() } else { self.storage_area(ext, area) };
        let keys_of = |k: Option<&Value>| -> Vec<String> {
            match k {
                Some(Value::String(s)) => vec![s.clone()],
                Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                Some(Value::Object(o)) => o.keys().cloned().collect(),
                _ => Vec::new(),
            }
        };
        match op {
            "get" => Ok(match v.get("keys") {
                None | Some(Value::Null) => Value::Object(map),
                Some(Value::Object(defaults)) => {
                    let mut out = defaults.clone();
                    for k in defaults.keys() {
                        if let Some(x) = map.get(k) {
                            out.insert(k.clone(), x.clone());
                        }
                    }
                    Value::Object(out)
                }
                k => Value::Object(keys_of(k).into_iter().filter_map(|k| map.get(&k).map(|x| (k, x.clone()))).collect()),
            }),
            "keys" => Ok(json!(map.keys().collect::<Vec<_>>())),
            "bytes" => {
                let keys = keys_of(v.get("keys"));
                let n: usize = map.iter().filter(|(k, _)| keys.is_empty() || keys.contains(k)).map(|(k, x)| k.len() + x.to_string().len()).sum();
                Ok(json!(n))
            }
            "set" | "remove" | "clear" => {
                if area == "managed" {
                    return Err("storage.managed is read-only.".into());
                }
                let mut next = map.clone();
                match op {
                    "set" => {
                        for (k, x) in v.get("items").and_then(Value::as_object).cloned().unwrap_or_default() {
                            next.insert(k, x);
                        }
                    }
                    "remove" => {
                        for k in keys_of(v.get("keys")) {
                            next.remove(&k);
                        }
                    }
                    _ => next.clear(),
                }
                let mut changes = Map::new();
                for k in map.keys().chain(next.keys()).collect::<HashSet<_>>() {
                    let (old, new) = (map.get(k), next.get(k));
                    if old != new {
                        let mut c = Map::new();
                        if let Some(o) = old {
                            c.insert("oldValue".into(), o.clone());
                        }
                        if let Some(n) = new {
                            c.insert("newValue".into(), n.clone());
                        }
                        changes.insert(k.clone(), Value::Object(c));
                    }
                }
                self.storage_save(ext, area, next);
                if !changes.is_empty() {
                    self.broadcast(ext, "storage.onChanged", json!([Value::Object(changes), area]), true);
                }
                Ok(Value::Null)
            }
            _ => Err("Unknown storage call.".into()),
        }
    }

    // ---------------------------------------------------------------- tabs

    fn target_tab(&self, ctx: &Ctx, id: Option<u64>) -> Option<usize> {
        match id {
            Some(id) => self.index_of(id as u32),
            None => match ctx {
                Ctx::Content { tab, .. } => self.index_of(*tab),
                _ => (self.active < self.tabs.len()).then_some(self.active),
            },
        }
    }

    fn ext_tabs(&mut self, ctx: &Ctx, l: &Loaded, v: &Value) -> Result<Value, String> {
        let op = v.get("op").and_then(Value::as_str).unwrap_or_default();
        let id = v.get("id").and_then(Value::as_u64);
        let resolve = |u: &str| -> String {
            if u.contains("://") || u.starts_with("about:") { u.to_string() } else { format!("ferrow-ext://{}/{}", l.id, u.trim_start_matches('/')) }
        };
        match op {
            "query" => {
                let q = v.get("q").cloned().unwrap_or(json!({}));
                let pats: Vec<fx::MatchPattern> = match q.get("url") {
                    Some(Value::String(s)) => fx::MatchPattern::parse(s).into_iter().collect(),
                    Some(Value::Array(a)) => a.iter().filter_map(|x| fx::MatchPattern::parse(x.as_str()?)).collect(),
                    _ => Vec::new(),
                };
                let want_url = q.get("url").is_some_and(|u| !u.is_null());
                let out: Vec<Value> = (0..self.tabs.len())
                    .filter(|&i| !self.tabs[i].private)
                    .filter(|&i| q.get("active").and_then(Value::as_bool).is_none_or(|a| a == (i == self.active)))
                    .filter(|&i| q.get("highlighted").and_then(Value::as_bool).is_none_or(|a| a == (i == self.active)))
                    .filter(|&i| q.get("pinned").and_then(Value::as_bool).is_none_or(|a| a == self.tabs[i].locked))
                    .filter(|_| q.get("windowId").and_then(Value::as_i64).is_none_or(|w| w == 1 || w == -2))
                    .filter(|&i| !want_url || pats.iter().any(|p| p.matches(&self.tabs[i].url)))
                    .filter(|_| q.get("status").and_then(Value::as_str).is_none_or(|s| s == "complete"))
                    .map(|i| self.tab_json(i, l))
                    .collect();
                Ok(json!(out))
            }
            "get" => id.and_then(|id| self.index_of(id as u32)).map(|i| self.tab_json(i, l)).ok_or_else(|| "No tab with this id.".to_string()),
            "current" => Ok(match ctx {
                Ctx::Content { tab, .. } => self.index_of(*tab).map(|i| self.tab_json(i, l)).unwrap_or(Value::Null),
                _ => Value::Null,
            }),
            "create" | "duplicate" => {
                let p = v.get("p").cloned().unwrap_or(json!({}));
                let url = if op == "duplicate" {
                    id.and_then(|id| self.index_of(id as u32)).map(|i| self.tabs[i].url.clone()).unwrap_or_else(|| crate::HOME.into())
                } else {
                    p.get("url").and_then(Value::as_str).map(resolve).unwrap_or_else(|| crate::HOME.into())
                };
                if let Some(path) = url.strip_prefix(&format!("ferrow-ext://{}/", l.id)) {
                    // Extension pages open in the extension window (tabs only get web-accessible files).
                    rt_mac::open_page(&l.id, PageKind::Options, path, None)?;
                    return Ok(json!({"id": -1, "index": -1, "windowId": 1, "active": true, "url": url, "incognito": false, "pinned": false, "highlighted": true, "status": "complete"}));
                }
                if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("about:") || url == crate::HOME) {
                    return Err("Ferrow opens only web pages in tabs.".into());
                }
                let prev = self.active;
                let new_id = self.next_id;
                self.new_tab(&url);
                if p.get("active").and_then(Value::as_bool) == Some(false) && prev < self.tabs.len() {
                    self.switch_to(prev);
                }
                Ok(self.index_of(new_id).map(|i| self.tab_json(i, l)).unwrap_or(Value::Null))
            }
            "update" => {
                let i = self.target_tab(ctx, id).ok_or("No tab with this id.")?;
                let p = v.get("p").cloned().unwrap_or(json!({}));
                if let Some(u) = p.get("url").and_then(Value::as_str).map(resolve) {
                    if u.starts_with("http://") || u.starts_with("https://") {
                        // `url` changes when the page commits (`Ev::Load`): until then the old page is still there,
                        // and rights are checked against it. A sleeping tab has no page.
                        match &self.tabs[i].view {
                            Some(view) => drop(view.load_url(&u)),
                            None => self.tabs[i].url = u,
                        }
                    }
                }
                if p.get("active").and_then(Value::as_bool) == Some(true) || p.get("highlighted").and_then(Value::as_bool) == Some(true) {
                    self.switch_to(i);
                }
                self.render();
                Ok(self.tab_json(i, l))
            }
            "remove" => {
                let ids: Vec<u32> = v.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect()).unwrap_or_default();
                for id in ids {
                    if let Some(i) = self.index_of(id) {
                        self.close_tab(i);
                    }
                }
                Ok(Value::Null)
            }
            "reload" | "back" | "forward" => {
                let i = self.target_tab(ctx, id).ok_or("No tab with this id.")?;
                if let Some(view) = &self.tabs[i].view {
                    let js = match op {
                        "reload" => "location.reload()",
                        "back" => "history.back()",
                        _ => "history.forward()",
                    };
                    let _ = view.evaluate_script(js);
                }
                Ok(Value::Null)
            }
            _ => Err("Unknown tabs call.".into()),
        }
    }

    /// Tab events from the difference to the last tick (onUpdated, onRemoved, onActivated).
    fn ext_tab_events(&mut self) {
        let now: Vec<(u32, String, String)> = self.tabs.iter().filter(|t| !t.private).map(|t| (t.id, t.url.clone(), t.title.clone())).collect();
        let active = self.tabs.get(self.active).filter(|t| !t.private).map(|t| t.id);
        let (old, old_active) = (std::mem::take(&mut self.exts.mac.last_tabs), self.exts.mac.last_active);
        let exts = rt_mac::all();
        if !exts.is_empty() {
            for (id, url, title) in &now {
                let before = old.iter().find(|o| o.0 == *id);
                if before.is_none_or(|b| b.1 != *url || b.2 != *title) {
                    let Some(i) = self.index_of(*id) else { continue };
                    for l in &exts {
                        let tab = self.tab_json(i, l);
                        let mut change = json!({"status": "complete"});
                        if tab.get("url").is_some() {
                            if before.is_none_or(|b| b.1 != *url) {
                                change["url"] = url.clone().into();
                            }
                            change["title"] = title.clone().into();
                        }
                        if before.is_none() {
                            self.to_background(&l.id, "tabs.onCreated", json!([tab.clone()]));
                        }
                        self.to_background(&l.id, "tabs.onUpdated", json!([id, change, tab]));
                    }
                }
            }
            for (id, _, _) in old.iter().filter(|o| !now.iter().any(|n| n.0 == o.0)) {
                for l in &exts {
                    self.to_background(&l.id, "tabs.onRemoved", json!([id, {"windowId": 1, "isWindowClosing": false}]));
                }
            }
            if active != old_active {
                if let Some(a) = active {
                    for l in &exts {
                        self.to_background(&l.id, "tabs.onActivated", json!([{"tabId": a, "windowId": 1}]));
                    }
                }
            }
        }
        self.exts.mac.last_tabs = now;
        self.exts.mac.last_active = active;
    }

    // ---------------------------------------------------------------- alarms

    fn alarms_file(&self, ext: &str) -> PathBuf {
        ext_data(self, ext).join("alarms.json")
    }

    fn ext_load_alarms(&mut self, ext: &str) {
        let list: Vec<Alarm> = std::fs::read_to_string(self.alarms_file(ext)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        self.exts.mac.alarms.insert(ext.to_string(), list);
    }

    fn save_alarms(&self, ext: &str) {
        if let Some(l) = self.exts.mac.alarms.get(ext) {
            if let Ok(j) = serde_json::to_string(l) {
                let _ = std::fs::write(self.alarms_file(ext), j);
            }
        }
    }

    fn ext_alarm(&mut self, ext: &str, v: &Value) -> Result<Value, String> {
        let op = v.get("op").and_then(Value::as_str).unwrap_or_default();
        let name = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        let list = self.exts.mac.alarms.entry(ext.to_string()).or_default();
        let res = match op {
            "create" => {
                let info = v.get("info").cloned().unwrap_or(json!({}));
                let now = now_ms() as f64;
                // Chrome's minimum is 30 s.
                let period = info.get("periodInMinutes").and_then(Value::as_f64).map(|p| p.max(0.5));
                let when = info
                    .get("when")
                    .and_then(Value::as_f64)
                    .or_else(|| info.get("delayInMinutes").and_then(Value::as_f64).map(|d| now + d.max(0.5) * 60_000.0))
                    .or_else(|| period.map(|p| now + p * 60_000.0))
                    .unwrap_or(now + 30_000.0);
                list.retain(|a| a.name != name);
                list.push(Alarm { name, scheduled: when, period });
                Value::Null
            }
            "get" => list.iter().find(|a| a.name == name).map(|a| json!(a)).unwrap_or(Value::Null),
            "all" => json!(list),
            "clear" => {
                let n = list.len();
                list.retain(|a| a.name != name);
                json!(n != list.len())
            }
            "clearAll" => {
                let had = !list.is_empty();
                list.clear();
                json!(had)
            }
            _ => return Err("Unknown alarms call.".into()),
        };
        if matches!(op, "create" | "clear" | "clearAll") {
            self.save_alarms(ext);
        }
        Ok(res)
    }

    pub fn ext_alarms_tick(&mut self) {
        let now = now_ms() as f64;
        let mut fired: Vec<(String, Alarm)> = Vec::new();
        for (ext, list) in self.exts.mac.alarms.iter_mut() {
            let mut keep = Vec::new();
            for mut a in list.drain(..) {
                if a.scheduled <= now {
                    fired.push((ext.clone(), a.clone()));
                    if let Some(p) = a.period {
                        a.scheduled = now + p * 60_000.0;
                        keep.push(a);
                    }
                } else {
                    keep.push(a);
                }
            }
            *list = keep;
        }
        let exts: HashSet<String> = fired.iter().map(|f| f.0.clone()).collect();
        for (ext, a) in fired {
            self.to_background(&ext, "alarms.onAlarm", json!([a]));
        }
        for e in exts {
            self.save_alarms(&e);
        }
        self.ext_tab_events();
        self.ext_ports_gc();
    }

    // ---------------------------------------------------------------- action, scripting

    fn ext_action_call(&mut self, ext: &str, v: &Value) -> Result<Value, String> {
        let op = v.get("op").and_then(Value::as_str).unwrap_or_default();
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        Ok(match op {
            "badge" => {
                self.exts.badge.insert(ext.to_string(), s("text"));
                Value::Null
            }
            "getBadge" => json!(self.exts.badge.get(ext).cloned().unwrap_or_default()),
            "title" => {
                self.exts.title.insert(ext.to_string(), s("title"));
                Value::Null
            }
            "getTitle" => json!(self.exts.title.get(ext).cloned().unwrap_or_default()),
            "popup" => {
                self.exts.popup_override.insert(ext.to_string(), s("popup"));
                Value::Null
            }
            "getPopup" => {
                let p = self.exts.popup_override.get(ext).cloned().or_else(|| rt_mac::get(ext).and_then(|l| l.m.popup.clone())).unwrap_or_default();
                json!(if p.is_empty() { String::new() } else { format!("ferrow-ext://{ext}/{p}") })
            }
            "open" => {
                self.ext_action(ext);
                Value::Null
            }
            _ => return Err("Unknown action call.".into()),
        })
    }

    /// `action.onClicked` for extensions without a popup (active tab as argument).
    pub fn ext_action_clicked(&mut self, ext: &str) {
        let Some(l) = rt_mac::get(ext) else { return };
        let tab = (self.active < self.tabs.len()).then(|| self.tab_json(self.active, &l)).unwrap_or(Value::Null);
        self.to_background(ext, "action.onClicked", json!([tab.clone()]));
        self.to_background(ext, "browserAction.onClicked", json!([tab]));
    }

    fn ext_exec(&mut self, ctx: &Ctx, l: &Loaded, v: &Value, rid: u64) {
        let target = v.get("target").cloned().unwrap_or(json!({}));
        let tab_id = target.get("tabId").and_then(Value::as_u64);
        let Some(i) = self.target_tab(ctx, tab_id) else { return rt_mac::reply(rid, Err("No tab with this id.".into())) };
        let url = self.tabs[i].url.clone();
        let allowed = l.m.has_host(&url) || self.ext_picked(i, l) || l.m.content_scripts.iter().any(|c| c.applies(&url));
        if !allowed || self.tabs[i].private || crate::is_internal(&url) {
            return rt_mac::reply(rid, Err(format!("Cannot access contents of the page. Extension manifest must request permission to access {url}.")));
        }
        let Some(view) = self.tabs[i].view.as_ref() else { return rt_mac::reply(rid, Err("The tab is not loaded.".into())) };
        let files: Vec<String> = v.get("files").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let read_files = || -> Result<String, String> {
            let mut s = String::new();
            for f in &files {
                let p = fx::resolve(&l.dir, f).ok_or_else(|| format!("Could not load file: '{f}'."))?;
                s.push_str(&String::from_utf8_lossy(&std::fs::read(p).map_err(|e| e.to_string())?));
                s.push_str("\n;");
            }
            Ok(s)
        };
        let is_css = v.get("t").and_then(Value::as_str) == Some("css");
        let body = if is_css {
            let css = match v.get("css").and_then(Value::as_str) {
                Some(c) => c.to_string(),
                None => match read_files() {
                    Ok(c) => fx::localize(&c, &l.msgs, &l.id),
                    Err(e) => return rt_mac::reply(rid, Err(e)),
                },
            };
            format!(
                "const s=document.createElement('style');s.textContent={};s.setAttribute('data-ferrow-ext',{});(document.head||document.documentElement).appendChild(s);return 'null';",
                serde_json::to_string(&css).unwrap_or_default(),
                serde_json::to_string(&l.id).unwrap_or_default()
            )
        } else if let Some(func) = v.get("func").and_then(Value::as_str) {
            let args = v.get("args").cloned().unwrap_or(json!([]));
            format!("const __r = await ({func}).apply(null, {args});\nreturn JSON.stringify(__r === undefined ? null : __r);")
        } else {
            let code = match v.get("code").and_then(Value::as_str) {
                Some(c) => c.to_string(),
                None => match read_files() {
                    Ok(c) => c,
                    Err(e) => return rt_mac::reply(rid, Err(e)),
                },
            };
            format!("{code}\nreturn 'null';")
        };
        let main_world = v.get("world").and_then(Value::as_str) == Some("MAIN");
        let mut frames: Vec<u32> = if target.get("allFrames").and_then(Value::as_bool) == Some(true) {
            let mut f: Vec<u32> = rt_mac::frames(view, &l.id).into_iter().map(|x| x.0).collect();
            if !f.contains(&0) {
                f.insert(0, 0);
            }
            f
        } else if let Some(ids) = target.get("frameIds").and_then(Value::as_array) {
            ids.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect()
        } else {
            vec![0]
        };
        frames.sort();
        frames.dedup();
        // The script runs only in the document the check above was about: the page may have changed since.
        let known: HashMap<u32, String> = rt_mac::frames(view, &l.id).into_iter().collect();
        let picked = self.ext_picked(i, l);
        frames.retain(|f| *f == 0 || known.get(f).is_some_and(|u| picked || l.m.has_host(u) || l.m.content_scripts.iter().any(|c| c.applies(u))));
        if frames.is_empty() {
            return rt_mac::reply(rid, Err("Cannot access contents of the page.".into()));
        }
        let guard = |f: u32| {
            let want = origin_of(if f == 0 { &url } else { known.get(&f).unwrap_or(&url) });
            format!("if(location.origin!=={}&&location.protocol!=='about:')throw new Error('The page changed.');\n", serde_json::to_string(&want).unwrap_or_default())
        };
        let total = frames.len();
        let results = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Value>::new()));
        let mv3 = l.m.version >= 3;
        for f in frames {
            let results = results.clone();
            rt_mac::call_async(view, &l.id, Some(f), main_world, &format!("{}{body}", guard(f)), move |r| {
                let mut list = results.borrow_mut();
                let result = r.as_ref().ok().and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or(Value::Null);
                if let Err(e) = &r {
                    eprintln!("ferrow: executeScript failed: {e}");
                }
                list.push(if mv3 { json!({"frameId": f, "result": result, "documentId": ""}) } else { result });
                if list.len() == total {
                    let out = std::mem::take(&mut *list);
                    rt_mac::reply(rid, Ok(if is_css { Value::Null } else { Value::Array(out) }));
                }
            });
        }
    }

    // ---------------------------------------------------------------- fetch

    fn ext_fetch(&mut self, l: &Loaded, v: &Value, rid: u64) {
        let url = v.get("url").and_then(Value::as_str).unwrap_or_default().to_string();
        let method = v.get("method").and_then(Value::as_str).unwrap_or("GET").to_uppercase();
        let headers: Vec<(String, String)> =
            v.get("headers").and_then(Value::as_object).map(|o| o.iter().filter_map(|(k, x)| Some((k.clone(), x.as_str()?.to_string()))).collect()).unwrap_or_default();
        let body = v.get("body").and_then(Value::as_str).and_then(|b| {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.decode(b).ok()
        });
        let m = l.m.clone();
        let origin = format!("chrome-extension://{}", l.id);
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            let res = native_fetch(&url, &method, &headers, body, &|u| m.has_host(u), &origin);
            let _ = p.send_event(Ev::Ext(ExtEv::Fetch(rid, res)));
        });
    }
}

/// A header a page may send to any site without asking it first.
fn simple_header(k: &str, v: &str) -> bool {
    match k.to_ascii_lowercase().as_str() {
        "accept" | "accept-language" | "content-language" | "user-agent" | "range" | "referer" => true,
        // Never sent at all (`native_fetch`).
        "host" | "content-length" | "origin" | "connection" | "cookie" => true,
        "content-type" => ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"].contains(&v.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str()),
        _ => false,
    }
}

/// Whether the comma list `have` of a CORS answer allows `want`. `*` does not cover `Authorization`.
fn cors_allows(have: &str, want: &str) -> bool {
    have.split(',').map(str::trim).any(|h| h.eq_ignore_ascii_case(want) || (h == "*" && !want.eq_ignore_ascii_case("authorization")))
}

/// Asks the site whether it takes this request from the extension.
fn preflight(agent: &ureq::Agent, url: &str, method: &str, headers: &[String], origin: &str) -> Result<(), String> {
    let mut req = ureq::http::Request::builder().method("OPTIONS").uri(url).header("Origin", origin).header("Access-Control-Request-Method", method);
    if !headers.is_empty() {
        req = req.header("Access-Control-Request-Headers", headers.join(","));
    }
    let resp = agent.run(req.body(()).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let get = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let from = get("access-control-allow-origin");
    let ok = resp.status().is_success()
        && (from == "*" || from == origin)
        && (matches!(method, "GET" | "HEAD" | "POST") || cors_allows(&get("access-control-allow-methods"), method))
        && headers.iter().all(|h| cors_allows(&get("access-control-allow-headers"), h));
    if ok { Ok(()) } else { Err("CORS: the site does not allow this request.".into()) }
}

/// Fetch for an extension page. Every redirect is followed by hand and checked again: without host permission
/// for an address the answer must allow the extension's origin (CORS, as in Chrome, with the `OPTIONS` question
/// first where it is due), and addresses of this computer and the local network are refused.
/// Cookies are not sent.
fn native_fetch(url: &str, method: &str, headers: &[(String, String)], body: Option<Vec<u8>>, has_host: &dyn Fn(&str) -> bool, origin: &str) -> Result<Value, String> {
    use base64::Engine as _;
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).timeout_global(Some(Duration::from_secs(60))).build().into();
    let (mut url, mut method, mut body, mut headers) = (url.to_string(), method.to_string(), body, headers.to_vec());
    for _ in 0..10 {
        let at = url::Url::parse(&url).map_err(|e| e.to_string())?;
        if !matches!(at.scheme(), "http" | "https") {
            return Err("Only http and https addresses can be fetched.".into());
        }
        let trusted = has_host(&url);
        if !trusted {
            if crate::address::is_local(&url) {
                return Err("This extension has no permission for addresses of your network.".into());
            }
            let special: Vec<String> = headers.iter().filter(|(k, v)| !simple_header(k, v)).map(|(k, _)| k.to_ascii_lowercase()).collect();
            if !matches!(method.as_str(), "GET" | "HEAD" | "POST") || !special.is_empty() {
                preflight(&agent, &url, &method, &special, origin)?;
            }
        }
        let mut req = ureq::http::Request::builder().method(method.as_str()).uri(&url);
        for (k, v) in &headers {
            let lk = k.to_ascii_lowercase();
            if matches!(lk.as_str(), "host" | "content-length" | "origin" | "connection" | "cookie") {
                continue;
            }
            req = req.header(k, v);
        }
        if !trusted {
            req = req.header("Origin", origin);
        }
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
            req = req.header("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15");
        }
        let req = req.body(body.clone().unwrap_or_default()).map_err(|e| e.to_string())?;
        let mut resp = agent.run(req).map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(next) = resp.headers().get("location").and_then(|l| l.to_str().ok()).and_then(|l| at.join(l).ok()) {
                if status == 303 || (status < 303 && method == "POST") {
                    method = "GET".into();
                    body = None;
                }
                if next.origin() != at.origin() {
                    // A login for one site does not go to another.
                    headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
                }
                url = next.to_string();
                continue;
            }
        }
        let reason = resp.status().canonical_reason().unwrap_or("").to_string();
        let mut hs = Map::new();
        for (k, v) in resp.headers() {
            if let Ok(v) = v.to_str() {
                hs.insert(k.as_str().to_string(), v.into());
            }
        }
        if !trusted {
            let allow = hs.get("access-control-allow-origin").and_then(Value::as_str).unwrap_or_default();
            if allow != "*" && allow != origin {
                return Err("CORS: the server does not allow this extension.".into());
            }
        }
        let bytes = resp.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| e.to_string())?;
        return Ok(json!({"status": status, "statusText": reason, "headers": hs, "url": url, "body": base64::engine::general_purpose::STANDARD.encode(bytes)}));
    }
    Err("Too many redirects.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins() {
        assert_eq!(origin_of("https://a.example:8443/x?y"), "https://a.example:8443");
        assert_eq!(origin_of("https://a.example/"), origin_of("https://a.example/other"));
        assert_ne!(origin_of("https://a.example/"), origin_of("http://a.example/"));
        assert_eq!(origin_of("nonsense"), "");
    }

    /// One answer of a local server per request; returns the address.
    fn server(answers: Vec<&'static str>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/", l.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            answers
                .into_iter()
                .map(|a| {
                    let (mut c, _) = l.accept().unwrap();
                    let mut b = [0u8; 4096];
                    let n = c.read(&mut b).unwrap();
                    c.write_all(format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 0\r\n{a}\r\n").as_bytes()).unwrap();
                    String::from_utf8_lossy(&b[..n]).to_ascii_lowercase()
                })
                .collect()
        });
        (at, t)
    }

    #[test]
    fn preflight_asks_the_site() {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let me = "chrome-extension://abc";
        let ask = |answer: &'static str, method: &str, headers: &[&str]| {
            let (at, t) = server(vec![answer]);
            let r = preflight(&agent, &at, method, &headers.iter().map(|h| h.to_string()).collect::<Vec<_>>(), me);
            let seen = t.join().unwrap().remove(0);
            assert!(seen.starts_with("options / ") && seen.contains(&format!("access-control-request-method: {}", method.to_ascii_lowercase())), "{seen}");
            r.is_ok()
        };
        assert!(ask("Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Content-Type, X-Key\r\n", "POST", &["content-type", "x-key"]));
        assert!(ask("Access-Control-Allow-Origin: chrome-extension://abc\r\nAccess-Control-Allow-Methods: PUT\r\n", "PUT", &[]));
        assert!(!ask("Access-Control-Allow-Origin: https://other.example\r\nAccess-Control-Allow-Methods: *\r\n", "PUT", &[]));
        assert!(!ask("Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\n", "GET", &["authorization"]));
        assert!(!ask("", "DELETE", &[]));
    }

    #[test]
    fn no_way_into_the_local_network() {
        let r = native_fetch("http://127.0.0.1:1/", "GET", &[], None, &|_| false, "chrome-extension://abc");
        assert!(r.unwrap_err().contains("your network"));
        assert!(simple_header("Content-Type", "text/plain; charset=utf-8") && !simple_header("Content-Type", "application/json") && !simple_header("X-Key", ""));
    }
}
