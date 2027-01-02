//! PDF viewer and editor: the page `ferrow://pdf/<token>/v/<name>` (Windows: `http://ferrow.pdf/...`), the same one the
//! Android app uses (`android/app/src/main/assets/pdf`, pdf.js). Every open document has a random token, and only its
//! own page knows it: the page can read that one document and ask to save it, never name a path. Saving always goes to
//! the document's own file or to one the user picks in the system's dialog.
//!
//! Files open here directly. A PDF on a website first loads as before; when the page turns out to be a PDF, Ferrow gets
//! it once more with the page's cookies and shows it here. If that does not work, the engine's own viewer stays.
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use wry::http::{Request, Response};

use crate::{App, Ev, Msg, downloads, load_target, logical_url, look, nav, secure, system};

include!(concat!(env!("OUT_DIR"), "/pdf_files.rs"));

const PAGE: &str = "ferrow://pdf/";
/// Larger web PDFs stay in the engine's viewer.
const WEB_MAX: u64 = 200 << 20;
/// Settings > PDF.
static ON: AtomicBool = AtomicBool::new(true);

enum Source {
    File(PathBuf),
    Web(String, Arc<Vec<u8>>),
}

struct Doc {
    source: Source,
    name: String,
    private: bool,
    /// The page has changes that are not saved.
    dirty: bool,
    /// What the page sent to be saved.
    stash: Option<Vec<u8>>,
    /// Size and time of the file when the page read it or wrote it.
    stamp: Option<(u64, SystemTime)>,
}

static DOCS: Mutex<Option<HashMap<String, Doc>>> = Mutex::new(None);

fn docs<R>(f: impl FnOnce(&mut HashMap<String, Doc>) -> R) -> R {
    let mut g = DOCS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

fn with<R>(url: &str, f: impl FnOnce(&mut Doc) -> R) -> Option<R> {
    let t = token(url)?;
    docs(|d| d.get_mut(&t).map(f))
}

pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// The document's token in an address of the viewer.
fn token(url: &str) -> Option<String> {
    logical_url(url).strip_prefix(PAGE)?.split('/').next().filter(|t| t.len() == 32).map(String::from)
}

pub fn is_viewer(url: &str) -> bool {
    token(url).is_some()
}

fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

fn is_pdf(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-")
}

fn add(source: Source, name: String, private: bool) -> Option<String> {
    let t: String = crate::vault::random::<16>().ok()?.iter().map(|b| format!("{b:02x}")).collect();
    let url = format!("{PAGE}{t}/v/{}", system::percent_encode_path(&name));
    docs(|d| d.insert(t, Doc { source, name, private, dirty: false, stash: None, stamp: None }));
    Some(url)
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "document.pdf".into())
}

/// The viewer's address for a PDF file (`file:///...`, on macOS also `ferrow://file/...`); everything else as it is.
pub fn adopt(url: &str, private: bool) -> String {
    let file = || {
        let path = if url.starts_with("ferrow://file/") { system::opened_file(url)? } else { url.get(..7).filter(|s| s.eq_ignore_ascii_case("file://")).and_then(|_| system::target_path(url))? };
        Some(path)
    };
    let Some(path) = file() else { return url.to_string() };
    if ON.load(Ordering::Relaxed) && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
        let name = name_of(&path);
        return add(Source::File(path), name, private).unwrap_or_else(|| url.to_string());
    }
    // WKWebView does not open files by their address.
    if cfg!(target_os = "macos") && !url.starts_with("ferrow://") {
        return system::target_url(url).unwrap_or_else(|| url.to_string());
    }
    url.to_string()
}

/// What a viewer's tab stands for outside of it (address bar, session, bookmarks): the file's or the website's address.
pub fn source(url: &str) -> Option<String> {
    with(url, |d| match &d.source {
        Source::File(p) => system::path_url(p),
        Source::Web(u, _) => u.clone(),
    })
}

/// The address to keep for the next start. The sandbox of the Mac App Store does not open a file again by its path.
pub fn lasting(url: &str) -> Option<String> {
    source(url).filter(|u| !(cfg!(feature = "mas") && u.starts_with("file:")))
}

pub fn dirty(url: &str) -> bool {
    with(url, |d| d.dirty).unwrap_or(false)
}

// ------------------------------------------------------------------ serving

fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "gif" => "image/gif",
        "png" => "image/png",
        "wasm" => "application/wasm",
        "ttf" => "font/ttf",
        _ => "application/octet-stream",
    }
}

fn file(name: &str) -> Option<&'static [u8]> {
    FILES.iter().find(|f| f.0 == name).map(|f| f.1)
}

/// The page's own address for the security policy: 'self' does not cover a custom scheme in every WebKit.
const OWN: &str = if cfg!(windows) { "http://ferrow.pdf" } else { "ferrow://pdf" };

fn page(t: &str, nonce: &str) -> String {
    let info = docs(|d| {
        d.get(t).map(|d| {
            let (is_file, there) = match &d.source {
                Source::File(p) => (true, p.is_file()),
                Source::Web(..) => (false, true),
            };
            serde_json::json!({"name": d.name, "file": is_file, "gone": !there, "private": d.private})
        })
    })
    .unwrap_or_else(|| serde_json::json!({"name": "document.pdf", "gone": true}));
    let info = info.to_string().replace('<', "\\u003c");
    let html = String::from_utf8_lossy(file("viewer.html").unwrap_or_default())
        .replace("href=\"pdfjs/", "href=\"/a/pdfjs/")
        .replace("href=\"viewer.css\"", "href=\"/a/viewer.css\"")
        .replace("src=\"viewer.js\"", "src=\"/a/viewer.js\"")
        .replacen("</head>", "<script nonce=\"__NONCE__\">window.FERROW_PDF=__INFO__</script></head>", 1);
    look::inject(&html).replace("__NONCE__", nonce).replace("__INFO__", &info)
}

fn csp(nonce: &str) -> String {
    format!(
        "default-src 'none'; script-src 'nonce-{nonce}' 'self' {OWN} 'wasm-unsafe-eval'; worker-src 'self' {OWN}; style-src 'unsafe-inline' 'self' {OWN}; img-src 'self' {OWN} data: blob:; font-src 'self' {OWN} data: blob:; connect-src 'self' {OWN} blob: data:; base-uri 'none'; object-src 'none'; form-action 'none'; frame-ancestors 'none'"
    )
}

pub fn serve(req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let url = logical_url(&req.uri().to_string());
    let rest = url.strip_prefix(PAGE).unwrap_or("").split(['?', '#']).next().unwrap_or("");
    let answer = |ctype: &str, body: Cow<'static, [u8]>| Response::builder().header("Content-Type", ctype).header("Content-Length", body.len()).header("Cache-Control", "no-store").body(body).unwrap();
    let none = |code: u16| Response::builder().status(code).header("Content-Type", "text/plain").body(Cow::Borrowed(&b""[..])).unwrap();
    if let Some(name) = rest.strip_prefix("a/") {
        return file(name).map_or_else(|| none(404), |b| answer(mime(name), Cow::Borrowed(b)));
    }
    let (t, what) = rest.split_once('/').unwrap_or((rest, ""));
    match what.split('/').next().unwrap_or("") {
        "v" => {
            let nonce = crate::sync::new_note_id();
            let mut r = answer("text/html; charset=utf-8", Cow::Owned(page(t, &nonce).into_bytes()));
            r.headers_mut().insert("Content-Security-Policy", csp(&nonce).parse().unwrap());
            r
        }
        "doc" => {
            enum Got {
                File(PathBuf),
                Web(Arc<Vec<u8>>),
            }
            let got = docs(|d| {
                d.get(t).map(|d| match &d.source {
                    Source::File(p) => Got::File(p.clone()),
                    Source::Web(_, b) => Got::Web(b.clone()),
                })
            });
            match got {
                Some(Got::File(p)) => {
                    let s = stamp(&p);
                    let Ok(b) = std::fs::read(&p) else { return none(404) };
                    docs(|d| d.get_mut(t).map(|d| d.stamp = s));
                    answer("application/pdf", Cow::Owned(b))
                }
                Some(Got::Web(b)) => answer("application/pdf", Cow::Owned(b.to_vec())),
                None => none(404),
            }
        }
        "stash" if req.method() == "POST" => {
            let body = req.into_body();
            let known = is_pdf(&body) && docs(|d| d.get_mut(t).map(|d| d.stash = Some(body)).is_some());
            none(if known { 204 } else { 400 })
        }
        _ => none(404),
    }
}

// ------------------------------------------------------------------ saving

/// Writes the document. Another program's lock or a folder without the right to add files is no reason to lose the
/// user's rights to the file itself: then it is written in place.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let keep = std::fs::metadata(path).ok().map(|m| m.permissions());
    if keep.as_ref().is_some_and(|p| p.readonly()) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    match system::write_atomic(path, bytes) {
        Ok(()) => {
            if let Some(p) = keep {
                let _ = std::fs::set_permissions(path, p);
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => std::fs::write(path, bytes),
        Err(e) => Err(e),
    }
}

fn plain(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        PermissionDenied => "This file cannot be changed here. Use “Save as…” for another place.".into(),
        StorageFull => "The disk is full.".into(),
        NotFound => "The folder of this file is no longer there. Use “Save as…”.".into(),
        _ => format!("The file could not be saved: {e}"),
    }
}

/// A file name the system takes, ending in `.pdf`.
fn clean(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).take(150).collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() {
        "document.pdf".into()
    } else if s.to_ascii_lowercase().ends_with(".pdf") {
        s
    } else {
        format!("{s}.pdf")
    }
}

impl App {
    /// Messages of the viewer's page in `tab`.
    pub fn on_pdf_msg(&mut self, tab: u32, m: &Msg, uri: &str) {
        let Some(i) = self.index_of(tab) else { return };
        // The message names no document: it is the one of the page that sent it.
        match m.k.as_str() {
            "dirty" => {
                with(uri, |d| d.dirty = m.data == "1");
            }
            "save" | "saveAs" | "export" => {
                let r = self.pdf_save(uri, &m.k, &m.data);
                if let Some(v) = &self.tabs[i].view {
                    let _ = v.evaluate_script(&format!("window.ferrowPdfDone&&ferrowPdfDone({r})"));
                }
                self.render();
            }
            "print" => {
                if let Some(v) = &self.tabs[i].view {
                    let _ = v.print();
                }
            }
            "open" => {
                let private = self.tabs[i].private;
                if m.data.starts_with("http://") || m.data.starts_with("https://") {
                    self.open_tab(&m.data, private);
                } else if (m.data.starts_with("mailto:") || m.data.starts_with("tel:"))
                    && let Some(v) = &self.tabs[i].view
                {
                    let _ = v.evaluate_script(&format!("location.href={}", serde_json::Value::from(m.data.as_str())));
                }
            }
            "folder" => {
                if let Some(Some(p)) = with(uri, |d| if let Source::File(p) = &d.source { Some(p.clone()) } else { None }) {
                    downloads::open_path(&p, true);
                }
            }
            _ => {}
        }
    }

    fn pdf_save(&mut self, uri: &str, how: &str, name: &str) -> serde_json::Value {
        let no = |e: &str| serde_json::json!({"ok": false, "error": e});
        let Some((Some(bytes), own, seen)) = with(uri, |d| (d.stash.take(), if let Source::File(p) = &d.source { Some(p.clone()) } else { None }, d.stamp)) else {
            return no("This document is no longer open.");
        };
        let path = match own.filter(|_| how == "save") {
            Some(p) => {
                let now = stamp(&p);
                if now.is_some() && seen.is_some() && now != seen && !system::confirm(&self.window, "Replace the newer file?", &format!("“{}” was changed by another program after you opened it. Saving replaces those changes.", name_of(&p))) {
                    return no("");
                }
                p
            }
            None => match secure::pick_save(&self.window, &clean(name)) {
                Some(p) => p,
                None => return no(""),
            },
        };
        if let Err(e) = write(&path, &bytes) {
            return no(&plain(&e));
        }
        let name = name_of(&path);
        if how != "export" {
            let (s, name) = (stamp(&path), name.clone());
            with(uri, |d| (d.source, d.name, d.stamp, d.dirty) = (Source::File(path), name, s, false));
        }
        serde_json::json!({"ok": true, "name": if how == "export" { "" } else { &name }, "where": if how == "save" { "" } else { &name }})
    }

    /// The pages in these tabs are about to go. Asks about changes that are not saved; true = go on.
    pub fn pdf_leave(&mut self, tabs: &[usize]) -> bool {
        let left: Vec<usize> = tabs.iter().copied().filter(|i| self.tabs.get(*i).is_some_and(|t| dirty(&t.url))).collect();
        if left.is_empty() {
            return true;
        }
        let names: Vec<String> = left.iter().filter_map(|i| with(&self.tabs[*i].url, |d| format!("“{}”", d.name))).collect();
        let text = format!("{} {} changes that are not saved.", names.join(", "), if names.len() == 1 { "has" } else { "have" });
        if !system::confirm(&self.window, "Leave without saving?", &text) {
            return false;
        }
        for i in left {
            with(&self.tabs[i].url, |d| d.dirty = false);
            if let Some(v) = &self.tabs[i].view {
                let _ = v.evaluate_script("window.ferrowPdf&&(ferrowPdf.leaving=true)");
            }
        }
        true
    }

    pub fn pdf_leave_active(&mut self) -> bool {
        self.pdf_leave(&[self.active])
    }

    pub fn pdf_leave_all(&mut self) -> bool {
        self.pdf_leave(&(0..self.tabs.len()).collect::<Vec<_>>())
    }

    /// The menu bar's and the shortcut's commands that the viewer does itself. True = it was one.
    pub fn pdf_command(&self, k: &str) -> bool {
        let Some(t) = self.tabs.get(self.active).filter(|t| is_viewer(&t.url)) else { return false };
        if !matches!(k, "print" | "save" | "find" | "find_next" | "find_prev" | "zoom_in" | "zoom_out" | "zoom_reset" | "undo" | "redo") {
            return false;
        }
        if let Some(v) = &t.view {
            let _ = v.evaluate_script(&format!("window.ferrowPdf&&ferrowPdf.{k}()"));
        }
        true
    }

    /// Documents of closed tabs go, and with them the bytes of web PDFs.
    pub fn pdf_forget(&self) {
        let open: Vec<String> = self.tabs.iter().filter_map(|t| token(&t.url)).collect();
        docs(|d| d.retain(|t, _| open.contains(t)));
    }

    /// A web page has loaded in tab `i`: is it a PDF? `NavEv::Pdf` follows if so.
    pub fn pdf_check(&self, i: usize) {
        let t = &self.tabs[i];
        let web = t.url.starts_with("http://") || t.url.starts_with("https://");
        let file = t.url.starts_with("file://");
        if !ON.load(Ordering::Relaxed) || !(web || file) || self.automation || self.smoke.is_some() || self.leased(t.id) {
            return;
        }
        let (id, url, p) = (t.id, t.url.clone(), self.proxy.clone());
        if let Some(v) = &t.view {
            let _ = v.evaluate_script_with_callback("document.contentType==='application/pdf'", move |r| {
                if r.trim() == "true" {
                    let _ = p.send_event(Ev::Nav(nav::NavEv::Pdf(id, url.clone(), None)));
                }
            });
        }
    }

    /// Tab `id` shows the PDF at `url` in the engine's viewer: gets it (`bytes` = None) or shows it.
    pub fn pdf_arrived(&mut self, id: u32, url: String, bytes: Option<Vec<u8>>) {
        let Some(i) = self.index_of(id).filter(|i| self.tabs[*i].url == url) else { return };
        let t = &self.tabs[i];
        let Some(v) = &t.view else { return };
        let target = match bytes {
            _ if url.starts_with("file://") => adopt(&url, t.private),
            Some(b) => match add(Source::Web(url.clone(), Arc::new(b)), clean(&web_name(&url)), t.private) {
                Some(u) => u,
                None => return,
            },
            None => {
                let (p, referer) = (self.proxy.clone(), downloads::referer(id));
                return downloads::cookies(v, &url.clone(), move |cookie| {
                    std::thread::spawn(move || {
                        if let Some(b) = fetch(&url, &cookie, &referer) {
                            let _ = p.send_event(Ev::Nav(nav::NavEv::Pdf(id, url, Some(b))));
                        }
                    });
                });
            }
        };
        if target != url {
            let _ = v.load_url(&load_target(&target));
        }
    }
}

fn web_name(url: &str) -> String {
    let u = url::Url::parse(url).ok();
    let last = u.as_ref().and_then(|u| u.path_segments()?.next_back().map(String::from)).unwrap_or_default();
    system::percent_decode(&last)
}

/// The PDF at `url` with the page's cookies. No redirects: they would carry the cookies to another site.
fn fetch(url: &str, cookie: &str, referer: &str) -> Option<Vec<u8>> {
    let agent = ureq::Agent::config_builder().max_redirects(0).timeout_connect(Some(Duration::from_secs(15))).timeout_global(Some(Duration::from_secs(180))).build().new_agent();
    let mut r = agent.get(url).header("User-Agent", downloads::user_agent()).header("Accept", "application/pdf,*/*;q=0.8");
    if !cookie.is_empty() {
        r = r.header("Cookie", cookie);
    }
    if !referer.is_empty() {
        r = r.header("Referer", referer);
    }
    let mut r = r.call().ok().filter(|r| r.status() == 200)?;
    let mut b = Vec::new();
    r.body_mut().as_reader().take(WEB_MAX + 1).read_to_end(&mut b).ok()?;
    (b.len() as u64 <= WEB_MAX && is_pdf(&b)).then_some(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(url: &str) -> Response<Cow<'static, [u8]>> {
        serve(Request::builder().uri(url).body(Vec::new()).unwrap())
    }

    fn post(url: &str, b: &[u8]) -> u16 {
        serve(Request::builder().method("POST").uri(url).body(b.to_vec()).unwrap()).status().as_u16()
    }

    /// The tests share the switch and the table of documents.
    static ONE: Mutex<()> = Mutex::new(());

    #[test]
    fn a_file_opens_in_the_viewer_and_keeps_its_own_address() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile("adopt");
        let f = dir.join("Ä report <1>.pdf".replace(['<', '>'], "_"));
        std::fs::write(&f, b"%PDF-1.7 test").unwrap();
        let from = system::path_url(&f);
        let u = adopt(&from, false);
        assert!(is_viewer(&u), "{u}");
        assert_eq!(source(&u).as_deref(), Some(from.as_str()));
        let r = get(&u);
        let csp = r.headers()["Content-Security-Policy"].to_str().unwrap().to_string();
        let html = String::from_utf8_lossy(r.body()).into_owned();
        let nonce = csp.split("'nonce-").nth(1).unwrap().split('\'').next().unwrap();
        assert!(html.contains(&format!("nonce=\"{nonce}\"")) && !html.contains("__NONCE__") && !html.contains("__INFO__"));
        assert!(!csp.contains("unsafe-eval'; ") || csp.contains("wasm-unsafe-eval"));
        // Everything the page asks for is there.
        for part in html.split(['"']).filter(|p| p.starts_with("/a/")) {
            assert_eq!(get(&format!("ferrow://pdf{part}")).status(), 200, "{part}");
        }
        let base = u.split("/v/").next().unwrap().to_string();
        assert_eq!(&get(&format!("{base}/doc")).body()[..], b"%PDF-1.7 test");
        // Only what looks like a PDF is taken, only for a document that is open, and it is not written by itself.
        assert_eq!(post(&format!("{base}/stash"), b"hello"), 400);
        assert_eq!(post(&format!("{base}/stash"), b"%PDF-1.7 new"), 204);
        assert_eq!(post(&format!("ferrow://pdf/{}/stash", "0".repeat(32)), b"%PDF-1.7 new"), 400);
        assert_eq!(get(&format!("ferrow://pdf/{}/doc", "0".repeat(32))).status(), 404);
        assert_eq!(std::fs::read(&f).unwrap(), b"%PDF-1.7 test");
        // Nothing outside of the viewer's own files.
        assert_eq!(get("ferrow://pdf/a/../viewer.html").status(), 404);

        set_on(false);
        let off = adopt(&from, false);
        set_on(true);
        assert!(!is_viewer(&off));
        for other in ["https://example.com/a.pdf", "ferrow://home/", "about:blank", ""] {
            assert_eq!(adopt(other, false), other);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn page_text_cannot_leave_the_script() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let u = add(Source::Web("https://a.example/x".into(), Arc::new(b"%PDF-".to_vec())), "</script><script>alert(1)</script>".into(), true).unwrap();
        let r = get(&u);
        assert!(!String::from_utf8_lossy(r.body()).contains("<script>alert"));
        assert_eq!(source(&u).as_deref(), Some("https://a.example/x"));
    }

    #[test]
    fn names() {
        assert_eq!(clean("a/b:c"), "a_b_c.pdf");
        assert_eq!(clean("Rechnung 1.PDF"), "Rechnung 1.PDF");
        assert_eq!(clean("  "), "document.pdf");
        assert_eq!(clean(&web_name("https://x.example/files/my%20file.pdf?dl=1")), "my file.pdf");
        assert_eq!(clean(&web_name("https://x.example/")), "document.pdf");
    }

    #[test]
    fn saving_keeps_the_rights_of_the_file() {
        let dir = tempfile("save");
        let f = dir.join("a.pdf");
        std::fs::write(&f, b"old").unwrap();
        write(&f, b"new").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"new");
        let mut p = std::fs::metadata(&f).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&f, p.clone()).unwrap();
        assert!(write(&f, b"no").is_err());
        assert_eq!(std::fs::read(&f).unwrap(), b"new");
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        std::fs::set_permissions(&f, p).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    fn tempfile(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ferrow-pdf-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap_or(d)
    }
}
