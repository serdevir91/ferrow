//! Desktop profiles (Chrome style): one profile = one data folder, one process, its own window.
//!
//! The default profile is the data folder Ferrow always used (`base_dir()`); other profiles live in
//! `<base>/Profiles/<id>/`. The list is `<base>/profiles.json` (id, name, colour, created), shared
//! by every running profile, so it is re-read whenever a menu or the settings page shows it.
//! `ferrow --profile <id>` starts (or, through its `bridge.json`, focuses) a profile; with
//! `FERROW_DATA` set the base folder is that folder (tests).
//!
//! Isolation: Windows gives every data folder its own WebView2 user data folder. macOS WKWebView
//! has no data folder, so non-default profiles use a persistent `WKWebsiteDataStore` identifier
//! (macOS 14+) derived from the base folder, the id and the creation time; the default profile
//! keeps the default store. Older macOS cannot separate cookies: profiles are refused there.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::look::{self, Prefs, WebPanel};
use crate::sidebar::{Entry, Note};

pub const DEFAULT_ID: &str = "default";
const MAX_ID: usize = 32;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: String,
    /// Unix time (s); part of the macOS data store identifier, so a re-created id starts empty.
    #[serde(default)]
    pub created: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub profiles: Vec<Profile>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Default profile folder: `%LOCALAPPDATA%\Ferrow`, `~/Library/Application Support/Ferrow` on
/// macOS; `FERROW_DATA` overrides it (tests).
pub fn base_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support")).unwrap_or_else(std::env::temp_dir);
    #[cfg(not(target_os = "macos"))]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    std::env::var_os("FERROW_DATA").map(PathBuf::from).unwrap_or_else(|| base.join("Ferrow"))
}

/// Profile ids are path parts and command-line values: `[a-z0-9-]`, 1..=32, no leading dash.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID && !id.starts_with('-') && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn dir(base: &Path, id: &str) -> PathBuf {
    if id == DEFAULT_ID { base.to_path_buf() } else { base.join("Profiles").join(id) }
}

fn registry_path(base: &Path) -> PathBuf {
    base.join("profiles.json")
}

/// Colour for a profile without one: the default accent.
fn color_or_default(c: &str) -> String {
    look::parse_hex(c).map(|(r, g, b)| format!("#{r:02X}{g:02X}{b:02X}")).unwrap_or_else(|| look::DEFAULT_ACCENT.into())
}

impl Registry {
    /// Reads the list; the default profile is always there (first). Bad entries are dropped.
    pub fn load(base: &Path) -> Registry {
        let mut r: Registry = std::fs::read_to_string(registry_path(base)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        r.profiles.retain(|p| valid_id(&p.id) && seen.insert(p.id.clone()));
        for p in &mut r.profiles {
            p.color = color_or_default(&p.color);
            p.name = clean_name(&p.name).unwrap_or_else(|| p.id.clone());
        }
        match r.profiles.iter().position(|p| p.id == DEFAULT_ID) {
            Some(0) => {}
            Some(i) => {
                let d = r.profiles.remove(i);
                r.profiles.insert(0, d);
            }
            None => r.profiles.insert(0, Profile { id: DEFAULT_ID.into(), name: "Default".into(), color: look::DEFAULT_ACCENT.into(), created: 0 }),
        }
        r
    }

    /// Atomic write (tmp + rename): several Ferrow processes read this file.
    pub fn save(&self, base: &Path) -> Result<(), String> {
        let _ = std::fs::create_dir_all(base);
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = base.join(format!("profiles.{}.tmp", std::process::id()));
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, registry_path(base)).map_err(|e| e.to_string())
    }

    pub fn get(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// More than the default profile exists (the toolbar button shows).
    pub fn has_others(&self) -> bool {
        self.profiles.iter().any(|p| p.id != DEFAULT_ID)
    }

    /// Free id from a name: lowercase ASCII letters and digits, other characters become dashes.
    pub fn new_id(&self, name: &str) -> String {
        let mut slug = String::new();
        for c in name.chars().flat_map(|c| c.to_lowercase()) {
            let c = match c {
                'ı' => 'i',
                'ğ' => 'g',
                'ü' => 'u',
                'ş' => 's',
                'ö' => 'o',
                'ç' => 'c',
                c => c,
            };
            if c.is_ascii_alphanumeric() {
                slug.push(c);
            } else if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
        }
        let mut slug: String = slug.trim_matches('-').chars().take(24).collect();
        slug = slug.trim_end_matches('-').to_string();
        if slug.is_empty() || slug == DEFAULT_ID {
            slug = "profile".into();
        }
        let mut id = slug.clone();
        let mut n = 2;
        while self.get(&id).is_some() {
            id = format!("{slug}-{n}");
            n += 1;
        }
        id
    }

    pub fn add(&mut self, name: &str, color: &str) -> Option<Profile> {
        let name = clean_name(name)?;
        let p = Profile { id: self.new_id(&name), name, color: color_or_default(color), created: now() };
        self.profiles.push(p.clone());
        Some(p)
    }

    /// Adds a profile started with `--profile <id>` that is not in the list yet.
    pub fn add_with_id(&mut self, id: &str) -> Option<Profile> {
        if !valid_id(id) || self.get(id).is_some() {
            return self.get(id).cloned();
        }
        let p = Profile { id: id.into(), name: id.into(), color: look::DEFAULT_ACCENT.into(), created: now() };
        self.profiles.push(p.clone());
        Some(p)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> bool {
        let Some(name) = clean_name(name) else { return false };
        match self.profiles.iter_mut().find(|p| p.id == id) {
            Some(p) => {
                p.name = name;
                true
            }
            None => false,
        }
    }

    pub fn set_color(&mut self, id: &str, color: &str) -> bool {
        if look::parse_hex(color).is_none() {
            return false;
        }
        match self.profiles.iter_mut().find(|p| p.id == id) {
            Some(p) => {
                p.color = color_or_default(color);
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, id: &str) -> Option<Profile> {
        if id == DEFAULT_ID {
            return None;
        }
        let i = self.profiles.iter().position(|p| p.id == id)?;
        Some(self.profiles.remove(i))
    }
}

/// Trimmed name, at most 40 characters; `None` when empty.
fn clean_name(name: &str) -> Option<String> {
    let n: String = name.trim().chars().filter(|c| !c.is_control()).take(40).collect();
    let n = n.trim().to_string();
    (!n.is_empty()).then_some(n)
}

/// macOS `WKWebsiteDataStore` identifier of a non-default profile (`None` for the default one).
/// The base folder is part of it, so test folders (`FERROW_DATA`) never share a real profile's store.
pub fn store_id(base: &Path, p: &Profile) -> Option<[u8; 16]> {
    if p.id == DEFAULT_ID {
        return None;
    }
    let mut h = Sha256::new();
    h.update(b"ferrow-profile\0");
    h.update(base.to_string_lossy().as_bytes());
    h.update(b"\0");
    h.update(p.id.as_bytes());
    h.update(b"\0");
    h.update(p.created.to_string().as_bytes());
    let d = h.finalize();
    let mut id = [0u8; 16];
    id.copy_from_slice(&d[..16]);
    // RFC 4122 version 4 / variant bits, so it is a well-formed UUID.
    id[6] = (id[6] & 0x0F) | 0x40;
    id[8] = (id[8] & 0x3F) | 0x80;
    Some(id)
}

/// Separate profiles need macOS 14 (persistent data store identifiers); Windows always works.
pub fn supported() -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::NSProcessInfo;
        NSProcessInfo::processInfo().operatingSystemVersion().majorVersion >= 14
    }
    #[cfg(not(target_os = "macos"))]
    true
}

pub const UNSUPPORTED_NOTE: &str = "Profiles need macOS 14 or later: older macOS versions cannot keep each profile's cookies and logins apart.";

// ---------------------------------------------------------------- this process's profile

pub struct Current {
    pub base: PathBuf,
    pub id: String,
    pub store: Option<[u8; 16]>,
}

static CURRENT: OnceLock<Current> = OnceLock::new();

/// Resolves `--profile <id>` (default when missing) to the data folder and remembers it for the
/// process. An unknown valid id is added to the list. Errors are for the command line.
pub fn init(args: &[String]) -> Result<PathBuf, String> {
    let base = base_dir();
    let _ = std::fs::create_dir_all(&base);
    let id = match args.iter().position(|a| a == "--profile") {
        Some(i) => args.get(i + 1).cloned().ok_or("--profile needs a profile id")?,
        None => args.iter().find_map(|a| a.strip_prefix("--profile=").map(String::from)).unwrap_or_else(|| DEFAULT_ID.into()),
    };
    if !valid_id(&id) {
        return Err(format!("Not a profile id: {id:?} (use lowercase letters, digits and dashes)"));
    }
    let mut store = None;
    if id != DEFAULT_ID {
        if !supported() {
            return Err(UNSUPPORTED_NOTE.into());
        }
        let mut reg = Registry::load(&base);
        let p = match reg.get(&id) {
            Some(p) => p.clone(),
            None => {
                let p = reg.add_with_id(&id).ok_or("bad profile id")?;
                reg.save(&base)?;
                p
            }
        };
        store = store_id(&base, &p);
    }
    let d = dir(&base, &id);
    std::fs::create_dir_all(&d).map_err(|e| format!("Could not create {}: {e}", d.display()))?;
    let _ = CURRENT.set(Current { base, id, store });
    Ok(d)
}

fn current() -> Option<&'static Current> {
    CURRENT.get()
}

pub fn current_id() -> &'static str {
    current().map(|c| c.id.as_str()).unwrap_or(DEFAULT_ID)
}

pub fn is_default() -> bool {
    current_id() == DEFAULT_ID
}

pub fn current_base() -> PathBuf {
    current().map(|c| c.base.clone()).unwrap_or_else(base_dir)
}

/// The macOS data store of this process's profile (`None` = default store).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn current_store() -> Option<[u8; 16]> {
    current().and_then(|c| c.store)
}

/// Extra command-line arguments that select this process's profile (empty for the default one).
pub fn profile_args() -> Vec<String> {
    if is_default() { Vec::new() } else { vec!["--profile".into(), current_id().into()] }
}

/// Every webview of this profile is built through this (tabs, chrome views, panel).
pub fn builder(b: wry::WebViewBuilder<'_>) -> wry::WebViewBuilder<'_> {
    #[cfg(target_os = "macos")]
    let b = b.with_user_agent(user_agent());
    #[cfg(target_os = "macos")]
    if let Some(id) = current_store() {
        use wry::WebViewBuilderExtDarwin;
        return b.with_data_store_identifier(id);
    }
    b
}

/// WKWebView's own user agent stops after "(KHTML, like Gecko)". Sites that look for a Safari version then call the
/// browser outdated (YouTube Studio shows its "unsupported browser" page), so tabs send what Safari on this Mac sends:
/// it is the same engine.
#[cfg(target_os = "macos")]
pub fn user_agent() -> &'static str {
    static UA: OnceLock<String> = OnceLock::new();
    UA.get_or_init(|| safari_ua(&safari_version()))
}

#[cfg(target_os = "macos")]
fn safari_ua(version: &str) -> String {
    format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{version} Safari/605.1.15")
}

/// The installed Safari's version, or the one that came with this macOS (same number since 26, three ahead before).
#[cfg(target_os = "macos")]
fn safari_version() -> String {
    use objc2_foundation::{NSDictionary, NSProcessInfo, NSString};
    let path = NSString::from_str("/Applications/Safari.app/Contents/Info.plist");
    #[allow(deprecated)]
    // SAFETY: reads a property list; a missing or broken file gives None.
    let read = unsafe { NSDictionary::<NSString, objc2::runtime::AnyObject>::dictionaryWithContentsOfFile(&path) }
        .and_then(|d| d.objectForKey(&NSString::from_str("CFBundleShortVersionString")))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|v| v.to_string());
    match read {
        Some(v) if v.starts_with(|c: char| c.is_ascii_digit()) && v.chars().all(|c| c.is_ascii_digit() || c == '.') => v,
        _ => {
            let os = NSProcessInfo::processInfo().operatingSystemVersion().majorVersion;
            format!("{}.0", if os >= 26 { os } else { os + 3 })
        }
    }
}

/// The profile's name and colour from the list (re-read: another profile may have renamed it).
pub fn current_profile() -> Profile {
    let reg = Registry::load(&current_base());
    reg.get(current_id()).cloned().unwrap_or(Profile { id: current_id().into(), name: current_id().into(), color: look::DEFAULT_ACCENT.into(), created: 0 })
}

// ---------------------------------------------------------------- starting a profile

/// Opens profile `id`: focuses its window when it runs, otherwise starts it.
pub fn open(id: &str) -> Result<(), String> {
    open_with(id, false)
}

/// Opens profile `id` and starts the Google sign-in for sync in it (running or not).
pub fn open_signin(id: &str) -> Result<(), String> {
    open_with(id, true)
}

fn open_with(id: &str, signin: bool) -> Result<(), String> {
    if !valid_id(id) {
        return Err("bad profile id".into());
    }
    let d = dir(&current_base(), id);
    if if signin { crate::agent::focus_signin(&d) } else { crate::agent::focus(&d) } {
        return Ok(());
    }
    start_with(id, false, if signin { &[SIGNIN_ARG] } else { &[] }).map_err(|e| format!("Could not start the profile: {e}"))
}

/// Start argument: begin the Google sign-in for sync once the window is up.
pub const SIGNIN_ARG: &str = "--sync-signin";

#[cfg(feature = "mas")]
fn handoff_path(base: &Path) -> PathBuf {
    base.join("start-args.json")
}

/// Mac App Store build: arguments `start_with` left for this new instance (one use, 20 s).
#[cfg(feature = "mas")]
pub fn handed_over_args() -> Vec<String> {
    let p = handoff_path(&base_dir());
    let fresh = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() < 20);
    let args = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let _ = std::fs::remove_file(&p);
    if fresh { args } else { Vec::new() }
}

/// Starts a Ferrow process for profile `id` (`background`: macOS does not bring it to the front).
/// macOS goes through LaunchServices with `-n` (a new instance of the bundle, with arguments);
/// with `FERROW_DATA` set (tests) or outside a bundle the binary starts directly.
pub fn start(id: &str, background: bool) -> std::io::Result<()> {
    start_with(id, background, &[])
}

/// Links from other apps that reached another profile's process: the default profile opens them
/// (started when it does not run).
#[cfg(target_os = "macos")]
pub fn open_in_default(targets: Vec<String>) {
    let base = current_base();
    std::thread::spawn(move || {
        if !targets.is_empty() && !crate::agent::forward(&base, &targets) {
            let t: Vec<&str> = targets.iter().map(String::as_str).collect();
            let _ = start_with(DEFAULT_ID, false, &t);
        }
    });
}

fn start_with(id: &str, background: bool, extra: &[&str]) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut args = vec!["--profile".to_string(), id.to_string()];
    args.extend(extra.iter().map(|a| a.to_string()));
    // The sandbox ignores arguments for a new app instance: the request waits in a file instead.
    #[cfg(feature = "mas")]
    if std::env::var_os("FERROW_DATA").is_none() {
        std::fs::write(handoff_path(&base_dir()), serde_json::to_string(&args)?)?;
        return if crate::mac::open_new_instance(background) { Ok(()) } else { Err(std::io::Error::other("Ferrow is not in an app bundle")) };
    }
    #[cfg(target_os = "macos")]
    if let Some(app) = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).filter(|_| std::env::var_os("FERROW_DATA").is_none()) {
        let mut c = std::process::Command::new("/usr/bin/open");
        c.arg("-n");
        if background {
            c.arg("-g");
        }
        return c.arg(app).arg("--args").args(&args).status().map(|_| ());
    }
    let _ = background;
    let mut c = std::process::Command::new(&exe);
    c.args(&args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: the profile outlives the process that started it.
        c.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    c.spawn().map(|_| ())
}

// ---------------------------------------------------------------- deleting

/// Moves a folder to the OS trash (macOS Trash, Windows Recycle Bin); deletes it when that fails.
/// `Ok(true)` = in the trash, `Ok(false)` = deleted (or not there).
pub fn trash(path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSFileManager, NSString, NSURL};
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        if NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None).is_ok() {
            return Ok(true);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
        // Double NUL-terminated list with one path.
        let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
        from.extend([0, 0]);
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: windows_core::PCWSTR(from.as_ptr()),
            fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0 | FOF_SILENT.0) as u16,
            ..Default::default()
        };
        // SAFETY: `from` outlives the call and is double NUL-terminated.
        if unsafe { SHFileOperationW(&mut op) } == 0 && !op.fAnyOperationsAborted.as_bool() && !path.exists() {
            return Ok(true);
        }
    }
    std::fs::remove_dir_all(path).map(|_| false).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- copying data between profiles

/// What "Copy data from another profile" copies.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Kinds {
    pub bookmarks: bool,
    pub history: bool,
    pub notes: bool,
    pub look: bool,
    pub panels: bool,
}

impl Kinds {
    pub fn parse(list: &str) -> Kinds {
        let mut k = Kinds::default();
        for w in list.split(',').map(str::trim) {
            match w {
                "bookmarks" => k.bookmarks = true,
                "history" => k.history = true,
                "notes" => k.notes = true,
                "look" => k.look = true,
                "panels" => k.panels = true,
                _ => {}
            }
        }
        k
    }

    pub fn any(&self) -> bool {
        self.bookmarks || self.history || self.notes || self.look || self.panels
    }
}

/// Adds the entries of `src` whose URL `dst` does not have. History stays newest first and is
/// cut to `max`; bookmarks keep their order with the copied ones after the existing ones.
pub fn merge_entries(dst: &mut Vec<Entry>, src: Vec<Entry>, sort_by_time: bool, max: usize) -> usize {
    let mut have: std::collections::HashSet<String> = dst.iter().map(|e| e.url.clone()).collect();
    let mut n = 0;
    for e in src {
        if have.insert(e.url.clone()) {
            dst.push(e);
            n += 1;
        }
    }
    if sort_by_time {
        dst.sort_by(|a, b| b.time.cmp(&a.time));
    }
    dst.truncate(max);
    n
}

/// Adds notes whose text `dst` does not have, with new ids.
pub fn merge_notes(dst: &mut Vec<Note>, src: Vec<Note>) -> usize {
    let mut next = dst.iter().map(|n| n.id).max().unwrap_or(0) + 1;
    let mut n = 0;
    for note in src {
        if dst.iter().any(|d| d.text == note.text) {
            continue;
        }
        dst.push(Note { id: next, sid: String::new(), ..note }); // own sync id: a copy is a new note
        next += 1;
        n += 1;
    }
    dst.sort_by(|a, b| b.time.cmp(&a.time));
    n
}

/// Adds web panels whose URL `dst` does not have, with new ids.
pub fn merge_panels(dst: &mut Vec<WebPanel>, src: Vec<WebPanel>) -> usize {
    let mut next = dst.iter().map(|p| p.id).max().unwrap_or(0) + 1;
    let mut n = 0;
    for p in src {
        if dst.iter().any(|d| d.url == p.url) {
            continue;
        }
        dst.push(WebPanel { id: next, ..p });
        next += 1;
        n += 1;
    }
    n
}

/// Copies the look (tab side, sidebar, sizes, theme, colours). Not the open panel, the AI agent
/// switch or the default-browser question.
pub fn copy_look(dst: &mut Prefs, src: &Prefs) {
    dst.tabs = src.tabs;
    dst.sidebar = src.sidebar;
    dst.panel_width = src.panel_width;
    dst.tab_width = src.tab_width;
    dst.theme = src.theme.clone();
    dst.accent = src.accent.clone();
    dst.chrome_bg = src.chrome_bg.clone();
    dst.sanitize();
}

pub fn read_json<T: for<'de> Deserialize<'de> + Default>(p: &Path) -> T {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ferrow-profiles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ids_are_safe() {
        assert!(valid_id("work") && valid_id("a-1") && valid_id("default"));
        for bad in ["", "../x", "Work", "a b", "-x", "a/b", "a\\b", ".", &"x".repeat(33)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
        let r = Registry::load(&tmp("ids"));
        assert_eq!(r.new_id("Work"), "work");
        assert_eq!(r.new_id("  Çalışma Hesabı! "), "calisma-hesabi");
        assert_eq!(r.new_id("Default"), "profile");
        assert_eq!(r.new_id("日本"), "profile");
        assert!(valid_id(&r.new_id(&"Long name ".repeat(10))));
    }

    #[test]
    fn registry_round_trip() {
        let d = tmp("reg");
        let mut r = Registry::load(&d);
        assert_eq!(r.profiles.len(), 1);
        assert!(!r.has_others());
        let w = r.add("Work", "#FF4D5E").unwrap();
        let w2 = r.add("Work", "bad").unwrap();
        assert_eq!((w.id.as_str(), w2.id.as_str()), ("work", "work-2"));
        assert_eq!(w2.color, look::DEFAULT_ACCENT);
        assert!(r.add("   ", "#000000").is_none());
        assert!(r.rename("work", " Job "));
        assert!(r.set_color("work", "#2dbe6c"));
        assert!(r.remove(DEFAULT_ID).is_none());
        assert!(r.remove("work-2").is_some());
        r.save(&d).unwrap();
        let r2 = Registry::load(&d);
        assert_eq!(r2, r);
        assert_eq!(r2.get("work").unwrap().name, "Job");
        assert_eq!(r2.get("work").unwrap().color, "#2DBE6C");
        assert!(r2.has_others());
        assert_eq!(dir(&d, "work"), d.join("Profiles").join("work"));
        assert_eq!(dir(&d, DEFAULT_ID), d);
    }

    #[test]
    fn bad_registry_entries_are_dropped() {
        let d = tmp("bad");
        std::fs::write(d.join("profiles.json"), r##"{"profiles":[{"id":"../x","name":"evil"},{"id":"a","name":""},{"id":"a","name":"dup"},{"id":"default","name":"Me","color":"#3D8BFF"}]}"##).unwrap();
        let r = Registry::load(&d);
        assert_eq!(r.profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["default", "a"]);
        assert_eq!(r.profiles[0].name, "Me");
        assert_eq!(r.profiles[1].name, "a");
    }

    #[test]
    fn store_ids_differ() {
        let p = |id: &str, created| Profile { id: id.into(), name: id.into(), color: String::new(), created };
        let a = Path::new("/a");
        assert_eq!(store_id(a, &p(DEFAULT_ID, 0)), None);
        let w = store_id(a, &p("work", 1)).unwrap();
        assert_eq!(w, store_id(a, &p("work", 1)).unwrap());
        assert_ne!(w, store_id(a, &p("work", 2)).unwrap(), "re-created profile = new store");
        assert_ne!(w, store_id(Path::new("/b"), &p("work", 1)).unwrap(), "test folder = own store");
        assert_ne!(w, store_id(a, &p("home", 1)).unwrap());
        assert_eq!(w[6] >> 4, 4);
    }

    #[test]
    fn merging_dedupes() {
        let e = |u: &str, t| Entry { url: u.into(), title: u.into(), time: t };
        let mut h = vec![e("https://a/", 5), e("https://b/", 3)];
        assert_eq!(merge_entries(&mut h, vec![e("https://b/", 9), e("https://c/", 4)], true, 10), 1);
        assert_eq!(h.iter().map(|x| x.url.as_str()).collect::<Vec<_>>(), ["https://a/", "https://c/", "https://b/"]);
        assert_eq!(merge_entries(&mut h, vec![e("https://d/", 1)], true, 3), 1);
        assert_eq!(h.len(), 3);
        let n = |id, t: &str| Note { id, text: t.into(), time: id as u64, sid: String::new() };
        let mut notes = vec![n(1, "x"), n(2, "y")];
        assert_eq!(merge_notes(&mut notes, vec![n(1, "x"), n(1, "z")]), 1);
        assert_eq!(notes.iter().find(|x| x.text == "z").unwrap().id, 3);
        let wp = |id, u: &str| WebPanel { id, url: u.into(), title: String::new() };
        let mut panels = vec![wp(1, "https://chat/")];
        assert_eq!(merge_panels(&mut panels, vec![wp(1, "https://chat/"), wp(1, "https://music/")]), 1);
        assert_eq!(panels[1].id, 2);
        let mut dst = Prefs { ai_agents: false, default_asked: true, panel: "notes".into(), ..Prefs::default() };
        let src = Prefs { theme: "dark".into(), accent: "#FF4D5E".into(), ai_agents: true, panel: "history".into(), ..Prefs::default() };
        copy_look(&mut dst, &src);
        assert_eq!((dst.theme.as_str(), dst.accent.as_str(), dst.ai_agents, dst.default_asked, dst.panel.as_str()), ("dark", "#FF4D5E", false, true, "notes"));
        assert_eq!(Kinds::parse("bookmarks, notes,bogus"), Kinds { bookmarks: true, notes: true, ..Kinds::default() });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn user_agent_names_a_safari_version() {
        let ua = user_agent();
        let v = ua.split("Version/").nth(1).and_then(|r| r.split(' ').next()).unwrap();
        assert!(v.split('.').next().unwrap().parse::<u32>().unwrap() >= 14, "{ua}");
        assert!(ua.ends_with(" Safari/605.1.15"));
    }
}
