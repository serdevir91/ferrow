//! Chrome extension packages (.crx / .zip) for the desktop builds: Web Store ids, CRX headers,
//! a small zip reader and unpacking to a folder that WebView2 (Windows) or Ferrow's own runtime (macOS) loads as an unpacked extension.
//!
//! A Web Store CRX carries the developer's public key. It is written into the unpacked
//! `manifest.json` as `key`, so the extension keeps its Web Store id (storage, messaging and
//! options pages depend on it).

use std::path::{Path, PathBuf};

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// Extension facts read from its manifest after unpacking.
#[derive(Debug, Clone, PartialEq)]
pub struct Unpacked {
    /// Folder name under the extensions root (the Web Store id when known).
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// Options page path inside the extension, if any.
    pub options: Option<String>,
    /// Toolbar popup path inside the extension, if any.
    pub popup: Option<String>,
    pub dir: PathBuf,
}

/// The 32-letter Web Store id in `input` (an id or any Web Store / Chrome store URL).
pub fn store_id(input: &str) -> Option<String> {
    let is_id = |s: &str| s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b));
    let t = input.trim();
    if is_id(t) {
        return Some(t.to_string());
    }
    if !(t.contains("chromewebstore.google.com") || t.contains("chrome.google.com/webstore")) {
        return None;
    }
    t.split(|c| c == '/' || c == '?' || c == '#' || c == '&' || c == '=').find(|s| is_id(s)).map(str::to_string)
}

/// Download URL of the current CRX for a Web Store id.
pub fn download_url(id: &str) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=159.0&acceptformat=crx3&x=id%3D{id}%26uc"
    )
}

/// Chrome extension id of a public key: first 16 bytes of its SHA-256, each nibble as a letter a-p.
pub fn id_of_key(key: &[u8]) -> String {
    Sha256::digest(key)[..16].iter().flat_map(|b| [b >> 4, b & 15]).map(|n| (b'a' + n) as char).collect()
}

/// Splits a package into (verified public key of its id, zip bytes). A plain zip has no key.
///
/// CRX3 only, checked like Chrome does: every proof must verify over the signed header data and
/// the zip, and one of the proven keys must be the key of the id the package names. Without that a
/// file could carry somebody else's public key and take over that extension's id and storage.
pub fn split(bytes: &[u8]) -> Result<(Option<Vec<u8>>, &[u8]), String> {
    const BROKEN: &str = "Broken .crx file.";
    const FORGED: &str = "The signature of this extension is not valid. It may be damaged or changed.";
    if !bytes.starts_with(b"Cr24") {
        return if bytes.starts_with(b"PK") { Ok((None, bytes)) } else { Err("Not a Chrome extension (.crx or .zip).".into()) };
    }
    let le = |i: usize| bytes.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or(BROKEN);
    match le(4)? {
        3 => {
            let header = 12usize.checked_add(le(8)?).and_then(|end| bytes.get(12..end)).ok_or(BROKEN)?;
            let zip = &bytes[12 + header.len()..];
            let fields = proto_fields(header);
            let signed = fields.iter().find(|(f, _)| *f == 10000).map(|(_, v)| *v).ok_or(FORGED)?;
            let id = proto_fields(signed).into_iter().find(|(f, _)| *f == 1).map(|(_, v)| v).ok_or(FORGED)?;
            let mut msg = b"CRX3 SignedData\0".to_vec();
            msg.extend_from_slice(&(signed.len() as u32).to_le_bytes());
            msg.extend_from_slice(signed);
            msg.extend_from_slice(zip);
            let mut own = None;
            for (field, proof) in &fields {
                if *field != 2 && *field != 3 {
                    continue;
                }
                let parts = proto_fields(proof);
                let part = |n: u64| parts.iter().find(|(f, _)| *f == n).map(|(_, v)| *v).unwrap_or_default();
                let (key, sig) = (part(1), part(2));
                let ok = if *field == 2 { crate::verify::rsa_sha256(key, &msg, sig) } else { crate::verify::ecdsa_sha256(key, &msg, sig) };
                if !ok {
                    return Err(FORGED.into());
                }
                if Sha256::digest(key)[..16] == *id {
                    own = Some(key.to_vec());
                }
            }
            own.map(|k| (Some(k), zip)).ok_or_else(|| FORGED.into())
        }
        2 => Err("This extension uses an old package format (CRX2) that is no longer safe to install.".into()),
        v => Err(format!("Unsupported .crx version {v}.")),
    }
}

/// Length-delimited fields of a protobuf message (other wire types are skipped).
fn proto_fields(mut b: &[u8]) -> Vec<(u64, &[u8])> {
    fn varint(b: &mut &[u8]) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (&x, rest) = b.split_first()?;
            *b = rest;
            v |= u64::from(x & 0x7f) << shift;
            if x & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    let mut out = Vec::new();
    while let Some(tag) = varint(&mut b) {
        let (field, wire) = (tag >> 3, tag & 7);
        match wire {
            0 => {
                if varint(&mut b).is_none() {
                    break;
                }
            }
            1 => b = b.get(8..).unwrap_or_default(),
            5 => b = b.get(4..).unwrap_or_default(),
            2 => {
                let Some(len) = varint(&mut b) else { break };
                let Some(v) = b.get(..len as usize) else { break };
                out.push((field, v));
                b = &b[len as usize..];
            }
            _ => break,
        }
    }
    out
}

/// Limits of a package: a small file must not unpack into all the memory.
const MAX_FILE: usize = 256 << 20;
const MAX_TOTAL: usize = 512 << 20;

/// Files of a zip archive as (path, contents). Stored and deflated entries; no zip64. At most
/// 65 535 entries (the format's own limit), 256 MB per file and 512 MB in total.
pub fn unzip(zip: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let u16le = |i: usize| zip.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or("Broken zip.");
    let u32le = |i: usize| zip.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or("Broken zip.");
    let eocd = (0..zip.len().saturating_sub(21)).rev().find(|&i| zip[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06])).ok_or("Broken zip: no directory.")?;
    let count = u16le(eocd + 10)?;
    let mut p = u32le(eocd + 16)?;
    let mut files = Vec::new();
    let mut total = 0usize;
    for _ in 0..count {
        if !zip.get(p..).is_some_and(|b| b.starts_with(&[0x50, 0x4b, 0x01, 0x02])) {
            return Err("Broken zip directory.".into());
        }
        let method = u16le(p + 10)?;
        let csize = u32le(p + 20)?;
        let (nlen, elen, clen) = (u16le(p + 28)?, u16le(p + 30)?, u16le(p + 32)?);
        let local = u32le(p + 42)?;
        let name = String::from_utf8_lossy(zip.get(p + 46..p + 46 + nlen).ok_or("Broken zip.")?).replace('\\', "/");
        p += 46 + nlen + elen + clen;
        if name.ends_with('/') {
            continue;
        }
        if name.starts_with('/') || name.contains(':') || name.split('/').any(|s| s == "..") {
            return Err(format!("Unsafe path in extension: {name}"));
        }
        let start = local + 30 + u16le(local + 26)? + u16le(local + 28)?;
        let data = zip.get(start..start + csize).ok_or("Broken zip entry.")?;
        let body = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_FILE.min(MAX_TOTAL - total)).map_err(|_| format!("Cannot unpack {name}."))?,
            m => return Err(format!("Unsupported zip method {m} in {name}.")),
        };
        total += body.len();
        if total > MAX_TOTAL {
            return Err("This package is too large.".into());
        }
        files.push((name, body));
    }
    Ok(files)
}

fn json(bytes: &[u8]) -> Option<serde_json::Value> {
    let s = String::from_utf8_lossy(bytes);
    serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()
}

/// Files of a package with `manifest.json` at the root (its Web Store key written in) and the id.
fn prepare(bytes: &[u8], store: Option<&str>) -> Result<(String, serde_json::Value, Vec<(String, Vec<u8>)>), String> {
    let (key, zip) = split(bytes)?;
    let mut files = unzip(zip)?;
    // Some packers put everything in one top folder; strip it so manifest.json is at the root.
    if !files.iter().any(|(n, _)| n == "manifest.json") {
        let top = files.iter().find(|(n, _)| n.ends_with("/manifest.json") && n.matches('/').count() == 1).map(|(n, _)| n.trim_end_matches("manifest.json").to_string());
        let Some(top) = top else { return Err("No manifest.json: not a Chrome extension.".into()) };
        files = files.into_iter().filter_map(|(n, b)| n.strip_prefix(&top).map(|s| (s.to_string(), b))).collect();
    }
    let mi = files.iter().position(|(n, _)| n == "manifest.json").ok_or("No manifest.json.")?;
    let mut manifest = json(&files[mi].1).ok_or("manifest.json is not valid JSON.")?;
    let id = match (&key, store) {
        (Some(k), _) => id_of_key(k),
        (None, Some(_)) => return Err("This file is not the signed Chrome Web Store package.".into()),
        (None, None) => id_of_key(&Sha256::digest(bytes)),
    };
    if store.is_some_and(|s| s != id) {
        return Err("This package belongs to another extension.".into());
    }
    if let Some(obj) = manifest.as_object_mut() {
        // Only a key that signed the package may name its id (a zip's own `key` proves nothing).
        obj.remove("key");
        if let Some(k) = &key {
            obj.insert("key".into(), base64::engine::general_purpose::STANDARD.encode(k).into());
        }
    }
    files[mi].1 = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    Ok((id, manifest, files))
}

/// Reads a package without writing anything: its id and manifest (for the install question).
/// The manifest's `__MSG_` strings are resolved from the package's `_locales`.
pub fn inspect(bytes: &[u8], store: Option<&str>) -> Result<(String, serde_json::Value), String> {
    let (id, mut manifest, files) = prepare(bytes, store)?;
    let locale = manifest.get("default_locale").and_then(|l| l.as_str()).unwrap_or("en").to_string();
    let msgs = [locale.as_str(), "en", "en_US"].iter().find_map(|l| {
        let f = files.iter().find(|(n, _)| n.eq_ignore_ascii_case(&format!("_locales/{l}/messages.json")))?;
        json(&f.1)
    });
    if let (Some(serde_json::Value::Object(msgs)), Some(obj)) = (msgs, manifest.as_object_mut()) {
        for k in ["name", "description"] {
            let Some(key) = obj.get(k).and_then(|v| v.as_str()).and_then(|v| v.strip_prefix("__MSG_")).and_then(|r| r.strip_suffix("__")).map(str::to_string) else { continue };
            if let Some(m) = msgs.iter().find(|(n, _)| n.eq_ignore_ascii_case(&key)).and_then(|(_, v)| v.get("message")?.as_str()) {
                obj.insert(k.into(), m.into());
            }
        }
    }
    Ok((id, manifest))
}

/// Unpacks a .crx or .zip into `root/<id>/`, replacing an older copy. `store` is the Web Store id
/// it came from, if any; its matching public key goes into the manifest as `key`.
pub fn unpack(bytes: &[u8], store: Option<&str>, root: &Path) -> Result<Unpacked, String> {
    let (id, _, files) = prepare(bytes, store)?;
    let dir = root.join(&id);
    let tmp = root.join(format!("{id}.new"));
    let _ = std::fs::remove_dir_all(&tmp);
    write_files(&tmp, &files)?;
    let old = root.join(format!("{id}.old"));
    let _ = std::fs::remove_dir_all(&old);
    // Move the old copy aside first, so a failed swap can put it back.
    if dir.exists() {
        std::fs::rename(&dir, &old).map_err(|e| e.to_string())?;
    }
    if let Err(e) = std::fs::rename(&tmp, &dir) {
        let _ = std::fs::rename(&old, &dir);
        return Err(e.to_string());
    }
    let _ = std::fs::remove_dir_all(&old);
    read(&dir).ok_or_else(|| "Unpacked, but manifest.json is unreadable.".into())
}

/// Writes a newer package over an installed folder that an engine keeps using (WebView2 on
/// Windows holds the folder of an installed extension): files are overwritten in place and files
/// the new version no longer has are deleted.
pub fn unpack_in_place(bytes: &[u8], store: Option<&str>, root: &Path) -> Result<Unpacked, String> {
    let (id, _, files) = prepare(bytes, store)?;
    let dir = root.join(&id);
    write_files(&dir, &files)?;
    let keep: std::collections::HashSet<PathBuf> = files.iter().map(|(n, _)| dir.join(n)).collect();
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { walk(&p, out) } else { out.push(p) }
        }
    }
    let mut all = Vec::new();
    walk(&dir, &mut all);
    for p in all {
        if !keep.contains(&p) {
            let _ = std::fs::remove_file(p);
        }
    }
    read(&dir).ok_or_else(|| "Unpacked, but manifest.json is unreadable.".into())
}

fn write_files(dir: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    for (name, body) in files {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, body).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Reads an unpacked extension folder.
pub fn read(dir: &Path) -> Option<Unpacked> {
    let m = json(&std::fs::read(dir.join("manifest.json")).ok()?)?;
    let s = |k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    // "__MSG_appName__" names come from _locales/<default_locale>/messages.json.
    let msg = |v: String| -> String {
        let Some(key) = v.strip_prefix("__MSG_").and_then(|r| r.strip_suffix("__")) else { return v };
        let locale = m.get("default_locale").and_then(|l| l.as_str()).unwrap_or("en");
        let found = [locale, "en", "en_US"].iter().find_map(|l| {
            let msgs = json(&std::fs::read(dir.join("_locales").join(l).join("messages.json")).ok()?)?;
            let obj = msgs.as_object()?;
            obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).and_then(|(_, v)| v.get("message")?.as_str().map(str::to_string))
        });
        found.unwrap_or(v)
    };
    let options = m.get("options_ui").and_then(|o| o.get("page")).or_else(|| m.get("options_page")).and_then(|v| v.as_str()).map(str::to_string);
    let popup = ["action", "browser_action", "page_action"].iter().find_map(|k| m.get(*k)?.get("default_popup")?.as_str().map(str::to_string));
    Some(Unpacked {
        id: dir.file_name()?.to_string_lossy().into_owned(),
        name: msg(s("name")),
        version: s("version"),
        description: msg(s("description")),
        options,
        popup,
        dir: dir.to_path_buf(),
    })
}

/// All unpacked extensions under `root`, by name.
pub fn list(root: &Path) -> Vec<Unpacked> {
    let mut v: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            e.path().is_dir() && !n.ends_with(".new") && !n.ends_with(".old")
        })
        .filter_map(|e| read(&e.path()))
        .collect();
    v.sort_by_key(|u| u.name.to_lowercase());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal zip with one deflated and one stored entry.
    fn zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let (mut out, mut central) = (Vec::new(), Vec::new());
        for (name, body, deflate) in entries {
            let data = if *deflate { miniz_oxide::deflate::compress_to_vec(body, 6) } else { body.to_vec() };
            let offset = out.len() as u32;
            let method: u16 = if *deflate { 8 } else { 0 };
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 8]); // time, date, crc
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&data);
            central.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]); // extra, comment, disk, internal attr, external attr
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    fn field(n: u64, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for mut v in [n << 3 | 2, body.len() as u64] {
            while v > 0x7f {
                out.push(v as u8 | 0x80);
                v >>= 7;
            }
            out.push(v as u8);
        }
        out.extend_from_slice(body);
        out
    }

    /// An ECDSA P-256 key as (key pair, SubjectPublicKeyInfo).
    fn key() -> (ring::signature::EcdsaKeyPair, Vec<u8>) {
        use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING as ALG};
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ALG, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ALG, pkcs8.as_ref(), &rng).unwrap();
        // SEQ { SEQ { ecPublicKey, prime256v1 }, BIT STRING } header of every P-256 key.
        let mut spki = vec![0x30, 0x59, 0x30, 0x13, 6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1, 6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7, 3, 0x42, 0];
        spki.extend_from_slice(pair.public_key().as_ref());
        (pair, spki)
    }

    /// CRX3 around `zip` signed by `pair`, naming the id of `id_key`.
    fn crx3(pair: &ring::signature::EcdsaKeyPair, spki: &[u8], id_key: &[u8], zip: &[u8]) -> Vec<u8> {
        let signed = field(1, &Sha256::digest(id_key)[..16]);
        let mut msg = b"CRX3 SignedData\0".to_vec();
        msg.extend_from_slice(&(signed.len() as u32).to_le_bytes());
        msg.extend_from_slice(&signed);
        msg.extend_from_slice(zip);
        let sig = pair.sign(&ring::rand::SystemRandom::new(), &msg).unwrap();
        let mut header = field(3, &[field(1, spki), field(2, sig.as_ref())].concat());
        header.extend(field(10000, &signed));
        let mut out = b"Cr24".to_vec();
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(zip);
        out
    }

    #[test]
    fn refuses_forged_packages() {
        let z = zip(&[("manifest.json", br#"{"manifest_version":3,"name":"A","version":"1","key":"c3RvbGVu"}"#, false)]);
        let ((pair, spki), (_, victim)) = (key(), key());
        let good = crx3(&pair, &spki, &spki, &z);
        assert_eq!(split(&good).unwrap().0.as_deref(), Some(&spki[..]));
        // One changed byte in the zip.
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(split(&bad).unwrap_err().contains("signature"));
        // Somebody else's id, or somebody else's key next to our signature.
        assert!(split(&crx3(&pair, &spki, &victim, &z)).unwrap_err().contains("signature"));
        assert!(split(&crx3(&pair, &victim, &victim, &z)).unwrap_err().contains("signature"));
        // Expected from the store under another id; a zip or CRX2 is no store package.
        assert!(prepare(&good, Some(&id_of_key(&victim))).unwrap_err().contains("another extension"));
        assert!(prepare(&z, Some(&id_of_key(&spki))).is_err());
        assert!(split(b"Cr24\x02\0\0\0\0\0\0\0\0\0\0\0").is_err());
        // The `key` of an unsigned zip is dropped: it would give the folder another extension's id.
        assert!(prepare(&z, None).unwrap().1.get("key").is_none());
        // Cut files do not panic.
        for n in 0..good.len().min(400) {
            let _ = split(&good[..n]);
        }
    }

    /// A real package: `FERROW_CRX=<file> FERROW_CRX_ID=<store id> cargo test -p ferrow-core real_crx -- --ignored`.
    #[test]
    #[ignore]
    fn real_crx() {
        let (file, id) = (std::env::var("FERROW_CRX").unwrap(), std::env::var("FERROW_CRX_ID").unwrap());
        let (got, m) = inspect(&std::fs::read(file).unwrap(), Some(&id)).unwrap();
        assert_eq!(got, id);
        println!("{} {}", m["name"], m["version"]);
    }

    #[test]
    fn store_ids() {
        let id = "cjpalhdlnbpafiamejdnhcphjbkeiagm";
        assert_eq!(store_id(id).as_deref(), Some(id));
        assert_eq!(store_id(&format!("https://chromewebstore.google.com/detail/ublock-origin/{id}?hl=en")).as_deref(), Some(id));
        assert_eq!(store_id(&format!("https://chrome.google.com/webstore/detail/x/{id}")).as_deref(), Some(id));
        assert_eq!(store_id("https://example.com/cjpalhdlnbpafiamejdnhcphjbkeiagm"), None);
        assert_eq!(id_of_key(b"k").len(), 32);
    }

    #[test]
    fn unpacks_crx_with_key_and_locale_name() {
        let manifest = br#"{"manifest_version":3,"name":"__MSG_appName__","version":"1.2","default_locale":"en","options_page":"opt.html","action":{"default_popup":"pop.html"}}"#;
        let z = zip(&[
            ("manifest.json", manifest, true),
            ("_locales/en/messages.json", br#"{"appName":{"message":"Test Ext"}}"#, false),
            ("js/a.js", b"console.log(1)", true),
        ]);
        let (pair, key) = key();
        let id = id_of_key(&key);
        let crx3 = |key: &[u8], z: &[u8]| crx3(&pair, key, key, z);
        let root = std::env::temp_dir().join(format!("ferrow-crx-test-{}", std::process::id()));
        let u = unpack(&crx3(&key, &z), Some(&id), &root).unwrap();
        assert_eq!((u.id.as_str(), u.name.as_str(), u.version.as_str()), (id.as_str(), "Test Ext", "1.2"));
        assert_eq!((u.options.as_deref(), u.popup.as_deref()), (Some("opt.html"), Some("pop.html")));
        assert_eq!(std::fs::read_to_string(u.dir.join("js/a.js")).unwrap(), "console.log(1)");
        let m = json(&std::fs::read(u.dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(m["key"].as_str().unwrap(), base64::engine::general_purpose::STANDARD.encode(&key));
        assert_eq!(list(&root).len(), 1);
        let (iid, m) = inspect(&crx3(&key, &z), Some(&id)).unwrap();
        assert_eq!((iid.as_str(), m["name"].as_str()), (id.as_str(), Some("Test Ext")));
        // A newer version written in place drops files it no longer has.
        let z2 = zip(&[("manifest.json", br#"{"manifest_version":3,"name":"T2","version":"1.3"}"#, true)]);
        let u2 = unpack_in_place(&crx3(&key, &z2), Some(&id), &root).unwrap();
        assert_eq!(u2.version, "1.3");
        assert!(!u2.dir.join("js/a.js").exists());
        let u3 = unpack(&crx3(&key, &z), Some(&id), &root).unwrap();
        assert_eq!(u3.version, "1.2");
        assert_eq!(list(&root).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_unsafe_paths() {
        let z = zip(&[("manifest.json", b"{}", false), ("../evil.js", b"x", false)]);
        assert!(unzip(&z).unwrap_err().contains("Unsafe"));
        assert!(split(b"hello").is_err());
    }
}
