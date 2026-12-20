//! Simulated devices: each has stores, a shadow and a state, and syncs through a shared "folder".

use super::*;
use crate::sync::merge;

const ALL: [&str; 6] = [KIND_HOME, KIND_TODO, KIND_SETTING, KIND_SITE, KIND_SCRIPT, KIND_EXTENSION];

fn default_layout() -> Value {
    json!({"v": 1, "bg": {"kind": "theme", "dim": 0}, "align": "center",
        "shortcuts": [{"name": "Google", "url": "https://g/"}, {"name": "YouTube", "url": "https://y/"}, {"name": "Maps", "url": "https://m/"}],
        "widgets": [{"type": "search"}]})
}

#[derive(Clone)]
struct Dev {
    id: &'static str,
    layout: Value,
    todos: Value,
    settings: Vec<(String, Value, Value)>,
    exts: Vec<String>,
    /// Android shows "black"; a computer has only "dark".
    black: bool,
    shadow: Vec<Record>,
    st: State,
}

impl Dev {
    fn new(id: &'static str, black: bool) -> Dev {
        Dev { id, layout: default_layout(), todos: json!([]), settings: vec![("common.theme".into(), json!("system"), json!("system"))], exts: vec![], black, shadow: vec![], st: State::default() }
    }

    fn home(&self) -> Home {
        Home { layout: self.layout.clone(), default: default_layout(), todos: self.todos.clone(), picture: Value::Null }
    }

    fn items(&self, shadow: &[&Record]) -> Vec<Item> {
        let mut v = home_items(&self.home(), shadow);
        v.extend(self.settings.iter().map(|(k, v, d)| Item::setting(k, v.clone(), v == d)));
        v.extend(self.exts.iter().map(|e| Item::new(KIND_EXTENSION, e, json!({"name": e}))));
        v
    }

    fn links(&self) -> Vec<&str> {
        self.layout["shortcuts"].as_array().unwrap().iter().map(|s| s["url"].as_str().unwrap()).collect()
    }

    fn add(&mut self, url: &str) {
        self.layout["shortcuts"].as_array_mut().unwrap().push(json!({"name": url, "url": url}));
    }

    fn remove(&mut self, url: &str) {
        self.layout["shortcuts"].as_array_mut().unwrap().retain(|s| s["url"] != url);
    }

    fn theme(&self) -> &str {
        self.settings[0].1.as_str().unwrap()
    }

    /// One sync; returns (applied, changed records sent).
    fn sync(&mut self, folder: &mut Vec<Snapshot>, now: i64) -> (usize, usize) {
        let before = self.st.usable(&self.shadow, &ALL);
        let owned = vec![KIND_HOME.to_string(), KIND_TODO.to_string(), KIND_EXTENSION.to_string()];
        let (mut local, weak) = diff(&self.items(&before), &owned, &self.shadow, &self.st, &ALL, now);
        let changed = local.iter().filter(|r| !before.iter().any(|o| *o == *r)).count();
        let snaps: Vec<Snapshot> = folder.iter().filter(|s| s.device != self.id).cloned().collect();
        drop_weak(&mut local, &weak, &snaps);
        let m = merge(&local, &snaps, self.id, now);
        let (layout, todos) = home_apply(&self.home(), &m.apply_local, &before, &m.upload);
        for r in &m.apply_local {
            if r.kind == KIND_SETTING {
                if let Some(s) = self.settings.iter_mut().find(|s| s.0 == r.id) {
                    s.1 = if !self.black && r.data["value"] == "black" { json!("dark") } else { r.data["value"].clone() };
                }
            }
        }
        self.layout = layout;
        self.todos = todos;
        self.st = settle(&self.st, &self.items(&m.upload.iter().collect::<Vec<_>>()), &m.upload, &m.apply_local, &ALL);
        self.st = State::from_json(&self.st.to_json());
        self.shadow = m.upload.clone();
        folder.retain(|s| s.device != self.id);
        folder.push(Snapshot { device: self.id.into(), written: now, records: m.upload, ..Snapshot::default() });
        (m.apply_local.len(), changed)
    }
}

/// Syncs everyone twice, then proves that nobody has anything left to say.
fn settle_all(devs: &mut [&mut Dev], folder: &mut Vec<Snapshot>, now: &mut i64) {
    for _ in 0..2 {
        for d in devs.iter_mut() {
            *now += 1000;
            d.sync(folder, *now);
        }
    }
    for d in devs.iter_mut() {
        *now += 1000;
        assert_eq!(d.sync(folder, *now), (0, 0), "{} is quiet", d.id);
    }
}

#[test]
fn shortcuts_reach_every_device() {
    let (mut a, mut b, mut c) = (Dev::new("a", true), Dev::new("b", false), Dev::new("c", false));
    a.remove("https://m/");
    a.add("https://a1/");
    c.remove("https://y/");
    c.add("https://c1/");
    let (mut folder, mut now) = (vec![], 1_000_000);
    settle_all(&mut [&mut a, &mut b, &mut c], &mut folder, &mut now);
    for d in [&a, &b, &c] {
        let mut l = d.links();
        l.sort();
        assert_eq!(l, ["https://a1/", "https://c1/", "https://g/"], "{}: both lists, without what one of them removed", d.id);
        assert_eq!(d.links(), a.links(), "same order");
    }
    // Later changes: an add, a removal, a rename and a new order.
    b.add("https://b1/");
    settle_all(&mut [&mut a, &mut b, &mut c], &mut folder, &mut now);
    assert_eq!((a.links().last(), c.links().last()), (Some(&"https://b1/"), Some(&"https://b1/")));
    c.remove("https://g/");
    a.layout["shortcuts"][0]["name"] = "Renamed".into();
    let renamed = a.links()[0].to_string();
    settle_all(&mut [&mut a, &mut b, &mut c], &mut folder, &mut now);
    if renamed != "https://g/" {
        assert_eq!(b.layout["shortcuts"].as_array().unwrap().iter().find(|s| s["url"] == renamed.as_str()).unwrap()["name"], "Renamed");
        assert!(!b.links().contains(&"https://g/"));
    }
    b.layout["shortcuts"].as_array_mut().unwrap().reverse();
    let want: Vec<String> = b.links().iter().map(|s| s.to_string()).collect();
    settle_all(&mut [&mut b, &mut a, &mut c], &mut folder, &mut now);
    assert_eq!(a.links(), want);
    assert_eq!(c.links(), want);
    // Reset to the default page is a change like any other.
    a.layout = default_layout();
    settle_all(&mut [&mut a, &mut b, &mut c], &mut folder, &mut now);
    assert_eq!(b.links(), ["https://g/", "https://y/", "https://m/"]);
}

#[test]
fn untouched_devices_say_nothing() {
    let (mut a, mut b) = (Dev::new("a", true), Dev::new("b", false));
    let mut folder = vec![];
    assert_eq!(a.sync(&mut folder, 10), (0, 0));
    assert_eq!(b.sync(&mut folder, 20), (0, 0));
    assert!(folder.iter().all(|s| s.records.is_empty()));
    assert_eq!(a.links().len(), 3);
}

#[test]
fn layout_todos_and_settings() {
    let (mut a, mut b) = (Dev::new("a", true), Dev::new("b", false));
    a.layout["align"] = "left".into();
    a.layout["widgets"] = json!([{"type": "weather", "city": {"lat": 38.0, "lon": 27.5}}]);
    a.todos = json!([{"id": 1, "text": "milk", "done": false}, {"id": 2, "text": "tea", "done": true}, {"id": 3, "text": "milk", "done": false}]);
    a.settings[0].1 = json!("black");
    a.exts.push("abc".into());
    let (mut folder, mut now) = (vec![], 1_000_000);
    settle_all(&mut [&mut a, &mut b], &mut folder, &mut now);
    assert_eq!((b.layout["align"].as_str(), b.layout["widgets"][0]["city"]["lon"].as_f64()), (Some("left"), Some(27.5)));
    assert_eq!(b.links().len(), 3, "the default shortcuts stay");
    assert_eq!(b.todos, json!([{"text": "milk", "done": false}, {"text": "tea", "done": true}]));
    assert_eq!((a.theme(), b.theme()), ("black", "dark"), "dark does not come back as a change");
    assert!(b.exts.is_empty() && b.shadow.iter().any(|r| r.kind == KIND_EXTENSION && !r.deleted), "offered, not installed and not deleted");
    // The computer does choose a theme: now it counts.
    b.settings[0].1 = json!("light");
    b.todos.as_array_mut().unwrap().remove(0);
    settle_all(&mut [&mut a, &mut b], &mut folder, &mut now);
    assert_eq!(a.theme(), "light");
    assert_eq!(a.todos, json!([{"id": 2, "text": "tea", "done": true}]));
    // Both have the extension; one removes it: the other keeps it and does not bring it back.
    b.exts.push("abc".into());
    settle_all(&mut [&mut a, &mut b], &mut folder, &mut now);
    a.exts.clear();
    settle_all(&mut [&mut a, &mut b], &mut folder, &mut now);
    assert!(b.exts.len() == 1 && b.shadow.iter().any(|r| r.kind == KIND_EXTENSION && r.deleted));
    // Whole numbers written as 38 on one side and 38.0 on the other are no change.
    b.layout["widgets"][0]["city"]["lat"] = json!(38);
    now += 1000;
    assert_eq!(b.sync(&mut folder, now), (0, 0));
}

/// The first device to sync decides; one that joins later takes it over, whatever it had before.
#[test]
fn joining_device_takes_over_settings() {
    let (mut a, mut b) = (Dev::new("a", true), Dev::new("b", true));
    a.settings[0].1 = json!("light");
    b.settings[0].1 = json!("black");
    let (mut folder, mut now) = (vec![], 1_000_000);
    settle_all(&mut [&mut a, &mut b], &mut folder, &mut now);
    assert_eq!((a.theme(), b.theme()), ("light", "light"));
}

/// An older Ferrow relayed these records without applying them: after the update they must arrive,
/// not be taken for deletions.
#[test]
fn update_from_a_version_that_only_relayed() {
    let mut a = Dev::new("a", true);
    a.add("https://a1/");
    a.settings[0].1 = json!("light");
    let mut folder = vec![];
    a.sync(&mut folder, 1_000_000);
    let mut b = Dev::new("b", false);
    b.shadow = folder[0].records.clone();
    folder.push(Snapshot { device: "b".into(), written: 2, records: b.shadow.clone(), ..Snapshot::default() });
    let mut now = 2_000_000;
    settle_all(&mut [&mut b, &mut a], &mut folder, &mut now);
    assert_eq!(a.links().len(), 4);
    assert_eq!(b.links(), a.links());
    assert_eq!(b.theme(), "light");

    // The same for one setting a newer version adds.
    a.settings.push(("common.new".into(), json!(5), json!(1)));
    settle_all(&mut [&mut a, &mut b], &mut folder, &mut now);
    assert!(b.settings.len() == 1);
    b.settings.push(("common.new".into(), json!(1), json!(1)));
    settle_all(&mut [&mut b, &mut a], &mut folder, &mut now);
    assert_eq!((b.settings[1].1.as_i64(), a.settings[1].1.as_i64()), (Some(5), Some(5)));
}

/// A change made while a sync runs is not lost: it was not applied, so it is no echo.
#[test]
fn change_during_a_sync_is_sent_next() {
    let (mut a, mut b) = (Dev::new("a", true), Dev::new("b", false));
    a.add("https://a1/");
    let (mut folder, mut now) = (vec![], 1_000_000);
    settle_all(&mut [&mut a, &mut b], &mut folder, &mut now);
    b.settings[0].1 = json!("dark");
    b.st = settle(&b.st, &b.items(&b.shadow.iter().collect::<Vec<_>>()), &b.shadow, &[], &ALL);
    settle_all(&mut [&mut b, &mut a], &mut folder, &mut now);
    assert_eq!(a.theme(), "dark");
}

#[test]
fn one_added_shortcut_is_one_record() {
    let mut a = Dev::new("a", true);
    a.add("https://a1/");
    let mut folder = vec![];
    a.sync(&mut folder, 1_000_000);
    a.add("https://a2/");
    a.remove("https://y/");
    assert_eq!(a.sync(&mut folder, 2_000_000), (0, 2));
}

#[test]
fn json_entry_matches() {
    let mut d = default_layout();
    d["shortcuts"].as_array_mut().unwrap().push(json!({"name": "A", "url": "https://a1/"}));
    let home = json!({"layout": d, "default": default_layout(), "todos": [], "picture": null});
    let out: Value = serde_json::from_str(&items_json(&json!({"op": "diff", "kinds": ["home"], "state": {}, "home": home, "items": [], "shadow": [], "owned": ["home"], "now": 5}).to_string())).unwrap();
    let recs = out["records"].as_array().unwrap();
    assert_eq!(recs.len(), 4);
    assert!(recs.iter().all(|r| r["weak"] == true));
    let file = crate::sync::encode(&Snapshot { device: "x".into(), records: vec![Record::new(KIND_HOME, "s:https://a1/", 3, json!({"name": "Other", "url": "https://a1/", "pos": 0}))], ..Snapshot::default() }, None).unwrap();
    let m: Value = serde_json::from_str(&crate::sync::merge_json(&out["records"].to_string(), &[file], "me", 5, None)).unwrap();
    assert_eq!(m["apply_local"][0]["data"]["name"], "Other", "a live record of another device wins over a first one");
    let a: Value = serde_json::from_str(&items_json(&json!({"op": "apply", "kinds": ["home"], "state": {}, "home": home, "shadow": m["upload"], "before": [], "records": m["apply_local"]}).to_string())).unwrap();
    assert!(a["layout"]["shortcuts"].as_array().unwrap().iter().any(|s| s["name"] == "Other"));
    let s: Value = serde_json::from_str(&items_json(&json!({"op": "settle", "kinds": ["home"], "state": {}, "home": {"layout": a["layout"], "default": default_layout(), "todos": [], "picture": null}, "shadow": m["upload"], "before": [], "records": m["apply_local"]}).to_string())).unwrap();
    assert_eq!(s["state"], json!({"adopted": ["home"], "echo": {}}));
    assert!(items_json("{").contains("error") && items_json("{\"op\":\"x\"}").contains("error"));
}

#[test]
fn picture_names() {
    let n = picture_name(b"pic");
    assert!(is_picture_name(&n) && !is_picture_name("ferrow-bg-../x.jpg") && !is_picture_name("ferrow-abc.sync"));
    assert_ne!(n, picture_name(b"other"));
    assert!(crate::sync::KIND_TAB != KIND_HOME);
}
