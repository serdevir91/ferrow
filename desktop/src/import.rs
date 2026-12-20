//! Reads bookmarks, history and passwords from files: bookmark HTML, password CSV (Chrome, Edge,
//! Vivaldi, Firefox, Safari / Apple Passwords, Bitwarden), history CSV, Chrome's `Bookmarks` file,
//! Google Takeout and Safari history JSON, Safari's exported ZIP, history databases of Chromium
//! and Firefox, and Ferrow backups made on Android (`Backup.kt`).
//!
//! Only parsing: nothing here knows the app or the password store (`pw_ui.rs` merges the result).
//! Installed browsers are read in `browsers.rs`, which a sandboxed build leaves out.
//! Secrets stay in [`Secret`] buffers that are wiped when dropped.

use std::path::{Path, PathBuf};

use base64::Engine;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::sidebar::{Entry, Note};
use crate::vault::{NewLogin, Secret};

/// What a file or a browser profile holds. Entry and note times in seconds since 1970.
#[derive(Default)]
pub struct Data {
    pub bookmarks: Vec<Entry>,
    pub history: Vec<Entry>,
    pub notes: Vec<Note>,
    pub logins: Vec<NewLogin>,
    /// Entries that are not web addresses (bookmarklets, Android apps, browser pages) or empty.
    pub skipped: usize,
    /// Passwords Chromium ties to the browser itself (app-bound encryption): not readable.
    pub app_bound: usize,
    /// Passwords whose encryption did not open.
    pub unreadable: usize,
    /// What the user should know about this source.
    pub notes_for_user: Vec<String>,
}

impl Data {
    pub fn is_empty(&self) -> bool {
        self.bookmarks.is_empty() && self.history.is_empty() && self.notes.is_empty() && self.logins.is_empty() && self.app_bound == 0 && self.unreadable == 0
    }

    fn add(&mut self, mut o: Data) {
        self.bookmarks.append(&mut o.bookmarks);
        self.history.append(&mut o.history);
        self.notes.append(&mut o.notes);
        self.logins.append(&mut o.logins);
        self.skipped += o.skipped;
        self.app_bound += o.app_bound;
        self.unreadable += o.unreadable;
        self.notes_for_user.append(&mut o.notes_for_user);
    }
}

#[derive(Debug, PartialEq)]
pub enum FileError {
    /// A Ferrow backup with passwords: ask for its passphrase.
    NeedsPassphrase,
    WrongPassphrase,
    Other(String),
}

impl From<String> for FileError {
    fn from(s: String) -> Self {
        FileError::Other(s)
    }
}

impl From<&str> for FileError {
    fn from(s: &str) -> Self {
        FileError::Other(s.into())
    }
}

/// Larger files are not exports Ferrow knows.
const MAX_FILE: u64 = 400 << 20;

pub fn is_web(url: &str) -> bool {
    let start = |p: &str| url.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p));
    url.len() < 8192 && (start("http://") || start("https://"))
}

/// Microseconds since 1601 (Chromium) to seconds since 1970.
pub fn chrome_time(us: i64) -> u64 {
    if us <= 0 { 0 } else { ((us - 11_644_473_600_000_000) / 1_000_000).max(0) as u64 }
}

/// Seconds, milliseconds or microseconds since 1970 (told apart by size) to milliseconds.
fn epoch_ms(v: i64) -> i64 {
    match v {
        v if v <= 0 => 0,
        v if v > 100_000_000_000_000 => v / 1000,
        v if v > 100_000_000_000 => v,
        v => v * 1000,
    }
}

/// A number, or `2026-12-20 18:30:00` / ISO 8601 read as UTC, to milliseconds; 0 = unknown.
fn parse_time(s: &str) -> i64 {
    let s = s.trim();
    if let Ok(n) = s.parse::<i64>() {
        return epoch_ms(n);
    }
    if let Ok(n) = s.parse::<f64>() {
        return epoch_ms(n as i64);
    }
    let n: Vec<i64> = s.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).take(6).filter_map(|p| p.parse().ok()).collect();
    let [y, m, d, rest @ ..] = n.as_slice() else { return 0 };
    if !(1970..3000).contains(y) || !(1..=12).contains(m) || !(1..=31).contains(d) {
        return 0;
    }
    // Days since 1970-01-01 (civil calendar, March-based year).
    let (y2, m2) = if *m <= 2 { (y - 1, m + 9) } else { (*y, m - 3) };
    let days = 365 * y2 + y2 / 4 - y2 / 100 + y2 / 400 + (153 * m2 + 2) / 5 + d - 1 - 719_468;
    let at = |i: usize| rest.get(i).copied().unwrap_or(0);
    (days * 86_400 + at(0) * 3600 + at(1) * 60 + at(2)) * 1000
}

// ------------------------------------------------------------------ CSV

/// RFC 4180: quoted fields, doubled quotes, line breaks inside quotes, CRLF or LF. Every field is
/// allocated once at its final size, so no copy of a password is left behind.
pub fn csv_rows(text: &str) -> Vec<Vec<Secret>> {
    let b = text.as_bytes();
    let (mut rows, mut row, mut i) = (Vec::new(), Vec::new(), 0);
    let mut end = |row: &mut Vec<Secret>| {
        let r = std::mem::take(row);
        if !(r.len() == 1 && r[0].is_empty()) {
            rows.push(r);
        }
    };
    loop {
        let field: Secret;
        if b.get(i) == Some(&b'"') {
            let start = i + 1;
            let mut j = start;
            while j < b.len() && !(b[j] == b'"' && b.get(j + 1) != Some(&b'"')) {
                j += if b[j] == b'"' { 2 } else { 1 };
            }
            let raw = &text[start..j.min(b.len())];
            let mut f = Zeroizing::new(String::with_capacity(raw.len()));
            let mut rest = raw;
            while let Some(q) = rest.find("\"\"") {
                f.push_str(&rest[..=q]);
                rest = &rest[q + 2..];
            }
            f.push_str(rest);
            field = f;
            i = (j + 1).min(b.len());
            while i < b.len() && b[i] != b',' && b[i] != b'\n' {
                i += 1; // text after the closing quote (and the CR)
            }
        } else {
            let start = i;
            while i < b.len() && b[i] != b',' && b[i] != b'\n' {
                i += 1;
            }
            field = Zeroizing::new(text[start..i].trim_end_matches('\r').to_string());
        }
        row.push(field);
        match b.get(i) {
            Some(b',') => i += 1,
            Some(_) => {
                end(&mut row);
                i += 1;
                if i >= b.len() {
                    return rows;
                }
            }
            None => {
                end(&mut row);
                return rows;
            }
        }
    }
}

fn column(header: &[Secret], names: &[&str]) -> Option<usize> {
    names.iter().find_map(|n| header.iter().position(|h| h.trim().eq_ignore_ascii_case(n)))
}

const URL: [&str; 11] = ["url", "origin", "login_uri", "website", "web site", "site", "uri", "login url", "hostname", "origin_url", "address"];

fn passwords_csv(text: &str) -> Result<Data, FileError> {
    let rows = csv_rows(text);
    let (head, rows) = rows.split_first().ok_or("The file is empty.")?;
    let url = column(head, &URL).ok_or("This CSV file has no web address column.")?;
    let user = column(head, &["username", "login_username", "login", "user", "user name", "email", "username_value"]);
    let pass = column(head, &["password", "login_password", "pass", "password_value"]).ok_or("This CSV file has no password column.")?;
    // Firefox writes times; the other layouts have none.
    let times = ["timecreated", "timelastused", "timepasswordchanged"].map(|n| column(head, &[n]));
    let mut d = Data::default();
    for r in rows {
        let get = |i: Option<usize>| i.and_then(|i| r.get(i)).map(|s| s.as_str()).unwrap_or("");
        let [created, used, changed] = times.map(|i| parse_time(get(i)));
        // Bitwarden puts several addresses into one field: "https://a.example,https://b.example".
        let field = get(Some(url)).trim();
        let mut urls: Vec<&str> = Vec::new();
        let mut rest = field;
        while let Some(i) = rest.find(",http") {
            urls.push(&rest[..i]);
            rest = &rest[i + 1..];
        }
        urls.push(rest);
        let mut ok = false;
        for u in urls {
            if crate::vault::origin(u).is_some() && !get(Some(pass)).is_empty() {
                ok = true;
                d.logins.push(NewLogin {
                    url: u.trim().to_string(),
                    username: get(user).to_string(),
                    password: Zeroizing::new(get(Some(pass)).to_string()),
                    created,
                    used,
                    changed,
                });
            }
        }
        if !ok {
            d.skipped += 1;
        }
    }
    Ok(d)
}

fn history_csv(text: &str) -> Result<Data, FileError> {
    let rows = csv_rows(text);
    let (head, rows) = rows.split_first().ok_or("The file is empty.")?;
    let url = column(head, &URL).ok_or("This CSV file has no web address column.")?;
    let title = column(head, &["title", "name"]);
    let time = column(head, &["last_visit", "last_visit_time", "last_visit_date", "time", "date", "visit_time", "timestamp"]);
    let mut d = Data::default();
    for r in rows {
        let get = |i: Option<usize>| i.and_then(|i| r.get(i)).map(|s| s.trim()).unwrap_or("");
        d.visit(get(Some(url)), get(title), (parse_time(get(time)) / 1000) as u64);
    }
    Ok(d)
}

impl Data {
    pub fn visit(&mut self, url: &str, title: &str, time: u64) {
        if is_web(url) {
            self.history.push(Entry { url: url.into(), title: title.into(), time });
        } else {
            self.skipped += 1;
        }
    }

    pub fn bookmark(&mut self, url: &str, title: &str, time: u64) {
        if is_web(url) {
            self.bookmarks.push(Entry { url: url.into(), title: title.trim().into(), time });
        } else {
            self.skipped += 1;
        }
    }
}

// ------------------------------------------------------------------ bookmarks

/// The few entities browsers write into bookmark files.
fn html_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.char_indices().take(10).find(|(_, c)| *c == ';').map(|(i, _)| i);
        let ch = end.and_then(|e| {
            Some(match &rest[1..e] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                n => {
                    let n = n.strip_prefix('#')?;
                    let v = match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(v)?
                }
            })
        });
        match (ch, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Value of attribute `name` inside a tag (`lower` = the same text in ASCII lower case).
fn attr<'a>(tag: &'a str, lower: &str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    loop {
        let i = from + lower[from..].find(name)?;
        from = i + name.len();
        if i > 0 && !lower.as_bytes()[i - 1].is_ascii_whitespace() {
            continue;
        }
        let rest = tag[from..].trim_start();
        let Some(v) = rest.strip_prefix('=') else { continue };
        let v = v.trim_start();
        return Some(match v.chars().next()? {
            q @ ('"' | '\'') => v[1..].split(q).next()?,
            _ => v.split(|c: char| c.is_ascii_whitespace() || c == '>').next()?,
        });
    }
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in s.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out
}

fn bookmarks_html(text: &str) -> Data {
    let lower = text.to_ascii_lowercase(); // same byte offsets
    let mut d = Data::default();
    let mut p = 0;
    while let Some(i) = lower[p..].find("<a").map(|i| p + i) {
        p = i + 2;
        if !lower.as_bytes().get(p).is_some_and(u8::is_ascii_whitespace) {
            continue;
        }
        let Some(close) = lower[p..].find("</a") else { break };
        let inner = &text[p..p + close];
        let low = &lower[p..p + close];
        p += close;
        // The tag ends at the first '>' outside quotes.
        let mut quote = None;
        let Some(end) = inner.bytes().position(|c| {
            match (quote, c) {
                (None, b'"' | b'\'') => quote = Some(c),
                (Some(q), c) if q == c => quote = None,
                (None, b'>') => return true,
                _ => {}
            }
            false
        }) else {
            continue;
        };
        let (tag, low) = (&inner[..end], &low[..end]);
        let Some(url) = attr(tag, low, "href") else { continue };
        let time = attr(tag, low, "add_date").map(|t| parse_time(t) / 1000).unwrap_or(0);
        d.bookmark(html_decode(url).trim(), &html_decode(&strip_tags(&inner[end + 1..])), time as u64);
    }
    d
}

/// Chromium's `Bookmarks` file. Folders are flattened (Ferrow has none); the trash is left out.
pub fn chrome_bookmarks(json: &Value) -> Data {
    fn walk(v: &Value, d: &mut Data) {
        let Some(o) = v.as_object() else { return };
        if o.get("type").and_then(Value::as_str) == Some("url") {
            let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("");
            let t = chrome_time(s("date_added").parse().unwrap_or(0));
            return d.bookmark(s("url"), s("name"), t);
        }
        for (k, v) in o {
            match v {
                Value::Array(a) if k == "children" => a.iter().for_each(|c| walk(c, d)),
                // Roots, and Opera's `custom_root` with its own folders.
                Value::Object(_) if k != "trash" && k != "meta_info" => walk(v, d),
                _ => {}
            }
        }
    }
    let mut d = Data::default();
    if let Some(r) = json.get("roots") {
        walk(r, &mut d);
    }
    d
}

// ------------------------------------------------------------------ history JSON

/// Google Takeout (`Browser History`) and Safari's export (`history`): one entry per visit or page.
fn history_json(list: &[Value]) -> Data {
    let mut d = Data::default();
    for e in list {
        let s = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("");
        let t = e.get("time_usec").and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0);
        d.visit(s("url"), s("title"), (t / 1_000_000).max(0) as u64);
    }
    d
}

// ------------------------------------------------------------------ Ferrow backup

fn backup(json: &Value, pass: Option<&str>) -> Result<Data, FileError> {
    let mut d = Data::default();
    let list = |k: &str| json.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let secs = |e: &Value, k: &str| (e.get(k).and_then(Value::as_i64).unwrap_or(0).max(0) / 1000) as u64;
    fn text<'a>(e: &'a Value, k: &str) -> &'a str {
        e.get(k).and_then(Value::as_str).unwrap_or("")
    }
    for b in list("bookmarks") {
        d.bookmark(text(b, "url"), text(b, "title"), secs(b, "created"));
    }
    for h in list("history") {
        d.visit(text(h, "url"), text(h, "title"), secs(h, "last"));
    }
    for n in list("notes").iter().filter(|n| !text(n, "text").trim().is_empty()) {
        d.notes.push(Note { id: 0, text: text(n, "text").into(), time: secs(n, "time"), sid: String::new() });
    }
    if let Some(p) = json.get("passwords") {
        let pass = pass.ok_or(FileError::NeedsPassphrase)?;
        if !pass.is_empty() {
            d.logins = backup_logins(p, pass)?;
        }
    }
    if json.get("extensions").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
        d.notes_for_user.push("Android settings and extensions in the backup are not imported. Add extensions from the Extensions page.".into());
    }
    Ok(d)
}

/// `{iterations, salt, iv, data}`: PBKDF2-HMAC-SHA256, AES-256-GCM over a JSON array of logins.
fn backup_logins(p: &Value, pass: &str) -> Result<Vec<NewLogin>, FileError> {
    use aes_gcm::aead::{Aead, KeyInit};
    let b64 = |k: &str| p.get(k).and_then(Value::as_str).and_then(|s| base64::engine::general_purpose::STANDARD.decode(s.trim()).ok());
    let (Some(salt), Some(iv), Some(data)) = (b64("salt"), b64("iv").filter(|v| v.len() == 12), b64("data")) else {
        return Err("The password part of this backup is damaged.".into());
    };
    let rounds = p.get("iterations").and_then(Value::as_u64).filter(|n| (1..=10_000_000).contains(n)).ok_or("The password part of this backup is damaged.")?;
    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(pass.as_bytes(), &salt, rounds as u32, key.as_mut_slice());
    let plain = aes_gcm::Aes256Gcm::new(key.as_slice().into()).decrypt(aes_gcm::Nonce::from_slice(&iv), data.as_slice()).map_err(|_| FileError::WrongPassphrase)?;
    let plain = Zeroizing::new(plain);
    #[derive(serde::Deserialize)]
    struct Row {
        url: String,
        #[serde(default)]
        username: String,
        password: String,
        #[serde(default)]
        created: i64,
    }
    let rows: Vec<Row> = serde_json::from_slice(&plain).map_err(|_| "The password part of this backup is damaged.")?;
    Ok(rows.into_iter().map(|r| NewLogin { url: r.url, username: r.username, password: Zeroizing::new(r.password), created: r.created, used: 0, changed: 0 }).collect())
}

// ------------------------------------------------------------------ databases

/// A private copy of another program's SQLite database (with its write-ahead log), deleted when
/// dropped. The original is only read.
pub struct DbCopy {
    dir: PathBuf,
    db: Option<rusqlite::Connection>,
}

impl DbCopy {
    pub fn open(src: &Path, tmp: &Path) -> Result<DbCopy, String> {
        let id: String = crate::vault::random::<8>()?.iter().map(|b| format!("{b:02x}")).collect();
        let dir = tmp.join(id);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let mut c = DbCopy { dir, db: None };
        let mut last = String::new();
        // The browser may write while its files are copied: take them again when the copy is torn.
        for i in 0..3 {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            match c.copy(src) {
                Ok(()) => return Ok(c),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn copy(&mut self, src: &Path) -> Result<(), String> {
        self.db = None;
        let to = self.dir.join("copy.db");
        for ext in ["", "-wal", "-journal", "-shm"] {
            let with = |p: &Path| PathBuf::from(format!("{}{ext}", p.display()));
            let _ = std::fs::remove_file(with(&to));
            if ext == "-shm" {
                continue; // SQLite makes its own
            }
            match std::fs::copy(with(src), with(&to)) {
                Ok(_) => {}
                Err(e) if ext.is_empty() => return Err(format!("{} could not be read: {e}. Close the browser and try again.", src.display())),
                Err(_) => {}
            }
        }
        let db = rusqlite::Connection::open(&to).map_err(|e| e.to_string())?;
        let ok: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        if ok != "ok" {
            return Err("The browser's database was being written. Close the browser and try again.".into());
        }
        self.db = Some(db);
        Ok(())
    }

    pub fn db(&self) -> &rusqlite::Connection {
        self.db.as_ref().expect("opened")
    }

    pub fn has_table(&self, name: &str) -> bool {
        self.db().query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", [name], |_| Ok(())).is_ok()
    }
}

impl Drop for DbCopy {
    fn drop(&mut self) {
        self.db = None; // Windows cannot delete an open file
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Most history rows read from one source (newest first).
const MAX_ROWS: usize = 200_000;

pub fn chromium_history(c: &DbCopy) -> Result<Data, String> {
    let mut d = Data::default();
    let sql = format!("SELECT url,title,last_visit_time FROM urls WHERE hidden=0 AND last_visit_time>0 ORDER BY last_visit_time DESC LIMIT {MAX_ROWS}");
    each(c, &sql, |url, title, t| d.visit(url, title, chrome_time(t)))?;
    Ok(d)
}

pub fn firefox_history(c: &DbCopy) -> Result<Data, String> {
    let mut d = Data::default();
    let sql = format!("SELECT url,title,last_visit_date FROM moz_places WHERE hidden=0 AND last_visit_date>0 ORDER BY last_visit_date DESC LIMIT {MAX_ROWS}");
    each(c, &sql, |url, title, t| d.visit(url, title, (t / 1_000_000).max(0) as u64))?;
    Ok(d)
}

/// Firefox bookmarks without the entries its tags make.
pub fn firefox_bookmarks(c: &DbCopy) -> Result<Data, String> {
    let mut d = Data::default();
    let sql = "SELECT p.url, COALESCE(b.title, p.title), b.dateAdded FROM moz_bookmarks b JOIN moz_places p ON p.id=b.fk WHERE b.type=1
               AND b.parent NOT IN (SELECT id FROM moz_bookmarks WHERE parent IN (SELECT id FROM moz_bookmarks WHERE guid='tags________')) ORDER BY b.id";
    each(c, sql, |url, title, t| {
        if !url.starts_with("place:") {
            d.bookmark(url, title, (t / 1_000_000).max(0) as u64)
        }
    })?;
    Ok(d)
}

fn each(c: &DbCopy, sql: &str, mut f: impl FnMut(&str, &str, i64)) -> Result<(), String> {
    let mut st = c.db().prepare(sql).map_err(|e| e.to_string())?;
    let mut rows = st.query([]).map_err(|e| e.to_string())?;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        let s = |i| r.get::<_, Option<String>>(i).ok().flatten().unwrap_or_default();
        f(&s(0), &s(1), r.get::<_, Option<i64>>(2).ok().flatten().unwrap_or(0));
    }
    Ok(())
}

// ------------------------------------------------------------------ files

/// Reads one file the user picked, told apart by its content. `pass` is for Ferrow backups: None
/// = not asked yet, empty = leave the passwords out. `tmp` holds database copies while they are read.
pub fn read_file(path: &Path, tmp: &Path, pass: Option<&str>) -> Result<Data, FileError> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_FILE {
        return Err("The file is too big.".into());
    }
    let mut head = [0u8; 16];
    {
        use std::io::Read;
        let mut f = std::fs::File::open(path).map_err(|e| format!("The file could not be opened: {e}"))?;
        let _ = f.read(&mut head);
    }
    if &head == b"SQLite format 3\0" {
        let c = DbCopy::open(path, tmp)?;
        return if c.has_table("moz_places") {
            let mut d = firefox_bookmarks(&c)?;
            d.add(firefox_history(&c)?);
            Ok(d)
        } else if c.has_table("urls") {
            Ok(chromium_history(&c)?)
        } else if c.has_table("logins") {
            Err("Passwords in this database are encrypted for its browser. Pick that browser above, or export a CSV file there.".into())
        } else {
            Err("This database is not a browser history.".into())
        };
    }
    let bytes = Zeroizing::new(std::fs::read(path).map_err(|e| format!("The file could not be opened: {e}"))?);
    if head.starts_with(b"PK\x03\x04") {
        return zip(&bytes);
    }
    read_text(&text_of(bytes), pass)
}

/// UTF-8 text without its byte order mark; the bytes are not copied when they are valid.
fn text_of(mut b: Zeroizing<Vec<u8>>) -> Secret {
    if b.starts_with(&[0xef, 0xbb, 0xbf]) {
        b.drain(..3);
    }
    let raw = std::mem::take(&mut *b);
    Zeroizing::new(String::from_utf8(raw).unwrap_or_else(|e| {
        let bad = Zeroizing::new(e.into_bytes());
        String::from_utf8_lossy(&bad).into_owned()
    }))
}

/// Safari's "Export Browsing Data": a ZIP of Bookmarks.html, History.json and Passwords.csv.
/// Payment cards in it are left alone.
fn zip(bytes: &[u8]) -> Result<Data, FileError> {
    let mut d = Data::default();
    for (name, body) in ferrow_core::crx::unzip(bytes).map_err(|_| "This ZIP file could not be opened.")? {
        let body = Zeroizing::new(body);
        let n = name.to_ascii_lowercase();
        let file = n.rsplit('/').next().unwrap_or(&n);
        if n.starts_with("__macosx") || file.contains("payment") || file.contains("card") || !(file.ends_with(".html") || file.ends_with(".json") || file.ends_with(".csv")) {
            continue;
        }
        if let Ok(x) = read_text(&text_of(body), Some("")) {
            d.add(x);
        }
    }
    if d.is_empty() {
        return Err("Nothing Ferrow can import is in this ZIP file.".into());
    }
    Ok(d)
}

fn read_text(text: &str, pass: Option<&str>) -> Result<Data, FileError> {
    let t = text.trim_start();
    if t.starts_with(['{', '[']) {
        let json: Value = serde_json::from_str(t).map_err(|_| "This JSON file is damaged.")?;
        if json.get("format").and_then(Value::as_str) == Some("ferrow-backup") {
            return backup(&json, pass);
        }
        if json.get("encrypted").is_some() && json.get("items").is_some() {
            return Err("This is Bitwarden's JSON file. Export again and pick the .csv format.".into());
        }
        if let Some(l) = json.get("Browser History").or_else(|| json.get("history")).and_then(Value::as_array) {
            return Ok(history_json(l));
        }
        if json.get("roots").is_some() {
            return Ok(chrome_bookmarks(&json));
        }
        return Err("Ferrow does not know this file.".into());
    }
    if t.starts_with('<') || t.contains("NETSCAPE-Bookmark-file") {
        let d = bookmarks_html(t);
        return if d.bookmarks.is_empty() && d.skipped == 0 { Err("No bookmarks are in this file.".into()) } else { Ok(d) };
    }
    let header = t.lines().next().unwrap_or_default().to_ascii_lowercase();
    if header.contains("pass") && header.contains(',') {
        passwords_csv(t)
    } else if header.contains("ur") && header.contains(',') {
        history_csv(t)
    } else {
        Err("Ferrow does not know this file.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logins(text: &str) -> Vec<(String, String, String)> {
        read_text(text, None).unwrap().logins.into_iter().map(|l| (l.url, l.username, l.password.to_string())).collect()
    }

    fn own(v: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
        v.iter().map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())).collect()
    }

    #[test]
    fn csv_quotes_and_line_breaks() {
        let rows: Vec<Vec<String>> = csv_rows("a,\"b,\"\"x\"\"\ny\",c\r\n\r\n,,\n\"\",z").into_iter().map(|r| r.into_iter().map(|f| f.to_string()).collect()).collect();
        assert_eq!(rows, [vec!["a", "b,\"x\"\ny", "c"], vec!["", "", ""], vec!["", "z"]]);
        assert_eq!(csv_rows("a,").len(), 1);
        assert_eq!(csv_rows("a,")[0].len(), 2);
        assert_eq!(csv_rows("\"open").len(), 1);
        assert!(csv_rows("").is_empty());
    }

    #[test]
    fn password_csv_layouts() {
        // Chrome, Edge, Vivaldi, Brave
        let d = read_text("name,url,username,password,note\nShop,https://shop.example/login,ada,\"p,\"\"1\"\"\",\nApp,android://x@com.app/,ada,pw,\n", None).unwrap();
        assert_eq!(d.skipped, 1);
        assert_eq!(d.logins[0].password.as_str(), "p,\"1\"");
        // Safari / Apple Passwords
        assert_eq!(logins("Title,URL,Username,Password,Notes,OTPAuth\r\nshop.example (ada),https://shop.example/,ada,pw ü,,\r\n"), own(&[("https://shop.example/", "ada", "pw ü")]));
        // Bitwarden: two addresses in one field, a secure note without a login
        assert_eq!(
            logins("folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\n,,login,Shop,,,0,\"https://a.example,https://b.example/x\",ada,pw,\n,,note,N,text,,0,,,,\n"),
            own(&[("https://a.example", "ada", "pw"), ("https://b.example/x", "ada", "pw")])
        );
        // Firefox, with times
        let d = read_text(
            "\"url\",\"username\",\"password\",\"httpRealm\",\"formActionOrigin\",\"guid\",\"timeCreated\",\"timeLastUsed\",\"timePasswordChanged\"\n\"https://f.example\",\"ada\",\"pw\",,\"https://f.example\",\"{1}\",\"1700000000000\",\"1700000001000\",\"1700000002000\"\n",
            None,
        )
        .unwrap();
        assert_eq!((d.logins[0].created, d.logins[0].used, d.logins[0].changed), (1700000000000, 1700000001000, 1700000002000));
        assert!(matches!(read_text("name,password\nx,y\n", None), Err(FileError::Other(_))));
        assert!(matches!(read_text("hello", None), Err(FileError::Other(_))));
    }

    #[test]
    fn bookmark_html() {
        let d = read_text(
            "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<DL><p><DT><H3 ADD_DATE=\"1\">Folder</H3><DL><p>\n<DT><A HREF=\"https://a.example/?x=1&amp;y=2\" ADD_DATE=\"1700000000\" ICON=\"data:image/png;base64,AA>\">A &amp; <b>B</b> &#252;</A>\n<DT><A HREF=\"javascript:void(0)\">Bookmarklet</A>\n<DT><a href='http://b.example'>B</a></DL>",
            None,
        )
        .unwrap();
        assert_eq!(d.skipped, 1);
        assert_eq!(d.bookmarks[0], Entry { url: "https://a.example/?x=1&y=2".into(), title: "A & B ü".into(), time: 1700000000 });
        assert_eq!(d.bookmarks[1].url, "http://b.example");
    }

    #[test]
    fn json_files() {
        let d = read_text(r#"{"roots":{"bookmark_bar":{"type":"folder","name":"Bar","children":[{"type":"url","name":"A","url":"https://a.example/","date_added":"13350000000000000"},{"type":"folder","children":[{"type":"url","name":"B","url":"https://b.example/"}]}]},"trash":{"type":"folder","children":[{"type":"url","name":"T","url":"https://trash.example/"}]},"custom_root":{"unsorted":{"type":"folder","children":[{"type":"url","name":"O","url":"https://opera.example/"}]}}},"version":1}"#, None).unwrap();
        let mut urls: Vec<_> = d.bookmarks.iter().map(|b| b.url.as_str()).collect();
        urls.sort();
        assert_eq!(urls, ["https://a.example/", "https://b.example/", "https://opera.example/"]);
        assert!(d.bookmarks.iter().any(|b| b.time == 1705526400));
        let d = read_text(r#"{"Browser History":[{"title":"A","url":"https://a.example/","time_usec":1700000000000000},{"url":"chrome://x","time_usec":1}]}"#, None).unwrap();
        assert_eq!((d.history[0].time, d.history.len(), d.skipped), (1700000000, 1, 1));
        let d = read_text(r#"{"metadata":{"browser_name":"Safari"},"history":[{"url":"https://s.example/","title":"S","time_usec":1700000000000000,"visit_count":3}]}"#, None).unwrap();
        assert_eq!(d.history[0].url, "https://s.example/");
        assert!(matches!(read_text(r#"{"encrypted":false,"items":[]}"#, None), Err(FileError::Other(e)) if e.contains("Bitwarden")));
    }

    #[test]
    fn history_csv_times() {
        let d = read_text("url,title,last_visit_time\nhttps://a.example,A,2024-02-29 12:00:01\nhttps://b.example,B,1700000000\n", None).unwrap();
        assert_eq!(d.history.iter().map(|h| h.time).collect::<Vec<_>>(), [1709208001, 1700000000]);
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), 0);
        assert_eq!(parse_time("nonsense"), 0);
    }

    /// Made by `scripts/import_fixtures.py` with Python and OpenSSL, not with this code.
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/import").join(name)
    }

    #[test]
    fn android_backup() {
        let tmp = crate::vault::tests::tmp("backup");
        let f = fixture("ferrow-backup.json");
        assert_eq!(read_file(&f, &tmp, None).err(), Some(FileError::NeedsPassphrase));
        assert_eq!(read_file(&f, &tmp, Some("wrong")).err(), Some(FileError::WrongPassphrase));
        let d = read_file(&f, &tmp, Some("made up phrase")).unwrap();
        assert_eq!((d.bookmarks.len(), d.history.len(), d.notes.len(), d.logins.len()), (1, 1, 1, 2));
        assert_eq!((d.bookmarks[0].time, d.history[0].time), (1700000000, 1700000100));
        assert_eq!((d.logins[0].url.as_str(), d.logins[0].password.as_str()), ("https://shop.example", "fake-pässword-1"));
        let d = read_file(&f, &tmp, Some("")).unwrap(); // without passwords
        assert_eq!((d.bookmarks.len(), d.logins.len()), (1, 0));
    }

    #[test]
    fn safari_zip_leaves_cards_alone() {
        let d = read_file(&fixture("safari-export.zip"), &crate::vault::tests::tmp("zip"), None).unwrap();
        assert_eq!((d.bookmarks.len(), d.history.len(), d.logins.len()), (1, 1, 1));
    }
}
