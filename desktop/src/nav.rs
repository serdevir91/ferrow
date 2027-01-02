//! What can happen to a page besides loading: it fails, its process ends, it changes its address without a
//! load, wants another app or the whole screen. Also the commands behind the shortcuts.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::{App, HOME, HOME_PRIVATE, Tab, is_internal, load_target, loading, logical_url};

pub const ERROR: &str = "ferrow://error/";

/// True unless the page plays something or has a form the user began to fill.
pub const IDLE_JS: &str = r#"(function(){try{
if(window.ferrowPdf)return !ferrowPdf.state().changed;
for(var m of document.querySelectorAll('video,audio'))if(!m.paused&&!m.ended&&m.readyState>2)return false;
for(var f of document.querySelectorAll('textarea,input:not([type=hidden]):not([type=search]):not([type=submit]):not([type=button])')){
var on=f.type==='checkbox'||f.type==='radio';if((on?f.checked!==f.defaultChecked:f.value!==f.defaultValue)&&f.offsetParent)return false}
}catch(e){}return true})()"#;

#[derive(Debug)]
pub enum NavEv {
    /// A page did not load: tab, its address, the system's error code (`NSURLError…`, on Windows mapped to those).
    Failed(u32, String, i64),
    /// An http page opens over https first (`https_first.rs`): tab, the https address.
    Upgrade(u32, String),
    /// https had its time in this tab.
    Late(u32),
    /// Windows: a page is there, or the server's own error page.
    #[cfg_attr(not(windows), allow(dead_code))]
    Loaded(u32),
    /// The process that draws the tab's page ended.
    Crashed(u32),
    /// Windows: WebView2's browser process ended, every webview is dead.
    #[cfg_attr(not(windows), allow(dead_code))]
    BrowserGone,
    /// A link opened with Ctrl/Cmd or the middle button: address, opener tab, "go there at once".
    Behind(String, u32, bool),
    /// macOS: a link for another app: address, tab, the user clicked it.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    App(String, u32, bool),
    /// macOS: the user's answer to "Open this link in …?": the page's site, the link, yes.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    AppAnswer(String, String, bool),
    /// The user wants to run this downloaded program.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Run(std::path::PathBuf),
    /// A background tab has nothing to lose when it goes to sleep.
    Idle(u32),
    /// A tab shows a PDF from the web: its address, then the document itself (`pdf.rs`).
    Pdf(u32, String, Option<Vec<u8>>),
    /// A shortcut (`keys.rs`).
    #[cfg_attr(not(windows), allow(dead_code))]
    Key(&'static str),
    /// Windows: a page's element (video) went full screen or left it.
    #[cfg_attr(not(windows), allow(dead_code))]
    PageFull(u32, bool),
    /// The page's address changed without a load.
    #[cfg_attr(not(windows), allow(dead_code))]
    Address(u32, String),
    /// The page named its icon (`favicon.rs`): tab, the page's site, address.
    IconAt(u32, String, String),
    /// The engine cleared its browsing data (`clear.rs`), or could not.
    Cleared(bool),
    /// An icon was fetched: tab, the page's site, address, picture.
    Icon(u32, String, String, String),
}

/// The window shows only the page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Full {
    #[default]
    No,
    /// F11.
    User,
    /// An element of this tab's page.
    Page(u32),
}

#[derive(Default)]
pub struct Nav {
    pub full: Full,
    /// Sites that wanted another app and got a "no".
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    refused: HashMap<String, Refusal>,
    /// "Open this link in …?" is on the screen.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    asking: bool,
    /// The last link that opened another app without a question.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    handed: Option<Instant>,
    /// A new Ferrow waits for the end of this one.
    restarting: bool,
}

/// How often the user said no, and when.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct Refusal(u32, Instant);

impl Refusal {
    /// May the site ask again? Only for a real click after the answer (`input` = the user's last click or key),
    /// and no more than three times until the next start.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn again(&self, clicked: bool, input: Instant) -> bool {
        clicked && self.0 < 3 && input > self.1 + Duration::from_secs(1)
    }
}

/// Address to show for what a webview reports, and whether it is Ferrow's "did not load" page.
pub fn shown(url: &str) -> (String, bool) {
    let u = logical_url(url);
    match u.strip_prefix(ERROR) {
        Some(q) => {
            let target = url::form_urlencoded::parse(q.trim_start_matches('?').as_bytes()).find(|(k, _)| k == "u").map(|(_, v)| v.into_owned()).unwrap_or_default();
            // Only addresses that can fail: the bar must not show made-up text.
            if target.starts_with("http://") || target.starts_with("https://") { (target, true) } else { (u, true) }
        }
        None => (u, false),
    }
}

/// Ferrow's page for an address that did not load. `code` = system error, or "crash".
pub fn error_page(url: &str, code: &str) -> String {
    let q: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("u", url).append_pair("c", code).finish();
    format!("{ERROR}?{q}")
}

/// An address typed without a scheme got https. Worth a try over http: nothing answers there, or no TLS.
/// Never after a certificate error (-1201 to -1204): that is a warning, not a missing server.
fn http_retry(url: &str, code: i64) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    matches!(code, -1001 | -1004 | -1005 | -1200).then(|| format!("http://{rest}"))
}

/// Can a page at `now` say it is at `new` without a load? Only within its own site.
fn same_place(now: &str, new: &str) -> bool {
    if is_internal(now) || is_internal(new) {
        return is_internal(now) && is_internal(new) && !new.is_empty();
    }
    let origin = |u: &str| url::Url::parse(u).map(|u| u.origin());
    matches!((origin(now), origin(new)), (Ok(a), Ok(b)) if a.is_tuple() && a == b)
}

/// Links another app opens (macOS asks first, WebView2 asks itself).
pub fn other_app(url: &str) -> bool {
    let s = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default();
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)) && !matches!(s.as_str(), "http" | "https" | "about" | "blob" | "data" | "javascript" | "ferrow" | "ferrow-ext" | "file")
}

/// Links that never leave the browser: they mount servers, open files or start system tools.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn never_app(scheme: &str) -> bool {
    matches!(
        scheme,
        "file" | "smb" | "afp" | "nfs" | "cifs" | "ftp" | "ftps" | "webdav" | "vnc" | "ssh" | "telnet" | "help" | "x-help-action" | "applescript" | "x-apple.systempreferences" | "x-man-page" | "ms-msdt" | "search-ms" | "vbscript"
            | "view-source" | "jar" | "res" | "chrome" | "terminal" | "shortcuts"
    )
}

impl App {
    pub fn on_nav_ev(&mut self, ev: NavEv) {
        match ev {
            NavEv::Failed(id, url, code) => self.page_failed(id, url, code),
            NavEv::Upgrade(id, url) => {
                self.go_to(id, &url);
                let p = self.proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(crate::https_first::WAIT + Duration::from_millis(50));
                    let _ = p.send_event(crate::Ev::Nav(NavEv::Late(id)));
                });
            }
            NavEv::Late(id) => {
                if let Some(u) = crate::https_first::late(id) {
                    self.go_to(id, &u);
                }
            }
            NavEv::Loaded(id) => {
                crate::https_first::arrived(id, true);
                if let Some(i) = self.index_of(id).filter(|i| !self.tabs[*i].failed) {
                    self.tab_loaded(i);
                    self.render();
                }
            }
            NavEv::Crashed(id) => self.page_crashed(id),
            NavEv::BrowserGone => self.browser_gone(),
            NavEv::Behind(url, opener, go) => {
                let private = self.index_of(opener).is_some_and(|i| self.tabs[i].private);
                if go {
                    self.open_tab(&url, private);
                } else {
                    self.open_quiet(&url, private);
                }
            }
            NavEv::App(url, tab, clicked) => {
                if !self.page_magnet(&url, tab, clicked) {
                    self.other_app_link(url, tab, clicked);
                }
            }
            NavEv::AppAnswer(key, url, ok) => self.other_app_answer(key, url, ok),
            NavEv::Run(p) => crate::downloads::open_path(&p, false),
            NavEv::Idle(id) => {
                let live = self.sleepers();
                if let Some(i) = self.index_of(id).filter(|i| live.len() >= self.max_live && live.contains(i)) {
                    self.tabs[i].view = None; // loads again when it is shown
                }
            }
            NavEv::Key(k) => self.key(k),
            NavEv::Pdf(id, url, bytes) => self.pdf_arrived(id, url, bytes),
            NavEv::PageFull(id, on) => {
                if on && self.tabs.get(self.active).is_some_and(|t| t.id == id) {
                    self.set_full(Full::Page(id));
                } else if !on && self.nav.full == Full::Page(id) {
                    self.set_full(Full::No);
                }
            }
            NavEv::Address(id, url) => self.address_now(id, &url),
            NavEv::Cleared(ok) => self.cleared(ok),
            NavEv::IconAt(id, page, href) => self.icon_at(id, page, href),
            NavEv::Icon(id, page, href, uri) => self.icon_got(id, page, href, uri),
        }
    }

    /// Loads `url` in tab `id` in place of the page that was about to come.
    fn go_to(&mut self, id: u32, url: &str) {
        let Some(i) = self.index_of(id) else { return };
        self.tabs[i].url = url.into();
        if let Some(v) = &self.tabs[i].view {
            let _ = v.load_url(&load_target(url));
        }
        self.render();
    }

    fn page_failed(&mut self, id: u32, url: String, code: i64) {
        if let Some(u) = crate::https_first::failed(id, &url) {
            return self.go_to(id, &u);
        }
        let Some(i) = self.index_of(id) else { return };
        let t = &mut self.tabs[i];
        t.loading = false;
        let typed = t.typed.take().is_some_and(|u| u.trim_end_matches('/') == url.trim_end_matches('/'));
        if let Some(u) = http_retry(&url, code).filter(|_| typed) {
            t.url = u.clone();
            if let Some(v) = &t.view {
                let _ = v.load_url(&load_target(&u));
            }
        } else if cfg!(target_os = "macos") {
            // WebView2 has its own error page.
            t.failed = true;
            t.url = url.clone();
            if let Some(v) = &t.view {
                let _ = v.load_url(&load_target(&error_page(&url, &code.to_string())));
            }
        }
        self.render();
    }

    /// Loads a crashed page again, twice at most within a minute; then says so.
    fn page_crashed(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let front = i == self.active;
        let keep = front || self.tabs[i].private || self.leased(id);
        let t = &mut self.tabs[i];
        t.loading = false;
        if t.crashes.1.elapsed() > Duration::from_secs(60) {
            t.crashes.0 = 0;
        }
        t.crashes = (t.crashes.0 + 1, Instant::now());
        if !keep {
            t.view = None; // loads again when it is shown
        } else if let Some(v) = &t.view {
            let url = if t.crashes.0 <= 2 { t.url.clone() } else { error_page(&t.url, "crash") };
            t.failed = t.crashes.0 > 2;
            let _ = v.load_url(&load_target(&url));
        }
        self.render();
    }

    /// Starts Ferrow again and ends this one. Every webview reports the same end.
    fn browser_gone(&mut self) {
        // Right after the start it would only happen again.
        if self.started.elapsed() < Duration::from_secs(60) || self.automation {
            return;
        }
        if self.start_again() {
            let _ = self.proxy.send_event(crate::Ev::Quit);
        }
    }

    /// Starts a new Ferrow with this profile that waits until this one has ended. False = it did not start
    /// (or one waits already).
    pub fn start_again(&mut self) -> bool {
        if self.nav.restarting || !self.pdf_leave_all() {
            return false;
        }
        self.save_session();
        let Ok(exe) = std::env::current_exe() else { return false };
        let old: Vec<String> = std::env::args().collect();
        let mut args = Vec::new();
        if let Some(p) = old.iter().position(|a| a == "--profile").and_then(|i| old.get(i + 1)) {
            args.extend(["--profile".to_string(), p.clone()]);
        }
        args.extend(["--new-instance".into(), "--after".into(), std::process::id().to_string()]);
        self.nav.restarting = std::process::Command::new(exe).args(args).spawn().is_ok();
        self.nav.restarting
    }

    /// Shows the state in the settings and says once per version that a newer web engine is there.
    pub fn web_engine_checked(&mut self) {
        self.render_settings();
        let file = self.data.join("engine-seen");
        let seen = std::fs::read_to_string(&file).unwrap_or_default();
        if let Some((v, text)) = crate::web_engine::news(seen.trim()).filter(|_| self.smoke.is_none() && !self.automation) {
            let _ = std::fs::write(&file, v);
            self.notice(&text);
        }
    }

    /// A tab behind the active one, loading.
    pub fn open_quiet(&mut self, url: &str, private: bool) {
        if self.take_magnet(url, private) {
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab::new(id, &crate::pdf::adopt(url, private), private));
        let i = self.tabs.len() - 1;
        match self.build_view(i) {
            Ok(v) => self.tabs[i].view = Some(v),
            Err(e) => eprintln!("webview: {e}"),
        }
        self.park(i);
        self.enforce_live_limit();
        self.render();
    }

    /// Tab `id` shows `url` now, without a load (`history.pushState`).
    fn address_now(&mut self, id: u32, url: &str) {
        let Some(i) = self.index_of(id) else { return };
        let (u, failed) = shown(url);
        let t = &mut self.tabs[i];
        if t.url == u || failed || t.failed || !same_place(&t.url, &u) {
            return;
        }
        t.url = u;
        self.record_visit(i);
        self.render();
    }

    /// Follows the page in front (macOS reports nothing when only the address changes).
    pub fn follow_address(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some((id, url)) = self.tabs.get(self.active).filter(|t| !t.loading && !t.failed).and_then(|t| {
            // While a page loads, WebKit already gives the address of the next one.
            let v = t.view.as_ref().filter(|v| !loading::busy(v))?;
            Some((t.id, crate::nav_mac::live_url(v)?))
        }) {
            self.address_now(id, &url);
        }
    }

    /// Loads the page in front again; one that failed is tried again.
    pub fn reload(&mut self) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let Some(v) = &t.view else { return };
        if t.failed {
            t.failed = false;
            // In place of the error page, so "back" does not lead to it.
            let _ = v.evaluate_script(&format!("location.replace({})", serde_json::Value::from(load_target(&t.url))));
        } else {
            let _ = v.evaluate_script("location.reload()");
        }
    }

    // ------------------------------------------------------------ other apps

    /// A page leads to a magnet link. Only after a click or a key press: looking it up tells strangers this
    /// computer's address. True = nothing more to do.
    fn page_magnet(&mut self, url: &str, tab: u32, clicked: bool) -> bool {
        if !crate::torrents::is_link(url) {
            return false;
        }
        #[cfg(target_os = "macos")]
        let clicked = clicked || crate::nav_mac::last_input().elapsed() < Duration::from_secs(2);
        if clicked && let Some(i) = self.index_of(tab) {
            let private = self.tabs[i].private;
            self.take_magnet(url, private);
        }
        true
    }

    #[cfg(target_os = "macos")]
    fn other_app_link(&mut self, url: String, tab: u32, clicked: bool) {
        let Some(i) = self.index_of(tab) else { return };
        let Some(v) = &self.tabs[i].view else { return };
        let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default();
        if never_app(&scheme) {
            return;
        }
        let page = crate::nav_mac::live_url(v).unwrap_or_default();
        let site = url::Url::parse(&page).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
        // A script can fake a click on a link, not the mouse and the keyboard.
        let input = crate::nav_mac::last_input();
        let clicked = clicked && input.elapsed() < Duration::from_secs(2);
        if self.nav.asking || self.nav.refused.get(&site).is_some_and(|r| !r.again(clicked, input)) {
            return;
        }
        let Some(app) = crate::nav_mac::app_for(&url) else {
            if clicked {
                self.notice(&format!("No app on this Mac opens \"{scheme}\" links."));
            }
            return;
        };
        // One click opens one mail, not a hundred.
        if clicked && matches!(scheme.as_str(), "mailto" | "tel" | "sms" | "facetime") && self.nav.handed.is_none_or(|t| input > t) {
            self.nav.handed = Some(Instant::now());
            return crate::nav_mac::open_app(&url);
        }
        let host = crate::mac::host(&page).to_string();
        let title = format!("Open this link in {app}?");
        let text = if host.is_empty() { String::new() } else { format!("{host} wants to open {app}.") };
        let p = self.proxy.clone();
        self.nav.asking = true;
        crate::nav_mac::ask(&wry::WebViewExtMacOS::webview(v), crate::nav_mac::Ask { title: &title, text: &text, ok: &format!("Open {app}"), cancel: true, fields: &[], stop: false }, move |ok, _, _| {
            let _ = p.send_event(crate::Ev::Nav(NavEv::AppAnswer(site.clone(), url.clone(), ok)));
        });
    }

    #[cfg(not(target_os = "macos"))]
    fn other_app_link(&mut self, _: String, _: u32, _: bool) {}

    fn other_app_answer(&mut self, _site: String, _url: String, _ok: bool) {
        self.nav.asking = false;
        #[cfg(target_os = "macos")]
        if _ok {
            self.nav.refused.remove(&_site);
            self.nav.handed = Some(Instant::now());
            crate::nav_mac::open_app(&_url);
        } else {
            let n = self.nav.refused.get(&_site).map_or(0, |r| r.0);
            self.nav.refused.insert(_site, Refusal(n + 1, Instant::now()));
        }
    }

    /// A downloaded program is about to start: asks first, in a window no page can press buttons in.
    pub fn ask_run(&mut self, path: std::path::PathBuf) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let title = format!("Open \"{name}\"?");
        let text = "This file can run programs on your computer. Open it only if you know where it comes from.";
        #[cfg(target_os = "macos")]
        {
            let p = self.proxy.clone();
            crate::nav_mac::ask(&wry::WebViewExtMacOS::webview(&self.ui), crate::nav_mac::Ask { title: &title, text, ok: "Open", cancel: true, fields: &[], stop: false }, move |ok, _, _| {
                if ok {
                    let _ = p.send_event(crate::Ev::Nav(NavEv::Run(path.clone())));
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        if crate::system::confirm(&self.window, &title, text) {
            crate::downloads::open_path(&path, false);
        }
    }

    /// A short message in place of the toolbar's address.
    pub fn notice(&self, text: &str) {
        let _ = self.ui.evaluate_script(&format!("window.F&&F.notice&&F.notice({})", serde_json::Value::from(text)));
    }

    // ------------------------------------------------------------ full screen (Windows; macOS has its own)

    pub fn set_full(&mut self, full: Full) {
        if cfg!(target_os = "macos") || self.nav.full == full {
            return;
        }
        let was = std::mem::replace(&mut self.nav.full, full) != Full::No;
        let on = full != Full::No;
        if was != on {
            self.window.set_fullscreen(on.then_some(tao::window::Fullscreen::Borderless(None)));
            if on {
                if let Some(v) = self.active_view() {
                    let _ = v.focus();
                }
            }
        }
        self.relayout();
        self.render();
    }

    /// Full screen, if on: only the page in the window. False = normal layout. The other webviews keep their
    /// state and wait outside the window; the next normal layout brings them back.
    pub fn place_full(&mut self) -> bool {
        if self.nav.full == Full::No {
            return false;
        }
        let out = crate::shell::to_rect(crate::layout::Px { x: -8, y: -8, w: 1, h: 1 });
        for v in [Some(&self.ui), self.views.tabs.as_ref(), self.views.strip.as_ref(), self.views.panel.as_ref(), self.views.web_panel.as_ref()].into_iter().flatten() {
            let _ = v.set_bounds(out);
        }
        let s = self.window.inner_size();
        if let Some(v) = self.active_view() {
            let _ = v.set_bounds(crate::shell::to_rect(crate::layout::Px { x: 0, y: 0, w: s.width, h: s.height }));
        }
        self.agent_relayout();
        true
    }

    // ------------------------------------------------------------ commands

    pub fn key(&mut self, k: &str) {
        // The tab changes: its video is no longer in front.
        if matches!(self.nav.full, Full::Page(_)) && k != "full" {
            self.set_full(Full::No);
        }
        if let Some(n) = k.strip_prefix("tab").and_then(|n| n.parse::<usize>().ok()) {
            let i = if n == 9 { self.tabs.len().saturating_sub(1) } else { n.saturating_sub(1) };
            return self.switch_to(i);
        }
        // These leave the page in front.
        if matches!(k, "r" | "back" | "fwd" | "home") && !self.pdf_leave_active() {
            return;
        }
        if self.pdf_command(k) {
            return;
        }
        let n = self.tabs.len();
        match k {
            "t" => self.open_tab(HOME, self.active_private()),
            "n" => self.open_tab(HOME, true),
            "w" => self.close_tab(self.active),
            "l" => {
                if self.nav.full == Full::User {
                    self.set_full(Full::No);
                }
                let _ = self.ui.focus();
                let _ = self.ui.evaluate_script("F.focusAddress()");
            }
            "tab" if n > 0 => self.switch_to((self.active + 1) % n),
            "stab" if n > 0 => self.switch_to((self.active + n - 1) % n),
            "r" => self.reload(),
            "back" => self.eval_active("history.back()"),
            "fwd" => self.eval_active("history.forward()"),
            "home" => self.load_in_active(if self.active_private() { HOME_PRIVATE } else { HOME }),
            "j" => self.toggle_downloads(),
            "settings" => self.open_settings(),
            "clear" => self.open_settings_at("privacy"),
            "stats" => self.open_page(crate::STATS),
            "history" | "bookmarks" => self.open_list(k),
            "bookmark" => self.toggle_bookmark(),
            "reopen" => {
                if let Some(u) = self.home.take_closed() {
                    self.new_tab(&u);
                }
            }
            "print" => {
                if let Some(v) = self.active_view() {
                    let _ = v.print();
                }
            }
            "full" => self.set_full(if self.nav.full == Full::No { Full::User } else { Full::No }),
            "quit" => {
                let _ = self.proxy.send_event(crate::Ev::Quit);
            }
            _ => {}
        }
    }

    pub fn tab_loaded(&mut self, i: usize) {
        self.tabs[i].typed = None;
        if !loading::own_page(&self.tabs[i].url) {
            self.record_visit(i);
            self.icon_find(i);
            if !self.tabs[i].pdf_passed {
                self.pdf_check(i);
            } else if let Some(v) = &self.tabs[i].view {
                let _ = v.evaluate_script("history.back()");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_page_keeps_its_address() {
        let p = error_page("https://a.example/x?a=1&b=ü#c", "-1003");
        assert_eq!(shown(&p), ("https://a.example/x?a=1&b=ü#c".into(), true));
        assert_eq!(shown("https://a.example/"), ("https://a.example/".into(), false));
        // A made-up one does not put its own text into the address bar.
        assert_eq!(shown("ferrow://error/?u=Your+bank").0, "ferrow://error/?u=Your+bank");
        assert_eq!(shown("ferrow://error/?u=javascript:1").0, "ferrow://error/?u=javascript:1");
    }

    #[test]
    fn http_only_for_missing_servers() {
        assert_eq!(http_retry("https://nas.example/a", -1004).as_deref(), Some("http://nas.example/a"));
        for bad_certificate in [-1201, -1202, -1203, -1204] {
            assert_eq!(http_retry("https://a.example/", bad_certificate), None);
        }
        assert_eq!(http_retry("https://a.example/", -1003), None); // no such name
        assert_eq!(http_retry("http://a.example/", -1004), None);
    }

    #[test]
    fn an_address_changes_without_a_load_only_within_the_site() {
        assert!(same_place("https://a.example/x", "https://a.example/y?z#q"));
        for new in ["https://b.example/x", "http://a.example/x", "https://a.example:8443/x", "about:blank", "ferrow://home/", ""] {
            assert!(!same_place("https://a.example/x", new), "{new}");
        }
    }

    #[test]
    fn a_refused_site_asks_again_only_for_a_new_click() {
        let no = Instant::now();
        let (same_click, later) = (no + Duration::from_millis(10), no + Duration::from_secs(5));
        assert!(Refusal(1, no).again(true, later));
        assert!(!Refusal(1, no).again(true, same_click)); // the click on "Cancel" itself
        assert!(!Refusal(1, no).again(false, later));
        assert!(!Refusal(3, no).again(true, later));
    }

    #[test]
    fn links_for_other_apps() {
        for app in ["mailto:a@b.example", "zoommtg://x", "MAILTO:a@b.example", "ms-msdt:/id"] {
            assert!(other_app(app), "{app}");
        }
        for own in ["https://a.example/", "about:blank", "ferrow://home/", "data:text/html,x", "a b:c", ""] {
            assert!(!other_app(own), "{own}");
        }
        assert!(never_app("smb") && never_app("file") && !never_app("mailto"));
    }
}
