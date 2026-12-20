use super::*;
use std::io::Read;

const NOW: i64 = 1_800_000_000_000;
/// Fast key derivation for most tests; one test uses the real [`ITERATIONS`].
const FAST: u32 = 1_000;

fn rec(kind: &str, id: &str, updated: i64, v: &str) -> Record {
    Record::new(kind, id, updated, json!({"v": v}))
}

fn snap(device: &str, records: Vec<Record>) -> Snapshot {
    Snapshot { device: device.into(), name: format!("{device} phone"), platform: "android".into(), written: NOW, records, locked_passwords: 0 }
}

fn find<'a>(l: &'a [Record], kind: &str, id: &str) -> Option<&'a Record> {
    l.iter().find(|r| r.kind == kind && r.id == id)
}

fn gunzip(b: &[u8]) -> String {
    let mut s = String::new();
    flate2::read::GzDecoder::new(b).read_to_string(&mut s).unwrap();
    s
}

#[test]
fn lww_newer_wins_both_ways() {
    let local = vec![rec("bookmark", "1", 100, "old"), rec("bookmark", "2", 300, "mine")];
    let remote = snap("b", vec![rec("bookmark", "1", 200, "new"), rec("bookmark", "2", 250, "theirs"), rec("note", "n", 5, "x")]);
    let m = merge(&local, &[remote], "a", NOW);
    assert_eq!(find(&m.apply_local, "bookmark", "1").unwrap().data["v"], "new");
    assert!(find(&m.apply_local, "bookmark", "2").is_none(), "local newer: nothing to apply");
    assert_eq!(find(&m.apply_local, "note", "n").unwrap().data["v"], "x");
    assert_eq!(find(&m.upload, "bookmark", "1").unwrap().data["v"], "new");
    assert_eq!(find(&m.upload, "bookmark", "2").unwrap().data["v"], "mine");
    assert_eq!(m.upload.len(), 3);
    // Sorted output.
    let keys: Vec<_> = m.upload.iter().map(|r| (r.kind.clone(), r.id.clone())).collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
}

#[test]
fn tie_goes_to_larger_device_id() {
    let local = vec![rec("setting", "k", 100, "from-m")];
    // Remote "z" > "m": remote wins.
    let m = merge(&local, &[snap("z", vec![rec("setting", "k", 100, "from-z")])], "m", NOW);
    assert_eq!(find(&m.apply_local, "setting", "k").unwrap().data["v"], "from-z");
    assert_eq!(find(&m.upload, "setting", "k").unwrap().data["v"], "from-z");
    // Remote "a" < "m": local wins.
    let m = merge(&local, &[snap("a", vec![rec("setting", "k", 100, "from-a")])], "m", NOW);
    assert!(m.apply_local.is_empty());
    assert_eq!(find(&m.upload, "setting", "k").unwrap().data["v"], "from-m");
    // Between two remotes the larger id wins too, whatever the order.
    let x = snap("x", vec![rec("setting", "k", 500, "x")]);
    let y = snap("y", vec![rec("setting", "k", 500, "y")]);
    for rs in [vec![x.clone(), y.clone()], vec![y, x]] {
        let m = merge(&[], &rs, "a", NOW);
        assert_eq!(find(&m.upload, "setting", "k").unwrap().data["v"], "y");
    }
}

#[test]
fn own_records_in_remotes_are_ignored() {
    let local = vec![rec("bookmark", "1", 100, "local")];
    let stale_own = snap("me", vec![rec("bookmark", "1", 999, "stale own file"), rec("bookmark", "gone", 50, "x")]);
    let m = merge(&local, &[stale_own], "me", NOW);
    assert!(m.apply_local.is_empty());
    assert_eq!(m.upload, local);
}

#[test]
fn newest_file_per_device_counts() {
    let mut old = snap("b", vec![rec("note", "1", 10, "old file")]);
    old.written = NOW - 1000;
    let new = snap("b", vec![rec("note", "2", 5, "new file")]);
    let m = merge(&[], &[new, old], "a", NOW);
    assert!(find(&m.upload, "note", "1").is_none());
    assert!(find(&m.upload, "note", "2").is_some());
}

#[test]
fn tombstones_win_and_expire() {
    let day = 24 * 3600 * 1000;
    let local = vec![
        rec("bookmark", "fresh", NOW - 10 * day, "alive"),
        rec("bookmark", "old", NOW - 100 * day, "alive"),
        Record::tombstone("bookmark", "mine-expired", NOW - 61 * day),
        Record::tombstone("bookmark", "mine-fresh", NOW - day),
    ];
    let remote = snap(
        "b",
        vec![
            Record::tombstone("bookmark", "fresh", NOW - day),
            Record::tombstone("bookmark", "old", NOW - 70 * day),
            Record::tombstone("bookmark", "unknown-expired", NOW - 70 * day),
            Record::tombstone("bookmark", "unknown-fresh", NOW - day),
        ],
    );
    let m = merge(&local, &[remote], "a", NOW);
    // Fresh tombstone deletes the live local record and is uploaded.
    assert!(find(&m.apply_local, "bookmark", "fresh").unwrap().deleted);
    assert!(find(&m.upload, "bookmark", "fresh").unwrap().deleted);
    // An expired tombstone still deletes an older live local copy, but is not uploaded.
    assert!(find(&m.apply_local, "bookmark", "old").unwrap().deleted);
    assert!(find(&m.upload, "bookmark", "old").is_none());
    // Tombstones for things the local store does not have: nothing to apply.
    assert!(find(&m.apply_local, "bookmark", "unknown-fresh").is_none());
    assert!(find(&m.apply_local, "bookmark", "unknown-expired").is_none());
    assert!(find(&m.upload, "bookmark", "unknown-fresh").unwrap().deleted);
    assert!(find(&m.upload, "bookmark", "unknown-expired").is_none());
    // Own tombstones: fresh one uploaded, expired one dropped.
    assert!(find(&m.upload, "bookmark", "mine-fresh").is_some());
    assert!(find(&m.upload, "bookmark", "mine-expired").is_none());
}

#[test]
fn history_capped_by_age_and_count() {
    let day = 24 * 3600 * 1000;
    let mut local: Vec<Record> = (0..HISTORY_MAX as i64 + 10).map(|i| rec("history", &format!("h{i}"), NOW - i * 1000, "u")).collect();
    local.push(rec("history", "ancient", NOW - 91 * day, "u"));
    local.push(rec("bookmark", "b", 1, "kept regardless of age"));
    let remote = snap("b", vec![rec("history", "remote-old", NOW - 95 * day, "u"), rec("history", "remote-new", NOW, "u")]);
    let m = merge(&local, &[remote], "a", NOW);
    let hist: Vec<_> = m.upload.iter().filter(|r| r.kind == "history").collect();
    assert_eq!(hist.len(), HISTORY_MAX);
    assert!(find(&m.upload, "history", "remote-new").is_some());
    assert!(find(&m.upload, "history", "h0").is_some());
    // The oldest ones beyond the cap and anything older than 90 days are left out.
    let last = format!("h{}", HISTORY_MAX + 9);
    assert!(find(&m.upload, "history", &last).is_none());
    assert!(find(&m.upload, "history", "ancient").is_none());
    assert!(find(&m.upload, "bookmark", "b").is_some());
    assert!(find(&m.apply_local, "history", "remote-old").is_none());
    assert!(find(&m.apply_local, "history", "remote-new").is_some());
}

#[test]
fn tabs_replaced_wholesale_per_device() {
    let t = |dev: &str, n: &str, u: i64, title: &str| Record::new("tab", &tab_id(dev, n), u, json!({"title": title}));
    let local = vec![
        t("me", "1", 10, "my tab"),
        t("b", "1", 10, "b tab closed on b"),
        t("b", "2", 10, "b tab old title"),
        t("c", "1", 10, "c tab, c offline"),
        t("ab", "1", 10, "device ab, not b"),
    ];
    let b = snap(
        "b",
        vec![
            t("b", "2", 20, "b tab new title"),
            t("b", "3", 20, "b new tab"),
            t("c", "9", 20, "relayed c tab: ignored"),
            t("me", "7", 20, "relayed own tab: ignored"),
        ],
    );
    let ab = snap("ab", vec![t("ab", "1", 10, "device ab, not b")]);
    let m = merge(&local, &[b, ab], "me", NOW);
    let apply: Vec<_> = m.apply_local.iter().map(|r| (r.id.as_str(), r.deleted)).collect();
    assert_eq!(apply, vec![("b:1", true), ("b:2", false), ("b:3", false)]);
    assert_eq!(find(&m.apply_local, "tab", "b:2").unwrap().data["title"], "b tab new title");
    // Upload carries only my own tabs.
    let up: Vec<_> = m.upload.iter().filter(|r| r.kind == "tab").map(|r| r.id.as_str()).collect();
    assert_eq!(up, vec!["me:1"]);
    // A device without a snapshot keeps its cached tabs (no tombstone for c:1).
    assert!(find(&m.apply_local, "tab", "c:1").is_none());
    assert!(find(&m.apply_local, "tab", "c:9").is_none());
}

#[test]
fn tabs_of_a_device_with_an_empty_snapshot_are_removed() {
    let local = vec![Record::new("tab", "b:1", 10, json!({}))];
    let m = merge(&local, &[snap("b", vec![])], "a", NOW);
    assert_eq!(m.apply_local.len(), 1);
    assert!(m.apply_local[0].deleted);
}

/// Applies a merge result to a local store the way a platform would.
fn apply(store: &mut Vec<Record>, m: &Merge) {
    for r in &m.apply_local {
        store.retain(|x| !(x.kind == r.kind && x.id == r.id));
        store.push(r.clone());
    }
}

#[test]
fn merge_is_idempotent() {
    let mut local = vec![rec("bookmark", "1", 100, "a"), Record::new("tab", "a:1", 5, json!({}))];
    let remotes = vec![
        snap("b", vec![rec("bookmark", "1", 200, "b"), rec("note", "n", 3, "b"), Record::new("tab", "b:1", 7, json!({}))]),
        snap("c", vec![Record::tombstone("note", "n", 4), rec("history", "h", NOW - 5, "c")]),
    ];
    let m1 = merge(&local, &remotes, "a", NOW);
    assert!(!m1.apply_local.is_empty());
    apply(&mut local, &m1);
    let m2 = merge(&local, &remotes, "a", NOW);
    assert!(m2.apply_local.is_empty(), "second merge must be a no-op: {:?}", m2.apply_local);
    assert_eq!(m1.upload, m2.upload);
}

#[test]
fn two_devices_converge_in_either_order() {
    let t = NOW - 1000;
    let a0 = vec![rec("bookmark", "1", t + 100, "a"), rec("bookmark", "x", t + 50, "a"), rec("setting", "s", t + 7, "a")];
    let b0 = vec![rec("bookmark", "1", t + 90, "b"), Record::tombstone("bookmark", "x", t + 60), rec("setting", "s", t + 7, "b"), rec("note", "n", t + 1, "b")];
    for a_first in [true, false] {
        let (mut a, mut b) = (a0.clone(), b0.clone());
        let mut files: HashMap<&str, Vec<u8>> = HashMap::new();
        let sync = |dev: &'static str, store: &mut Vec<Record>, files: &mut HashMap<&str, Vec<u8>>| {
            let remotes: Vec<Snapshot> = files.values().map(|f| decode(f, None).unwrap()).collect();
            let m = merge(store, &remotes, dev, NOW);
            apply(store, &m);
            files.insert(dev, encode(&snap(dev, m.upload), None).unwrap());
        };
        if a_first {
            sync("a", &mut a, &mut files);
            sync("b", &mut b, &mut files);
            sync("a", &mut a, &mut files);
        } else {
            sync("b", &mut b, &mut files);
            sync("a", &mut a, &mut files);
            sync("b", &mut b, &mut files);
        }
        let norm = |s: &[Record]| {
            let mut v: Vec<_> = s.iter().filter(|r| !r.deleted).map(|r| (r.kind.clone(), r.id.clone(), r.data.clone())).collect();
            v.sort_by(|x, y| (&x.0, &x.1).cmp(&(&y.0, &y.1)));
            v
        };
        assert_eq!(norm(&a), norm(&b), "a_first={a_first}");
        assert_eq!(find(&a, "bookmark", "1").unwrap().data["v"], "a");
        assert!(find(&a, "bookmark", "x").unwrap().deleted);
        assert_eq!(find(&a, "setting", "s").unwrap().data["v"], "b", "tie: larger device id");
        assert!(find(&a, "note", "n").is_some());
    }
}

fn with_passwords() -> Snapshot {
    snap(
        "dev1",
        vec![
            rec("bookmark", "1", 10, "https://example.com"),
            Record::new("password", "p1", 20, json!({"origin": "https://bank.test", "username": "u", "password": "hunter2-SECRET"})),
            Record::tombstone("password", "p2", 30),
        ],
    )
}

#[test]
fn roundtrip_with_passphrase() {
    let s = with_passwords();
    let bytes = encode_with(&s, Some("correct horse"), FAST).unwrap();
    let text = gunzip(&bytes);
    assert!(!text.contains("hunter2"), "password in clear");
    assert!(text.contains("\"pw\":{"));
    let d = decode(&bytes, Some("correct horse")).unwrap();
    assert_eq!(d, s);
    // A second encode uses a new salt; the same passphrase still opens it.
    let bytes2 = encode_with(&s, Some("correct horse"), FAST).unwrap();
    assert_ne!(bytes, bytes2);
    assert_eq!(decode(&bytes2, Some("correct horse")).unwrap(), s);
}

#[test]
fn roundtrip_full_iterations() {
    let s = with_passwords();
    let bytes = encode(&s, Some("pass")).unwrap();
    let doc: Value = serde_json::from_str(&gunzip(&bytes)).unwrap();
    assert_eq!(doc["pw"]["iterations"], ITERATIONS);
    assert_eq!(doc["pw"]["kdf"], "PBKDF2WithHmacSHA256");
    assert_eq!(B64.decode(doc["pw"]["salt"].as_str().unwrap()).unwrap().len(), 16);
    assert_eq!(decode(&bytes, Some("pass")).unwrap(), s);
}

#[test]
fn wrong_passphrase_is_detected() {
    let bytes = encode_with(&with_passwords(), Some("right"), FAST).unwrap();
    assert_eq!(decode(&bytes, Some("wrong")), Err(SyncError::WrongPassphrase));
}

#[test]
fn decode_without_passphrase_drops_encrypted_passwords() {
    let bytes = encode_with(&with_passwords(), Some("right"), FAST).unwrap();
    let d = decode(&bytes, None).unwrap();
    assert!(d.records.iter().all(|r| r.kind != "password"));
    assert_eq!(d.locked_passwords, 2);
    assert_eq!(d.records.len(), 1);
}

#[test]
fn no_passphrase_never_writes_passwords() {
    for p in [None, Some("")] {
        let bytes = encode(&with_passwords(), p).unwrap();
        let text = gunzip(&bytes);
        assert!(!text.contains("hunter2"));
        assert!(!text.contains("\"password\""));
        let doc: Value = serde_json::from_str(&text).unwrap();
        assert!(doc["pw"].is_null());
        assert_eq!(doc["v"], 1);
        assert_eq!(doc["device"], "dev1");
        assert_eq!(doc["records"].as_array().unwrap().len(), 1);
        let d = decode(&bytes, Some("anything")).unwrap();
        assert_eq!(d.records.len(), 1);
        assert_eq!(d.locked_passwords, 0);
    }
}

#[test]
fn tampered_ciphertext_and_bad_files() {
    let bytes = encode_with(&with_passwords(), Some("k"), FAST).unwrap();
    // Move p1's ciphertext onto p2: the record binding (AAD) refuses it.
    let mut doc: Value = serde_json::from_str(&gunzip(&bytes)).unwrap();
    let recs = doc["records"].as_array_mut().unwrap();
    let p1 = recs.iter().find(|r| r["id"] == "p1").unwrap()["data"].clone();
    recs.iter_mut().find(|r| r["id"] == "p2").unwrap()["data"] = p1;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(doc.to_string().as_bytes()).unwrap();
    assert!(matches!(decode(&gz.finish().unwrap(), Some("k")), Err(SyncError::Corrupt(_))));

    assert!(matches!(decode(b"not gzip", None), Err(SyncError::Corrupt(_))));
    let gzip = |s: &str| {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(s.as_bytes()).unwrap();
        gz.finish().unwrap()
    };
    assert_eq!(decode(&gzip(r#"{"v":2,"device":"x","records":[]}"#), None), Err(SyncError::UnsupportedVersion(2)));
    assert!(matches!(decode(&gzip(r#"{"device":"x","records":[]}"#), None), Err(SyncError::Format(_))));
    assert!(matches!(decode(&gzip(r#"{"v":1,"records":[]}"#), None), Err(SyncError::Format(_))));
    assert!(matches!(decode(&gzip(r#"{"v":1,"device":"x","records":[{"kind":"note"}]}"#), None), Err(SyncError::Format(_))));
    // A plaintext password record without a `pw` header is never trusted.
    let d = decode(&gzip(r#"{"v":1,"device":"x","records":[{"kind":"password","id":"p","updated":1,"data":{"password":"plain"}}],"pw":null}"#), Some("k")).unwrap();
    assert!(d.records.is_empty());
}

#[test]
fn json_api_for_platforms() {
    let b = encode_with(&with_passwords(), Some("right"), FAST).unwrap();
    let c = encode(&snap("dev2", vec![rec("note", "n", 1, "c"), Record::new("tab", "dev2:1", 1, json!({"url": "https://x.test"}))]), None).unwrap();
    let local = records_to_json(&[rec("bookmark", "1", 1, "local")]).to_string();
    let out: Value = serde_json::from_str(&merge_json(&local, &[b.clone(), b"junk".to_vec(), c], "me", NOW, Some("wrong"))).unwrap();
    let errs = out["errors"].as_array().unwrap();
    assert_eq!(errs.len(), 2);
    assert_eq!(errs[0]["index"], 0);
    assert_eq!(errs[0]["error"], "wrong_passphrase");
    assert_eq!(errs[1]["index"], 1);
    assert_eq!(errs[1]["error"], "corrupt");
    let up = records_from_json(&out["upload"]).unwrap();
    // dev1's bookmark (newer) still merges despite the wrong passphrase; no passwords leak in.
    assert_eq!(find(&up, "bookmark", "1").unwrap().data["v"], "https://example.com");
    assert!(up.iter().all(|r| r.kind != "password"));
    assert!(find(&up, "note", "n").is_some());
    let devices = out["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    let d1 = devices.iter().find(|d| d["device"] == "dev1").unwrap();
    assert!(d1["locked_passwords"].as_u64().unwrap() >= 1);
    let d2 = devices.iter().find(|d| d["device"] == "dev2").unwrap();
    assert_eq!(d2["tabs"], 1);

    let bad: Value = serde_json::from_str(&merge_json("{", &[], "me", NOW, None)).unwrap();
    assert_eq!(bad["error"], "format");

    // encode_json / decode_json roundtrip.
    let s = with_passwords();
    let bytes = encode_json(&s.to_json().to_string(), Some("right")).unwrap();
    let back: Value = serde_json::from_str(&decode_json(&bytes, Some("right"))).unwrap();
    assert_eq!(Snapshot::from_json(&back).unwrap(), s);
    let wrong: Value = serde_json::from_str(&decode_json(&bytes, Some("nope"))).unwrap();
    assert_eq!(wrong["error"], "wrong_passphrase");
}
