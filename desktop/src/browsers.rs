//! Bookmarks, history and passwords of the other browsers on this computer: finds them and their
//! profiles, and reads private copies of their files (never the live databases, never writing).
//!
//! A sandboxed build cannot read other apps' folders, so this module is left out there (feature
//! `mas`) and the Import page offers files only.
//!
//! Chromium passwords: macOS keeps the key in the Keychain ("<Browser> Safe Storage") and shows
//! its own dialog; Windows keeps it DPAPI-protected in `Local State`. Passwords with app-bound
//! encryption (`v20`, Windows) belong to the browser alone: they are counted, not opened, and the
//! user gets the CSV export steps. Firefox keeps its own format: CSV as well.

use std::path::{Path, PathBuf};

use serde_json::Value;
use zeroize::Zeroizing;

use crate::import::{self, Data, DbCopy};
use crate::vault::{KeyError, NewLogin, Secret};

#[derive(Clone, Copy, PartialEq)]
enum Family {
    Chromium,
    Firefox,
}

struct Known {
    id: &'static str,
    name: &'static str,
    family: Family,
    /// Folder under Application Support (macOS).
    mac: &'static str,
    /// Folder under Local AppData, or Roaming with a leading `~` (Windows).
    win: &'static str,
    /// Keychain account; the service is "<account> Safe Storage".
    #[cfg_attr(windows, allow(dead_code))]
    safe: &'static str,
    /// How to export passwords there.
    export: &'static str,
}

const KNOWN: [Known; 6] = [
    Known { id: "chrome", name: "Google Chrome", family: Family::Chromium, mac: "Google/Chrome", win: "Google/Chrome/User Data", safe: "Chrome", export: "open chrome://password-manager/settings and press Download file next to Export passwords" },
    Known { id: "edge", name: "Microsoft Edge", family: Family::Chromium, mac: "Microsoft Edge", win: "Microsoft/Edge/User Data", safe: "Microsoft Edge", export: "open edge://settings/passwords, then the ⋯ menu above the list, then Export passwords" },
    Known { id: "vivaldi", name: "Vivaldi", family: Family::Chromium, mac: "Vivaldi", win: "Vivaldi/User Data", safe: "Vivaldi", export: "open vivaldi://password-manager/settings and press Download file next to Export passwords" },
    Known { id: "brave", name: "Brave", family: Family::Chromium, mac: "BraveSoftware/Brave-Browser", win: "BraveSoftware/Brave-Browser/User Data", safe: "Brave", export: "open brave://password-manager/settings and press Download file next to Export passwords" },
    Known { id: "opera", name: "Opera", family: Family::Chromium, mac: "com.operasoftware.Opera", win: "~Opera Software/Opera Stable", safe: "Opera", export: "open opera://password-manager/settings and press Download file next to Export passwords" },
    Known { id: "firefox", name: "Firefox", family: Family::Firefox, mac: "Firefox", win: "~Mozilla/Firefox", safe: "", export: "open about:logins, then the ⋯ menu at the top right, then Export passwords" },
];

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Profile {
    /// Folder name inside the browser's folder ("" = the folder itself).
    pub dir: String,
    pub name: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Browser {
    pub id: &'static str,
    pub name: &'static str,
    /// Passwords can be read here; otherwise only through `export` steps.
    pub passwords: bool,
    pub export: &'static str,
    pub profiles: Vec<Profile>,
}

#[derive(Clone, Copy, Debug)]
pub struct Kinds {
    pub bookmarks: bool,
    pub history: bool,
    pub passwords: bool,
}

/// Folder of a browser. Test runs look only under `FERROW_IMPORT_ROOT`, never at real profiles.
fn root(k: &Known) -> Option<PathBuf> {
    let rel = if cfg!(windows) { k.win } else { k.mac };
    if crate::secure::testing() {
        return std::env::var_os("FERROW_IMPORT_ROOT").map(|r| PathBuf::from(r).join(rel.trim_start_matches('~')));
    }
    match rel.strip_prefix('~') {
        Some(r) => dirs::config_dir().map(|d| d.join(r)), // Roaming AppData
        None if cfg!(windows) => dirs::data_local_dir().map(|d| d.join(rel)),
        None => dirs::data_dir().map(|d| d.join(rel)),
    }
}

fn json(p: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

/// Browsers with at least one profile, in a fixed order.
pub fn installed() -> Vec<Browser> {
    KNOWN
        .iter()
        .filter_map(|k| {
            let profiles = match k.family {
                Family::Chromium => chromium_profiles(&root(k)?),
                Family::Firefox => firefox_profiles(&root(k)?),
            };
            (!profiles.is_empty()).then_some(Browser { id: k.id, name: k.name, passwords: k.family == Family::Chromium, export: k.export, profiles })
        })
        .collect()
}

/// One folder name: never a path out of the browser's folder.
fn plain_name(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\\', ':'])
}

fn chromium_profiles(root: &Path) -> Vec<Profile> {
    let used = |d: &Path| ["History", "Bookmarks", "Login Data"].iter().any(|f| d.join(f).is_file());
    let state = json(&root.join("Local State"));
    let names = state.as_ref().and_then(|s| s.pointer("/profile/info_cache")).and_then(Value::as_object);
    let mut out: Vec<Profile> = match std::fs::read_dir(root) {
        Ok(l) => l
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| (n == "Default" || n.starts_with("Profile ") || names.is_some_and(|m| m.contains_key(n))) && plain_name(n) && used(&root.join(n)))
            .map(|n| {
                let name = names.and_then(|m| m.get(&n)).and_then(|p| p.get("name")).and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(&n).to_string();
                Profile { dir: n, name }
            })
            .collect(),
        Err(_) => return Vec::new(),
    };
    out.sort_by(|a, b| (a.dir != "Default", &a.dir).cmp(&(b.dir != "Default", &b.dir)));
    // Opera keeps its first profile in the folder itself.
    if used(root) {
        out.insert(0, Profile { dir: String::new(), name: "Default".into() });
    }
    out
}

/// `profiles.ini`: sections `[Profile0]` with Name, IsRelative and Path.
fn firefox_profiles(root: &Path) -> Vec<Profile> {
    let Ok(ini) = std::fs::read_to_string(root.join("profiles.ini")) else { return Vec::new() };
    let mut out = Vec::new();
    for sec in ini.split("\n[") {
        if !sec.trim_start_matches('[').starts_with("Profile") {
            continue;
        }
        let get = |k: &str| sec.lines().find_map(|l| l.trim().strip_prefix(k)?.strip_prefix('=')).unwrap_or("");
        let (name, path) = (get("Name"), get("Path"));
        // Only profiles inside Firefox's own folder.
        if get("IsRelative") == "0" || !path.split('/').all(plain_name) || !root.join(path).join("places.sqlite").is_file() {
            continue;
        }
        out.push(Profile { dir: path.to_string(), name: if name.is_empty() { path.to_string() } else { name.to_string() } });
    }
    out
}

/// Reads `kinds` from a profile found by [`installed`]. Asks the system for the password key only
/// when passwords are wanted. Blocks. `progress` gets a short line before each part.
pub fn read(id: &str, dir: &str, kinds: Kinds, tmp: &Path, progress: &dyn Fn(&str)) -> Result<Data, String> {
    let k = KNOWN.iter().find(|k| k.id == id).ok_or("Unknown browser.")?;
    let root = root(k).ok_or("This browser was not found.")?;
    let profiles = if k.family == Family::Chromium { chromium_profiles(&root) } else { firefox_profiles(&root) };
    if !profiles.iter().any(|p| p.dir == dir) {
        return Err(format!("This {} profile was not found.", k.name));
    }
    let p = if dir.is_empty() { root.clone() } else { root.join(dir) };
    let mut d = Data::default();
    if k.family == Family::Firefox {
        let c = DbCopy::open(&p.join("places.sqlite"), tmp)?;
        if kinds.bookmarks {
            progress("Reading bookmarks…");
            let mut x = import::firefox_bookmarks(&c)?;
            d.skipped += x.skipped;
            d.bookmarks.append(&mut x.bookmarks);
        }
        if kinds.history {
            progress("Reading history…");
            d.history = import::firefox_history(&c)?.history;
        }
        return Ok(d);
    }
    if kinds.bookmarks {
        progress("Reading bookmarks…");
        if let Some(j) = json(&p.join("Bookmarks")) {
            let x = import::chrome_bookmarks(&j);
            d.skipped += x.skipped;
            d.bookmarks = x.bookmarks;
        }
    }
    if kinds.history && p.join("History").is_file() {
        progress("Reading history…");
        d.history = import::chromium_history(&DbCopy::open(&p.join("History"), tmp)?)?.history;
    }
    if kinds.passwords {
        progress("Reading passwords…");
        chromium_passwords(k, &root, &p, tmp, &mut d)?;
    }
    Ok(d)
}

struct Raw {
    url: String,
    user: String,
    blob: Zeroizing<Vec<u8>>,
    created: i64,
    used: i64,
    changed: i64,
}

fn chromium_passwords(k: &Known, root: &Path, p: &Path, tmp: &Path, d: &mut Data) -> Result<(), String> {
    let mut raw = Vec::new();
    // The second file holds the passwords of a signed-in Google or Microsoft account.
    for f in ["Login Data", "Login Data For Account"] {
        if p.join(f).is_file() {
            raw.append(&mut login_rows(&DbCopy::open(&p.join(f), tmp)?)?);
        }
    }
    let steps = format!("In {}, {}. Then pick that CSV file under \"From files\".", k.name, k.export);
    if raw.iter().any(|r| version(&r.blob) == Some(b"v10") || (cfg!(windows) && version(&r.blob).is_none())) {
        match os_key(k, root) {
            Ok(key) => {
                for r in raw.iter().filter(|r| version(&r.blob) != Some(b"v20")) {
                    match open_password(&key, &r.blob) {
                        Some(pw) if pw.is_empty() => d.skipped += 1,
                        Some(pw) if crate::vault::origin(&r.url).is_some() => {
                            d.logins.push(NewLogin { url: r.url.clone(), username: r.user.clone(), password: pw, created: r.created, used: r.used, changed: r.changed })
                        }
                        Some(_) => d.skipped += 1,
                        None => d.unreadable += 1,
                    }
                }
            }
            Err(e) => {
                let why = match e {
                    KeyError::Denied => format!("Passwords were not imported: {} did not get access to {}'s password key. Import again and allow it, or use a CSV file.", "Ferrow", k.name),
                    KeyError::Missing => format!("Passwords were not imported: the key {} protects them with was not found.", k.name),
                    KeyError::Other(e) => format!("Passwords were not imported: {e}."),
                };
                d.notes_for_user.push(format!("{why} {steps}"));
            }
        }
    }
    d.app_bound = raw.iter().filter(|r| version(&r.blob) == Some(b"v20")).count();
    if d.app_bound > 0 {
        d.notes_for_user.push(format!(
            "{} passwords are locked to {} by Windows (app-bound encryption); no other app can read them. {steps}",
            d.app_bound, k.name
        ));
    } else if d.unreadable > 0 {
        d.notes_for_user.push(format!("{} passwords could not be opened. {steps}", d.unreadable));
    }
    Ok(())
}

fn login_rows(c: &DbCopy) -> Result<Vec<Raw>, String> {
    let e = |e: rusqlite::Error| format!("The password database could not be read: {e}");
    // Older versions miss some of the time columns.
    let cols: Vec<String> = c.db().prepare("SELECT name FROM pragma_table_info('logins')").map_err(e)?.query_map([], |r| r.get(0)).map_err(e)?.flatten().collect();
    let col = |n: &'static str| if cols.iter().any(|c| c == n) { n } else { "0" };
    let sql = format!(
        "SELECT origin_url,username_value,password_value,{},{},{} FROM logins WHERE blacklisted_by_user=0 AND length(password_value)>0",
        col("date_created"),
        col("date_last_used"),
        col("date_password_modified")
    );
    let mut st = c.db().prepare(&sql).map_err(e)?;
    let ms = |t: Option<i64>| import::chrome_time(t.unwrap_or(0)) as i64 * 1000;
    let rows = st
        .query_map([], |r| {
            Ok(Raw {
                url: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                user: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                blob: Zeroizing::new(r.get(2)?),
                created: ms(r.get(3)?),
                used: ms(r.get(4)?),
                changed: ms(r.get(5)?),
            })
        })
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?;
    Ok(rows)
}

// ------------------------------------------------------------------ Chromium's os_crypt

/// `v10`, `v20`; None = no version mark.
fn version(b: &[u8]) -> Option<&[u8; 3]> {
    let v: &[u8; 3] = b.get(..3)?.try_into().ok()?;
    (v[0] == b'v' && v[1].is_ascii_digit() && v[2].is_ascii_digit()).then_some(v)
}

/// The key `v10` passwords are encrypted with, in the form each system's format uses.
struct OsKey {
    #[cfg_attr(windows, allow(dead_code))]
    cbc: Zeroizing<[u8; 16]>,
    #[cfg_attr(not(windows), allow(dead_code))]
    gcm: Zeroizing<Vec<u8>>,
}

#[cfg(not(windows))]
fn os_key(k: &Known, _root: &Path) -> Result<OsKey, KeyError> {
    let service = format!("{} Safe Storage", k.safe);
    let secret: Secret = if crate::secure::testing() {
        let f = std::env::var_os("FERROW_IMPORT_ROOT").map(|r| PathBuf::from(r).join(format!("{service}.secret"))).ok_or(KeyError::Missing)?;
        Zeroizing::new(std::fs::read_to_string(f).map_err(|_| KeyError::Denied)?.trim().to_string())
    } else {
        #[cfg(target_os = "macos")]
        {
            crate::secure::safe_storage(&service, k.safe)?
        }
        #[cfg(not(target_os = "macos"))]
        return Err(KeyError::Missing);
    };
    Ok(mac_key(&secret))
}

/// macOS: AES-128 key from the Keychain secret (PBKDF2-HMAC-SHA1, "saltysalt", 1003 rounds).
#[cfg_attr(windows, allow(dead_code))]
fn mac_key(secret: &str) -> OsKey {
    let mut key = Zeroizing::new([0u8; 16]);
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(secret.as_bytes(), b"saltysalt", 1003, key.as_mut_slice());
    OsKey { cbc: key, gcm: Zeroizing::default() }
}

/// Windows: the key in `Local State`, protected for this Windows user.
#[cfg(windows)]
fn os_key(_k: &Known, root: &Path) -> Result<OsKey, KeyError> {
    use base64::Engine;
    let state = json(&root.join("Local State")).ok_or(KeyError::Missing)?;
    let b64 = state.pointer("/os_crypt/encrypted_key").and_then(Value::as_str).ok_or(KeyError::Missing)?;
    let raw = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| KeyError::Missing)?;
    let gcm = crate::secure::unprotect(raw.strip_prefix(b"DPAPI").ok_or(KeyError::Missing)?)?;
    Ok(OsKey { cbc: Zeroizing::default(), gcm })
}

fn text(b: Zeroizing<Vec<u8>>) -> Option<Secret> {
    std::str::from_utf8(&b).ok().map(|s| Zeroizing::new(s.to_string()))
}

fn open_password(key: &OsKey, blob: &Zeroizing<Vec<u8>>) -> Option<Secret> {
    match version(blob) {
        Some(b"v10") if cfg!(windows) => text(open_gcm(&key.gcm, &blob[3..])?),
        Some(b"v10") => text(open_cbc(&key.cbc, &blob[3..])?),
        Some(_) => None,
        // From before Chromium encrypted with its own key: DPAPI on Windows, plain text elsewhere.
        #[cfg(windows)]
        None => text(crate::secure::unprotect(blob).ok()?),
        #[cfg(not(windows))]
        None => text(blob.clone()),
    }
}

/// Windows `v10`: 12-byte nonce, AES-256-GCM.
fn open_gcm(key: &[u8], b: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    use aes_gcm::aead::{Aead, KeyInit};
    if b.len() < 12 + 16 {
        return None;
    }
    let c = aes_gcm::Aes256Gcm::new_from_slice(key).ok()?;
    c.decrypt(aes_gcm::Nonce::from_slice(&b[..12]), &b[12..]).ok().map(Zeroizing::new)
}

/// macOS `v10`: AES-128-CBC, IV of 16 spaces, PKCS#7 padding.
fn open_cbc(key: &[u8; 16], b: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    use aes::cipher::{BlockDecrypt, KeyInit};
    if b.is_empty() || b.len() % 16 != 0 {
        return None;
    }
    let c = aes::Aes128::new(key.into());
    let mut out = Zeroizing::new(Vec::with_capacity(b.len()));
    let mut prev = [b' '; 16];
    for chunk in b.chunks_exact(16) {
        let mut block = aes::Block::clone_from_slice(chunk);
        c.decrypt_block(&mut block);
        out.extend(block.iter().zip(prev).map(|(a, p)| a ^ p));
        prev.copy_from_slice(chunk);
    }
    let pad = *out.last()? as usize;
    if pad == 0 || pad > 16 || !out[out.len() - pad..].iter().all(|x| *x as usize == pad) {
        return None;
    }
    let n = out.len() - pad;
    out.truncate(n);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake browser folders made by `scripts/import_fixtures.py` (Python, OpenSSL).
    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/import")
    }

    #[test]
    fn finds_profiles() {
        let p = chromium_profiles(&fixtures().join("Google/Chrome"));
        assert_eq!(p, [Profile { dir: "Default".into(), name: "Ada".into() }, Profile { dir: "Profile 1".into(), name: "Work".into() }]);
        let p = firefox_profiles(&fixtures().join("Firefox"));
        assert_eq!(p, [Profile { dir: "Profiles/abc.default-release".into(), name: "default-release".into() }]);
        assert!(chromium_profiles(Path::new("/nowhere")).is_empty());
    }

    #[test]
    fn reads_history_with_write_ahead_log() {
        let tmp = crate::vault::tests::tmp("browsers-history");
        let src = fixtures().join("Google/Chrome/Default/History");
        let before = std::fs::read(&src).unwrap();
        let c = DbCopy::open(&src, &tmp).unwrap();
        let h = import::chromium_history(&c).unwrap();
        drop(c);
        // One page is only in the -wal file, one is hidden, one is a browser page.
        assert_eq!(h.history.iter().map(|e| e.url.as_str()).collect::<Vec<_>>(), ["https://wal.example/", "https://news.example/"]);
        assert_eq!((h.history[1].time, h.skipped), (1700000000, 1));
        assert_eq!(std::fs::read(&src).unwrap(), before);
        assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0, "the copy is deleted");
    }

    #[test]
    fn opens_mac_passwords() {
        let tmp = crate::vault::tests::tmp("browsers-mac");
        let rows = login_rows(&DbCopy::open(&fixtures().join("Google/Chrome/Default/Login Data"), &tmp).unwrap()).unwrap();
        assert_eq!(rows.len(), 3, "never-save entries are left out");
        let key = mac_key("fake-safe-storage-secret");
        let pw: Vec<_> = rows.iter().map(|r| open_cbc(&key.cbc, &r.blob[3..]).and_then(text).map(|s| s.to_string())).collect();
        assert_eq!(pw, [Some("fake-pässword-1".into()), Some("sixteen-bytes-ok".into()), Some("app".into())]);
        assert_eq!(rows[0].changed, 1700000000000);
        let wrong = mac_key("another secret");
        assert!(rows.iter().all(|r| open_cbc(&wrong.cbc, &r.blob[3..]).and_then(text).is_none()));
    }

    #[test]
    fn opens_windows_passwords_but_not_app_bound_ones() {
        let tmp = crate::vault::tests::tmp("browsers-win");
        let rows = login_rows(&DbCopy::open(&fixtures().join("Windows Login Data"), &tmp).unwrap()).unwrap();
        assert_eq!(rows.iter().map(|r| version(&r.blob)).collect::<Vec<_>>(), [Some(b"v10"), Some(b"v20")]);
        assert_eq!(open_gcm(&[9; 32], &rows[0].blob[3..]).and_then(text).unwrap().as_str(), "fake-windows-1");
        assert!(open_password(&OsKey { cbc: Zeroizing::default(), gcm: Zeroizing::new(vec![9; 32]) }, &rows[1].blob).is_none());
    }

    #[test]
    fn firefox_places() {
        let tmp = crate::vault::tests::tmp("browsers-ff");
        let c = DbCopy::open(&fixtures().join("Firefox/Profiles/abc.default-release/places.sqlite"), &tmp).unwrap();
        let b = import::firefox_bookmarks(&c).unwrap();
        assert_eq!(b.bookmarks.iter().map(|e| (e.url.as_str(), e.title.as_str())).collect::<Vec<_>>(), [("https://fox.example/", "Fox")]);
        assert_eq!(import::firefox_history(&c).unwrap().history.len(), 1);
    }
}
