//! Saved logins of this profile: `<data>/passwords.db`, same columns as Android's `Passwords.kt`
//! (origin, username, secret, created, used, changed; times in ms), so a later password sync can
//! use the same records. Origin and username are plain text, the password is AES-256-GCM encrypted
//! (blob = iv length, iv, ciphertext + tag, like Android) and bound to its origin and username.
//! The key never touches the database: macOS Keychain, DPAPI file on Windows (`secure.rs`).
//!
//! A database whose key is missing or refused is never overwritten: the store reports the problem
//! and stays as it is until the user starts over ([`Vault::reset`] moves the file aside).
//!
//! Everything blocks (disk, system dialogs): only the worker thread in `pw_ui.rs` calls it.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ferrow_core::sync::sealed::Form;
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

pub type Secret = Zeroizing<String>;
pub type Key = Zeroizing<[u8; 32]>;

/// Why the key of the store cannot be used.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyError {
    /// The system has no key for this store (Keychain item deleted, files copied from another computer).
    Missing,
    /// The user or the system refused access.
    #[cfg_attr(windows, allow(dead_code))] // DPAPI has no prompt to refuse
    Denied,
    Other(String),
}

impl KeyError {
    pub fn text(&self) -> String {
        match self {
            KeyError::Missing => "The key for your saved passwords is missing on this computer, so they cannot be opened.".into(),
            KeyError::Denied => format!("{} did not give Ferrow access to the key for your saved passwords. Try again and allow access.", if cfg!(windows) { "Windows" } else { "macOS" }),
            KeyError::Other(e) => format!("Saved passwords cannot be opened: {e}"),
        }
    }
}

/// Where the store's key lives. `id` is random and saved in the database.
pub trait KeyStore: Send {
    fn load(&self, id: &str) -> Result<Key, KeyError>;
    fn create(&self, id: &str, key: &Key) -> Result<(), KeyError>;
}

/// A login without its password.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: i64,
    pub origin: String,
    pub username: String,
    pub created: i64,
    pub used: i64,
    pub changed: i64,
}

/// A login to import. Times in ms since 1970, 0 = unknown.
pub struct NewLogin {
    pub url: String,
    pub username: String,
    pub password: Secret,
    pub created: i64,
    pub used: i64,
    pub changed: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Imported {
    pub added: usize,
    /// Known login whose password was changed later in the source.
    pub updated: usize,
    pub present: usize,
    /// Known login with another password here; the one in Ferrow stays.
    pub kept: usize,
    /// No web address or no password.
    pub skipped: usize,
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(b)
}

// ------------------------------------------------------------------ crypto

/// What the sync passphrase is bound to (a login's always has a line break).
const SYNC_PASS: &[u8] = b"sync passphrase";

fn aad(origin: &str, username: &str) -> Vec<u8> {
    format!("{origin}\n{username}").into_bytes()
}

fn seal(key: &Key, plain: &str, aad: &[u8]) -> Result<Vec<u8>, String> {
    let iv: [u8; 12] = random()?;
    let c = Aes256Gcm::new(key.as_slice().into());
    let ct = c.encrypt(Nonce::from_slice(&iv), Payload { msg: plain.as_bytes(), aad }).map_err(|_| "encryption failed")?;
    let mut out = Vec::with_capacity(13 + ct.len());
    out.push(12);
    out.extend_from_slice(&iv);
    out.extend_from_slice(&ct);
    Ok(out)
}

fn open(key: &Key, blob: &[u8], aad: &[u8]) -> Option<Secret> {
    if blob.len() < 13 + 16 || blob[0] != 12 {
        return None;
    }
    let c = Aes256Gcm::new(key.as_slice().into());
    let plain = Zeroizing::new(c.decrypt(Nonce::from_slice(&blob[1..13]), Payload { msg: &blob[13..], aad }).ok()?);
    std::str::from_utf8(&plain).ok().map(|s| Zeroizing::new(s.to_string()))
}

// ------------------------------------------------------------------ origins (same rules as Passwords.kt)

/// scheme://host[:port], lowercase; a bare host gets https. None for anything that is not http(s).
pub fn origin(url: &str) -> Option<String> {
    let s = url.trim();
    if s.is_empty() {
        return None;
    }
    let u = if s.contains("://") { url::Url::parse(s) } else { url::Url::parse(&format!("https://{s}")) }.ok()?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return None;
    }
    let host = u.host_str()?.trim_end_matches('.').to_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(match u.port() {
        Some(p) => format!("{}://{host}:{p}", u.scheme()), // `port()` is None for the scheme's default
        None => format!("{}://{host}", u.scheme()),
    })
}

/// (scheme, host, ":port" or "") of an [`origin`].
fn parts(origin: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = origin.split_once("://")?;
    match rest.rfind(':') {
        Some(i) if !rest.ends_with(']') => Some((scheme, &rest[..i], &rest[i..])),
        _ => Some((scheme, rest, "")),
    }
}

pub fn host(origin: &str) -> &str {
    parts(origin).map(|p| p.1).unwrap_or(origin)
}

pub use ferrow_core::site::registrable_domain as site;

/// First labels that name the same service: www.shop.com, m.shop.com and login.shop.com are one
/// place to sign in (same list as Android's `PwMatch`).
const SAME: [&str; 13] = ["www", "m", "mobile", "touch", "login", "signin", "auth", "sso", "id", "account", "accounts", "secure", "giris"];

/// `host` without such labels, never shorter than its registrable domain.
fn service<'a>(host: &'a str, site: &str) -> &'a str {
    let mut h = host;
    while h != site {
        match h.split_once('.') {
            Some((first, rest)) if SAME.contains(&first) => h = rest,
            _ => break,
        }
    }
    h
}

/// How well a saved origin fits the page: 0 the same origin, 1 the same service or the http row on
/// an https page, 2 another host of the same registrable domain; None = never offered.
pub fn fit(page: &str, saved: &str) -> Option<u8> {
    if page == saved {
        return Some(0);
    }
    let (ps, ph, pp) = parts(page)?;
    let (ss, sh, sp) = parts(saved)?;
    // A password saved on https never goes to an http page.
    if pp != sp || !(ss == ps || (ps == "https" && ss == "http")) {
        return None;
    }
    if ph == sh {
        return Some(1);
    }
    let s = site(ph)?;
    if site(sh)? != s {
        return None;
    }
    Some(if service(ph, &s) == service(sh, &s) { 1 } else { 2 })
}

/// The rows (last used first) to offer on `page`, best fit first. Other hosts of the domain only
/// when this service has no login of its own. One row per name: the best fit, then the password
/// changed last, so an old password under a second address is not offered next to the current one.
/// A `name` (already chosen on the page, "" = none) that is saved leaves only that login.
fn offer(rows: Vec<Row>, page: &str, name: &str) -> Vec<Row> {
    let mut fits: Vec<(u8, Row)> = rows.into_iter().filter_map(|r| Some((fit(page, &r.origin)?, r))).collect();
    fits.sort_by_key(|(f, _)| *f);
    if fits.first().is_some_and(|(f, _)| *f < 2) {
        fits.retain(|(f, _)| *f < 2);
    }
    let mut best: Vec<(u8, Row)> = Vec::new();
    for c in fits {
        match best.iter_mut().find(|b| b.1.username.to_lowercase() == c.1.username.to_lowercase()) {
            Some(b) => {
                if b.0 == c.0 && c.1.changed > b.1.changed {
                    *b = c;
                }
            }
            None => best.push(c),
        }
    }
    let name = name.trim().to_lowercase();
    if !name.is_empty() && best.iter().any(|b| b.1.username.to_lowercase() == name) {
        best.retain(|b| b.1.username.to_lowercase() == name);
    }
    best.into_iter().map(|(_, r)| r).collect()
}

// ------------------------------------------------------------------ generator

/// Strong random password with at least one lower, upper, digit and symbol (Android's alphabet).
pub fn generate(len: usize) -> Result<Secret, String> {
    const SETS: [&[u8]; 4] = [b"abcdefghijkmnopqrstuvwxyz", b"ABCDEFGHJKLMNPQRSTUVWXYZ", b"23456789", b"!@#$%^&*-_=+?"];
    let all = SETS.concat();
    // Unbiased pick below `n`.
    let below = |n: usize| -> Result<usize, String> {
        let limit = 256 - 256 % n;
        loop {
            let [b] = random::<1>()?;
            if (b as usize) < limit {
                return Ok(b as usize % n);
            }
        }
    };
    let mut out: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(len.max(4)));
    for s in SETS {
        out.push(s[below(s.len())?]);
    }
    while out.len() < len {
        out.push(all[below(all.len())?]);
    }
    for i in (1..out.len()).rev() {
        let j = below(i + 1)?;
        out.swap(i, j);
    }
    Ok(Zeroizing::new(String::from_utf8_lossy(&out).into_owned()))
}

// ------------------------------------------------------------------ store

/// A saved passkey without its private key. `cred` and `user` are base64url as the site sees them.
#[derive(Debug, Clone)]
pub struct Passkey {
    pub id: i64,
    pub cred: String,
    pub rp: String,
    pub user: String,
    pub name: String,
    pub created: i64,
}

pub struct Vault {
    path: PathBuf,
    db: Connection,
    keys: Box<dyn KeyStore>,
    key: Option<Key>,
}

fn db_err(e: rusqlite::Error) -> String {
    format!("password database: {e}")
}

fn private_file(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
    }
    let _ = p;
}

impl Vault {
    pub fn open(dir: &Path, keys: Box<dyn KeyStore>) -> Result<Vault, String> {
        let _ = std::fs::create_dir_all(dir);
        let path = dir.join("passwords.db");
        let db = Self::connect(&path)?;
        Ok(Vault { path, db, keys, key: None })
    }

    fn connect(path: &Path) -> Result<Connection, String> {
        let db = Connection::open(path).map_err(db_err)?;
        private_file(path);
        db.execute_batch(
            "PRAGMA secure_delete=ON;
             CREATE TABLE IF NOT EXISTS logins(id INTEGER PRIMARY KEY AUTOINCREMENT, origin TEXT NOT NULL, username TEXT NOT NULL,
               secret BLOB NOT NULL, created INTEGER, used INTEGER, changed INTEGER, UNIQUE(origin, username));
             CREATE INDEX IF NOT EXISTS logins_origin ON logins(origin);
             CREATE TABLE IF NOT EXISTS passkeys(id INTEGER PRIMARY KEY AUTOINCREMENT, cred TEXT NOT NULL UNIQUE, rp TEXT NOT NULL,
               user TEXT NOT NULL, name TEXT NOT NULL, secret BLOB NOT NULL, created INTEGER, used INTEGER);
             CREATE TABLE IF NOT EXISTS forms(id TEXT PRIMARY KEY, kind TEXT NOT NULL, secret BLOB NOT NULL, used INTEGER);
             CREATE TABLE IF NOT EXISTS meta(k TEXT PRIMARY KEY, v TEXT NOT NULL);",
        )
        .map_err(db_err)?;
        Ok(db)
    }

    fn meta(&self, k: &str) -> Option<String> {
        self.db.query_row("SELECT v FROM meta WHERE k=?", [k], |r| r.get(0)).optional().ok().flatten()
    }

    fn set_meta(&self, k: &str, v: &str) -> Result<(), String> {
        self.db.execute("INSERT OR REPLACE INTO meta(k,v) VALUES(?,?)", [k, v]).map(|_| ()).map_err(db_err)
    }

    /// The store's key: loaded once per run, created with the first password. A store that already
    /// names a key never gets another one.
    fn key(&mut self) -> Result<Key, KeyError> {
        if let Some(k) = &self.key {
            return Ok(k.clone());
        }
        let k = match self.meta("key_id") {
            Some(id) => self.keys.load(&id)?,
            None if self.count() > 0 => return Err(KeyError::Missing),
            None => {
                let k: Key = Zeroizing::new(random().map_err(KeyError::Other)?);
                let id: String = random::<8>().map_err(KeyError::Other)?.iter().map(|b| format!("{b:02x}")).collect();
                self.keys.create(&id, &k)?;
                self.set_meta("key_id", &id).map_err(KeyError::Other)?;
                k
            }
        };
        self.key = Some(k.clone());
        Ok(k)
    }

    pub fn count(&self) -> i64 {
        self.db.query_row("SELECT (SELECT COUNT(*) FROM logins)+(SELECT COUNT(*) FROM passkeys)+(SELECT COUNT(*) FROM forms)", [], |r| r.get(0)).unwrap_or(0)
    }

    fn rows_where(&self, sql: &str, arg: Option<&str>) -> Result<Vec<Row>, String> {
        let mut st = self.db.prepare(&format!("SELECT id,origin,username,created,used,changed FROM logins {sql}")).map_err(db_err)?;
        let get = |r: &rusqlite::Row| {
            Ok(Row {
                id: r.get(0)?,
                origin: r.get(1)?,
                username: r.get(2)?,
                created: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                used: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                changed: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
            })
        };
        let rows = match arg {
            Some(a) => st.query_map([a], get),
            None => st.query_map([], get),
        };
        rows.map_err(db_err)?.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Every login, without passwords (no key needed).
    pub fn rows(&self) -> Result<Vec<Row>, String> {
        self.rows_where("ORDER BY origin, username COLLATE NOCASE", None)
    }

    pub fn row(&self, id: i64) -> Result<Option<Row>, String> {
        Ok(self.rows_where("WHERE id=?", Some(&id.to_string()))?.pop())
    }

    /// Logins to offer on a page of `page` (an [`origin`]), see [`offer`].
    pub fn for_origin(&self, page: &str, name: &str) -> Result<Vec<Row>, String> {
        Ok(offer(self.rows_where("ORDER BY used DESC", None)?, page, name))
    }

    pub fn password(&mut self, id: i64) -> Result<Secret, String> {
        let (o, u, blob): (String, String, Vec<u8>) = self
            .db
            .query_row("SELECT origin,username,secret FROM logins WHERE id=?", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(db_err)?
            .ok_or("This login no longer exists.")?;
        let k = self.key().map_err(|e| e.text())?;
        open(&k, &blob, &aad(&o, &u)).ok_or_else(|| KeyError::Missing.text())
    }

    /// Passkeys of one site (`rp`) or all, last used first; no key needed.
    pub fn passkeys(&self, rp: Option<&str>) -> Result<Vec<Passkey>, String> {
        let mut st = self
            .db
            .prepare("SELECT id,cred,rp,user,name,created FROM passkeys WHERE ?1 IS NULL OR rp=?1 ORDER BY used DESC, id DESC")
            .map_err(db_err)?;
        let get = |r: &rusqlite::Row| Ok(Passkey { id: r.get(0)?, cred: r.get(1)?, rp: r.get(2)?, user: r.get(3)?, name: r.get(4)?, created: r.get::<_, Option<i64>>(5)?.unwrap_or(0) });
        let rows = st.query_map([rp], get).map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// The private key (hex) of a passkey. Callers ask the user first.
    pub fn passkey_secret(&mut self, id: i64) -> Result<Secret, String> {
        let (rp, cred, blob): (String, String, Vec<u8>) =
            self.db.query_row("SELECT rp,cred,secret FROM passkeys WHERE id=?", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db_err)?;
        let k = self.key().map_err(|e| e.text())?;
        open(&k, &blob, &aad(&format!("passkey:{rp}"), &cred)).ok_or_else(|| KeyError::Missing.text())
    }

    /// A site keeps one passkey per account here: a new one replaces the old one (as the standard asks).
    pub fn passkey_add(&mut self, cred: &str, rp: &str, user: &str, name: &str, secret: &str) -> Result<(), String> {
        let k = self.key().map_err(|e| e.text())?;
        let blob = seal(&k, secret, &aad(&format!("passkey:{rp}"), cred))?;
        let tx = self.db.transaction().map_err(db_err)?;
        tx.execute("DELETE FROM passkeys WHERE rp=? AND user=?", [rp, user]).map_err(db_err)?;
        tx.execute("INSERT INTO passkeys(cred,rp,user,name,secret,created,used) VALUES(?1,?2,?3,?4,?5,?6,?6)", params![cred, rp, user, name, blob, now_ms()])
            .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    pub fn passkey_used(&self, id: i64) {
        let _ = self.db.execute("UPDATE passkeys SET used=? WHERE id=?", params![now_ms(), id]);
    }

    pub fn passkey_delete(&self, id: i64) -> Result<(), String> {
        self.db.execute("DELETE FROM passkeys WHERE id=?", [id]).map(|_| ()).map_err(db_err)
    }

    /// Whether the key opens what is saved (first row); `Ok` for an empty store.
    pub fn check(&mut self) -> Result<(), KeyError> {
        let Some(r) = self.rows().ok().and_then(|r| r.into_iter().next()) else {
            let Some(p) = self.passkeys(None).ok().and_then(|p| p.into_iter().next()) else {
                return if self.count() == 0 { Ok(()) } else { self.forms().map(|_| ()).map_err(|_| KeyError::Missing) };
            };
            self.key()?;
            return self.passkey_secret(p.id).map(|_| ()).map_err(|_| KeyError::Missing);
        };
        self.key()?;
        self.password(r.id).map(|_| ()).map_err(|_| KeyError::Missing)
    }

    /// Adds a login or changes the password of a known origin + username.
    pub fn save(&mut self, url: &str, username: &str, password: &str) -> Result<i64, String> {
        let o = origin(url).ok_or("Type a web address, e.g. example.com.")?;
        if password.is_empty() {
            return Err("Type a password.".into());
        }
        let k = self.key().map_err(|e| e.text())?;
        let blob = seal(&k, password, &aad(&o, username))?;
        let now = now_ms();
        self.db
            .execute(
                "INSERT INTO logins(origin,username,secret,created,used,changed) VALUES(?1,?2,?3,?4,?4,?4)
                 ON CONFLICT(origin,username) DO UPDATE SET secret=excluded.secret, changed=excluded.changed",
                params![o, username, blob, now],
            )
            .map_err(db_err)?;
        self.db.query_row("SELECT id FROM logins WHERE origin=? AND username=?", [&o, username], |r| r.get(0)).map_err(db_err)
    }

    /// Changes the username and, when given, the password of a login.
    pub fn update(&mut self, id: i64, username: &str, password: Option<&str>) -> Result<(), String> {
        let row = self.row(id)?.ok_or("This login no longer exists.")?;
        let pw = match password.filter(|p| !p.is_empty()) {
            Some(p) => Zeroizing::new(p.to_string()),
            None => self.password(id)?,
        };
        let k = self.key().map_err(|e| e.text())?;
        let blob = seal(&k, &pw, &aad(&row.origin, username))?;
        self.db.execute("UPDATE logins SET username=?, secret=?, changed=? WHERE id=?", params![username, blob, now_ms(), id]).map(|_| ()).map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => "Another login of this site already has that username.".into(),
            e => db_err(e),
        })
    }

    pub fn delete(&mut self, id: i64) -> Result<(), String> {
        self.db.execute("DELETE FROM logins WHERE id=?", [id]).map(|_| ()).map_err(db_err)
    }

    pub fn mark_used(&mut self, id: i64) {
        let _ = self.db.execute("UPDATE logins SET used=? WHERE id=?", params![now_ms(), id]);
    }

    /// What to do with a login typed on a page: None = already saved, else whether it is an update.
    pub fn question(&mut self, page: &str, username: &str, password: &str) -> Option<bool> {
        let rows: Vec<Row> = self.rows().ok()?.into_iter().filter(|r| r.origin == page).collect();
        if let Some(same) = rows.iter().find(|r| r.username == username) {
            let known = self.password(same.id).ok()?;
            if known.as_str() == password {
                self.mark_used(same.id);
                return None;
            }
            return Some(true);
        }
        if username.is_empty() && rows.iter().any(|r| self.password(r.id).is_ok_and(|p| p.as_str() == password)) {
            return None;
        }
        Some(false)
    }

    /// Merges logins by origin + username. A known login takes the other password only when the
    /// source says it was changed later; otherwise the one in Ferrow stays (`kept`).
    pub fn import(&mut self, list: &[NewLogin]) -> Result<Imported, String> {
        let mut n = Imported::default();
        if list.is_empty() {
            return Ok(n);
        }
        let k = self.key().map_err(|e| e.text())?;
        let now = now_ms();
        let tx = self.db.transaction().map_err(db_err)?;
        for l in list {
            let Some(o) = origin(&l.url).filter(|_| !l.password.is_empty()) else {
                n.skipped += 1;
                continue;
            };
            let a = aad(&o, &l.username);
            let known: Option<(i64, Vec<u8>, i64)> = tx
                .query_row("SELECT id,secret,changed FROM logins WHERE origin=? AND username=?", [&o, &l.username], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<i64>>(2)?.unwrap_or(0)))
                })
                .optional()
                .map_err(db_err)?;
            let changed = if l.changed > 0 { l.changed } else { l.created };
            match known {
                Some((id, blob, ours)) => match open(&k, &blob, &a) {
                    Some(p) if p.as_str() == l.password.as_str() => n.present += 1,
                    Some(_) if changed <= ours => n.kept += 1,
                    _ => {
                        let t = if changed > 0 { changed } else { now };
                        tx.execute("UPDATE logins SET secret=?, changed=? WHERE id=?", params![seal(&k, &l.password, &a)?, t, id]).map_err(db_err)?;
                        n.updated += 1;
                    }
                },
                None => {
                    let t = |v: i64| if v > 0 { v } else { now };
                    tx.execute(
                        "INSERT INTO logins(origin,username,secret,created,used,changed) VALUES(?,?,?,?,?,?)",
                        params![o, l.username, seal(&k, &l.password, &a)?, t(l.created), l.used.max(0), t(changed)],
                    )
                    .map_err(db_err)?;
                    n.added += 1;
                }
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(n)
    }

    /// Writes a login exactly as another device has it (sync), times included.
    pub fn put(&mut self, origin: &str, username: &str, password: &str, created: i64, changed: i64) -> Result<(), String> {
        let k = self.key().map_err(|e| e.text())?;
        let blob = seal(&k, password, &aad(origin, username))?;
        self.db
            .execute(
                "INSERT INTO logins(origin,username,secret,created,used,changed) VALUES(?1,?2,?3,?4,0,?5)
                 ON CONFLICT(origin,username) DO UPDATE SET secret=excluded.secret, created=excluded.created, changed=excluded.changed",
                params![origin, username, blob, created, changed],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    /// Payment cards and addresses, last used first. Everything in them is encrypted; one that does
    /// not open is an error, so that a sync never takes it for a deleted one.
    pub fn forms(&mut self) -> Result<Vec<Form>, String> {
        let rows: Vec<(String, String, Vec<u8>)> = {
            let mut st = self.db.prepare("SELECT id,kind,secret FROM forms ORDER BY used DESC, id").map_err(db_err)?;
            let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db_err)?.collect::<Result<_, _>>().map_err(db_err)?;
            r
        };
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let k = self.key().map_err(|e| e.text())?;
        rows.iter()
            .map(|(id, kind, blob)| {
                let text = open(&k, blob, &aad(kind, id)).ok_or_else(|| KeyError::Missing.text())?;
                serde_json::from_str(&text).ok().and_then(|v| Form::from_json(&v)).ok_or_else(|| "A saved card or address is damaged.".to_string())
            })
            .collect()
    }

    /// Writes a card or address as given, times included.
    pub fn form_put(&mut self, f: &Form) -> Result<(), String> {
        let k = self.key().map_err(|e| e.text())?;
        let text = Zeroizing::new(f.to_json().to_string());
        let blob = seal(&k, &text, &aad(&f.kind, &f.id))?;
        self.db
            .execute(
                "INSERT INTO forms(id,kind,secret,used) VALUES(?1,?2,?3,0) ON CONFLICT(id) DO UPDATE SET kind=excluded.kind, secret=excluded.secret",
                params![f.id, f.kind, blob],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    pub fn form_delete(&mut self, id: &str) -> Result<(), String> {
        self.db.execute("DELETE FROM forms WHERE id=?", [id]).map(|_| ()).map_err(db_err)
    }

    pub fn form_used(&mut self, id: &str) {
        let _ = self.db.execute("UPDATE forms SET used=? WHERE id=?", params![now_ms(), id]);
    }

    /// Whether cards (`card`) or addresses (`address`) are offered and saved.
    pub fn form_on(&self, kind: &str) -> bool {
        self.meta(&format!("{kind}_on")).as_deref() != Some("0")
    }

    pub fn set_form_on(&self, kind: &str, on: bool) -> Result<(), String> {
        self.set_meta(&format!("{kind}_on"), if on { "1" } else { "0" })
    }

    /// Cards and addresses that were here after the last sync (`ferrow_core::sync::sealed`).
    pub fn forms_have(&self) -> Vec<String> {
        self.meta("forms_have").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn set_forms_have(&self, have: &[String]) -> Result<(), String> {
        self.set_meta("forms_have", &serde_json::json!(have).to_string())
    }

    /// The sync passphrase changed: cards and addresses are encrypted again at the next sync.
    pub fn forms_reseal(&self) -> bool {
        self.meta("forms_reseal").as_deref() == Some("1")
    }

    pub fn forms_resealed(&self) -> Result<(), String> {
        self.set_meta("forms_reseal", "0")
    }

    /// Name of the store's key (random, no secret); empty before the first password.
    pub fn key_id(&self) -> String {
        self.meta("key_id").unwrap_or_default()
    }

    /// The sealed sync passphrase; `None` = none is set. Needs no key.
    pub fn sync_pass_blob(&self) -> Option<String> {
        self.meta("sync_pass").filter(|s| !s.is_empty())
    }

    /// The sync passphrase (`sync/pw.rs`).
    pub fn sync_pass(&mut self) -> Result<Secret, KeyError> {
        let blob = self.sync_pass_blob().and_then(|s| B64.decode(s).ok()).ok_or_else(|| KeyError::Other("no sync passphrase is set".into()))?;
        let k = self.key()?;
        open(&k, &blob, SYNC_PASS).ok_or(KeyError::Missing)
    }

    pub fn set_sync_pass(&mut self, pass: Option<&str>) -> Result<(), KeyError> {
        let text = match pass {
            Some(p) => {
                let k = self.key()?;
                B64.encode(seal(&k, p, SYNC_PASS).map_err(KeyError::Other)?)
            }
            None => String::new(),
        };
        self.set_meta("forms_reseal", "1").map_err(KeyError::Other)?;
        self.set_meta("sync_pass", &text).map_err(KeyError::Other)
    }

    /// Chrome's password CSV (name,url,username,password,note), plain text.
    pub fn csv(&mut self) -> Result<(Secret, usize), String> {
        let mut out = Zeroizing::new(String::from("name,url,username,password,note\r\n"));
        let rows = self.rows()?;
        for r in &rows {
            let p = self.password(r.id)?;
            for (i, f) in [host(&r.origin), &r.origin, &r.username, p.as_str(), ""].into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if f.contains([',', '"', '\n', '\r']) {
                    out.push('"');
                    out.push_str(&f.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(f);
                }
            }
            out.push_str("\r\n");
        }
        Ok((out, rows.len()))
    }

    /// Moves a store that cannot be opened aside and starts an empty one.
    pub fn reset(&mut self) -> Result<(), String> {
        let aside = self.path.with_file_name(format!("passwords-unreadable-{}.db", now_ms() / 1000));
        self.key = None;
        // Windows cannot rename an open file.
        self.db = Connection::open_in_memory().map_err(db_err)?;
        let moved = std::fs::rename(&self.path, aside).map_err(|e| format!("Could not move the old password file: {e}"));
        self.db = Self::connect(&self.path)?;
        moved
    }

    /// Sites Ferrow never offers to save on (hosts).
    pub fn never(&self) -> Vec<String> {
        self.meta("never").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn set_never(&self, host: &str, on: bool) -> Result<(), String> {
        let mut v = self.never();
        v.retain(|h| h != host);
        if on {
            v.push(host.to_string());
            v.sort();
        }
        self.set_meta("never", &serde_json::to_string(&v).unwrap_or_default())
    }

    /// "Offer to save and fill passwords" (on by default).
    pub fn enabled(&self) -> bool {
        self.meta("enabled").as_deref() != Some("0")
    }

    pub fn set_enabled(&self, on: bool) -> Result<(), String> {
        self.set_meta("enabled", if on { "1" } else { "0" })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// Keys in memory; `deny` plays a refused Keychain dialog.
    #[derive(Clone, Default)]
    pub struct MemKeys(pub Arc<Mutex<HashMap<String, [u8; 32]>>>, pub Arc<std::sync::atomic::AtomicBool>);

    impl KeyStore for MemKeys {
        fn load(&self, id: &str) -> Result<Key, KeyError> {
            if self.1.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(KeyError::Denied);
            }
            self.0.lock().unwrap().get(id).map(|k| Zeroizing::new(*k)).ok_or(KeyError::Missing)
        }
        fn create(&self, id: &str, key: &Key) -> Result<(), KeyError> {
            self.0.lock().unwrap().insert(id.into(), **key);
            Ok(())
        }
    }

    pub fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ferrow-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn login(url: &str, u: &str, p: &str, changed: i64) -> NewLogin {
        NewLogin { url: url.into(), username: u.into(), password: Zeroizing::new(p.into()), created: changed, used: 0, changed }
    }

    #[test]
    fn origins_and_sites() {
        for (i, o) in [
            ("https://Accounts.Example.com/login?x=1", Some("https://accounts.example.com")),
            ("example.com", Some("https://example.com")),
            ("http://example.com:80/", Some("http://example.com")),
            ("https://example.com:8443/a", Some("https://example.com:8443")),
            ("https://example.com.", Some("https://example.com")),
            ("android://hash@com.app/", None),
            ("ferrow://passwords/", None),
            ("", None),
        ] {
            assert_eq!(origin(i).as_deref(), o, "{i}");
        }
        for (h, s) in [
            ("m.facebook.com", Some("facebook.com")),
            ("a.b.example.com.tr", Some("example.com.tr")),
            ("www.example.co.uk", Some("example.co.uk")),
            ("alice.github.io", Some("alice.github.io")),
            ("x.alice.github.io", Some("alice.github.io")),
            ("github.io", None),
            ("192.168.1.10", None),
            ("localhost", None),
            ("b.s3.amazonaws.com", Some("b.s3.amazonaws.com")),
        ] {
            assert_eq!(site(h).as_deref(), s, "{h}");
        }
    }

    #[test]
    fn fit_rules() {
        assert_eq!(fit("https://a.com", "https://a.com"), Some(0));
        assert_eq!(fit("https://www.a.com", "https://a.com"), Some(1));
        assert_eq!(fit("https://a.com", "http://a.com"), Some(1));
        assert_eq!(fit("https://www.a.com", "https://m.a.com"), Some(1));
        assert_eq!(fit("https://login.shop.a.com", "https://shop.a.com"), Some(1));
        assert_eq!(fit("https://mail.a.com", "https://shop.a.com"), Some(2));
        assert_eq!(fit("https://login.com", "https://www.login.com"), Some(1));
        // Never: https password on http, other port, other site, other owner on a shared host.
        assert_eq!(fit("http://a.com", "https://a.com"), None);
        assert_eq!(fit("https://a.com", "https://a.com:8443"), None);
        assert_eq!(fit("https://a.com", "https://nota.com"), None);
        assert_eq!(fit("https://evil.com", "https://a.com"), None);
        assert_eq!(fit("https://bob.github.io", "https://alice.github.io"), None);
        assert_eq!(fit("https://www.github.io", "https://github.io"), None);
        assert_eq!(fit("http://127.0.0.1:8000", "http://127.0.0.1:8000"), Some(0));
        assert_eq!(fit("http://127.0.0.1:8000", "http://127.0.0.2:8000"), None);
    }

    #[test]
    fn offers_only_what_belongs_here() {
        let row = |id, origin: &str, username: &str, changed| Row { id, origin: origin.into(), username: username.into(), created: 0, used: 0, changed };
        let ids = |rows, page, name| offer(rows, page, name).iter().map(|r: &Row| r.id).collect::<Vec<_>>();
        let rows = || {
            vec![
                row(1, "https://mail.firm.com", "ada", 9),
                row(2, "http://shop.firm.com", "Ada", 1), // old password under the http address
                row(3, "https://shop.firm.com", "ada", 5),
                row(4, "https://www.shop.firm.com", "bob", 1),
                row(5, "https://m.shop.firm.com", "bob", 7),
                row(6, "https://other.com", "ada", 9),
            ]
        };
        assert_eq!(ids(rows(), "https://shop.firm.com", ""), [3, 5]);
        assert_eq!(ids(rows(), "https://shop.firm.com", "BOB"), [5]);
        assert_eq!(ids(rows(), "https://shop.firm.com", "new@x"), [3, 5]);
        assert_eq!(ids(rows(), "https://mail.firm.com", ""), [1]);
        // No login of its own: the rest of the domain, still one per name.
        assert_eq!(ids(rows(), "https://wiki.firm.com", ""), [1, 5]);
    }

    #[test]
    fn save_find_update_delete() {
        let d = tmp("crud");
        let keys = MemKeys::default();
        let mut v = Vault::open(&d, Box::new(keys.clone())).unwrap();
        let id = v.save("https://example.com/login", "ada", "made-up-1").unwrap();
        assert_eq!(v.save("https://example.com", "ada", "made-up-2").unwrap(), id);
        v.save("https://m.example.com", "bob", "x").unwrap();
        assert_eq!(v.password(id).unwrap().as_str(), "made-up-2");
        let names: Vec<_> = v.for_origin("https://example.com", "").unwrap().into_iter().map(|r| r.username).collect();
        assert_eq!(names, ["ada", "bob"]);
        v.update(id, "ada@example.com", None).unwrap();
        assert_eq!(v.password(id).unwrap().as_str(), "made-up-2");
        v.save("https://example.com", "eve", "y").unwrap();
        assert!(v.update(id, "eve", None).unwrap_err().contains("already has"));
        assert_eq!(v.question("https://example.com", "ada@example.com", "made-up-2"), None);
        assert_eq!(v.question("https://example.com", "ada@example.com", "new"), Some(true));
        assert_eq!(v.question("https://example.com", "new", "new"), Some(false));
        assert_eq!(v.question("https://example.com", "", "made-up-2"), None);
        let (csv, n) = v.csv().unwrap();
        assert_eq!(n, 3);
        assert!(csv.contains("example.com,https://example.com,ada@example.com,made-up-2,"));
        drop(v);
        // Nothing in clear on disk, and a swapped origin does not decrypt.
        let raw = std::fs::read(d.join("passwords.db")).unwrap();
        assert!(!raw.windows(9).any(|w| w == b"made-up-2"));
        let c = Connection::open(d.join("passwords.db")).unwrap();
        c.execute("UPDATE logins SET origin='https://evil.example' WHERE id=?", [id]).unwrap();
        drop(c);
        let mut v = Vault::open(&d, Box::new(keys)).unwrap();
        assert!(v.password(id).is_err());
        v.delete(id).unwrap();
        assert_eq!(v.count(), 2);
    }

    #[test]
    fn key_missing_or_denied_never_overwrites() {
        let d = tmp("locked");
        let keys = MemKeys::default();
        let mut v = Vault::open(&d, Box::new(keys.clone())).unwrap();
        let id = v.save("https://a.example", "u", "p").unwrap();
        drop(v);
        keys.1.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut v = Vault::open(&d, Box::new(keys.clone())).unwrap();
        assert_eq!(v.check(), Err(KeyError::Denied));
        assert!(v.save("https://b.example", "u", "p").is_err());
        keys.1.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(v.password(id).unwrap().as_str(), "p"); // allowed on the next try
        drop(v);
        let mut v = Vault::open(&d, Box::new(MemKeys::default())).unwrap();
        assert_eq!(v.check(), Err(KeyError::Missing));
        assert!(v.import(&[login("https://b.example", "u", "p", 1)]).is_err());
        assert_eq!(v.count(), 1);
        v.reset().unwrap();
        assert_eq!(v.count(), 0);
        v.save("https://b.example", "u", "p").unwrap();
        assert!(std::fs::read_dir(&d).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("passwords-unreadable-")));
    }

    #[test]
    fn import_merges() {
        let d = tmp("import");
        let mut v = Vault::open(&d, Box::new(MemKeys::default())).unwrap();
        let n = v
            .import(&[
                login("https://a.example/login", "u", "one", 100),
                login("https://a.example", "u", "two", 200),  // newer: wins
                login("https://a.example", "u", "old", 50),   // older: kept
                login("https://a.example", "u", "two", 0),    // the same
                login("https://b.example", "", "x", 0),
                login("android://x@com.app/", "u", "x", 0),
                login("https://c.example", "u", "", 0),
            ])
            .unwrap();
        assert_eq!(n, Imported { added: 2, updated: 1, present: 1, kept: 1, skipped: 2 });
        let id = v.for_origin("https://a.example", "").unwrap()[0].id;
        assert_eq!(v.password(id).unwrap().as_str(), "two");
    }

    #[test]
    fn settings_and_generator() {
        let d = tmp("settings");
        let v = Vault::open(&d, Box::new(MemKeys::default())).unwrap();
        assert!(v.enabled());
        v.set_enabled(false).unwrap();
        v.set_never("b.example", true).unwrap();
        v.set_never("a.example", true).unwrap();
        v.set_never("b.example", false).unwrap();
        drop(v);
        let v = Vault::open(&d, Box::new(MemKeys::default())).unwrap();
        assert!(!v.enabled());
        assert_eq!(v.never(), ["a.example"]);
        let p = generate(16).unwrap();
        assert_eq!(p.len(), 16);
        assert!(p.chars().any(|c| c.is_lowercase()) && p.chars().any(|c| c.is_uppercase()) && p.chars().any(|c| c.is_ascii_digit()) && p.chars().any(|c| !c.is_alphanumeric()));
        assert_ne!(p.as_str(), generate(16).unwrap().as_str());
    }
}
