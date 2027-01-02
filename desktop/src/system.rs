//! Operating-system integration: default browser (ask once, Settings button) and local files
//! (PDF, HTML) opened with Ferrow.
//!
//! Windows does not let an app make itself the default: Ferrow registers as a browser (per user,
//! `RegisteredApplications` "Ferrow") and opens Settings > Default apps on Ferrow's page. The
//! Microsoft Store package declares its protocols in the manifest and opens the page by AUMID.
//! macOS asks the user itself after `LSSetDefaultHandlerForURLScheme`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Ferrow opens http links.
pub fn is_default() -> bool {
    #[cfg(target_os = "macos")]
    return crate::mac::is_default_browser();
    #[cfg(windows)]
    return win::is_default();
}

/// Makes Ferrow the default browser, or opens the system page where the user does it.
pub fn make_default() {
    #[cfg(target_os = "macos")]
    crate::mac::make_default_browser();
    #[cfg(windows)]
    win::make_default();
}

#[cfg(windows)]
pub use win::confirm;
#[cfg(target_os = "macos")]
pub use crate::mac::confirm;

#[cfg(not(any(windows, target_os = "macos")))]
pub fn confirm(_: &tao::window::Window, _: &str, _: &str) -> bool {
    false
}

/// The one-time question. True = "Make default".
pub fn ask(_window: &tao::window::Window) -> bool {
    #[cfg(target_os = "macos")]
    return crate::mac::ask_default_browser();
    #[cfg(windows)]
    return win::ask(_window);
}

/// Memory of this computer in GB; 8 when it cannot be read.
pub fn memory_gb() -> u64 {
    #[cfg(target_os = "macos")]
    let bytes = objc2_foundation::NSProcessInfo::processInfo().physicalMemory();
    #[cfg(windows)]
    let bytes = {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: a plain call that fills the struct.
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { m.ullTotalPhys } else { 0 }
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let bytes = 0u64;
    if bytes == 0 { 8 } else { bytes.div_ceil(1 << 30) }
}

/// Windows: refreshes the per-user browser registration when it exists (the exe may have moved).
pub fn refresh_registration() {
    #[cfg(windows)]
    win::refresh();
}

// ---------------------------------------------------------------- local files

/// Local files Ferrow was asked to open on macOS, by token (`ferrow://file/<token>/<name>`): WKWebView
/// cannot load file:// through wry, and a token keeps web pages from reading other files.
static FILES: Mutex<Option<HashMap<String, PathBuf>>> = Mutex::new(None);

/// What a tab loads for a launch argument or an opened file: http(s) and file URLs, or a path.
pub fn target_url(arg: &str) -> Option<String> {
    let lower = arg.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(arg.to_string());
    }
    target_path(arg).map(|p| file_url(&p))
}

/// The file behind a launch argument: a path or a file URL of one that exists.
pub fn target_path(arg: &str) -> Option<PathBuf> {
    let path = if arg.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://")) { file_url_path(arg)? } else { PathBuf::from(arg) };
    path.is_file().then_some(path)
}

fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = &url[7..];
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest);
    #[cfg(windows)]
    let decoded = decoded.trim_start_matches('/').replace('/', "\\");
    Some(PathBuf::from(decoded))
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn percent_encode_path(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(windows)]
fn file_url(path: &Path) -> String {
    path_url(path)
}

/// `file:///...` of a file.
pub fn path_url(path: &Path) -> String {
    let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = p.to_string_lossy().into_owned();
    #[cfg(windows)]
    let s = s.trim_start_matches(r"\\?\").replace('\\', "/");
    format!("file:///{}", percent_encode_path(s.trim_start_matches('/')))
}

/// The file behind `ferrow://file/<token>/<name>`.
pub fn opened_file(url: &str) -> Option<PathBuf> {
    let token = url.strip_prefix("ferrow://file/")?.split('/').next()?;
    FILES.lock().ok()?.as_ref()?.get(token).cloned()
}

#[cfg(target_os = "macos")]
fn file_url(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut h = Sha256::new();
    h.update(p.to_string_lossy().as_bytes());
    h.update(std::process::id().to_le_bytes());
    h.update(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0).to_le_bytes());
    let token: String = h.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect();
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    if let Ok(mut f) = FILES.lock() {
        f.get_or_insert_with(HashMap::new).insert(token.clone(), p);
    }
    format!("ferrow://file/{token}/{}", percent_encode_path(&name))
}

/// Writes a file as a whole: a crash or a full disk leaves the old one, never half of the new one.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = std::path::PathBuf::from(tmp);
    let r = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all())).and_then(|_| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// File name shown as the tab title for `ferrow://file/<token>/<name>`.
pub fn file_name(url: &str) -> String {
    percent_decode(url.rsplit('/').next().unwrap_or(url))
}

/// `ferrow://file/<token>/...`: the opened file's bytes and type, or None (unknown token).
pub fn serve_file(uri: &str) -> Option<(&'static str, Vec<u8>)> {
    let rest = uri.split_once("file/")?.1;
    let token = rest.split('/').next()?;
    let path = FILES.lock().ok()?.as_ref()?.get(token)?.clone();
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let mime = match ext.as_str() {
        "pdf" => "application/pdf",
        "htm" | "html" | "xhtml" => "text/html; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" | "md" | "log" => "text/plain; charset=utf-8",
        "json" => "application/json",
        _ => "application/octet-stream",
    };
    Some((mime, std::fs::read(path).ok()?))
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
mod win {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ};
    use windows::Win32::UI::Shell::{AssocQueryStringW, SHChangeNotify, ShellExecuteW, ASSOCF_IS_PROTOCOL, ASSOCF_NONE, ASSOCSTR_EXECUTABLE, ASSOCSTR_PROGID, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONQUESTION, MB_YESNO, SW_SHOWNORMAL};

    const CLIENT: &str = r"Software\Clients\StartMenuInternet\Ferrow";
    /// File types Ferrow opens: class, name in Explorer, number of the icon in ferrow.exe (`build.rs`), endings.
    /// Each has its own class, because the class decides how the file looks. `packaging/windows/ferrow.nsi` writes the same.
    /// Explorer remembers an icon under its file and number: a changed picture needs a new number (102 to 105 up to 0.0.40).
    const TYPES: [(&str, &str, u32, &[&str]); 4] = [
        ("FerrowPDF", "PDF document", 112, &[".pdf"]),
        ("FerrowWeb", "HTML document", 113, &[".htm", ".html", ".xhtml"]),
        ("FerrowSVG", "SVG image", 114, &[".svg"]),
        ("FerrowTorrent", "Torrent file", 115, &[".torrent"]),
    ];
    /// The one class of all types up to 0.0.35. A file type the user gave to Ferrow then still points to it (Windows
    /// lets no app change that), so it stays. It can have only one icon: the PDF one when PDFs point to it.
    const OLD: &str = r"Software\Classes\FerrowHTML";

    fn exe() -> String {
        std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn set(key: &str, name: Option<&str>, value: &str) {
        unsafe {
            let mut k = HKEY::default();
            if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut k, None).is_err() {
                return;
            }
            let v: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
            let bytes = std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), v.len() * 2);
            let n = name.map(HSTRING::from);
            let _ = RegSetValueExW(k, n.as_ref().map(|h| PCWSTR(h.as_ptr())).unwrap_or(PCWSTR::null()), None, REG_SZ, Some(bytes));
            let _ = RegCloseKey(k);
        }
    }

    /// Removes a value (None = the key's default value).
    fn unset(key: &str, name: Option<&str>) {
        let n = name.map(HSTRING::from);
        unsafe {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), n.as_ref().map(|h| PCWSTR(h.as_ptr())).unwrap_or(PCWSTR::null()));
        }
    }

    fn exists(key: &str) -> bool {
        unsafe {
            let mut k = HKEY::default();
            let ok = RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, KEY_READ, &mut k).is_ok();
            if ok {
                let _ = RegCloseKey(k);
            }
            ok
        }
    }

    /// Per-user browser registration (same keys the installer writes).
    pub fn register() {
        let exe = exe();
        let icon = format!("\"{exe}\",-1"); // not ",0": Explorer remembers the blank icon it had under that name
        let open = format!("\"{exe}\" \"%1\"");
        set(CLIENT, None, "Ferrow");
        set(&format!(r"{CLIENT}\DefaultIcon"), None, &icon);
        set(&format!(r"{CLIENT}\shell\open\command"), None, &format!("\"{exe}\""));
        let cap = format!(r"{CLIENT}\Capabilities");
        set(&cap, Some("ApplicationName"), "Ferrow");
        set(&cap, Some("ApplicationDescription"), "Fast, private browser with built-in ad blocking.");
        set(&cap, Some("ApplicationIcon"), &icon);
        set(&format!(r"{cap}\StartMenu"), Some("StartMenuInternet"), "Ferrow");
        for p in ["http", "https", "magnet"] {
            set(&format!(r"{cap}\URLAssociations"), Some(p), "FerrowURL");
        }
        for (class, name, id, ends) in TYPES {
            let icon = format!("\"{exe}\",-{id}");
            let key = format!(r"Software\Classes\{class}");
            set(&key, None, name);
            set(&format!(r"{key}\DefaultIcon"), None, &icon);
            set(&format!(r"{key}\shell\open\command"), None, &open);
            for e in ends {
                set(&format!(r"{cap}\FileAssociations"), Some(e), class);
                set(&format!(r"Software\Classes\{e}\OpenWithProgids"), Some(class), "");
            }
        }
        set(&format!(r"{OLD}\shell\open\command"), None, &open);
        unset(OLD, None); // Explorer says "PDF File", "HTML File" by the ending
        set(&format!(r"{OLD}\DefaultIcon"), None, &old_icon(&exe));
        set(r"Software\RegisteredApplications", Some("Ferrow"), &cap);
        set(r"Software\Classes\FerrowURL", None, "Ferrow URL");
        set(r"Software\Classes\FerrowURL", Some("URL Protocol"), "");
        set(r"Software\Classes\FerrowURL\DefaultIcon", None, &icon);
        set(r"Software\Classes\FerrowURL\shell\open\command", None, &open);
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }

    /// The class Windows uses for an ending. Asked from Windows, not read from `FileExts\<ending>\UserChoice`: newer
    /// versions keep the choice in `UserChoiceLatest` and leave an outdated one behind.
    fn class_of(ending: &str) -> Option<String> {
        unsafe {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_PROGID, &HSTRING::from(ending), PCWSTR::null(), Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len).ok().ok()?;
            Some(String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]))
        }
    }

    /// The icon of [`OLD`]: PDF while PDFs point to it, else HTML.
    fn old_icon(exe: &str) -> String {
        format!("\"{exe}\",-{}", if class_of(".pdf").as_deref() == Some("FerrowHTML") { 112 } else { 113 })
    }

    /// A key's default string value (None = missing).
    fn get(key: &str) -> Option<String> {
        get_value(key, None)
    }

    fn get_value(key: &str, name: Option<&str>) -> Option<String> {
        let n = name.map(HSTRING::from);
        unsafe {
            let mut buf = [0u16; 1024];
            let mut len = (buf.len() * 2) as u32;
            RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), n.as_ref().map(|h| PCWSTR(h.as_ptr())).unwrap_or(PCWSTR::null()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)).ok().ok()?;
            Some(String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
        }
    }

    /// Re-registers only when Ferrow moved (another install folder), the file types or icons are from an old version, or PDFs got
    /// another class: `SHChangeNotify` makes Explorer rebuild its association caches, so it never runs on a plain start.
    pub fn refresh() {
        // A test copy must not become the program Windows opens files with.
        if crate::update::store_package() || crate::secure::testing() || !exists(CLIENT) {
            return;
        }
        let exe = exe();
        let is = |key: &str, want: String| get(key).as_deref() == Some(want.as_str());
        if !is(r"Software\Classes\FerrowURL\shell\open\command", format!("\"{exe}\" \"%1\""))
            || !is(r"Software\Classes\FerrowPDF\DefaultIcon", format!("\"{exe}\",-{}", TYPES[0].2))
            || !is(&format!(r"{OLD}\DefaultIcon"), old_icon(&exe))
        {
            register();
        }
    }

    pub fn is_default() -> bool {
        unsafe {
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            if AssocQueryStringW(ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE, w!("http"), PCWSTR::null(), Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len).is_err() {
                return false;
            }
            let got = String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]).to_ascii_lowercase();
            if crate::update::store_package() {
                return got.contains("windowsapps") && got.ends_with("ferrow.exe");
            }
            got == exe().to_ascii_lowercase()
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentApplicationUserModelId(len: *mut u32, id: *mut u16) -> i32;
    }

    fn aumid() -> Option<String> {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        (unsafe { GetCurrentApplicationUserModelId(&mut len, buf.as_mut_ptr()) } == 0).then(|| String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]))
    }

    fn enc(s: &str) -> String {
        s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
    }

    /// Registers (unpackaged) and opens Settings > Default apps on Ferrow's page.
    pub fn make_default() {
        let uri = if crate::update::store_package() {
            match aumid() {
                Some(id) => format!("ms-settings:defaultapps?registeredAUMID={}", enc(&id)),
                None => "ms-settings:defaultapps".into(),
            }
        } else {
            register();
            "ms-settings:defaultapps?registeredAppUser=Ferrow".into()
        };
        unsafe {
            ShellExecuteW(None, w!("open"), &HSTRING::from(uri), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        }
    }

    /// A question with Yes and No; No is preset.
    pub fn confirm(window: &tao::window::Window, title: &str, text: &str) -> bool {
        // No dialogs in tests.
        if crate::secure::testing() {
            return std::env::var_os("FERROW_CONFIRM").is_some();
        }
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::UI::WindowsAndMessaging::{MB_DEFBUTTON2, MB_ICONWARNING};
        // SAFETY: live window handle; the strings live until the call returns.
        unsafe { MessageBoxW(Some(HWND(window.hwnd() as _)), &HSTRING::from(text), &HSTRING::from(title), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
    }

    pub fn ask(window: &tao::window::Window) -> bool {
        use tao::platform::windows::WindowExtWindows;
        let hwnd = HWND(window.hwnd() as _);
        unsafe {
            MessageBoxW(
                Some(hwnd),
                w!("Links from other apps then open in Ferrow, with ad blocking. You can change this any time in Settings."),
                w!("Make Ferrow your default browser?"),
                MB_YESNO | MB_ICONQUESTION,
            ) == IDYES
        }
    }
}
