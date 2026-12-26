//! Desktop sync: record building, applying, and two profiles syncing through the fake Google
//! token endpoint + Drive (`core/tests/drive_server.py`, needs `python3`).

use super::*;
use crate::sidebar::Stores;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

const SERVER: &str = include_str!("../../../core/tests/drive_server.py");

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ferrow-dsync-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn entry(url: &str, title: &str, time: u64) -> Entry {
    Entry { url: url.into(), title: title.into(), time }
}

#[test]
fn ids_and_tab_filter() {
    assert_eq!(url_id("https://a.test/"), url_id("https://a.test/"));
    assert_eq!(url_id("https://a.test/"), "https://a.test/"); // same id as Android
    assert_ne!(url_id("https://a.test/"), url_id("https://a.test"));
    assert!(tab_syncable("https://x.test/a"));
    for u in ["ferrow://settings/", "http://ferrow.settings/", "file:///etc/hosts", "http://127.0.0.1:5555/?code=x", "about:blank", ""] {
        assert!(!tab_syncable(u), "{u}");
    }
    let n = new_note_id();
    assert_eq!(n.len(), 24);
    assert!(!n.contains(':'));
}

#[test]
fn unchanged_items_keep_their_record_byte_exact() {
    let me = "dev1";
    let local = Local {
        bookmarks: vec![entry("https://b.test/", "B", 100)],
        history: vec![entry("https://h.test/", "H", 200)],
        notes: vec![Note { id: 1, text: "hello".into(), time: 300, sid: "n1".into() }],
        tabs: vec![(7, "https://t.test/".into(), "T".into())],
        ..Local::default()
    };
    let first = local_records(&local, &[], me, Kinds::default(), 1_000_000);
    let bm = first.iter().find(|r| r.kind == KIND_BOOKMARK).unwrap();
    assert_eq!(bm.updated, 100_000, "first version = the item's own time");
    assert_eq!(bm.data["created"], 100_000);
    let h = first.iter().find(|r| r.kind == KIND_HISTORY).unwrap();
    assert_eq!((h.updated, h.data["last"].as_i64(), h.data["visits"].as_i64()), (200_000, Some(200_000), Some(1)));
    assert!(first.iter().any(|r| r.kind == KIND_TAB && r.id == "dev1:7"));

    // Another platform added fields: an unchanged item keeps them and its `updated`.
    let mut shadow = first.clone();
    for r in shadow.iter_mut() {
        r.data["android"] = json!({"x": 1});
    }
    let again = local_records(&local, &shadow, me, Kinds::default(), 2_000_000);
    let mut a = again.clone();
    a.sort_by(|x, y| (&x.kind, &x.id).cmp(&(&y.kind, &y.id)));
    let mut b = shadow.clone();
    b.sort_by(|x, y| (&x.kind, &x.id).cmp(&(&y.kind, &y.id)));
    assert_eq!(a, b);

    // A changed title: new version after the old one, other fields kept.
    let mut l2 = local.clone();
    l2.bookmarks[0].title = "B2".into();
    let r = local_records(&l2, &shadow, me, Kinds::default(), 3_000_000);
    let bm = r.iter().find(|r| r.kind == KIND_BOOKMARK).unwrap();
    assert_eq!((bm.updated, bm.data["title"].as_str(), bm.data["android"]["x"].as_i64()), (3_000_000, Some("B2"), Some(1)));

    // Gone bookmark/note = tombstone; history missing from the (capped) local list is kept.
    let empty = Local::default();
    let r = local_records(&empty, &shadow, me, Kinds::default(), 4_000_000);
    assert!(r.iter().any(|r| r.kind == KIND_BOOKMARK && r.deleted && r.updated == 4_000_000));
    assert!(r.iter().any(|r| r.kind == KIND_NOTE && r.deleted));
    assert!(r.iter().any(|r| r.kind == KIND_HISTORY && !r.deleted), "truncation is not a delete");
    assert!(!r.iter().any(|r| r.kind == KIND_TAB && r.id.starts_with("dev1:")), "my closed tab is simply gone");

    // Explicit history removal and "clear all".
    let rm = Local { removed: Removed { urls: vec!["https://h.test/".into()], cleared: 0 }, ..Local::default() };
    assert!(local_records(&rm, &shadow, me, Kinds::default(), 5_000_000).iter().any(|r| r.kind == KIND_HISTORY && r.deleted));
    let clear = Local { removed: Removed { urls: vec![], cleared: 300 }, ..Local::default() };
    assert!(local_records(&clear, &shadow, me, Kinds::default(), 5_000_000).iter().any(|r| r.kind == KIND_HISTORY && r.deleted));

    // Kinds switched off: nothing of them.
    let off = Kinds { bookmarks: false, history: false, notes: false, tabs: false, settings: false, home: false, passwords: false, forms: false };
    assert!(local_records(&local, &shadow, me, off, 5_000_000).is_empty());
}

#[test]
fn old_files_turn_settings_and_home_on_once() {
    let d = tmp("kinds");
    std::fs::create_dir_all(d.join("sync")).unwrap();
    std::fs::write(d.join("sync/state.json"), r#"{"device":"abc","kinds":{"bookmarks":true,"history":false,"notes":true,"tabs":true,"settings":false}}"#).unwrap();
    let s = State::load(&d);
    assert!(s.kinds.settings && s.kinds.home && !s.kinds.history && s.v == 2);
    let mut s = s;
    s.kinds.settings = false;
    s.save(&d);
    assert!(!State::load(&d).kinds.settings, "the user's later choice stays");
    assert!(Kinds::default().on(KIND_HOME) && Kinds::default().on(KIND_TODO) && Kinds::default().on(KIND_SITE));
}

#[test]
fn apply_upserts_and_deletes() {
    let d = tmp("apply");
    let mut s = Stores::load(&d);
    s.toggle_bookmark("https://old.test/", "Old");
    s.visit("https://h1.test/", "H1");
    let recs = vec![
        Record::new(KIND_BOOKMARK, &url_id("https://new.test/"), 5_000, json!({"url": "https://new.test/", "title": "New", "created": 4_000})),
        Record::tombstone(KIND_BOOKMARK, &url_id("https://old.test/"), 9_000),
        Record::new(KIND_BOOKMARK, "https://not-the-url.test/", 5_000, json!({"url": "https://evil.test/"})),
        Record::new(KIND_HISTORY, &url_id("https://h2.test/"), 7_000, json!({"url": "https://h2.test/", "title": "H2", "last": 7_000, "visits": 3})),
        Record::tombstone(KIND_HISTORY, &url_id("https://h1.test/"), i64::MAX / 2),
        Record::new(KIND_NOTE, "abc", 8_000, json!({"text": "remote note", "url": "", "title": ""})),
        // Android shape: id `<device>-<local id>`, `time` in ms.
        Record::new(KIND_NOTE, "0123456789abcdef-12", 9_000, json!({"text": "android note", "url": "https://n.test/", "title": "N", "time": 6_000})),
        Record::new(KIND_SETTING, "desktop.theme", 8_000, json!({"value": "dark"})),
        Record::new(KIND_SETTING, "android.x", 8_000, json!({"value": 1})),
        Record::new("future", "f", 1, json!({})),
    ];
    let ch = apply(&mut s, &recs);
    assert!(ch.bookmarks && ch.history && ch.notes);
    assert_eq!(s.bookmarks.iter().map(|b| b.url.as_str()).collect::<Vec<_>>(), ["https://new.test/"]);
    assert_eq!(s.bookmarks[0].time, 4);
    assert_eq!(s.history.iter().map(|e| (e.url.as_str(), e.time)).collect::<Vec<_>>(), [("https://h2.test/", 7)]);
    let n: Vec<_> = s.notes.iter().map(|n| (n.sid.as_str(), n.text.as_str(), n.time)).collect();
    assert_eq!(n, [("abc", "remote note", 8), ("0123456789abcdef-12", "android note", 6)]);
    assert_eq!(ch.settings, vec![("desktop.theme".to_string(), json!("dark")), ("android.x".to_string(), json!(1))]);
    // Applying the same again changes nothing in the lists.
    let before = (s.bookmarks.clone(), s.history.clone());
    apply(&mut s, &recs);
    assert_eq!((s.bookmarks.clone(), s.history.clone()), before);
}

// ------------------------------------------------------------------ two profiles, fake Google

struct Server {
    child: Child,
    base: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn server() -> Server {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = tmp(&format!("server{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let script = dir.join("drive_server.py");
    std::fs::write(&script, SERVER).unwrap();
    let port_file = dir.join("port");
    let child = Command::new("python3").arg(&script).arg(&port_file).arg(dir.join("log")).stdout(Stdio::null()).spawn().expect("python3");
    let t = Instant::now();
    loop {
        if let Some(p) = std::fs::read_to_string(&port_file).ok().and_then(|s| s.trim().parse::<u16>().ok()) {
            return Server { child, base: format!("http://127.0.0.1:{p}") };
        }
        assert!(t.elapsed() < Duration::from_secs(15), "server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn test_api(base: &str) -> Api {
    let oauth = OAuthConfig { client_id: "ferrow-test".into(), client_secret: None, auth_url: format!("{base}/auth"), token_url: format!("{base}/token") };
    Api { oauth, api: Some((format!("{base}/drive/v3"), format!("{base}/upload/drive/v3"))) }
}

struct Profile {
    data: PathBuf,
    stores: Stores,
    state: State,
    tokens: Tokens,
    tabs: Vec<(u32, String, String)>,
    settings: Vec<Item>,
    home: items::Home,
}

impl Profile {
    /// Sign-in like the window: begin, the "browser" follows the consent redirect, finish.
    fn new(name: &str, api: &Api) -> Profile {
        let data = tmp(name);
        let s = begin(api).unwrap();
        let url = s.url.clone();
        let browser = std::thread::spawn(move || ureq::get(&url).call().map(|r| r.status().as_u16()));
        let tokens = finish(api, s).unwrap();
        assert!(load_tokens(&data).is_none(), "finish must not save: the window saves after its cancel check");
        save_tokens(&data, &tokens).unwrap();
        assert_eq!(browser.join().unwrap().unwrap(), 200);
        assert_eq!(tokens.email.as_deref(), Some("user@example.com"));
        assert_eq!(load_tokens(&data).unwrap(), tokens);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(data.join("sync/tokens.json")).unwrap().permissions().mode();
            assert_eq!(m & 0o777, 0o600);
        }
        let mut stores = Stores::load(&data);
        stores.track_removals(true);
        let home = items::Home { layout: crate::home::default_layout(), default: crate::home::default_layout(), todos: json!([]), picture: Value::Null };
        Profile { state: State::load(&data), data, stores, tokens, tabs: Vec::new(), settings: Vec::new(), home }
    }

    fn sync(&mut self, api: &Api) -> Outcome {
        self.stores.ensure_note_ids();
        let k = self.state.kinds;
        let local = Local {
            bookmarks: self.stores.bookmarks.clone(),
            history: self.stores.history.clone(),
            notes: self.stores.notes.clone(),
            tabs: self.tabs.clone(),
            items: if k.settings { self.settings.clone() } else { Vec::new() },
            home: k.home.then(|| self.home.clone()),
            removed: self.stores.removed.clone().unwrap_or_default(),
        };
        let out = run(Job { data: self.data.clone(), api: api.clone(), tokens: self.tokens.clone(), local, kinds: k, pass_set: self.state.pass_set, device: self.state.device.clone(), profile_suffix: Some("Test".into()) });
        assert_eq!(out.error, None);
        let ch = apply(&mut self.stores, &out.apply);
        // What the window does: settings, the new tab page, then the echo state.
        for (id, v) in ch.settings {
            if let Some(i) = self.settings.iter_mut().find(|i| i.id == id) {
                i.data = json!({"value": v});
            }
        }
        if let Some(r) = out.apply.iter().find(|r| r.kind == KIND_HOME && r.id == items::HOME_PICTURE && !r.deleted) {
            let b = std::fs::read(picture_in(&self.data)).unwrap();
            std::fs::write(self.data.join("home_bg.jpg"), &b).unwrap();
            picture_applied(&self.data, r.data["file"].as_str().unwrap(), &b);
            self.home.picture = json!({"preview": r.data["preview"], "color": r.data["color"], "lo": r.data["lo"], "hi": r.data["hi"]});
        }
        let before: Vec<&Record> = out.before.iter().collect();
        let (l, t) = items::home_apply(&self.home, &out.apply, &before, &out.item_shadow);
        self.home.layout = l;
        self.home.todos = t;
        let mut its = self.settings.clone();
        its.extend(items::home_items(&self.home, &out.item_shadow.iter().collect::<Vec<_>>()));
        save_items_state(&self.data, &items::settle(&out.items_state, &its, &out.item_shadow, &out.apply, &out.item_kinds));
        applied(&self.data);
        self.stores.removals_synced(&out.removed);
        self.tokens = out.tokens.clone().unwrap();
        out
    }

    fn links(&self) -> Vec<String> {
        self.home.layout["shortcuts"].as_array().unwrap().iter().map(|s| s["url"].as_str().unwrap().to_string()).collect()
    }

    fn bookmarks(&self) -> Vec<String> {
        let mut v: Vec<String> = self.stores.bookmarks.iter().map(|b| b.url.clone()).collect();
        v.sort();
        v
    }
}

#[test]
fn two_profiles_sync_through_fake_drive() {
    let srv = server();
    let api = test_api(&srv.base);
    let mut a = Profile::new("a", &api);
    let mut b = Profile::new("b", &api);
    assert_ne!(a.state.device, b.state.device);

    // A: bookmark, history, note, an open tab.
    a.stores.toggle_bookmark("https://bm.test/", "Bookmark");
    a.stores.visit("https://visited.test/", "Visited");
    a.stores.add_note("note from A");
    a.tabs = vec![(3, "https://tab.test/".into(), "Tab A".into())];
    assert!(a.sync(&api).apply.is_empty());

    // B gets everything; A's tab shows under A's device.
    let out = b.sync(&api);
    assert!(!out.apply.is_empty());
    assert_eq!(b.bookmarks(), ["https://bm.test/"]);
    assert!(b.stores.history.iter().any(|e| e.url == "https://visited.test/"));
    assert_eq!(b.stores.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["note from A"]);
    let remote = Remote::load(&b.data).json(&b.state.device);
    assert_eq!(remote[0]["tabs"][0]["url"], "https://tab.test/");
    assert!(remote[0]["name"].as_str().unwrap().ends_with("(Test)"));
    // Idempotent: a second sync brings nothing.
    assert!(b.sync(&api).apply.is_empty());
    assert!(a.sync(&api).apply.is_empty());

    // Delete in B reaches A; a note edit in B too.
    b.stores.remove_bookmark("https://bm.test/");
    let nid = b.stores.notes[0].id;
    b.stores.edit_note(nid, "edited in B");
    b.sync(&api);
    a.sync(&api);
    assert!(a.bookmarks().is_empty());
    assert_eq!(a.stores.notes[0].text, "edited in B");

    // History: removal in A reaches B; B's list losing an entry by itself (cap) deletes nothing.
    a.stores.visit("https://second.test/", "Second");
    a.sync(&api);
    b.sync(&api);
    assert!(b.stores.history.iter().any(|e| e.url == "https://second.test/"));
    b.stores.history.retain(|e| e.url != "https://second.test/"); // like HISTORY_MAX truncation
    b.sync(&api);
    a.sync(&api);
    assert!(a.stores.history.iter().any(|e| e.url == "https://second.test/"), "truncation must not delete");
    a.stores.remove_history("https://visited.test/");
    a.sync(&api);
    assert_eq!(a.stores.removed.as_ref().unwrap().urls.len(), 0, "removal handed to the sync");
    b.sync(&api);
    assert!(!b.stores.history.iter().any(|e| e.url == "https://visited.test/"));

    // Tabs: A closes its tab, B's list empties.
    a.tabs.clear();
    a.sync(&api);
    b.sync(&api);
    assert_eq!(Remote::load(&b.data).json(&b.state.device), json!([]));

    // Settings: a default never overrides; then nothing is left to send.
    a.settings = vec![Item::setting("common.theme", json!("dark"), false)];
    b.settings = vec![Item::setting("common.theme", json!("system"), true)];
    a.sync(&api);
    let out = b.sync(&api);
    assert!(out.apply.iter().any(|r| r.id == "common.theme" && r.data["value"] == "dark"));
    assert_eq!(b.settings[0].data["value"], "dark");

    // New tab page: A's own shortcut, to-do and picture reach B, which had the untouched page.
    a.home.layout["shortcuts"].as_array_mut().unwrap().push(json!({"name": "Mine", "url": "https://mine.test/"}));
    a.home.layout["align"] = "left".into();
    a.home.todos = json!([{"id": 1, "text": "buy milk", "done": false}]);
    let jpeg = b"\xFF\xD8\xFF\xDB\x00\x03\x09\xFF\xDA\x00\x02\x07\xFF\xD9";
    std::fs::write(a.data.join("home_bg.jpg"), jpeg).unwrap();
    a.home.picture = json!({"preview": "", "color": "#102030", "lo": 5, "hi": 250});
    a.sync(&api);
    let out = b.sync(&api);
    assert!(out.apply.iter().any(|r| r.id == items::HOME_PICTURE));
    assert_eq!(b.links().last().map(String::as_str), Some("https://mine.test/"));
    assert_eq!(b.links().len(), 9, "the default shortcuts stay with it");
    assert_eq!((b.home.layout["align"].as_str(), b.home.todos[0]["text"].as_str()), (Some("left"), Some("buy milk")));
    assert_eq!(std::fs::read(b.data.join("home_bg.jpg")).unwrap(), jpeg);
    for p in [&mut a, &mut b] {
        let shadow = std::fs::read(p.data.join("sync/shadow.json")).unwrap();
        let out = p.sync(&api);
        assert!(out.apply.is_empty(), "nothing comes back");
        assert_eq!(std::fs::read(p.data.join("sync/shadow.json")).unwrap(), shadow, "nothing changes");
    }
    let pictures = |c: &mut DriveClient| {
        let f = c.find_folder(drive::FOLDER_NAME).unwrap().unwrap();
        c.list(&f).unwrap().into_iter().filter(|f| items::is_picture_name(&f.name)).count()
    };
    let mut c = client(&api, b.tokens.clone());
    assert_eq!(pictures(&mut c), 1, "uploaded once");
    // B removes a shortcut and sets another picture: A follows, the old picture file goes.
    b.home.layout["shortcuts"].as_array_mut().unwrap().retain(|s| s["url"] != "https://www.google.com");
    std::fs::write(b.data.join("home_bg.jpg"), b"\xFF\xD8\xFF\xDB\x00\x03\x0A\xFF\xDA\x00\x02\x07\xFF\xD9").unwrap();
    b.sync(&api);
    a.sync(&api);
    assert!(!a.links().contains(&"https://www.google.com".to_string()) && a.links().len() == 8);
    assert_eq!(pictures(&mut c), 1, "the replaced picture was deleted");

    a.tabs = vec![(4, "https://open.test/".into(), "Open".into())];
    a.sync(&api);
    b.sync(&api);
    assert_eq!(Remote::load(&b.data).tabs.len(), 1);

    // Sign out with "delete from Drive": the folder is gone, local sync files too.
    sign_out(Some(&api), &a.data, Some(a.tokens.clone()), true).unwrap();
    assert!(load_tokens(&a.data).is_none());
    assert!(!a.data.join("sync/shadow.json").exists());
    let mut c = client(&api, b.tokens.clone());
    assert_eq!(c.find_folder(drive::FOLDER_NAME).unwrap(), None);
    // B keeps its data and writes a new folder at its next sync.
    let out = b.sync(&api);
    assert!(c.find_folder(drive::FOLDER_NAME).unwrap().is_some());
    assert!(Remote::load(&b.data).tabs.is_empty(), "tabs of a device without a file are dropped");
    assert!(out.uploaded > 0, "B uploads its full view again");
}

#[test]
fn errors_in_plain_words() {
    use ferrow_core::drive::DriveError as E;
    let auth = |e: &str| E::Auth { error: e.into(), description: "raw description".into() };
    let cases: Vec<(E, bool)> = vec![
        (auth("access_denied"), false),
        (auth("invalid_grant"), true),
        (auth("invalid_client"), true),
        (auth("redirect_uri_mismatch"), true),
        (auth("admin_policy_enforced"), true),
        (auth("server_error"), false),
        (auth("something_new"), false),
        (E::StateMismatch, false),
        (E::Timeout, false),
        (E::Network("dns error: tls handshake".into()), false),
        (E::Http { status: 401, body: "{\"error\":\"unauthenticated\"}".into() }, true),
        (E::Http { status: 403, body: "{\"reason\":\"insufficientPermissions\"}".into() }, true),
        (E::Http { status: 403, body: "{\"reason\":\"storageQuotaExceeded\"}".into() }, false),
        (E::Http { status: 403, body: "{\"reason\":\"insufficientFilePermissions\"}".into() }, false),
        (E::Http { status: 403, body: "{\"reason\":\"ACCESS_TOKEN_SCOPE_INSUFFICIENT\"}".into() }, true),
        (E::Http { status: 403, body: "{\"reason\":\"userRateLimitExceeded\"}".into() }, false),
        (E::Http { status: 503, body: "<html>backend</html>".into() }, false),
        (E::Http { status: 400, body: "{\"x\":1}".into() }, false),
        (E::BadResponse("missing field id".into()), false),
        (E::Io("os error 28".into()), false),
    ];
    for (e, relink) in cases {
        let (msg, r) = plain_error(&e);
        assert_eq!(r, relink, "{e:?}");
        // No raw codes, bodies or descriptions in what the user reads.
        for raw in ["_", "{", "<", "raw description", "error 4", "error 5", "os error", "dns"] {
            assert!(!msg.contains(raw), "{e:?} -> {msg}");
        }
        assert!(msg.ends_with('.'), "{msg}");
    }
    assert!(plain_error(&auth("access_denied")).0.contains("cancelled"));
    assert!(plain_error(&E::Http { status: 403, body: "storageQuotaExceeded".into() }).0.contains("full"));
}

// ------------------------------------------------------------------ passwords

use crate::vault::Vault;

fn vault(p: &Profile) -> Vault {
    Vault::open(&p.data, crate::secure::keys(&p.data)).unwrap()
}

/// (origin, username, password), sorted.
fn logins(p: &Profile) -> Vec<(String, String, String)> {
    let mut v = vault(p);
    let mut l: Vec<_> = v.rows().unwrap().into_iter().map(|r| (r.origin.clone(), r.username.clone(), v.password(r.id).unwrap().to_string())).collect();
    l.sort();
    l
}

fn login(o: &str, u: &str, p: &str) -> (String, String, String) {
    (o.into(), u.into(), p.into())
}

fn set_pass(p: &mut Profile, pass: Option<&str>) {
    vault(p).set_sync_pass(pass).unwrap();
    p.state.pass_set = pass.is_some();
}

/// Fails when a file below `dir` holds one of `words` (the store itself is encrypted too).
fn no_plaintext(dir: &Path, words: &[&str]) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            no_plaintext(&p, words);
        } else {
            let b = std::fs::read(&p).unwrap();
            for w in words {
                assert!(!b.windows(w.len()).any(|x| x == w.as_bytes()), "{w} in {}", p.display());
            }
        }
    }
}

/// Reference values computed with Python's hashlib/hmac from the description in `SyncIds` (Android).
#[test]
fn password_ids_are_the_same_as_on_android() {
    let k = pw::id_key("correct horse battery");
    assert_eq!(pw::login_id(&k, "https://bank.test", "me"), "bab88cca1794cad574ed82c93ccac8ee");
    assert_eq!(pw::login_id(&k, "https://örnek.test", "çağrı"), "456bfc300e3bceabb48c41844e14f275");
    assert_ne!(pw::login_id(&pw::id_key("another passphrase"), "https://bank.test", "me"), pw::login_id(&k, "https://bank.test", "me"));
    assert!(pw::check("1234567").is_err() && pw::check("12345678").is_ok() && pw::check("şifreşif").is_ok());
}

#[test]
fn passwords_sync_only_with_the_same_passphrase() {
    let srv = server();
    let api = test_api(&srv.base);
    let mut a = Profile::new("pa", &api);
    let mut b = Profile::new("pb", &api);
    vault(&a).save("https://shop.test/login", "ada", "hunter2-SECRET").unwrap();
    vault(&a).save("https://bank.test", "ada", "bank-SECRET").unwrap();
    vault(&b).save("https://only-b.test", "bob", "b-SECRET").unwrap();

    // Without a passphrase nothing of them leaves.
    let out = a.sync(&api);
    assert!(!out.pw.on);
    b.sync(&api);
    assert_eq!(logins(&b).len(), 1);

    // A has one, B not yet: B is told, the rest syncs.
    set_pass(&mut a, Some("one passphrase"));
    let out = a.sync(&api);
    assert!(out.pw.on && out.pw.applied == 0 && out.pw.error.is_empty());
    let out = b.sync(&api);
    assert_eq!(out.pw.locked.len(), 1);
    assert!(out.pw.note().contains("waiting"));

    // Another passphrase: still nothing, B's bookmarks from A come anyway.
    a.stores.toggle_bookmark("https://bm.test/", "B");
    a.sync(&api);
    set_pass(&mut b, Some("wrong passphrase"));
    let out = b.sync(&api);
    assert_eq!((out.pw.wrong.len(), out.pw.applied), (1, 0));
    assert_eq!(b.bookmarks(), ["https://bm.test/"]);
    assert_eq!(logins(&b).len(), 1);

    // The same one: both have everything, and a second round changes nothing.
    set_pass(&mut b, Some("one passphrase"));
    let out = b.sync(&api);
    assert_eq!((out.pw.wrong.len(), out.pw.applied), (0, 2));
    assert!(out.apply.iter().all(|r| r.kind != KIND_PASSWORD) && out.pw.note().is_empty());
    assert_eq!(a.sync(&api).pw.applied, 1);
    let all = vec![login("https://bank.test", "ada", "bank-SECRET"), login("https://only-b.test", "bob", "b-SECRET"), login("https://shop.test", "ada", "hunter2-SECRET")];
    assert_eq!(logins(&a), all);
    assert_eq!(logins(&b), all);
    for p in [&mut a, &mut b] {
        let before = std::fs::read(p.data.join("sync/pw_shadow.json")).unwrap();
        assert_eq!(p.sync(&api).pw.applied, 0);
        assert_eq!(std::fs::read(p.data.join("sync/pw_shadow.json")).unwrap(), before);
    }

    // A change and a deletion travel.
    vault(&b).save("https://shop.test", "ada", "changed-SECRET").unwrap();
    let id = vault(&b).rows().unwrap().iter().find(|r| r.origin == "https://bank.test").unwrap().id;
    vault(&b).delete(id).unwrap();
    b.sync(&api);
    assert_eq!(a.sync(&api).pw.applied, 2);
    let all = vec![login("https://only-b.test", "bob", "b-SECRET"), login("https://shop.test", "ada", "changed-SECRET")];
    assert_eq!(logins(&a), all);
    b.sync(&api);
    assert_eq!(logins(&b), all);

    // A lost store (reset, or its file deleted) never deletes elsewhere.
    vault(&b).reset().unwrap();
    pw::replaced();
    let out = b.sync(&api);
    assert!(out.pw.lost && !out.pw.on);
    set_pass(&mut b, Some("one passphrase"));
    assert_eq!(b.sync(&api).pw.applied, 2, "everything comes back");
    a.sync(&api);
    assert_eq!(logins(&a), all);
    assert_eq!(logins(&b), all);

    // A new passphrase on both: nothing is lost, nothing is doubled.
    for p in [&mut a, &mut b] {
        set_pass(p, Some("a new passphrase"));
    }
    a.sync(&api);
    b.sync(&api);
    a.sync(&api);
    assert_eq!(logins(&a), all);
    assert_eq!(logins(&b), all);

    // Switched off: they stay, on both sides.
    b.state.kinds.passwords = false;
    b.sync(&api);
    a.sync(&api);
    assert_eq!(logins(&a), all);

    // Nothing readable in any local file, and none in what lies in Drive.
    let words = ["SECRET", "one passphrase", "a new passphrase"];
    for p in [&a, &b] {
        no_plaintext(&p.data, &words);
        let sync = p.data.join("sync");
        no_plaintext(&sync, &["shop.test", "bank.test"]);
    }
    let mut c = client(&api, a.tokens.clone());
    let f = c.find_folder(drive::FOLDER_NAME).unwrap().unwrap();
    for file in c.list(&f).unwrap() {
        let b = c.download(&file.id).unwrap();
        let mut plain = String::new();
        std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&b[..]), &mut plain).unwrap();
        for w in ["SECRET", "shop.test", "only-b.test", "passphrase"] {
            assert!(!plain.contains(w), "{w} in the Drive file");
        }
    }
}

/// The store changed while the sync was on the network: the user's change wins and is sent next.
#[test]
fn a_change_during_the_sync_is_kept() {
    let d = tmp("pw-race");
    let mut v = Vault::open(&d, crate::secure::keys(&d)).unwrap();
    v.set_sync_pass(Some("one passphrase")).unwrap();
    v.save("https://shop.test", "ada", "old").unwrap();
    let mut s = pw::Store::open(&d).unwrap().unwrap();
    let mine = s.records(Kinds::default(), &[], 1_000).unwrap();
    let mut theirs = mine[0].clone();
    theirs.updated += 10_000;
    theirs.data["password"] = "remote".into();
    v.save("https://shop.test", "ada", "typed meanwhile").unwrap();
    assert_eq!(s.apply(&[theirs.clone()], &[theirs.clone()]).unwrap(), 0);
    let next = s.records(Kinds::default(), &[], 2_000).unwrap();
    assert_eq!(next[0].data["password"], "typed meanwhile");
    assert!(next[0].updated > theirs.updated, "it wins the next merge");
    // A record that names another site than its id says is refused, and does not become a deletion.
    let mut odd = theirs.clone();
    odd.id = "0".repeat(32);
    assert_eq!(s.apply(&[odd.clone()], &[odd]).unwrap(), 0);
    assert!(s.records(Kinds::default(), &[], 3_000).unwrap().iter().all(|r| !r.deleted));
}

fn a_card(id: &str, number: &str) -> sealed::Form {
    let fields = [("number", number), ("name", "Ada Lovelace"), ("month", "8"), ("year", "2031")].map(|(k, v)| (k.to_string(), v.to_string())).into();
    sealed::Form { kind: sealed::KIND_CARD.into(), id: id.into(), fields, created: 1_000, changed: 1_000 }
}

fn numbers(p: &Profile) -> Vec<String> {
    let mut v: Vec<String> = vault(p).forms().unwrap().iter().map(|f| f.fields["number"].clone()).collect();
    v.sort();
    v
}

#[test]
fn cards_sync_and_pass_through_a_device_without_the_passphrase() {
    let srv = server();
    let api = test_api(&srv.base);
    let (mut a, mut b, mut c) = (Profile::new("ca", &api), Profile::new("cb", &api), Profile::new("cc", &api));
    vault(&a).form_put(&a_card("one", "4242424242424242")).unwrap();
    vault(&a).form_put(&a_card("two", "5555555555554444")).unwrap();
    a.sync(&api);
    assert!(!std::fs::read_to_string(a.data.join("sync/shadow.json")).unwrap().contains("card"), "nothing leaves without a passphrase");
    set_pass(&mut a, Some("one passphrase"));
    a.sync(&api);
    // C has none: it is told, keeps nothing readable, and passes them on.
    let out = c.sync(&api);
    assert_eq!((out.pw.locked.len(), numbers(&c).len()), (1, 0));
    assert!(std::fs::read_to_string(c.data.join("sync/shadow.json")).unwrap().contains("\"card\""));
    set_pass(&mut b, Some("one passphrase"));
    assert_eq!(b.sync(&api).pw.applied, 2);
    assert_eq!(numbers(&b), ["4242424242424242", "5555555555554444"]);
    assert_eq!(b.sync(&api).pw.applied, 0);
    vault(&b).form_delete("one").unwrap();
    b.sync(&api);
    c.sync(&api);
    a.sync(&api);
    assert_eq!(numbers(&a), ["5555555555554444"]);
    // Another passphrase on A: B is told and keeps its card.
    set_pass(&mut a, Some("a new passphrase"));
    a.sync(&api);
    let out = b.sync(&api);
    assert_eq!((out.pw.forms_locked, out.pw.note().contains("different"), numbers(&b).len()), (1, true, 1));
    set_pass(&mut b, Some("a new passphrase"));
    assert_eq!(b.sync(&api).pw.forms_locked, 0);
    a.sync(&api);
    for p in [&a, &b, &c] {
        no_plaintext(&p.data, &["5555555555554444", "4242424242424242", "Lovelace", "passphrase"]);
    }
    assert_eq!((numbers(&a), numbers(&b).len()), (vec!["5555555555554444".to_string()], 1));
}
