//! Cross-device sync engine: snapshot file format and merge. Transport-agnostic and pure Rust
//! (Android uses it through JNI, the desktop app with `drive.rs`).
//!
//! Every device writes one snapshot file with its full merged view (`ferrow-<device>.sync`):
//! `{"v":1,"device","name","platform","written","records":[...],"pw":{...}|null}` as JSON, gzip.
//! Password records are AES-256-GCM encrypted with a key from the user's sync passphrase
//! (PBKDF2-HMAC-SHA256, 210 000 iterations, random salt per file, a check value detects a wrong
//! passphrase). Without a passphrase password records are not written at all.
//!
//! Merge: last writer wins per (kind, id) by `updated`, tie = larger device id; tombstones live
//! [`TOMBSTONE_TTL_MS`]; history is capped to [`HISTORY_MAX_AGE_MS`] / [`HISTORY_MAX`]; "tab"
//! records belong to one device (id `<device>:<tab>`) and are replaced wholesale per device.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{Read, Write};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Map, Value, json};

/// Snapshot format version written by this build.
pub const VERSION: i64 = 1;
/// PBKDF2-HMAC-SHA256 iterations for the passphrase key (same as the Android backup file).
pub const ITERATIONS: u32 = 210_000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Tombstones older than this are dropped (60 days).
pub const TOMBSTONE_TTL_MS: i64 = 60 * DAY_MS;
/// History entries older than this are neither applied nor uploaded (90 days).
pub const HISTORY_MAX_AGE_MS: i64 = 90 * DAY_MS;
/// At most this many (newest) history entries are synced.
pub const HISTORY_MAX: usize = 50_000;
/// Kind whose `data` is encrypted.
pub const KIND_PASSWORD: &str = "password";
/// Kind of open tabs; ids are `<device>:<tab id>` ([`tab_id`]).
pub const KIND_TAB: &str = "tab";
/// Kind of history entries (capped).
pub const KIND_HISTORY: &str = "history";
/// Largest snapshot accepted after gunzip (zip-bomb guard).
const MAX_PLAIN: u64 = 256 * 1024 * 1024;
/// Plaintext encrypted into `pw.check`; decrypting it proves the passphrase.
const CHECK_PLAIN: &[u8] = b"ferrow-sync-check-v1";
const KDF: &str = "PBKDF2WithHmacSHA256";

/// Errors from [`encode`] and [`decode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    /// Not gzip, not JSON, too large, or a password record failed to decrypt after the check passed.
    Corrupt(String),
    /// Valid JSON but a required field is missing or has the wrong type.
    Format(String),
    /// Written by a newer Ferrow (`v` greater than [`VERSION`]).
    UnsupportedVersion(i64),
    /// The passphrase does not open this file's password records.
    WrongPassphrase,
    /// Random numbers or the cipher failed.
    Crypto(String),
}

impl SyncError {
    /// Stable short code for the platform UI ("corrupt", "format", "version", "wrong_passphrase", "crypto").
    pub fn code(&self) -> &'static str {
        match self {
            SyncError::Corrupt(_) => "corrupt",
            SyncError::Format(_) => "format",
            SyncError::UnsupportedVersion(_) => "version",
            SyncError::WrongPassphrase => "wrong_passphrase",
            SyncError::Crypto(_) => "crypto",
        }
    }
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyncError::Corrupt(m) => write!(f, "corrupt sync file: {m}"),
            SyncError::Format(m) => write!(f, "bad sync data: {m}"),
            SyncError::UnsupportedVersion(v) => write!(f, "sync file version {v} needs a newer Ferrow"),
            SyncError::WrongPassphrase => write!(f, "wrong sync passphrase"),
            SyncError::Crypto(m) => write!(f, "crypto error: {m}"),
        }
    }
}

impl std::error::Error for SyncError {}

/// One synced item. `id` is unique within `kind`; `updated` is ms since the epoch.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub kind: String,
    pub id: String,
    pub updated: i64,
    pub deleted: bool,
    pub data: Value,
}

impl Record {
    pub fn new(kind: &str, id: &str, updated: i64, data: Value) -> Record {
        Record { kind: kind.into(), id: id.into(), updated, deleted: false, data }
    }

    /// A deletion marker.
    pub fn tombstone(kind: &str, id: &str, updated: i64) -> Record {
        Record { kind: kind.into(), id: id.into(), updated, deleted: true, data: Value::Null }
    }

    pub fn to_json(&self) -> Value {
        json!({"kind": self.kind, "id": self.id, "updated": self.updated, "deleted": self.deleted, "data": self.data})
    }

    pub fn from_json(v: &Value) -> Result<Record, SyncError> {
        let o = v.as_object().ok_or_else(|| SyncError::Format("record is not an object".into()))?;
        let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| SyncError::Format(format!("record.{k} missing")));
        let kind = s("kind")?;
        let id = s("id")?;
        if kind.is_empty() || id.is_empty() {
            return Err(SyncError::Format("record kind/id empty".into()));
        }
        let updated = o.get("updated").and_then(Value::as_i64).ok_or_else(|| SyncError::Format("record.updated missing".into()))?;
        let deleted = o.get("deleted").and_then(Value::as_bool).unwrap_or(false);
        let data = o.get("data").cloned().unwrap_or(Value::Null);
        Ok(Record { kind, id, updated, deleted, data })
    }

    fn same(&self, o: &Record) -> bool {
        self.updated == o.updated && self.deleted == o.deleted && self.data == o.data
    }
}

/// Parses a JSON array of records.
pub fn records_from_json(v: &Value) -> Result<Vec<Record>, SyncError> {
    v.as_array().ok_or_else(|| SyncError::Format("records is not an array".into()))?.iter().map(Record::from_json).collect()
}

pub fn records_to_json(r: &[Record]) -> Value {
    Value::Array(r.iter().map(Record::to_json).collect())
}

/// Tab record id for `device`'s tab `tab`.
pub fn tab_id(device: &str, tab: &str) -> String {
    format!("{device}:{tab}")
}

/// One device's sync file, decoded (password records in plaintext).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub device: String,
    pub name: String,
    /// "android", "windows" or "macos".
    pub platform: String,
    /// When the file was written (ms).
    pub written: i64,
    pub records: Vec<Record>,
    /// Encrypted password records left out by [`decode`] because no passphrase was given.
    pub locked_passwords: usize,
}

impl Snapshot {
    /// Plain JSON (no `v`, no `pw`, passwords in clear): the platform-facing form used by JNI.
    pub fn to_json(&self) -> Value {
        json!({"device": self.device, "name": self.name, "platform": self.platform, "written": self.written,
               "records": records_to_json(&self.records), "locked_passwords": self.locked_passwords})
    }

    /// Reads the plain form of [`Snapshot::to_json`]. `name`/`platform`/`written` default to empty/0.
    pub fn from_json(v: &Value) -> Result<Snapshot, SyncError> {
        let o = v.as_object().ok_or_else(|| SyncError::Format("snapshot is not an object".into()))?;
        let device = o.get("device").and_then(Value::as_str).unwrap_or_default().to_owned();
        if device.is_empty() {
            return Err(SyncError::Format("snapshot.device missing".into()));
        }
        let text = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(Snapshot {
            device,
            name: text("name"),
            platform: text("platform"),
            written: o.get("written").and_then(Value::as_i64).unwrap_or(0),
            records: records_from_json(o.get("records").unwrap_or(&Value::Array(vec![])))?,
            locked_passwords: 0,
        })
    }
}

fn some_pass(p: Option<&str>) -> Option<&str> {
    p.filter(|s| !s.is_empty())
}

fn random(buf: &mut [u8]) -> Result<(), SyncError> {
    getrandom::getrandom(buf).map_err(|e| SyncError::Crypto(e.to_string()))
}

fn derive(passphrase: &str, salt: &[u8], iterations: u32) -> Result<Aes256Gcm, SyncError> {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(passphrase.as_bytes(), salt, iterations, &mut key);
    let c = Aes256Gcm::new_from_slice(&key).map_err(|e| SyncError::Crypto(e.to_string()));
    key.fill(0);
    c
}

/// `(iv, ciphertext+tag)` with a fresh random 12-byte nonce.
fn seal(c: &Aes256Gcm, plain: &[u8], aad: &[u8]) -> Result<(Vec<u8>, Vec<u8>), SyncError> {
    let mut iv = [0u8; 12];
    random(&mut iv)?;
    let ct = c.encrypt(Nonce::from_slice(&iv), Payload { msg: plain, aad }).map_err(|e| SyncError::Crypto(e.to_string()))?;
    Ok((iv.to_vec(), ct))
}

fn open(c: &Aes256Gcm, iv: &[u8], ct: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    if iv.len() != 12 {
        return None;
    }
    c.decrypt(Nonce::from_slice(iv), Payload { msg: ct, aad }).ok()
}

fn b64(v: &Value, k: &str) -> Option<Vec<u8>> {
    v.get(k).and_then(Value::as_str).and_then(|s| B64.decode(s).ok())
}

/// Associated data binding a password ciphertext to its record (no swapping between records).
fn aad(r: &Record) -> Vec<u8> {
    format!("{}\n{}\n{}\n{}", r.kind, r.id, r.updated, r.deleted).into_bytes()
}

/// Snapshot to file bytes. Password records are encrypted with `passphrase`; with `None` (or
/// "") they are left out. Each call uses a new salt and new nonces.
pub fn encode(snap: &Snapshot, passphrase: Option<&str>) -> Result<Vec<u8>, SyncError> {
    encode_with(snap, passphrase, ITERATIONS)
}

pub(crate) fn encode_with(snap: &Snapshot, passphrase: Option<&str>, iterations: u32) -> Result<Vec<u8>, SyncError> {
    if snap.device.is_empty() {
        return Err(SyncError::Format("snapshot.device missing".into()));
    }
    let pass = some_pass(passphrase);
    let has_pw = snap.records.iter().any(|r| r.kind == KIND_PASSWORD);
    let mut records = Vec::with_capacity(snap.records.len());
    let mut pw = Value::Null;
    let cipher = match pass {
        Some(p) if has_pw => {
            let mut salt = [0u8; 16];
            random(&mut salt)?;
            let c = derive(p, &salt, iterations)?;
            let (iv, ct) = seal(&c, CHECK_PLAIN, b"check")?;
            let mut check = iv;
            check.extend_from_slice(&ct);
            pw = json!({"cipher": "AES-256-GCM", "kdf": KDF, "iterations": iterations, "salt": B64.encode(salt), "check": B64.encode(check)});
            Some(c)
        }
        _ => None,
    };
    for r in &snap.records {
        if r.kind != KIND_PASSWORD {
            records.push(r.to_json());
            continue;
        }
        let Some(c) = &cipher else { continue };
        let plain = serde_json::to_vec(&r.data).map_err(|e| SyncError::Format(e.to_string()))?;
        let (iv, ct) = seal(c, &plain, &aad(r))?;
        let mut j = r.to_json();
        j["data"] = json!({"iv": B64.encode(iv), "data": B64.encode(ct)});
        records.push(j);
    }
    let doc = json!({"v": VERSION, "device": snap.device, "name": snap.name, "platform": snap.platform,
                     "written": snap.written, "records": records, "pw": pw});
    let text = serde_json::to_vec(&doc).map_err(|e| SyncError::Format(e.to_string()))?;
    let mut gz = flate2::write::GzEncoder::new(Vec::with_capacity(text.len() / 4), flate2::Compression::default());
    gz.write_all(&text).and_then(|_| gz.finish()).map_err(|e| SyncError::Corrupt(e.to_string()))
}

/// File bytes to snapshot. With a passphrase, password records are decrypted (a wrong one =
/// [`SyncError::WrongPassphrase`]); without one they are dropped and counted in `locked_passwords`.
pub fn decode(bytes: &[u8], passphrase: Option<&str>) -> Result<Snapshot, SyncError> {
    let mut plain = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .take(MAX_PLAIN + 1)
        .read_to_end(&mut plain)
        .map_err(|e| SyncError::Corrupt(format!("gzip: {e}")))?;
    if plain.len() as u64 > MAX_PLAIN {
        return Err(SyncError::Corrupt("too large".into()));
    }
    let doc: Value = serde_json::from_slice(&plain).map_err(|e| SyncError::Corrupt(format!("json: {e}")))?;
    drop(plain);
    let v = doc.get("v").and_then(Value::as_i64).ok_or_else(|| SyncError::Format("v missing".into()))?;
    if v > VERSION {
        return Err(SyncError::UnsupportedVersion(v));
    }
    if v < 1 {
        return Err(SyncError::Format(format!("bad version {v}")));
    }
    let mut snap = Snapshot::from_json(&doc)?;
    let pw = doc.get("pw").filter(|p| p.is_object());
    let cipher = match (pw, some_pass(passphrase)) {
        (Some(pw), Some(p)) => {
            let salt = b64(pw, "salt").ok_or_else(|| SyncError::Format("pw.salt".into()))?;
            let iterations = pw.get("iterations").and_then(Value::as_u64).ok_or_else(|| SyncError::Format("pw.iterations".into()))?;
            if !(1..=10_000_000).contains(&iterations) {
                return Err(SyncError::Format("pw.iterations out of range".into()));
            }
            let check = b64(pw, "check").ok_or_else(|| SyncError::Format("pw.check".into()))?;
            if check.len() < 12 {
                return Err(SyncError::Format("pw.check".into()));
            }
            let c = derive(p, &salt, iterations as u32)?;
            if open(&c, &check[..12], &check[12..], b"check").as_deref() != Some(CHECK_PLAIN) {
                return Err(SyncError::WrongPassphrase);
            }
            Some(c)
        }
        _ => None,
    };
    let mut out = Vec::with_capacity(snap.records.len());
    for mut r in std::mem::take(&mut snap.records) {
        if r.kind != KIND_PASSWORD {
            out.push(r);
            continue;
        }
        // No `pw` header: a password record can only be a writer bug (plaintext); never trust it.
        let Some(c) = &cipher else {
            if pw.is_some() {
                snap.locked_passwords += 1;
            }
            continue;
        };
        let (Some(iv), Some(ct)) = (b64(&r.data, "iv"), b64(&r.data, "data")) else {
            return Err(SyncError::Corrupt(format!("password record {} not encrypted", r.id)));
        };
        let plain = open(c, &iv, &ct, &aad(&r)).ok_or_else(|| SyncError::Corrupt(format!("password record {} does not decrypt", r.id)))?;
        r.data = serde_json::from_slice(&plain).map_err(|e| SyncError::Corrupt(e.to_string()))?;
        out.push(r);
    }
    snap.records = out;
    Ok(snap)
}

/// Result of [`merge`]. Both lists are sorted by (kind, id).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Merge {
    /// Changes the local store must make: upsert each record, or delete it when `deleted`.
    /// Includes other devices' tabs; a tab of device D that D no longer has comes as `deleted`.
    pub apply_local: Vec<Record>,
    /// The full record set for this device's own snapshot file (pruned; only this device's tabs).
    pub upload: Vec<Record>,
}

/// Owner device of a tab id among `devices` (longest `<device>:` prefix).
fn tab_owner<'a>(id: &str, devices: &[&'a str]) -> Option<&'a str> {
    devices
        .iter()
        .filter(|d| id.len() > d.len() + 1 && id.starts_with(**d) && id.as_bytes()[d.len()] == b':')
        .max_by_key(|d| d.len())
        .copied()
}

/// Merges this device's records (`local`, device id `me`) with the other devices' snapshots.
/// `remotes` may include `me`'s own file: it is ignored in favour of `local`. With two files of
/// one device the newer (`written`) counts. `now` = current time in ms.
///
/// Rules: last writer wins per (kind, id) by `updated`, tie = larger device id (local records
/// count as `me`, remote ones as the snapshot's device). Tombstones older than 60 days and history
/// older than 90 days (or beyond the newest 50 000) are neither applied nor uploaded, except that an
/// expired tombstone still deletes an older live local record (so it does not come back). Tabs:
/// device D's tabs come only from D's own snapshot and replace the local copy of D's tabs; devices
/// without a snapshot in `remotes` keep their local tabs.
pub fn merge(local: &[Record], remotes: &[Snapshot], me: &str, now: i64) -> Merge {
    // Newest snapshot per foreign device.
    let mut snaps: HashMap<&str, &Snapshot> = HashMap::new();
    for s in remotes {
        if s.device.is_empty() || s.device == me {
            continue;
        }
        match snaps.get(s.device.as_str()) {
            Some(o) if o.written >= s.written => {}
            _ => {
                snaps.insert(&s.device, s);
            }
        }
    }
    let mut devices: Vec<&str> = snaps.keys().copied().collect();
    devices.sort_unstable();

    // Last writer wins for everything but tabs.
    let mut win: HashMap<(&str, &str), (&Record, &str)> = HashMap::new();
    fn put<'a>(win: &mut HashMap<(&'a str, &'a str), (&'a Record, &'a str)>, r: &'a Record, dev: &'a str) {
        let key = (r.kind.as_str(), r.id.as_str());
        match win.get(&key) {
            Some((o, od)) if (o.updated, *od) >= (r.updated, dev) => {}
            _ => {
                win.insert(key, (r, dev));
            }
        }
    }
    let mut local_map: HashMap<(&str, &str), &Record> = HashMap::new();
    for r in local.iter().filter(|r| r.kind != KIND_TAB) {
        put(&mut win, r, me);
        let key = (r.kind.as_str(), r.id.as_str());
        match local_map.get(&key) {
            Some(o) if o.updated >= r.updated => {}
            _ => {
                local_map.insert(key, r);
            }
        }
    }
    for d in &devices {
        let s = snaps[d];
        for r in s.records.iter().filter(|r| r.kind != KIND_TAB) {
            put(&mut win, r, &s.device);
        }
    }

    // Pruning: expired tombstones, old history, history cap.
    let fresh_tomb = |r: &Record| now.saturating_sub(r.updated) <= TOMBSTONE_TTL_MS;
    let mut history: Vec<&Record> = win
        .values()
        .map(|(r, _)| *r)
        .filter(|r| r.kind == KIND_HISTORY && !r.deleted && now.saturating_sub(r.updated) <= HISTORY_MAX_AGE_MS)
        .collect();
    history.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    let keep_history: HashSet<&str> = history.iter().take(HISTORY_MAX).map(|r| r.id.as_str()).collect();
    let keep = |r: &Record| {
        if r.deleted {
            fresh_tomb(r)
        } else if r.kind == KIND_HISTORY {
            keep_history.contains(r.id.as_str())
        } else {
            true
        }
    };

    let mut apply = Vec::new();
    let mut upload = Vec::new();
    for (key, (r, dev)) in &win {
        let r = *r;
        if keep(r) {
            upload.push(r.clone());
        }
        if *dev == me {
            continue;
        }
        let local = local_map.get(key);
        if local.is_some_and(|l| l.same(r)) {
            continue;
        }
        if r.deleted {
            // Delete only what the local store still has alive (an expired tombstone included).
            if local.is_some_and(|l| !l.deleted) {
                apply.push(r.clone());
            }
        } else if keep(r) {
            apply.push(r.clone());
        }
    }

    // Tabs: mine go up; each foreign device with a snapshot replaces its tabs locally.
    let mut known: Vec<&str> = devices.clone();
    known.push(me);
    let mut local_tabs: HashMap<&str, HashMap<&str, &Record>> = HashMap::new();
    for r in local.iter().filter(|r| r.kind == KIND_TAB && !r.deleted) {
        match tab_owner(&r.id, &known) {
            Some(d) if d == me => upload.push(r.clone()),
            Some(d) => {
                local_tabs.entry(d).or_default().insert(&r.id, r);
            }
            None => {}
        }
    }
    for d in &devices {
        let s = snaps[d];
        let mut theirs: HashMap<&str, &Record> = HashMap::new();
        for r in s.records.iter().filter(|r| r.kind == KIND_TAB && !r.deleted) {
            if tab_owner(&r.id, &known) == Some(*d) {
                theirs.insert(&r.id, r);
            }
        }
        let mine = local_tabs.remove(d).unwrap_or_default();
        for (id, r) in &theirs {
            if !mine.get(id).is_some_and(|l| l.same(r)) {
                apply.push((*r).clone());
            }
        }
        for (id, l) in &mine {
            if !theirs.contains_key(id) {
                apply.push(Record::tombstone(KIND_TAB, id, s.written.max(l.updated)));
            }
        }
    }

    let order = |a: &Record, b: &Record| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id));
    apply.sort_unstable_by(order);
    upload.sort_unstable_by(order);
    Merge { apply_local: apply, upload }
}

/// Platform-facing merge (JNI): `local_json` = record array, `remotes` = raw sync files.
/// Returns `{"apply_local":[...],"upload":[...],"devices":[{device,name,platform,written,
/// locked_passwords,tabs}],"errors":[{index,error,message}]}` or `{"error","message"}` when
/// `local_json` is invalid. A remote that fails to decode is skipped and listed in `errors`; with a
/// wrong passphrase its other records still merge (error "wrong_passphrase").
pub fn merge_json(local_json: &str, remotes: &[Vec<u8>], me: &str, now: i64, passphrase: Option<&str>) -> String {
    let parsed = serde_json::from_str::<Value>(local_json).map_err(|e| SyncError::Format(e.to_string())).and_then(|v| Ok((records_from_json(&v)?, weak_ids(&v))));
    let (mut local, weak) = match parsed {
        Ok(l) => l,
        Err(e) => return error_json(&e),
    };
    if me.is_empty() {
        return error_json(&SyncError::Format("device id empty".into()));
    }
    let mut snaps = Vec::new();
    let mut errors = Vec::new();
    for (i, bytes) in remotes.iter().enumerate() {
        match decode(bytes, passphrase) {
            Ok(s) => snaps.push(s),
            Err(SyncError::WrongPassphrase) => {
                errors.push(json!({"index": i, "error": SyncError::WrongPassphrase.code(), "message": SyncError::WrongPassphrase.to_string()}));
                if let Ok(mut s) = decode(bytes, None) {
                    s.locked_passwords = s.locked_passwords.max(1);
                    snaps.push(s);
                }
            }
            Err(e) => errors.push(json!({"index": i, "error": e.code(), "message": e.to_string()})),
        }
    }
    crate::items::drop_weak(&mut local, &weak, &snaps);
    let m = merge(&local, &snaps, me, now);
    let devices: Vec<Value> = snaps
        .iter()
        .filter(|s| s.device != me)
        .map(|s| {
            let tabs = s.records.iter().filter(|r| r.kind == KIND_TAB && !r.deleted).count();
            json!({"device": s.device, "name": s.name, "platform": s.platform, "written": s.written,
                   "locked_passwords": s.locked_passwords, "tabs": tabs})
        })
        .collect();
    let mut o = Map::new();
    o.insert("apply_local".into(), records_to_json(&m.apply_local));
    o.insert("upload".into(), records_to_json(&m.upload));
    o.insert("devices".into(), Value::Array(devices));
    o.insert("errors".into(), Value::Array(errors));
    Value::Object(o).to_string()
}

/// Local records marked `"weak":true` (see [`crate::items::drop_weak`]).
fn weak_ids(local: &Value) -> crate::items::Weak {
    let s = |r: &Value, k: &str| r[k].as_str().unwrap_or("").to_owned();
    local.as_array().into_iter().flatten().filter(|r| r["weak"] == true).map(|r| (s(r, "kind"), s(r, "id"))).collect()
}

/// Platform-facing encode: `snapshot_json` = [`Snapshot::to_json`] form.
pub fn encode_json(snapshot_json: &str, passphrase: Option<&str>) -> Result<Vec<u8>, SyncError> {
    let v: Value = serde_json::from_str(snapshot_json).map_err(|e| SyncError::Format(e.to_string()))?;
    encode(&Snapshot::from_json(&v)?, passphrase)
}

/// Platform-facing decode: [`Snapshot::to_json`] text, or `{"error","message"}`.
pub fn decode_json(bytes: &[u8], passphrase: Option<&str>) -> String {
    match decode(bytes, passphrase) {
        Ok(s) => s.to_json().to_string(),
        Err(e) => error_json(&e),
    }
}

fn error_json(e: &SyncError) -> String {
    json!({"error": e.code(), "message": e.to_string()}).to_string()
}

pub mod sealed;

#[cfg(test)]
mod tests;
