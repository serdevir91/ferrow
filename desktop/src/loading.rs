//! Whether a tab is loading, for the toolbar's progress line, the Stop button and the spinner in the tab.
//!
//! wry reports a page only when its first bytes are there (`Ev::Load`), so a click on a slow link looked dead.
//! macOS: the missing `WKNavigationDelegate` methods (start, failed, cancelled) are added to wry's delegate
//! class. Windows: `NavigationStarting` and `NavigationCompleted`, matched by their id, because the end of a
//! cancelled navigation can come after the start of the next one. Pages that fail go to `nav.rs`.

use tao::event_loop::EventLoopProxy;
use wry::WebView;

use crate::Ev;
use crate::nav::NavEv;

/// One of Ferrow's own pages: it is there at once and shows no progress. The user's files count as web pages.
pub fn own_page(url: &str) -> bool {
    let u = crate::logical_url(url);
    crate::is_internal(&u) && !u.starts_with("ferrow://file/")
}

#[cfg(target_os = "macos")]
mod sys {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use objc2::ffi::class_addMethod;
    use objc2::runtime::{AnyObject, Imp, Sel};
    use objc2::sel;
    use objc2_foundation::{NSError, NSString, NSURL, NSURLErrorDomain};
    use objc2_web_kit::WKWebView;
    use wry::WebViewExtMacOS;

    use super::*;

    thread_local! {
        /// Tab of each webview, by address; a new view at an old address replaces the entry.
        static TABS: RefCell<HashMap<usize, (u32, EventLoopProxy<Ev>)>> = RefCell::default();
    }

    fn report(v: &WKWebView, on: bool) {
        // SAFETY: main thread, live view.
        let url = unsafe { v.URL() }.and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
        TABS.with(|t| {
            if let Some((id, p)) = t.borrow().get(&(v as *const WKWebView as usize)) {
                let _ = p.send_event(Ev::Loading(*id, on, own_page(&url)));
            }
        });
    }

    type Start = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut WKWebView, *mut AnyObject);
    type Fail = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut WKWebView, *mut AnyObject, *mut NSError);

    unsafe extern "C-unwind" fn started(_: *mut AnyObject, _: Sel, v: *mut WKWebView, _: *mut AnyObject) {
        // SAFETY: WebKit passes the live webview.
        if let Some(v) = unsafe { v.as_ref() } {
            report(v, true);
        }
    }

    unsafe extern "C-unwind" fn failed(_: *mut AnyObject, _: Sel, v: *mut WKWebView, _: *mut AnyObject, _: *mut NSError) {
        // SAFETY: WebKit passes the live webview. Still loading = the next page took over.
        if let Some(v) = unsafe { v.as_ref() } {
            report(v, unsafe { v.isLoading() });
        }
    }

    /// Nothing of the page came: Ferrow says so. (A page that broke off later stays as it is.)
    unsafe extern "C-unwind" fn failed_start(this: *mut AnyObject, cmd: Sel, v: *mut WKWebView, n: *mut AnyObject, e: *mut NSError) {
        // SAFETY: as in `failed`; the error is live.
        unsafe { failed(this, cmd, v, n, e) };
        let (Some(v), Some(e)) = (unsafe { v.as_ref() }, unsafe { e.as_ref() }) else { return };
        // -999 = cancelled (Stop, or another page took over). Downloads and links to other apps end in WebKit's own domain.
        if *e.domain() != *unsafe { NSURLErrorDomain } || e.code() == -999 {
            return;
        }
        let url = e.userInfo().objectForKey(&NSString::from_str("NSErrorFailingURLKey")).and_then(|u| u.downcast::<NSURL>().ok()).and_then(|u| u.absoluteString()).map(|s| s.to_string());
        let Some(url) = url.filter(|u| u.starts_with("http")) else { return };
        TABS.with(|t| {
            if let Some((id, p)) = t.borrow().get(&(v as *const WKWebView as usize)) {
                let _ = p.send_event(Ev::Nav(NavEv::Failed(*id, url, e.code() as i64)));
            }
        });
    }

    /// Call before the first load.
    pub fn attach(view: &WebView, id: u32, proxy: &EventLoopProxy<Ev>) {
        let v = view.webview();
        TABS.with(|t| t.borrow_mut().insert(&**v as *const WKWebView as usize, (id, proxy.clone())));
        // SAFETY: main thread; the methods have the signatures of `WKNavigationDelegate` and wry's class does
        // not have them (`class_addMethod` leaves an existing one alone). WebKit looks up which methods the
        // delegate has when it is set, so it is set again; wry keeps the delegate itself alive.
        unsafe {
            let Some(d) = v.navigationDelegate() else { return };
            let o: &AnyObject = (*d).as_ref();
            let class = o.class() as *const _ as *mut _;
            class_addMethod(class, sel!(webView:didStartProvisionalNavigation:), std::mem::transmute::<Start, Imp>(started), c"v@:@@".as_ptr());
            let fail = std::mem::transmute::<Fail, Imp>(failed);
            class_addMethod(class, sel!(webView:didFailProvisionalNavigation:withError:), std::mem::transmute::<Fail, Imp>(failed_start), c"v@:@@@".as_ptr());
            class_addMethod(class, sel!(webView:didFailNavigation:withError:), fail, c"v@:@@@".as_ptr());
            v.setNavigationDelegate(None);
            v.setNavigationDelegate(Some(&d));
        }
    }

    pub fn busy(view: &WebView) -> bool {
        // SAFETY: main thread, live view.
        unsafe { view.webview().isLoading() }
    }

    pub fn stop(view: &WebView) {
        // SAFETY: main thread, live view.
        unsafe { view.webview().stopLoading() };
    }
}

#[cfg(windows)]
mod sys {
    use std::cell::Cell;
    use std::rc::Rc;

    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{NavigationCompletedEventHandler, NavigationStartingEventHandler, take_pwstr};
    use windows::core::{BOOL, Interface, PWSTR};
    use wry::WebViewExtWindows;

    use super::*;

    /// Call before the first load.
    pub fn attach(view: &WebView, id: u32, proxy: &EventLoopProxy<Ev>) {
        let (p1, p2) = (proxy.clone(), proxy.clone());
        let last = Rc::new(Cell::new(0u64));
        let now = last.clone();
        let core = view.webview();
        let mut token = 0i64;
        // SAFETY: UI thread, live view; WebView2 keeps the handlers for the life of the view.
        unsafe {
            let _ = core.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(a) = args {
                        let (mut uri, mut nav) = (PWSTR::null(), 0u64);
                        a.Uri(&mut uri)?;
                        a.NavigationId(&mut nav)?;
                        let uri = take_pwstr(uri);
                        // A form that is sent has a content type; everything else is a GET.
                        let form = a.RequestHeaders().is_ok_and(|h| {
                            let mut has = BOOL(0);
                            h.Contains(windows::core::w!("Content-Type"), &mut has).is_ok() && has.as_bool()
                        });
                        if !form && let Some(u) = crate::https_first::upgrade(id, &uri) {
                            a.SetCancel(true)?;
                            let _ = p1.send_event(Ev::Nav(NavEv::Upgrade(id, u)));
                            return Ok(());
                        }
                        now.set(nav);
                        let _ = p1.send_event(Ev::Loading(id, true, own_page(&uri)));
                    }
                    Ok(())
                })),
                &mut token,
            );
            // wry says "finished" for pages that failed too: here is the only place that knows.
            let _ = core.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |core, args| {
                    if let (Some(core), Some(a)) = (core, args) {
                        let mut nav = 0u64;
                        a.NavigationId(&mut nav)?;
                        if nav == last.get() {
                            let _ = p2.send_event(Ev::Loading(id, false, false));
                            let (mut ok, mut why, mut uri) = (BOOL(1), COREWEBVIEW2_WEB_ERROR_STATUS::default(), PWSTR::null());
                            a.IsSuccess(&mut ok)?;
                            a.WebErrorStatus(&mut why)?;
                            // The server's own "not found" page counts as a page; it is no success for WebView2.
                            let mut http = 0i32;
                            if let Ok(a) = a.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
                                let _ = a.HttpStatusCode(&mut http);
                            }
                            // Only what `nav.rs` acts on (0 = anything else); the error page is WebView2's own.
                            let code = if why == COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT { -1004 } else if why == COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT { -1001 } else { 0 };
                            if ok.as_bool() || http >= 400 {
                                let _ = p2.send_event(Ev::Nav(NavEv::Loaded(id)));
                            } else {
                                core.Source(&mut uri)?;
                                let _ = p2.send_event(Ev::Nav(NavEv::Failed(id, take_pwstr(uri), code)));
                            }
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
        }
    }

    /// The events are complete here: the state they gave stands.
    pub fn busy(_: &WebView) -> bool {
        true
    }

    pub fn stop(view: &WebView) {
        // SAFETY: UI thread, live view.
        let _ = unsafe { view.webview().Stop() };
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod sys {
    use super::*;

    pub fn attach(_: &WebView, _: u32, _: &EventLoopProxy<Ev>) {}
    pub fn busy(_: &WebView) -> bool {
        false
    }
    pub fn stop(view: &WebView) {
        let _ = view.evaluate_script("window.stop()");
    }
}

pub use sys::{attach, busy, stop};

#[cfg(test)]
mod tests {
    #[test]
    fn only_ferrows_own_pages_load_without_progress() {
        assert!(super::own_page("ferrow://home/") && super::own_page("ferrow://stats/"));
        assert!(!super::own_page("https://example.com/") && !super::own_page("ferrow://file/abc/a.pdf"));
    }
}
