//! What wry's delegates for WKWebView leave out, added to their classes at run time (`class_addMethod`):
//! `alert`/`confirm`/`prompt` (without them `confirm` always answers "no"), the login window of a site with
//! HTTP authentication, links opened with Cmd or the middle button (background tab) and links to other apps
//! (`mailto:`, `zoommtg:` ...). Failed pages are in `loading.rs`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Once, OnceLock};
use std::time::{Duration, Instant};

use block2::{Block, RcBlock};
use objc2::ffi::class_addMethod;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSControlStateValueOn, NSEventModifierFlags, NSModalResponse, NSSecureTextField, NSTextField, NSView};
use objc2_foundation::{
    NSPoint, NSRect, NSSize, NSString, NSURLAuthenticationChallenge, NSURLAuthenticationMethodDefault, NSURLAuthenticationMethodHTTPBasic, NSURLAuthenticationMethodHTTPDigest, NSURLAuthenticationMethodNTLM,
    NSURLCredential, NSURLCredentialPersistence, NSURLSessionAuthChallengeDisposition,
};
use objc2_web_kit::{WKFrameInfo, WKNavigationAction, WKNavigationActionPolicy, WKNavigationType, WKWebView};
use tao::event_loop::EventLoopProxy;
use wry::{WebView, WebViewExtMacOS};

use crate::Ev;
use crate::nav::NavEv;

struct Page {
    tab: u32,
    proxy: EventLoopProxy<Ev>,
    /// Dialogs since the page loaded, the last one's time, and "no more" chosen by the user.
    asked: u32,
    last: Option<Instant>,
    quiet: bool,
    /// Login windows of sites: open now, cancelled in a row, and the last cancel's time.
    logins: (u32, u32, Option<Instant>),
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, kind: u32) -> f64;
}

/// When the user last clicked or pressed a key, anywhere on this Mac.
pub fn last_input() -> Instant {
    // SAFETY: plain values. 0 = this login session; mouse up, key down, other button up.
    let s = [2, 10, 26].map(|k| unsafe { CGEventSourceSecondsSinceLastEventType(0, k) }).into_iter().filter(|s| *s >= 0.0).fold(f64::MAX, f64::min);
    let now = Instant::now();
    now.checked_sub(Duration::from_secs_f64(s.min(86_400.0))).unwrap_or(now)
}

/// May a site show one more login window? Not many at once, and not again and again after "Cancel".
fn may_login((open, cancelled, last): (u32, u32, Option<Instant>)) -> bool {
    open < 3 && (cancelled < 3 || last.is_none_or(|t| t.elapsed() > Duration::from_secs(60)))
}

thread_local! {
    /// Tab of each webview, by address; a new view at an old address replaces the entry.
    static PAGES: RefCell<HashMap<usize, Page>> = RefCell::default();
}

fn page<R>(v: *mut WKWebView, f: impl FnOnce(&mut Page) -> R) -> Option<R> {
    PAGES.with(|p| p.borrow_mut().get_mut(&(v as usize)).map(f))
}

/// A new page starts in tab `tab`: its dialogs count from zero.
pub fn page_started(view: &WebView) {
    page(&**view.webview() as *const WKWebView as *mut _, |p| (p.asked, p.last, p.quiet) = (0, None, false));
}

fn front(tab: u32) -> bool {
    crate::page_popup::FRONT.load(std::sync::atomic::Ordering::Relaxed) == tab && !crate::agent::AUTOMATION.load(std::sync::atomic::Ordering::Relaxed)
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn field(mtm: MainThreadMarker, y: f64, hint: &str, text: &str, secret: bool) -> Retained<NSTextField> {
    let r = NSRect::new(NSPoint::new(0.0, y), NSSize::new(300.0, 24.0));
    let f: Retained<NSTextField> = if secret { Retained::into_super(NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), r)) } else { NSTextField::initWithFrame(NSTextField::alloc(mtm), r) };
    f.setPlaceholderString(Some(&ns(hint)));
    f.setStringValue(&ns(text));
    f
}

/// What a dialog shows.
pub struct Ask<'a> {
    pub title: &'a str,
    pub text: &'a str,
    pub ok: &'a str,
    pub cancel: bool,
    /// Text fields: hint, text, secret.
    pub fields: &'a [(&'a str, &'a str, bool)],
    /// Offer "Do not show more messages from this page".
    pub stop: bool,
}

/// A sheet on the window of `v`. `done(ok, texts, no more)` runs once; without a window right away as cancelled.
pub fn ask(v: &WKWebView, a: Ask<'_>, done: impl Fn(bool, Vec<String>, bool) + 'static) {
    let (Some(mtm), Some(window)) = (MainThreadMarker::new(), v.window()) else { return done(false, vec![], false) };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns(a.title));
    // Endless text would push the buttons off the screen.
    alert.setInformativeText(&ns(&a.text.chars().take(2000).collect::<String>()));
    alert.addButtonWithTitle(&ns(a.ok));
    if a.cancel {
        alert.addButtonWithTitle(&ns("Cancel"));
    }
    alert.setShowsSuppressionButton(a.stop);
    if let Some(b) = alert.suppressionButton().filter(|_| a.stop) {
        b.setTitle(&ns("Do not show more messages from this page"));
    }
    let n = a.fields.len();
    let fields: Vec<_> = a.fields.iter().enumerate().map(|(i, (hint, text, secret))| field(mtm, 32.0 * (n - 1 - i) as f64, hint, text, *secret)).collect();
    if n > 0 {
        let holder = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(300.0, 32.0 * n as f64 - 8.0)));
        fields.iter().for_each(|f| holder.addSubview(f));
        for w in fields.windows(2) {
            // SAFETY: both views live in the same holder.
            unsafe { w[0].setNextKeyView(Some(&w[1])) };
        }
        alert.setAccessoryView(Some(&holder));
        alert.window().setInitialFirstResponder(Some(&fields[0]));
    }
    let keep = alert.clone();
    let answer = RcBlock::new(move |r: NSModalResponse| {
        let texts = fields.iter().map(|f| f.stringValue().to_string()).collect();
        let stop = a.stop && keep.suppressionButton().is_some_and(|b| b.state() == NSControlStateValueOn);
        done(r == NSAlertFirstButtonReturn, texts, stop);
    });
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&answer));
}

/// Host the message comes from (a frame may be another site than the page).
fn speaker(f: *mut WKFrameInfo) -> String {
    // SAFETY: WebKit passes a live frame.
    let host = unsafe { f.as_ref() }.map(|f| unsafe { f.securityOrigin().host() }.to_string()).unwrap_or_default();
    if host.is_empty() { "This page".into() } else { host }
}

/// Counts a dialog of the page in `v`: `None` = do not show it (tab in the background, or the user had
/// enough), else whether to offer the stop box.
fn may_ask(v: *mut WKWebView) -> Option<bool> {
    page(v, |p| {
        if p.quiet || !front(p.tab) {
            return None;
        }
        p.asked += 1;
        let soon = p.last.replace(Instant::now()).is_some_and(|t| t.elapsed() < Duration::from_secs(60));
        Some(p.asked > 1 && soon)
    })
    .unwrap_or(Some(false)) // a popup window (`page_popup.rs`): always in front
}

fn silence(v: usize, stop: bool) {
    if stop {
        page(v as *mut _, |p| p.quiet = true);
    }
}

type Alert = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut WKWebView, *mut NSString, *mut WKFrameInfo, *mut Block<dyn Fn()>);
type Confirm = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut WKWebView, *mut NSString, *mut WKFrameInfo, *mut Block<dyn Fn(Bool)>);
type Prompt = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut WKWebView, *mut NSString, *mut NSString, *mut WKFrameInfo, *mut Block<dyn Fn(*mut NSString)>);
type Auth = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut WKWebView, *mut NSURLAuthenticationChallenge, *mut Block<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>);
type Policy = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut WKWebView, *mut WKNavigationAction, *mut Block<dyn Fn(WKNavigationActionPolicy)>);

fn text(s: *mut NSString) -> String {
    // SAFETY: WebKit passes a live string or nil.
    unsafe { s.as_ref() }.map(|s| s.to_string()).unwrap_or_default()
}

// SAFETY for the five functions below: WebKit calls them on the main thread with live objects and with a
// completion block that must be called exactly once.

unsafe extern "C-unwind" fn alert(_: *mut AnyObject, _: Sel, v: *mut WKWebView, msg: *mut NSString, f: *mut WKFrameInfo, done: *mut Block<dyn Fn()>) {
    let Some(done) = (unsafe { RcBlock::copy(done) }) else { return };
    let (Some(view), Some(stop)) = (unsafe { v.as_ref() }, may_ask(v)) else { return done.call(()) };
    let at = v as usize;
    ask(view, Ask { title: &format!("{} says", speaker(f)), text: &text(msg), ok: "OK", cancel: false, fields: &[], stop }, move |_, _, stop| {
        silence(at, stop);
        done.call(());
    });
}

unsafe extern "C-unwind" fn confirm(_: *mut AnyObject, _: Sel, v: *mut WKWebView, msg: *mut NSString, f: *mut WKFrameInfo, done: *mut Block<dyn Fn(Bool)>) {
    let Some(done) = (unsafe { RcBlock::copy(done) }) else { return };
    let (Some(view), Some(stop)) = (unsafe { v.as_ref() }, may_ask(v)) else { return done.call((Bool::NO,)) };
    let at = v as usize;
    ask(view, Ask { title: &format!("{} says", speaker(f)), text: &text(msg), ok: "OK", cancel: true, fields: &[], stop }, move |ok, _, stop| {
        silence(at, stop);
        done.call((Bool::new(ok),));
    });
}

unsafe extern "C-unwind" fn prompt(_: *mut AnyObject, _: Sel, v: *mut WKWebView, msg: *mut NSString, def: *mut NSString, f: *mut WKFrameInfo, done: *mut Block<dyn Fn(*mut NSString)>) {
    let Some(done) = (unsafe { RcBlock::copy(done) }) else { return };
    let (Some(view), Some(stop)) = (unsafe { v.as_ref() }, may_ask(v)) else { return done.call((std::ptr::null_mut(),)) };
    let at = v as usize;
    ask(view, Ask { title: &format!("{} asks", speaker(f)), text: &text(msg), ok: "OK", cancel: true, fields: &[("", &text(def), false)], stop }, move |ok, texts, stop| {
        silence(at, stop);
        match texts.first().filter(|_| ok) {
            Some(t) => {
                let t = ns(t);
                done.call((Retained::as_ptr(&t) as *mut _,));
            }
            None => done.call((std::ptr::null_mut(),)),
        }
    });
}

unsafe extern "C-unwind" fn auth(_: *mut AnyObject, _: Sel, v: *mut WKWebView, c: *mut NSURLAuthenticationChallenge, done: *mut Block<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>) {
    let Some(done) = (unsafe { RcBlock::copy(done) }) else { return };
    let usual = || done.call((NSURLSessionAuthChallengeDisposition::PerformDefaultHandling, std::ptr::null_mut()));
    let (Some(view), Some(c)) = (unsafe { v.as_ref() }, unsafe { c.as_ref() }) else { return usual() };
    let space = c.protectionSpace();
    let method = space.authenticationMethod();
    // Certificates stay with the system: no way around a bad one.
    let login = unsafe { [NSURLAuthenticationMethodDefault, NSURLAuthenticationMethodHTTPBasic, NSURLAuthenticationMethodHTTPDigest, NSURLAuthenticationMethodNTLM] }.iter().any(|m| **m == *method);
    let shown = page(v, |p| front(p.tab)).unwrap_or(true);
    if !login || !shown || c.previousFailureCount() > 4 || !page(v, |p| may_login(p.logins)).unwrap_or(true) {
        return usual();
    }
    page(v, |p| p.logins.0 += 1);
    let at = v as usize;
    let host = space.host().to_string();
    let title = if space.isProxy() { format!("The proxy {host} asks for a login") } else { format!("{host} asks for a login") };
    let mut lines = Vec::new();
    if c.previousFailureCount() > 0 {
        lines.push("The user name or password was not right.");
    }
    if !space.receivesCredentialSecurely() {
        lines.push("The connection is not encrypted: others on the network can read the password.");
    }
    ask(view, Ask { title: &title, text: &lines.join("\n"), ok: "Sign In", cancel: true, fields: &[("User name", "", false), ("Password", "", true)], stop: false }, move |ok, texts, _| {
        page(at as *mut _, |p| p.logins = (p.logins.0.saturating_sub(1), if ok { 0 } else { p.logins.1 + 1 }, Some(Instant::now())));
        match texts.as_slice() {
            [user, pass] if ok => {
                let cred = NSURLCredential::credentialWithUser_password_persistence(&ns(user), &ns(pass), NSURLCredentialPersistence::ForSession);
                done.call((NSURLSessionAuthChallengeDisposition::UseCredential, Retained::as_ptr(&cred) as *mut _));
            }
            // Cancelled: the site's own "login needed" page.
            _ => done.call((NSURLSessionAuthChallengeDisposition::PerformDefaultHandling, std::ptr::null_mut())),
        }
    });
}

static WRY_POLICY: OnceLock<Policy> = OnceLock::new();

/// Schemes a webview shows itself. Anything else belongs to another app.
fn own_scheme(s: &str) -> bool {
    matches!(s, "http" | "https" | "about" | "blob" | "data" | "javascript" | "ferrow" | "file" | "ferrow-ext" | "chrome-extension" | "webkit-extension" | "x-apple-ql-id")
}

unsafe extern "C-unwind" fn policy(this: *mut AnyObject, cmd: Sel, v: *mut WKWebView, a: *mut WKNavigationAction, done: *mut Block<dyn Fn(WKNavigationActionPolicy)>) {
    let usual = || {
        if let Some(f) = WRY_POLICY.get() {
            unsafe { f(this, cmd, v, a, done) }
        }
    };
    let Some(act) = (unsafe { a.as_ref() }) else { return usual() };
    let Some((tab, proxy)) = page(v, |p| (p.tab, p.proxy.clone())) else { return usual() };
    let url = unsafe { act.request() }.URL().and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
    let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default();
    let clicked = unsafe { act.navigationType() } == WKNavigationType::LinkActivated;
    let refuse = || {
        if let Some(done) = unsafe { done.as_ref() } {
            done.call((WKNavigationActionPolicy::Cancel,));
        }
    };
    if !scheme.is_empty() && !own_scheme(&scheme) {
        if front(tab) {
            let _ = proxy.send_event(Ev::Nav(NavEv::App(url, tab, clicked)));
        }
        return refuse();
    }
    let flags = unsafe { act.modifierFlags() };
    let middle = unsafe { act.buttonNumber() } == 4;
    if clicked && (scheme == "http" || scheme == "https") && (middle || flags.contains(NSEventModifierFlags::Command)) {
        // Shift: go there at once.
        let _ = proxy.send_event(Ev::Nav(NavEv::Behind(url, tab, flags.contains(NSEventModifierFlags::Shift))));
        return refuse();
    }
    // SAFETY: as above.
    let main = unsafe { act.targetFrame().is_some_and(|f| f.isMainFrame()) };
    let get = unsafe { act.request() }.HTTPMethod().is_none_or(|m| m.to_string().eq_ignore_ascii_case("GET"));
    if scheme == "http" && main && get && let Some(u) = crate::https_first::upgrade(tab, &url) {
        let _ = proxy.send_event(Ev::Nav(NavEv::Upgrade(tab, u)));
        return refuse();
    }
    // SAFETY: WebKit passes the live view.
    if main && let Some(v) = unsafe { v.as_ref() } {
        crate::mac::follow_site(v, &url);
    }
    usual();
}

/// Call after the view is built and before its first load.
pub fn attach(view: &WebView, tab: u32, proxy: &EventLoopProxy<Ev>) {
    static ONCE: Once = Once::new();
    let v = view.webview();
    PAGES.with(|p| p.borrow_mut().insert(&**v as *const WKWebView as usize, Page { tab, proxy: proxy.clone(), asked: 0, last: None, quiet: false, logins: (0, 0, None) }));
    // SAFETY: main thread; the added methods have the signatures of `WKUIDelegate` and `WKNavigationDelegate`.
    // WebKit looks up which methods a delegate has when it is set, so both are set again; wry keeps them alive.
    unsafe {
        let (Some(ui), Some(nav)) = (v.UIDelegate(), v.navigationDelegate()) else { return };
        ONCE.call_once(|| {
            let o: &AnyObject = (*ui).as_ref();
            add_dialogs(o.class());
            let o: &AnyObject = (*nav).as_ref();
            let class = o.class();
            class_addMethod(class as *const _ as *mut _, sel!(webView:didReceiveAuthenticationChallenge:completionHandler:), std::mem::transmute::<Auth, Imp>(auth), c"v@:@@@?".as_ptr());
            #[cfg(not(feature = "mas"))]
            crate::page_keys::add(class);
            if let Some(m) = class.instance_method(sel!(webView:decidePolicyForNavigationAction:decisionHandler:)) {
                let old = m.set_implementation(std::mem::transmute::<Policy, Imp>(policy));
                let _ = WRY_POLICY.set(std::mem::transmute::<Imp, Policy>(old));
            }
        });
        v.setUIDelegate(None);
        v.setUIDelegate(Some(&ui));
        v.setNavigationDelegate(None);
        v.setNavigationDelegate(Some(&nav));
    }
}

/// Adds the page dialogs to a UI delegate class.
///
/// # Safety
/// `class` must be the class of a `WKUIDelegate`; call before the delegate is set on a view.
pub unsafe fn add_dialogs(class: &AnyClass) {
    let class = class as *const _ as *mut _;
    unsafe {
        class_addMethod(class, sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:), std::mem::transmute::<Alert, Imp>(alert), c"v@:@@@@?".as_ptr());
        class_addMethod(class, sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:), std::mem::transmute::<Confirm, Imp>(confirm), c"v@:@@@@?".as_ptr());
        class_addMethod(
            class,
            sel!(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:),
            std::mem::transmute::<Prompt, Imp>(prompt),
            c"v@:@@@@@?".as_ptr(),
        );
    }
}

/// The page's own address now: single-page sites change it without a load (`history.pushState`).
pub fn live_url(view: &WebView) -> Option<String> {
    // SAFETY: main thread, live view.
    unsafe { view.webview().URL() }.and_then(|u| u.absoluteString()).map(|s| s.to_string())
}

/// Name of the app that opens `url`; `None` = none is installed.
pub fn app_for(url: &str) -> Option<String> {
    let u = objc2_foundation::NSURL::URLWithString(&ns(url))?;
    let app = objc2_app_kit::NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&u)?;
    let name = app.lastPathComponent()?.to_string();
    Some(name.trim_end_matches(".app").to_string())
}

pub fn open_app(url: &str) {
    if let Some(u) = objc2_foundation::NSURL::URLWithString(&ns(url)) {
        objc2_app_kit::NSWorkspace::sharedWorkspace().openURL(&u);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_windows_end() {
        let now = Some(Instant::now());
        assert!(may_login((0, 0, None)) && may_login((2, 2, now)));
        assert!(!may_login((3, 0, None))); // a page full of pictures behind logins
        assert!(!may_login((0, 3, now))); // loads itself again after every "Cancel"
        assert!(last_input() <= Instant::now());
    }
}
