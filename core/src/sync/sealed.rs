//! Payment cards and addresses in the sync: records whose `data` is encrypted one by one with the
//! user's sync passphrase: `{"v":1,"salt","iv","ct"}` (base64; AES-256-GCM, key =
//! PBKDF2-HMAC-SHA256(passphrase, salt, [`ITERATIONS`]), bound to kind, id and `updated`).
//!
//! Unlike `password` records they do not depend on the file they travel in: a device without the
//! passphrase, or one that does not know these kinds yet, passes them on byte for byte.
//!
//! The platform keeps the forms in its own encrypted store and a list of the ids it had after the
//! last sync (`have`): only a form that was here and is gone counts as deleted.

use std::collections::{BTreeMap, HashMap, HashSet};

use aes_gcm::Aes256Gcm;
use base64::Engine;
use serde_json::{Value, json};

use super::{B64, ITERATIONS, Record, SyncError, b64, derive, open, random, records_from_json, records_to_json, seal, some_pass};

pub const KIND_CARD: &str = "card";
pub const KIND_ADDRESS: &str = "address";
pub const KINDS: [&str; 2] = [KIND_CARD, KIND_ADDRESS];
const MAX_FIELDS: usize = 40;
const MAX_VALUE: usize = 2_000;

pub fn is_sealed(kind: &str) -> bool {
    KINDS.contains(&kind)
}

/// A saved card or address. Never printed: `Debug` leaves the fields out.
#[derive(Clone, PartialEq)]
pub struct Form {
    pub kind: String,
    /// Random, made once; the same on every device.
    pub id: String,
    pub fields: BTreeMap<String, String>,
    pub created: i64,
    pub changed: i64,
}

impl std::fmt::Debug for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Form({} {}, {} fields)", self.kind, self.id, self.fields.len())
    }
}

impl Form {
    pub fn key(&self) -> String {
        key(&self.kind, &self.id)
    }

    fn body(&self) -> Value {
        json!({"fields": self.fields, "created": self.created, "changed": self.changed})
    }

    fn from_body(kind: &str, id: &str, v: &Value) -> Option<Form> {
        let fields: BTreeMap<String, String> =
            v.get("fields")?.as_object()?.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
        let fits = fields.len() <= MAX_FIELDS && fields.iter().all(|(k, v)| k.len() <= 40 && v.len() <= MAX_VALUE);
        let n = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
        (fits && is_sealed(kind) && !id.is_empty() && id.len() <= 64).then(|| Form { kind: kind.into(), id: id.into(), fields, created: n("created"), changed: n("changed") })
    }

    pub fn to_json(&self) -> Value {
        let mut v = self.body();
        v["kind"] = self.kind.as_str().into();
        v["id"] = self.id.as_str().into();
        v
    }

    pub fn from_json(v: &Value) -> Option<Form> {
        Form::from_body(v.get("kind")?.as_str()?, v.get("id")?.as_str()?, v)
    }
}

pub fn key(kind: &str, id: &str) -> String {
    format!("{kind}\n{id}")
}

/// The passphrase with the keys worked out so far (one per salt; each takes a moment).
struct Keys<'a> {
    pass: &'a str,
    by_salt: HashMap<Vec<u8>, Aes256Gcm>,
    /// Salt for new records: one that is in use already, so a device adds at most one.
    salt: Option<Vec<u8>>,
}

impl<'a> Keys<'a> {
    fn new(pass: &'a str) -> Keys<'a> {
        Keys { pass, by_salt: HashMap::new(), salt: None }
    }

    fn of(&mut self, salt: &[u8]) -> Result<&Aes256Gcm, SyncError> {
        if !self.by_salt.contains_key(salt) {
            self.by_salt.insert(salt.to_vec(), derive(self.pass, salt, ITERATIONS)?);
        }
        Ok(&self.by_salt[salt])
    }

    /// The form in a record; `None` = another passphrase, damaged, or from a newer Ferrow.
    fn open(&mut self, r: &Record) -> Option<Form> {
        if r.deleted || r.data.get("v").and_then(Value::as_i64) != Some(1) {
            return None;
        }
        let (salt, iv, ct) = (b64(&r.data, "salt")?, b64(&r.data, "iv")?, b64(&r.data, "ct")?);
        if salt.len() != 16 {
            return None;
        }
        let plain = Wiped(open(self.of(&salt).ok()?, &iv, &ct, &aad(&r.kind, &r.id, r.updated))?);
        let form = Form::from_body(&r.kind, &r.id, &serde_json::from_slice(&plain.0).ok()?)?;
        self.salt.get_or_insert(salt);
        Some(form)
    }

    fn seal(&mut self, f: &Form, updated: i64) -> Result<Record, SyncError> {
        let salt = match &self.salt {
            Some(s) => s.clone(),
            None => {
                let mut s = vec![0u8; 16];
                random(&mut s)?;
                self.salt = Some(s.clone());
                s
            }
        };
        let plain = Wiped(f.body().to_string().into_bytes());
        let (iv, ct) = seal(self.of(&salt)?, &plain.0, &aad(&f.kind, &f.id, updated))?;
        Ok(Record::new(&f.kind, &f.id, updated, json!({"v": 1, "salt": B64.encode(&salt), "iv": B64.encode(iv), "ct": B64.encode(ct)})))
    }
}

/// Bytes that are overwritten when they go.
struct Wiped(Vec<u8>);

impl Drop for Wiped {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&self.0);
    }
}

fn aad(kind: &str, id: &str, updated: i64) -> Vec<u8> {
    format!("{kind}\n{id}\n{updated}").into_bytes()
}

/// This device's records for the merge: `local` compared with the last synced records (`shadow`).
/// Without a passphrase the shadow is passed on as it is. `reseal` = the passphrase was changed
/// here: forms that the new one cannot open are written again with it.
pub fn prepare(pass: Option<&str>, local: &[Form], shadow: &[Record], have: &HashSet<String>, reseal: bool, now: i64) -> Result<Vec<Record>, SyncError> {
    let shadow: Vec<&Record> = shadow.iter().filter(|r| is_sealed(&r.kind)).collect();
    let Some(pass) = some_pass(pass) else { return Ok(shadow.into_iter().cloned().collect()) };
    let mut keys = Keys::new(pass);
    let old: HashMap<String, (&Record, Option<Form>)> = shadow.iter().map(|r| (key(&r.kind, &r.id), (*r, keys.open(r)))).collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for f in local.iter().filter(|f| is_sealed(&f.kind)) {
        let k = f.key();
        if !seen.insert(k.clone()) {
            continue;
        }
        out.push(match old.get(&k) {
            Some((r, Some(o))) if o == f => (*r).clone(),
            // Another device wrote it with another passphrase: its version stays until they agree.
            Some((r, None)) if !r.deleted && !reseal && have.contains(&k) => (*r).clone(),
            Some((r, _)) => keys.seal(f, f.changed.max(r.updated + 1))?,
            None => keys.seal(f, f.changed.max(1))?,
        });
    }
    for r in shadow {
        let k = key(&r.kind, &r.id);
        if !seen.contains(&k) {
            out.push(if !r.deleted && have.contains(&k) { Record::tombstone(&r.kind, &r.id, now.max(r.updated + 1)) } else { r.clone() });
        }
    }
    Ok(out)
}

/// What the store must do after the merge.
#[derive(Debug, Default, PartialEq)]
pub struct Settled {
    pub put: Vec<Form>,
    /// (kind, id)
    pub delete: Vec<(String, String)>,
    /// Forms of other devices that this passphrase (or none) cannot open.
    pub locked: usize,
    /// Ids that are here after `put` and `delete`, for the next [`prepare`].
    pub have: Vec<String>,
}

/// Compares the merged records with the store. `merged` = the upload set and the deletions to apply.
pub fn settle(pass: Option<&str>, local: &[Form], merged: &[Record]) -> Settled {
    let mut out = Settled::default();
    let mut keys = some_pass(pass).map(Keys::new);
    let here: HashMap<String, &Form> = local.iter().map(|f| (f.key(), f)).collect();
    let mut have: HashSet<String> = here.keys().cloned().collect();
    for r in merged.iter().filter(|r| is_sealed(&r.kind)) {
        let k = key(&r.kind, &r.id);
        if r.deleted {
            if have.remove(&k) {
                out.delete.push((r.kind.clone(), r.id.clone()));
            }
            continue;
        }
        match keys.as_mut().and_then(|p| p.open(r)) {
            Some(f) => {
                if here.get(&k) != Some(&&f) {
                    out.put.push(f);
                }
                have.insert(k);
            }
            None => out.locked += 1,
        }
    }
    out.have = have.into_iter().collect();
    out.have.sort();
    out
}

/// Both steps for Android (JNI). `{"op":"prepare","pass","local":[form],"shadow":[record],"have":[key],
/// "reseal","now"}` → `{"records":[...]}`; `{"op":"settle","pass","local","merged":[record]}` →
/// `{"put":[form],"delete":[{kind,id}],"locked","have":[key]}`; else `{"error"}`.
pub fn sealed_json(req: &str) -> String {
    let run = || -> Result<Value, SyncError> {
        let v: Value = serde_json::from_str(req).map_err(|e| SyncError::Format(e.to_string()))?;
        let pass = v["pass"].as_str();
        let local: Vec<Form> = v["local"].as_array().into_iter().flatten().filter_map(Form::from_json).collect();
        match v["op"].as_str() {
            Some("prepare") => {
                let have = v["have"].as_array().into_iter().flatten().filter_map(|h| h.as_str().map(str::to_owned)).collect();
                let r = prepare(pass, &local, &records_from_json(&v["shadow"])?, &have, v["reseal"] == true, v["now"].as_i64().unwrap_or(0))?;
                Ok(json!({"records": records_to_json(&r)}))
            }
            Some("settle") => {
                let s = settle(pass, &local, &records_from_json(&v["merged"])?);
                Ok(json!({
                    "put": s.put.iter().map(Form::to_json).collect::<Vec<_>>(),
                    "delete": s.delete.iter().map(|(k, i)| json!({"kind": k, "id": i})).collect::<Vec<_>>(),
                    "locked": s.locked, "have": s.have,
                }))
            }
            _ => Err(SyncError::Format("op".into())),
        }
    };
    run().unwrap_or_else(|e| json!({"error": e.to_string()})).to_string()
}

#[cfg(test)]
mod tests {
    use super::super::{Snapshot, merge};
    use super::*;

    fn card(id: &str, number: &str, changed: i64) -> Form {
        let fields = [("number", number), ("name", "Ada Lovelace"), ("month", "8"), ("year", "2031")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        Form { kind: KIND_CARD.into(), id: id.into(), fields, created: 5, changed }
    }

    /// A device: its forms, the shadow and what it had.
    struct Dev {
        me: &'static str,
        pass: Option<&'static str>,
        forms: Vec<Form>,
        shadow: Vec<Record>,
        have: HashSet<String>,
        reseal: bool,
        locked: usize,
    }

    impl Dev {
        fn new(me: &'static str, pass: Option<&'static str>) -> Dev {
            Dev { me, pass, forms: Vec::new(), shadow: Vec::new(), have: HashSet::new(), reseal: false, locked: 0 }
        }

        fn sync(&mut self, others: &[&Dev], now: i64) {
            let local = prepare(self.pass, &self.forms, &self.shadow, &self.have, self.reseal, now).unwrap();
            let snaps: Vec<Snapshot> =
                others.iter().map(|d| Snapshot { device: d.me.into(), name: d.me.into(), platform: "t".into(), written: now, records: d.shadow.clone(), locked_passwords: 0 }).collect();
            let m = merge(&local, &snaps, self.me, now);
            let mut all = m.upload.clone();
            all.extend(m.apply_local.into_iter().filter(|r| r.deleted));
            let s = settle(self.pass, &self.forms, &all);
            self.forms.retain(|f| !s.delete.contains(&(f.kind.clone(), f.id.clone())) && !s.put.iter().any(|p| p.id == f.id));
            self.forms.extend(s.put);
            self.forms.sort_by(|a, b| a.id.cmp(&b.id));
            (self.have, self.shadow, self.locked, self.reseal) = (s.have.into_iter().collect(), m.upload, s.locked, false);
        }
    }

    #[test]
    fn cards_travel_encrypted_and_deletions_follow() {
        let (mut a, mut b) = (Dev::new("a", Some("one passphrase")), Dev::new("b", Some("one passphrase")));
        a.forms = vec![card("c1", "4242424242424242", 100), card("c2", "5555555555554444", 100)];
        a.sync(&[&b], 1_000);
        assert!(!records_to_json(&a.shadow).to_string().contains("4242"));
        b.sync(&[&a], 1_001);
        assert_eq!(b.forms, a.forms);
        let kept = b.shadow.clone();
        b.sync(&[&a], 1_002);
        assert_eq!(b.shadow, kept, "nothing is written again");
        b.forms[0].fields.insert("year".into(), "2035".into());
        b.forms[0].changed = 50; // a clock that is behind still wins over what it saw
        b.forms.remove(1);
        b.sync(&[&a], 2_000);
        a.sync(&[&b], 2_001);
        assert_eq!(a.forms, b.forms);
        assert_eq!((a.forms.len(), a.forms[0].fields["year"].as_str()), (1, "2035"));
        // An empty store that never had them (new key, new profile) deletes nothing.
        b.forms.clear();
        b.have.clear();
        b.sync(&[&a], 3_000);
        assert_eq!(b.forms, a.forms);
    }

    #[test]
    fn another_passphrase_locks_but_never_loses() {
        let (mut a, mut b, mut relay) = (Dev::new("a", Some("one passphrase")), Dev::new("b", Some("other passphrase")), Dev::new("r", None));
        a.forms = vec![card("c1", "4242424242424242", 100)];
        a.sync(&[], 1_000);
        // A device without a passphrase passes it on unchanged.
        relay.sync(&[&a], 1_001);
        assert_eq!((relay.locked, &relay.shadow), (1, &a.shadow));
        b.forms = vec![card("c9", "5555555555554444", 100)];
        b.sync(&[&relay], 1_002);
        assert_eq!((b.locked, b.forms.len()), (1, 1));
        a.sync(&[&b, &relay], 1_003);
        assert_eq!((a.locked, a.forms.len()), (1, 1));
        // B switches to A's passphrase: both have both.
        b.pass = a.pass;
        b.reseal = true;
        b.sync(&[&a, &relay], 2_000);
        a.sync(&[&b, &relay], 2_001);
        assert_eq!(a.forms.len(), 2);
        assert_eq!(a.forms, b.forms);
        assert_eq!((a.locked, b.locked), (0, 0));
        // A moves on to a new one: B is locked out but keeps its cards and does not fight.
        a.pass = Some("third passphrase");
        a.reseal = true;
        a.sync(&[&b, &relay], 3_000);
        b.sync(&[&a, &relay], 3_001);
        assert_eq!((b.locked, b.forms.len()), (2, 2));
        a.sync(&[&b], 3_002);
        assert_eq!((a.locked, a.forms.len()), (0, 2));
        b.pass = a.pass;
        b.reseal = true;
        b.sync(&[&a], 4_000);
        assert_eq!((b.locked, &b.forms), (0, &a.forms));
    }

    #[test]
    fn json_form_of_both_steps_and_bad_records() {
        let f = card("c1", "4242424242424242", 7);
        let q = json!({"op": "prepare", "pass": "one passphrase", "local": [f.to_json()], "shadow": [], "have": [], "now": 9}).to_string();
        let r: Value = serde_json::from_str(&sealed_json(&q)).unwrap();
        let mut rec = r["records"][0].clone();
        assert_eq!((rec["kind"].as_str(), rec["updated"].as_i64()), (Some("card"), Some(7)));
        let settle = |rec: &Value| -> Value {
            serde_json::from_str(&sealed_json(&json!({"op": "settle", "pass": "one passphrase", "local": [], "merged": [rec]}).to_string())).unwrap()
        };
        assert_eq!(settle(&rec)["put"][0], f.to_json());
        assert_eq!(settle(&rec)["have"][0], "card\nc1");
        // The same ciphertext under another time or id is refused.
        rec["updated"] = 8.into();
        assert_eq!(settle(&rec)["locked"], 1);
        assert!(sealed_json("{}").contains("error"));
        assert!(!format!("{f:?}").contains("4242"));
    }

    /// A record written by this build, kept so that a change of the format is noticed.
    #[test]
    fn fixed_vector_opens() {
        let r = Record::new("card", "c1", 7, serde_json::from_str(include_str!("sealed_v1.json")).unwrap());
        assert_eq!(settle(Some("one passphrase"), &[], &[r]).put, vec![card("c1", "4242424242424242", 7)]);
    }
}
