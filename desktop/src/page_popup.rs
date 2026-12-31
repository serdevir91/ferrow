//! Popup windows that pages open with a size (`window.open(url, name, "width=…")`): "Continue with Google",
//! payment and share windows. They are real windows with an opener, because the page waits for an answer
//! through `window.opener`; a new tab has none, so the sign-in would never reach the site.
//! Windows without a size (links with `target=_blank`) stay tabs. Windows: WebView2's own popup window.
//! macOS: the window below. It shows the site's address in its title, has Ferrow's ad blocking and passkeys
//! (sites confirm it is you in such windows), and none of the tab scripts (password fill, agents): those
//! belong to the opener's tab.

use std::sync::atomic::{AtomicU32, Ordering};

use tao::event_loop::EventLoopProxy;
use wry::{NewWindowFeatures, NewWindowResponse};

use crate::Ev;

/// The tab in front (`App::render`). Other tabs are driven by agents: theirs open as background tabs.
pub static FRONT: AtomicU32 = AtomicU32::new(u32::MAX);

fn web(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    u.is_empty() || u.starts_with("about:blank") || ((u.starts_with("https://") || u.starts_with("http://")) && !crate::is_internal(&crate::logical_url(&u)))
}

/// `--automation` only, where popup windows become tabs a script can drive. `window.open` answered null for them,
/// and pages (Google Ads' "confirm it is you") take that for a blocked popup and stop listening for its result,
/// which often comes over a BroadcastChannel. The page gets an object that looks like an open window instead.
pub fn page_script() -> Option<&'static str> {
    crate::agent::AUTOMATION.load(Ordering::Relaxed).then_some(
        r#"(function(){var open0=window.open;window.open=function open(u,n,f){var w=open0.apply(this,arguments);
if(w||!/\b(popup|(inner)?(width|height))\b/i.test(String(f||'')))return w;
return {closed:false,opener:window,location:{href:String(u||'')},close:function(){this.closed=true},focus:function(){},blur:function(){},postMessage:function(){}}}})();"#,
    )
}

/// Answer to a page of tab `opener` that wants a new window.
pub fn request(proxy: &EventLoopProxy<Ev>, opener: u32, url: String, f: &NewWindowFeatures) -> NewWindowResponse {
    let own = f.size.is_some() && web(&url) && FRONT.load(Ordering::Relaxed) == opener && !crate::agent::AUTOMATION.load(Ordering::Relaxed);
    if own {
        #[cfg(target_os = "macos")]
        if let Some(webview) = mac::open(proxy, opener, f, &url) {
            return NewWindowResponse::Create { webview };
        }
        #[cfg(not(target_os = "macos"))]
        return NewWindowResponse::Allow;
    }
    #[cfg(windows)]
    if behind() {
        let _ = proxy.send_event(Ev::Nav(crate::nav::NavEv::Behind(url, opener, false)));
        return NewWindowResponse::Deny;
    }
    let _ = proxy.send_event(Ev::Open(url, opener));
    NewWindowResponse::Deny
}

/// Ctrl is held or the middle button was just used: the link opens behind the page. WebView2 reports such a
/// click only as a new window.
#[cfg(windows)]
fn behind() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_MBUTTON};
    // SAFETY: plain calls. High bit = held now, low bit = pressed since the last question.
    unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 || GetAsyncKeyState(VK_MBUTTON.0 as i32) != 0 }
}

/// A middle click from before the last second does not count (`behind`).
#[cfg(windows)]
pub fn forget_clicks() {
    // SAFETY: as above.
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(windows::Win32::UI::Input::KeyboardAndMouse::VK_MBUTTON.0 as i32) };
}

/// Popups count from here in the ids of passkey requests; tab ids stay far below.
#[cfg(target_os = "macos")]
const FIRST: u32 = 1 << 31;

/// The page and live address of an open popup, for passkeys.
#[cfg(target_os = "macos")]
pub fn view(id: u32) -> Option<(objc2::rc::Retained<objc2_web_kit::WKWebView>, String)> {
    mac::view(id)
}

/// Frees closed popups; called from the event loop, not from WebKit's own callback.
pub fn sweep() {
    #[cfg(target_os = "macos")]
    mac::sweep();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicU32, Ordering};

    use block2::DynBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSAppearanceCustomization, NSBackingStoreType, NSWindow, NSWindowDelegate, NSWindowStyleMask};
    use objc2_foundation::{NSNotification, NSPoint, NSRect, NSSize, NSString};
    use objc2_web_kit::{
        WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKScriptMessage, WKScriptMessageHandler, WKUIDelegate, WKUserContentController,
        WKUserScript, WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWindowFeatures,
    };
    use tao::event_loop::EventLoopProxy;
    use wry::NewWindowFeatures;

    use crate::Ev;

    struct Popup {
        id: u32,
        window: Retained<NSWindow>,
        view: Retained<WKWebView>,
        _delegate: Retained<Delegate>,
        closed: bool,
    }

    thread_local! {
        static POPUPS: RefCell<Vec<Popup>> = const { RefCell::new(Vec::new()) };
    }

    struct Ivars {
        proxy: EventLoopProxy<Ev>,
        opener: u32,
        id: u32,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "FerrowPopupDelegate"]
        #[ivars = Ivars]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl NSWindowDelegate for Delegate {
            #[unsafe(method(windowWillClose:))]
            fn will_close(&self, n: &NSNotification) {
                let Some(w) = n.object() else { return };
                let gone = Retained::as_ptr(&w) as usize;
                POPUPS.with(|p| p.borrow_mut().iter_mut().filter(|p| Retained::as_ptr(&p.window) as usize == gone).for_each(|p| p.closed = true));
                let _ = self.ivars().proxy.send_event(Ev::PopupClosed);
            }
        }

        unsafe impl WKUIDelegate for Delegate {
            /// The page closed itself (`window.close()` after the sign-in).
            #[unsafe(method(webViewDidClose:))]
            fn did_close(&self, v: &WKWebView) {
                if let Some(w) = v.window() {
                    w.close();
                }
            }

            /// Links and windows out of a popup open as tabs.
            #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
            fn create(&self, _v: &WKWebView, _c: &WKWebViewConfiguration, a: &WKNavigationAction, _f: &WKWindowFeatures) -> Option<Retained<WKWebView>> {
                // SAFETY: property of a live action.
                let url = unsafe { a.request() }.URL().and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
                if url.starts_with("http") && super::web(&url) {
                    let _ = self.ivars().proxy.send_event(Ev::Open(url, self.ivars().opener));
                }
                None
            }
        }

        unsafe impl WKScriptMessageHandler for Delegate {
            /// Passkey requests of the popup's own page.
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn message(&self, _c: &WKUserContentController, m: &WKScriptMessage) {
                // SAFETY: properties of a live message.
                let (frame, body) = unsafe { (m.frameInfo(), m.body().downcast::<NSString>()) };
                // SAFETY: as above. The address of the page that sent it, not of the one shown when it is read.
                let (main, url) = unsafe { (frame.isMainFrame(), frame.request().URL().and_then(|u| u.absoluteString())) };
                if let (true, Some(url), Ok(body)) = (main, url, body) {
                    let _ = self.ivars().proxy.send_event(Ev::PopupIpc(self.ivars().id, body.to_string(), url.to_string()));
                }
            }
        }

        unsafe impl WKNavigationDelegate for Delegate {
            /// Web pages only: no `ferrow://` page and no other app from a popup.
            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn policy(&self, _v: &WKWebView, a: &WKNavigationAction, done: &DynBlock<dyn Fn(WKNavigationActionPolicy)>) {
                // SAFETY: properties of a live action.
                let (main, url) = unsafe { (a.targetFrame().is_none_or(|f| f.isMainFrame()), a.request().URL().and_then(|u| u.absoluteString())) };
                let url = url.map(|s| s.to_string()).unwrap_or_default();
                let ok = super::web(&url) || (!main && !url.starts_with("ferrow:")) || url.starts_with("blob:");
                done.call((if ok { WKNavigationActionPolicy::Allow } else { WKNavigationActionPolicy::Cancel },));
            }

            #[unsafe(method(webView:didCommitNavigation:))]
            fn committed(&self, v: &WKWebView, _n: Option<&WKNavigation>) {
                name(v);
            }

            #[unsafe(method(webView:didFinishNavigation:))]
            fn finished(&self, v: &WKWebView, _n: Option<&WKNavigation>) {
                name(v);
            }
        }
    );

    /// Window title = the site's address (who asks for the password), subtitle = the page's title.
    fn name(v: &WKWebView) {
        let Some(w) = v.window() else { return };
        // SAFETY: properties of a live webview.
        let (url, title) = unsafe { (v.URL().and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default(), v.title()) };
        let host = crate::mac::host(&url);
        let shown = if url.starts_with("http://") { format!("Not secure: {host}") } else { host.to_string() };
        w.setTitle(&NSString::from_str(if shown.is_empty() { "Ferrow" } else { &shown }));
        w.setSubtitle(&title.unwrap_or_default());
    }

    pub fn open(proxy: &EventLoopProxy<Ev>, opener: u32, f: &NewWindowFeatures, url: &str) -> Option<Retained<WKWebView>> {
        let mtm = MainThreadMarker::new()?;
        let from = f.opener.webview.window()?;
        let room = from.screen()?.visibleFrame();
        let size = f.size?;
        let (w, h) = (size.width.clamp(320.0, room.size.width), size.height.clamp(240.0, room.size.height - 40.0));
        // Over the middle of the opener's window: positions from pages assume other window frames.
        let base = from.frame();
        let x = (base.origin.x + (base.size.width - w) / 2.0).clamp(room.origin.x, room.origin.x + room.size.width - w);
        let y = (base.origin.y + (base.size.height - h) / 2.0).clamp(room.origin.y, room.origin.y + room.size.height - h);
        let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
        static NEXT: AtomicU32 = AtomicU32::new(super::FIRST);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let delegate = Delegate::alloc(mtm).set_ivars(Ivars { proxy: proxy.clone(), opener, id });
        // SAFETY: plain AppKit and WebKit calls on the main thread. The configuration is the one WebKit gave for this
        // window; its script controller is replaced, because the given one is the opener tab's (its messages would
        // count as the tab's).
        let (window, view) = unsafe {
            let delegate: Retained<Delegate> = msg_send![super(delegate), init];
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(mtm.alloc::<NSWindow>(), rect, style, NSBackingStoreType::Buffered, false);
            window.setReleasedWhenClosed(false);
            let config = &f.opener.target_configuration;
            let scripts = WKUserContentController::new(mtm);
            crate::mac::add_rules(&scripts, crate::blocking::active(url, !config.websiteDataStore().isPersistent()));
            if let Some(js) = crate::passkey::page_script(!config.websiteDataStore().isPersistent()) {
                scripts.addScriptMessageHandler_name(ProtocolObject::from_ref(&*delegate), &NSString::from_str("ipc"));
                scripts.addUserScript(&WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                    mtm.alloc::<WKUserScript>(),
                    &NSString::from_str(js),
                    WKUserScriptInjectionTime::AtDocumentStart,
                    true,
                ));
            }
            config.setUserContentController(&scripts);
            let view = WKWebView::initWithFrame_configuration(mtm.alloc::<WKWebView>(), NSRect::new(NSPoint::new(0.0, 0.0), rect.size), config);
            view.setCustomUserAgent(f.opener.webview.customUserAgent().as_deref());
            {
                let o: &objc2::runtime::AnyObject = (*delegate).as_ref();
                crate::nav_mac::add_dialogs(o.class());
                #[cfg(not(feature = "mas"))]
                crate::page_keys::add(o.class());
            }
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            POPUPS.with(|p| p.borrow_mut().push(Popup { id, window: window.clone(), view: view.clone(), _delegate: delegate, closed: false }));
            (window, view)
        };
        window.setAppearance(from.appearance().as_deref());
        window.setTitle(&NSString::from_str("Ferrow"));
        window.setContentView(Some(&view));
        window.makeKeyAndOrderFront(None);
        Some(view)
    }

    pub fn view(id: u32) -> Option<(Retained<WKWebView>, String)> {
        let v = POPUPS.with(|p| p.borrow().iter().find(|p| p.id == id && !p.closed).map(|p| p.view.clone()))?;
        // SAFETY: property of a live webview.
        let url = unsafe { v.URL() }.and_then(|u| u.absoluteString())?.to_string();
        Some((v, url))
    }

    pub fn sweep() {
        let gone: Vec<Popup> = POPUPS.with(|p| {
            let mut p = p.borrow_mut();
            let (gone, open) = std::mem::take(&mut *p).into_iter().partition(|p| p.closed);
            *p = open;
            gone
        });
        for p in &gone {
            // SAFETY: the delegates are weak references; cleared before their object goes.
            unsafe {
                p.view.setUIDelegate(None);
                p.view.setNavigationDelegate(None);
            }
            p.window.setDelegate(None);
            p.window.setContentView(None);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_web_pages_get_a_window() {
        for ok in ["", "about:blank", "https://accounts.google.com/gsi/select", "HTTP://a.example/"] {
            assert!(super::web(ok), "{ok}");
        }
        for no in ["ferrow://passwords", "http://ferrow.passwords/", "javascript:1", "file:///etc/passwd", "data:text/html,x"] {
            assert!(!super::web(no), "{no}");
        }
    }
}
