//! Password sync: the logins of the password store as `password` records, end-to-end encrypted
//! with the user's sync passphrase before they leave this computer.
//!
//! - The passphrase is sealed with the store's key in the store itself (`Vault::sync_pass`); Ferrow
//!   cannot recover it. Same passphrase on every device, else the passwords stay apart.
//! - Record id = first 32 hex digits of HMAC-SHA256(K, "login\n<origin>\n<username>") with
//!   K = PBKDF2-HMAC-SHA256(passphrase, "ferrow-sync-ids-v1", 210 000): the same as Android's
//!   `SyncIds`, and nothing about the site can be guessed from the file.
//! - Passwords never go into `shadow.json`, `pending.json` or [`super::Outcome::apply`]. What was
//!   synced last is in `pw_shadow.json`: ids, times and keyed fingerprints.
//! - A deletion is only ever derived from a shadow of this very store and passphrase (`tag`), and
//!   any error means "passwords sit this one out", never "they are gone".

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use ferrow_core::sync::sealed::{self, Form};
use ferrow_core::sync::{KIND_PASSWORD, Record};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;

use super::{Kinds, dir, i, read_json, s, write_json};
use crate::vault::{self, Key, KeyError, Secret, Vault};

/// Shortest passphrase (same as Android).
pub const MIN: usize = 8;
const SALT: &[u8] = b"ferrow-sync-ids-v1";
const ITERATIONS: u32 = 210_000;

/// The opened store, kept between syncs: the system's key prompt (macOS) shows once per run.
static OPEN: Mutex<Option<Store>> = Mutex::new(None);
/// Changes when the store's file was replaced; an older [`Store`] points to the old file.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The user refused the key: no new prompt until they ask for a sync themselves.
static REFUSED: AtomicBool = AtomicBool::new(false);

/// The password store was replaced by an empty one.
pub fn replaced() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// The user asked for a sync: the key may be asked for again.
pub fn ask_again() {
    REFUSED.store(false, Ordering::Relaxed);
}

/// What a sync did with passwords.
#[derive(Clone, Debug, Default)]
pub struct PwOut {
    /// Passwords were part of the sync.
    pub on: bool,
    /// Logins changed on this computer.
    pub applied: usize,
    /// No passphrase in the store any more (it was replaced).
    pub lost: bool,
    /// Why passwords did not sync, in plain words.
    pub error: String,
    /// Devices whose passwords use another passphrase.
    pub wrong: Vec<String>,
    /// Cards and addresses that another passphrase protects.
    pub forms_locked: usize,
    /// Devices with synced passwords or cards while this one has no passphrase.
    pub locked: Vec<String>,
}

impl PwOut {
    /// The line for Settings > Sync.
    pub fn note(&self) -> String {
        if !self.error.is_empty() {
            format!("Passwords were not synced. {}", self.error)
        } else if !self.wrong.is_empty() {
            format!("Passwords from {} use a different sync passphrase. Enter the same one on every device.", self.wrong.join(", "))
        } else if self.forms_locked > 0 {
            "Some cards or addresses use a different sync passphrase. Enter the same one on every device.".into()
        } else if !self.locked.is_empty() {
            format!("Passwords or cards from {} are waiting. Enter the sync passphrase you use there.", self.locked.join(", "))
        } else {
            String::new()
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Row {
    id: String,
    updated: i64,
    deleted: bool,
    fp: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Shadow {
    tag: String,
    rows: Vec<Row>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// PBKDF2 of the passphrase: the key of ids and fingerprints.
pub fn id_key(pass: &str) -> Key {
    let mut k = Key::default();
    pbkdf2::pbkdf2_hmac::<Sha256>(pass.as_bytes(), SALT, ITERATIONS, k.as_mut_slice());
    k
}

fn mac(k: &Key, text: &str) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(k.as_slice()).expect("any key length");
    m.update(text.as_bytes());
    hex(&m.finalize().into_bytes()[..16])
}

pub fn login_id(k: &Key, origin: &str, username: &str) -> String {
    mac(k, &format!("login\n{origin}\n{username}"))
}

fn fingerprint(k: &Key, r: &vault::Row, password: &str) -> String {
    let text = zeroize::Zeroizing::new(format!("fp\n{}\n{}\n{password}\n{}\n{}", r.origin, r.username, r.created, r.changed));
    mac(k, &text)
}

pub struct Store {
    data: PathBuf,
    generation: u64,
    vault: Vault,
    /// The sealed passphrase as read (a new one = open again).
    blob: String,
    pass: Secret,
    key: Key,
    tag: String,
    /// Fingerprints when the records were built, by id ("" = the password could not be read).
    seen: HashMap<String, String>,
    /// Cards and addresses when the records were built.
    forms: Vec<Form>,
}

impl Store {
    /// The store with its passphrase; `None` = no passphrase is set.
    pub fn open(data: &Path) -> Result<Option<Store>, String> {
        let generation = GENERATION.load(Ordering::Relaxed);
        let kept = OPEN.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|s| s.data == data && s.generation == generation);
        if let Some(s) = kept {
            if s.vault.sync_pass_blob().as_ref() == Some(&s.blob) {
                return Ok(Some(s));
            }
        }
        if !data.join("passwords.db").is_file() {
            return Ok(None);
        }
        let mut v = Vault::open(data, crate::secure::keys(data))?;
        let Some(blob) = v.sync_pass_blob() else { return Ok(None) };
        if REFUSED.load(Ordering::Relaxed) {
            return Err(KeyError::Denied.text());
        }
        let pass = v.sync_pass().map_err(|e| {
            REFUSED.store(e == KeyError::Denied, Ordering::Relaxed);
            e.text()
        })?;
        let key = id_key(&pass);
        let tag = mac(&key, &format!("store\n{}", v.key_id()));
        Ok(Some(Store { data: data.to_path_buf(), generation, vault: v, blob, pass, key, tag, seen: HashMap::new(), forms: Vec::new() }))
    }

    /// Keeps the opened store for the next sync.
    pub fn keep(mut self) {
        self.seen.clear();
        self.forms.clear();
        *OPEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(self);
    }

    pub fn pass(&self) -> &str {
        &self.pass
    }

    fn shadow_file(&self) -> PathBuf {
        dir(&self.data).join("pw_shadow.json")
    }

    /// Everything of this store that goes into the merge. `shadow` = the records of the last sync.
    pub fn records(&mut self, kinds: Kinds, shadow: &[Record], now: i64) -> Result<Vec<Record>, String> {
        let mut out = if kinds.passwords { self.logins(now)? } else { Vec::new() };
        if kinds.forms {
            self.forms = self.vault.forms()?;
            let have: HashSet<String> = self.vault.forms_have().into_iter().collect();
            out.extend(sealed::prepare(Some(&self.pass), &self.forms, shadow, &have, self.vault.forms_reseal(), now).map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    /// Writes merged cards and addresses into the store: (how many changed, how many stay locked).
    /// One the user changed while the sync ran stays as it is; the next sync sends it.
    pub fn apply_forms(&mut self, apply: &[Record], upload: &[Record]) -> Result<(usize, usize), String> {
        let merged: Vec<Record> = upload.iter().chain(apply.iter().filter(|r| r.deleted)).filter(|r| sealed::is_sealed(&r.kind)).cloned().collect();
        let s = sealed::settle(Some(&self.pass), &self.forms, &merged);
        let now = self.vault.forms()?;
        let same = |id: &str| now.iter().find(|f| f.id == id) == self.forms.iter().find(|f| f.id == id);
        let mut n = 0;
        for f in s.put.iter().filter(|f| same(&f.id)) {
            self.vault.form_put(f)?;
            n += 1;
        }
        for (_, id) in s.delete.iter().filter(|(_, id)| same(id)) {
            self.vault.form_delete(id)?;
            n += 1;
        }
        self.vault.set_forms_have(&s.have)?;
        self.vault.forms_resealed()?;
        Ok((n, s.locked))
    }

    /// The logins as records: unchanged ones keep their version, changed ones get a later one, and
    /// logins that were synced before and are gone become deletions.
    fn logins(&mut self, now: i64) -> Result<Vec<Record>, String> {
        let old: HashMap<String, Row> = read_json::<Shadow>(&self.shadow_file())
            .filter(|s| s.tag == self.tag)
            .map(|s| s.rows.into_iter().map(|r| (r.id.clone(), r)).collect())
            .unwrap_or_default();
        let mut out = Vec::new();
        self.seen.clear();
        for r in self.vault.rows()? {
            let id = login_id(&self.key, &r.origin, &r.username);
            // One damaged row: another device's copy repairs it, it is not a deletion.
            let Ok(p) = self.vault.password(r.id) else {
                self.seen.insert(id, String::new());
                continue;
            };
            let fp = fingerprint(&self.key, &r, &p);
            let updated = match old.get(&id) {
                Some(o) if !o.deleted && o.fp == fp => o.updated,
                Some(o) => r.changed.max(o.updated + 1),
                None => r.changed.max(1),
            };
            let data = json!({"origin": r.origin, "username": r.username, "password": p.as_str(), "created": r.created, "changed": r.changed});
            out.push(Record::new(KIND_PASSWORD, &id, updated, data));
            self.seen.insert(id, fp);
        }
        for o in old.values().filter(|o| !self.seen.contains_key(&o.id)) {
            out.push(Record::tombstone(KIND_PASSWORD, &o.id, if o.deleted { o.updated } else { now.max(o.updated + 1) }));
        }
        Ok(out)
    }

    /// Writes the merge results into the store and remembers `upload` as synced. A login the user
    /// changed while the sync ran stays as it is; the next sync sends it.
    pub fn apply(&mut self, apply: &[Record], upload: &[Record]) -> Result<usize, String> {
        let mut here: HashMap<String, (vault::Row, String)> = HashMap::new();
        for r in self.vault.rows()? {
            let fp = self.vault.password(r.id).map(|p| fingerprint(&self.key, &r, &p)).unwrap_or_default();
            here.insert(login_id(&self.key, &r.origin, &r.username), (r, fp));
        }
        let mut n = 0;
        let mut skipped: HashSet<&str> = HashSet::new();
        for r in apply {
            let row = here.get(&r.id);
            if row.map(|h| &h.1) != self.seen.get(&r.id) {
                continue;
            }
            if r.deleted {
                if let Some((row, _)) = row {
                    self.vault.delete(row.id)?;
                    n += 1;
                }
                continue;
            }
            let (origin, user, pass) = (s(&r.data, "origin"), s(&r.data, "username"), s(&r.data, "password"));
            // Never a login this build would not have saved itself.
            if pass.is_empty() || vault::origin(origin).as_deref() != Some(origin) || login_id(&self.key, origin, user) != r.id {
                skipped.insert(&r.id);
                continue;
            }
            self.vault.put(origin, user, pass, i(&r.data, "created"), i(&r.data, "changed"))?;
            n += 1;
        }
        let rows = upload
            .iter()
            .filter(|r| !skipped.contains(r.id.as_str()))
            .map(|r| {
                let v = vault::Row {
                    id: 0,
                    origin: s(&r.data, "origin").into(),
                    username: s(&r.data, "username").into(),
                    created: i(&r.data, "created"),
                    used: 0,
                    changed: i(&r.data, "changed"),
                };
                let fp = if r.deleted { String::new() } else { fingerprint(&self.key, &v, s(&r.data, "password")) };
                Row { id: r.id.clone(), updated: r.updated, deleted: r.deleted, fp }
            })
            .collect();
        write_json(&self.shadow_file(), &Shadow { tag: self.tag.clone(), rows }, true).map_err(|e| format!("The sync state could not be saved: {e}"))?;
        Ok(n)
    }
}

/// Checks a new passphrase; what to tell the user when it does not do.
pub fn check(pass: &str) -> Result<(), String> {
    if pass.chars().count() < MIN {
        return Err(format!("Use at least {MIN} characters."));
    }
    Ok(())
}
