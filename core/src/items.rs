//! Sync of small stores as items: the new tab page, to-dos, settings, site lists, scripts and
//! extensions. One implementation for both platforms (Android calls [`items_json`] through JNI),
//! so the same local state always gives the same records.
//!
//! A platform lists what it has as [`Item`]s. [`diff`] compares them with the shadow (the record
//! set of the last sync) and gives the records for the merge; after the merge results are applied,
//! [`settle`] notes where the store shows something else than the record says (a "black" theme is
//! "dark" on a computer, an extension is only offered). Such an *echo* is not a local change, so
//! devices with different abilities never overwrite each other in turns.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::sync::{Record, Snapshot};

/// New tab page: id `layout` (`{bg,align,width,show,brand,widgets}`), `s:<url>` per shortcut
/// (`{name,url,pos}`), `picture` (`{file,preview,color,lo,hi}`, the file lies next to the sync files).
pub const KIND_HOME: &str = "home";
/// To-do of the new tab page: id = hash of the text, `{text,done,pos}`.
pub const KIND_TODO: &str = "todo";
/// Setting: `common.<key>` (every platform), `desktop.<key>`, `android.<key>`; `{value}`.
pub const KIND_SETTING: &str = "setting";
/// Entry of a site list: `allow:<host>`, `neverpw:<host>`, `list:<url>`; `{}`.
pub const KIND_SITE: &str = "site";
/// User script.
pub const KIND_SCRIPT: &str = "script";
/// Extension from the Chrome Web Store: id = store id, `{name}`. Other devices offer it.
pub const KIND_EXTENSION: &str = "extension";

pub const HOME_LAYOUT: &str = "layout";
pub const HOME_PICTURE: &str = "picture";
const SHORTCUT: &str = "s:";

fn key(kind: &str, id: &str) -> String {
    format!("{kind}\n{id}")
}

/// One thing a local store has.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: String,
    pub id: String,
    pub data: Value,
    /// `updated` of the first record; 0 = now.
    pub first: i64,
    /// Still the default: not sent while nobody has a record of it.
    pub default: bool,
    /// Not in the store: the first sync says so with a tombstone.
    pub gone: bool,
}

impl Item {
    pub fn new(kind: &str, id: &str, data: Value) -> Item {
        Item { kind: kind.into(), id: id.into(), data, first: 0, default: false, gone: false }
    }

    pub fn setting(id: &str, value: Value, default: bool) -> Item {
        Item { default, ..Item::new(KIND_SETTING, id, json!({"value": value})) }
    }

    fn key(&self) -> String {
        key(&self.kind, &self.id)
    }
}

/// What a device remembers next to its shadow.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Kinds this device has synced itself. An older Ferrow only passed the others on, so their
    /// shadow says nothing about the local stores.
    pub adopted: BTreeSet<String>,
    /// kind+id -> (`updated` of the record, what the store showed after applying it; null = nothing).
    pub echo: BTreeMap<String, (i64, Value)>,
}

impl State {
    pub fn to_json(&self) -> Value {
        let e: Map<String, Value> = self.echo.iter().map(|(k, (u, d))| (k.clone(), json!([u, d]))).collect();
        json!({"adopted": self.adopted, "echo": e})
    }

    pub fn from_json(v: &Value) -> State {
        let mut s = State::default();
        for k in v["adopted"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            s.adopted.insert(k.into());
        }
        for (k, e) in v["echo"].as_object().into_iter().flatten() {
            if let Some(u) = e[0].as_i64() {
                s.echo.insert(k.clone(), (u, e[1].clone()));
            }
        }
        s
    }

    /// The shadow rows of `kinds` that describe this device's stores.
    pub fn usable<'a>(&self, shadow: &'a [Record], kinds: &[&str]) -> Vec<&'a Record> {
        shadow.iter().filter(|r| kinds.contains(&r.kind.as_str()) && self.adopted.contains(&r.kind)).collect()
    }
}

/// Equal JSON; 38 and 38.0 are the same number (platforms write them differently).
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_value(p, q)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same_value(v, w))),
        _ => a == b,
    }
}

/// The record says what the item says (fields only the record has do not count).
fn covers(record: &Value, item: &Value) -> bool {
    match (record, item) {
        (Value::Object(r), Value::Object(i)) => i.iter().all(|(k, v)| r.get(k).is_some_and(|w| same_value(v, w))),
        _ => same_value(record, item),
    }
}

/// Records of a first sync that give way when another device already has a live record.
pub type Weak = HashSet<(String, String)>;

/// This device's records for the merge. `owned` = prefixes of kind+"\n"+id whose missing items are
/// deletions; everything else in the shadow is passed on.
pub fn diff(items: &[Item], owned: &[String], shadow: &[Record], st: &State, kinds: &[&str], now: i64) -> (Vec<Record>, Weak) {
    let rows = st.usable(shadow, kinds);
    let old: HashMap<String, &Record> = rows.iter().map(|r| (key(&r.kind, &r.id), *r)).collect();
    let echo = |k: &str, r: &Record| st.echo.get(k).filter(|e| e.0 == r.updated).map(|e| &e.1);
    let (mut out, mut weak, mut seen) = (Vec::new(), Weak::new(), HashSet::new());
    for it in items.iter().filter(|i| kinds.contains(&i.kind.as_str())) {
        let k = it.key();
        if !seen.insert(k.clone()) {
            continue;
        }
        let first = if it.first > 0 { it.first } else { now };
        match old.get(&k) {
            Some(o) if it.gone => out.push(if o.deleted { (*o).clone() } else { Record::tombstone(&it.kind, &it.id, now.max(o.updated + 1)) }),
            Some(o) => {
                let e = echo(&k, o);
                if (!o.deleted && covers(&o.data, &it.data)) || e.is_some_and(|d| !d.is_null() && same_value(d, &it.data)) {
                    out.push((*o).clone());
                } else if it.kind == KIND_SETTING && !o.deleted && e.is_some_and(Value::is_null) {
                    // Passed on by a version that did not know this setting: the record still has to arrive.
                    if !it.default {
                        out.push(Record::new(&it.kind, &it.id, first, it.data.clone()));
                        weak.insert((it.kind.clone(), it.id.clone()));
                    }
                } else {
                    let mut d = if o.deleted { Value::Null } else { o.data.clone() };
                    match (&mut d, &it.data) {
                        (Value::Object(d), Value::Object(n)) => d.extend(n.iter().map(|(k, v)| (k.clone(), v.clone()))),
                        _ => d = it.data.clone(),
                    }
                    out.push(Record::new(&it.kind, &it.id, now.max(o.updated + 1), d));
                }
            }
            None if it.default => {}
            None if it.gone => out.push(Record::tombstone(&it.kind, &it.id, now)),
            None => {
                out.push(Record::new(&it.kind, &it.id, first, it.data.clone()));
                weak.insert((it.kind.clone(), it.id.clone()));
            }
        }
    }
    for r in rows {
        let k = key(&r.kind, &r.id);
        if seen.contains(&k) {
            continue;
        }
        let removed = !r.deleted && !echo(&k, r).is_some_and(Value::is_null) && owned.iter().any(|p| k.starts_with(p.as_str()));
        out.push(if removed { Record::tombstone(&r.kind, &r.id, now.max(r.updated + 1)) } else { r.clone() });
    }
    (out, weak)
}

/// Drops first-sync records another device already has: a device that joins takes over what is there.
pub fn drop_weak(local: &mut Vec<Record>, weak: &Weak, snaps: &[Snapshot]) {
    if weak.is_empty() {
        return;
    }
    let live: HashSet<(&str, &str)> = snaps.iter().flat_map(|s| &s.records).filter(|r| !r.deleted).map(|r| (r.kind.as_str(), r.id.as_str())).collect();
    local.retain(|r| r.deleted || !weak.contains(&(r.kind.clone(), r.id.clone())) || !live.contains(&(r.kind.as_str(), r.id.as_str())));
}

/// After applying: `items` = the stores now, `shadow` = the new shadow, `applied` = the records that
/// were applied. A row that differs without having been applied is a local change made meanwhile.
pub fn settle(st: &State, items: &[Item], shadow: &[Record], applied: &[Record], kinds: &[&str]) -> State {
    let have: HashMap<String, &Value> = items.iter().filter(|i| !i.gone).map(|i| (i.key(), &i.data)).collect();
    let applied: HashSet<String> = applied.iter().map(|r| key(&r.kind, &r.id)).collect();
    let mut out = State { adopted: st.adopted.clone(), echo: BTreeMap::new() };
    out.adopted.extend(kinds.iter().map(|k| k.to_string()));
    for (k, e) in &st.echo {
        if !kinds.contains(&k.split('\n').next().unwrap_or("")) {
            out.echo.insert(k.clone(), e.clone());
        }
    }
    for r in shadow.iter().filter(|r| kinds.contains(&r.kind.as_str())) {
        let k = key(&r.kind, &r.id);
        let item = have.get(&k).copied();
        let same = match item {
            Some(d) => !r.deleted && covers(&r.data, d),
            None => r.deleted,
        };
        if same {
            continue;
        }
        if applied.contains(&k) {
            out.echo.insert(k, (r.updated, item.cloned().unwrap_or(Value::Null)));
        } else if let Some(e) = st.echo.get(&k).filter(|e| e.0 == r.updated) {
            out.echo.insert(k, e.clone());
        }
    }
    out
}

// ------------------------------------------------------------------ new tab page

/// The new tab page of a device: its layout document, the layout a new user sees, to-dos
/// (`[{text,done,..}]`) and the picture's record data (null = none).
#[derive(Clone, Debug, Default)]
pub struct Home {
    pub layout: Value,
    pub default: Value,
    pub todos: Value,
    pub picture: Value,
}

/// The layout without what has its own record.
fn bare(layout: &Value) -> Value {
    let mut l = layout.clone();
    if let Some(o) = l.as_object_mut() {
        o.remove("v");
        o.remove("shortcuts");
        if let Some(b) = o.get_mut("bg").and_then(Value::as_object_mut) {
            b.remove("image");
        }
    }
    l
}

fn list(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn same_shortcuts(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| text(x, "url") == text(y, "url") && text(x, "name") == text(y, "name"))
}

fn todo_id(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn is_shortcut(r: &Record) -> bool {
    r.kind == KIND_HOME && r.id.starts_with(SHORTCUT)
}

/// Positions for `ids` in list order. The known ones stay when the order did not change and new
/// entries are at the end, so adding or removing one entry touches no other record.
fn positions(ids: &[String], known: &HashMap<&str, i64>) -> Vec<i64> {
    let mut last: Option<(i64, &str)> = None;
    let (mut max, mut fresh, mut keep) = (-1, false, true);
    for id in ids {
        match known.get(id.as_str()) {
            Some(p) => {
                keep &= !fresh && last.is_none_or(|l| l < (*p, id.as_str()));
                last = Some((*p, id));
                max = max.max(*p);
            }
            None => fresh = true,
        }
    }
    if !keep {
        return (0..ids.len() as i64).collect();
    }
    ids.iter()
        .map(|id| {
            known.get(id.as_str()).copied().unwrap_or_else(|| {
                max += 1;
                max
            })
        })
        .collect()
}

/// Items of the new tab page. `shadow` = [`State::usable`] rows.
pub fn home_items(h: &Home, shadow: &[&Record]) -> Vec<Item> {
    let mut out = Vec::new();
    let (b, d) = (bare(&h.layout), bare(&h.default));
    out.push(Item { default: same_value(&b, &d), ..Item::new(KIND_HOME, HOME_LAYOUT, b) });
    if h.picture.is_object() {
        out.push(Item::new(KIND_HOME, HOME_PICTURE, h.picture.clone()));
    }
    let pos = |kind: &str| -> HashMap<&str, i64> { shadow.iter().filter(|r| r.kind == kind && !r.deleted).map(|r| (r.id.as_str(), r.data["pos"].as_i64().unwrap_or(0))).collect() };

    let (mine, defaults) = (list(&h.layout["shortcuts"]), list(&h.default["shortcuts"]));
    let first = !shadow.iter().any(|r| is_shortcut(r));
    // The untouched list of a new user is nobody's choice: it is neither sent nor kept.
    if !(first && same_shortcuts(&mine, &defaults)) {
        let ids: Vec<String> = mine.iter().map(|s| format!("{SHORTCUT}{}", text(s, "url"))).collect();
        for ((s, id), p) in mine.iter().zip(&ids).zip(positions(&ids, &pos(KIND_HOME))) {
            let stock = first && defaults.iter().any(|d| same_shortcuts(std::slice::from_ref(d), std::slice::from_ref(s)));
            let data = json!({"name": text(s, "name"), "url": text(s, "url"), "pos": p});
            out.push(Item { first: i64::from(stock), ..Item::new(KIND_HOME, id, data) });
        }
        if first {
            for d in &defaults {
                let id = format!("{SHORTCUT}{}", text(d, "url"));
                if !ids.contains(&id) {
                    out.push(Item { gone: true, ..Item::new(KIND_HOME, &id, Value::Null) });
                }
            }
        }
    }

    let todos: Vec<Value> = list(&h.todos).into_iter().filter(|t| !text(t, "text").is_empty()).collect();
    let mut ids: Vec<String> = Vec::new();
    let mut once: Vec<&Value> = Vec::new();
    for t in &todos {
        let id = todo_id(text(t, "text"));
        if !ids.contains(&id) {
            ids.push(id);
            once.push(t);
        }
    }
    for ((t, id), p) in once.iter().zip(&ids).zip(positions(&ids, &pos(KIND_TODO))) {
        out.push(Item::new(KIND_TODO, id, json!({"text": text(t, "text"), "done": t["done"] == true, "pos": p})));
    }
    out
}

/// Applies merge results to the new tab page; returns the new layout and to-dos (entries without a
/// local `id` are new). `before` = usable shadow rows of the sync's start, `after` = the new shadow.
/// The layout's `bg.image` must already show the picture as applied; the caller repairs the layout.
pub fn home_apply(h: &Home, recs: &[Record], before: &[&Record], after: &[Record]) -> (Value, Value) {
    let mut layout = h.layout.clone();
    let mut short = list(&layout["shortcuts"]);
    let pos = |kind: &str| -> HashMap<String, i64> { after.iter().filter(|r| r.kind == kind && !r.deleted).map(|r| (r.id.clone(), r.data["pos"].as_i64().unwrap_or(0))).collect() };

    if let Some(r) = recs.iter().find(|r| r.kind == KIND_HOME && r.id == HOME_LAYOUT && !r.deleted && r.data.is_object()) {
        let mut n = r.data.clone();
        n["v"] = layout["v"].clone();
        if n["bg"].is_object() && layout["bg"]["image"].is_object() {
            n["bg"]["image"] = layout["bg"]["image"].clone();
        }
        layout = n;
    }
    if recs.iter().any(is_shortcut) {
        if !before.iter().any(|r| is_shortcut(r)) && same_shortcuts(&short, &list(&h.default["shortcuts"])) {
            short.clear();
        }
        for r in recs.iter().filter(|r| is_shortcut(r)) {
            let url = &r.id[SHORTCUT.len()..];
            let at = short.iter().position(|s| text(s, "url") == url);
            if r.deleted {
                short.retain(|s| text(s, "url") != url);
            } else if text(&r.data, "url") == url {
                let s = json!({"name": text(&r.data, "name"), "url": url});
                match at {
                    Some(i) => short[i] = s,
                    None => short.push(s),
                }
            }
        }
        let p = pos(KIND_HOME);
        short.sort_by_cached_key(|s| {
            let id = format!("{SHORTCUT}{}", text(s, "url"));
            (p.get(&id).copied().unwrap_or(i64::MAX), id)
        });
    }
    layout["shortcuts"] = Value::Array(short);

    let mut todos = list(&h.todos);
    if recs.iter().any(|r| r.kind == KIND_TODO) {
        for r in recs.iter().filter(|r| r.kind == KIND_TODO) {
            let at = todos.iter().position(|t| todo_id(text(t, "text")) == r.id);
            if r.deleted {
                todos.retain(|t| todo_id(text(t, "text")) != r.id);
            } else if todo_id(text(&r.data, "text")) == r.id {
                let done = r.data["done"] == true;
                match at {
                    Some(i) => todos[i]["done"] = done.into(),
                    None => todos.push(json!({"text": text(&r.data, "text"), "done": done})),
                }
            }
        }
        let p = pos(KIND_TODO);
        todos.sort_by_cached_key(|t| p.get(&todo_id(text(t, "text"))).copied().unwrap_or(i64::MAX));
    }
    (layout, Value::Array(todos))
}

/// Name of the picture's file in the sync folder: its content decides it, so it is uploaded once.
pub fn picture_name(jpeg: &[u8]) -> String {
    let h: String = Sha256::digest(jpeg).iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("ferrow-bg-{h}.jpg")
}

pub fn is_picture_name(name: &str) -> bool {
    name.strip_prefix("ferrow-bg-").and_then(|n| n.strip_suffix(".jpg")).is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

// ------------------------------------------------------------------ JSON entry for Android

/// `{"op":"diff"|"apply"|"settle", ...}`:
/// - common: `kinds` [..], `state`, `home` `{layout,default,todos,picture}` (optional),
///   `items` `[{kind,id,data,default?}]`, `shadow` (records);
/// - `diff`: `owned`, `now` -> `{"records":[..]}` (first-sync ones with `"weak":true`, which
///   [`crate::sync::merge_json`] understands);
/// - `apply`: `records` (merge results), `before` (shadow at the start) -> `{"layout","todos"}`;
/// - `settle`: `records`, `before` -> `{"state"}`.
pub fn items_json(input: &str) -> String {
    let run = || -> Result<Value, String> {
        let v: Value = serde_json::from_str(input).map_err(|e| e.to_string())?;
        let recs = |k: &str| if v[k].is_null() { Ok(Vec::new()) } else { crate::sync::records_from_json(&v[k]).map_err(|e| e.to_string()) };
        let names: Vec<String> = list(&v["kinds"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
        let kinds: Vec<&str> = names.iter().map(String::as_str).collect();
        let st = State::from_json(&v["state"]);
        let shadow = recs("shadow")?;
        let home = v["home"].is_object().then(|| Home { layout: v["home"]["layout"].clone(), default: v["home"]["default"].clone(), todos: v["home"]["todos"].clone(), picture: v["home"]["picture"].clone() });
        let mut items: Vec<Item> = list(&v["items"]).iter().map(|i| Item { default: i["default"] == true, ..Item::new(text(i, "kind"), text(i, "id"), i["data"].clone()) }).collect();
        match text(&v, "op") {
            "diff" => {
                if let Some(h) = &home {
                    items.extend(home_items(h, &st.usable(&shadow, &kinds)));
                }
                let owned: Vec<String> = list(&v["owned"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
                let (r, weak) = diff(&items, &owned, &shadow, &st, &kinds, v["now"].as_i64().unwrap_or(0));
                let out: Vec<Value> = r
                    .iter()
                    .map(|r| {
                        let mut j = r.to_json();
                        if weak.contains(&(r.kind.clone(), r.id.clone())) {
                            j["weak"] = true.into();
                        }
                        j
                    })
                    .collect();
                Ok(json!({"records": out}))
            }
            "apply" => {
                let before = recs("before")?;
                let (l, t) = home_apply(&home.ok_or("home missing")?, &recs("records")?, &st.usable(&before, &kinds), &shadow);
                Ok(json!({"layout": l, "todos": t}))
            }
            "settle" => {
                if let Some(h) = &home {
                    items.extend(home_items(h, &shadow.iter().collect::<Vec<_>>()));
                }
                Ok(json!({"state": settle(&st, &items, &shadow, &recs("records")?, &kinds).to_json()}))
            }
            o => Err(format!("unknown op {o}")),
        }
    };
    run().unwrap_or_else(|e| json!({"error": e})).to_string()
}

#[cfg(test)]
mod tests;
