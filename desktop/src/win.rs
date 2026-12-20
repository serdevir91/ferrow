//! Windows-only WebView2 hooks: network ad blocking via WebResourceRequested, page tracking via
//! NavigationStarting, form autofill (passwords: `pw_ui.rs`), and browser extensions
//! (ICoreWebView2Profile7). Every extension call is best effort: an older WebView2 runtime
//! without extension support only gives an error, it never stops a tab from opening.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    take_pwstr, BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler, NavigationStartingEventHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler, WebResourceRequestedEventHandler,
};
use windows::core::{w, Interface, BOOL, HSTRING, PWSTR};
use wry::WebViewExtWindows;

/// Stats kind index (see `stats::KINDS`) of a request context.
fn stat_kind(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> usize {
    if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT {
        1
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE || ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA {
        2
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
        3
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
        || ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
        || ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING
        || ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET
    {
        4
    } else {
        5
    }
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let h = rest.split(['/', '?', '#']).next().unwrap_or_default();
    h.rsplit_once('@').map(|(_, h)| h).unwrap_or(h).split(':').next().unwrap_or_default()
}

fn kind(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
        "sub_frame" // the top-level document is excluded below
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET {
        "stylesheet"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE {
        "image"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA {
        "media"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT {
        "font"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT {
        "script"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST || ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH {
        "xmlhttprequest"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET {
        "websocket"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING {
        "ping"
    } else {
        "other"
    }
}

/// Hooks a tab's WebView2. `page` receives the top-level URL at each navigation start;
/// `blocked` counts blocked requests for the current page. Incognito tabs (`private`) are left
/// out of the saved statistics.
pub fn attach(wv: &wry::WebView, page: Arc<Mutex<String>>, blocked: Arc<AtomicU32>, private: bool) -> windows::core::Result<()> {
    let core = wv.webview();
    let env = wv.environment();
    unsafe {
        if let Ok(s) = core.Settings().and_then(|s| s.cast::<ICoreWebView2Settings4>()) {
            let _ = s.SetIsPasswordAutosaveEnabled(false);
            let _ = s.SetIsGeneralAutofillEnabled(true);
        }

        let mut token = 0i64;
        let p = page.clone();
        let b = blocked.clone();
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    if let Ok(mut g) = p.lock() {
                        *g = take_pwstr(uri);
                    }
                    b.store(0, Ordering::Relaxed);
                }
                Ok(())
            })),
            &mut token,
        )?;

        core.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        core.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                if !crate::blocking::enabled() {
                    return Ok(());
                }
                let Some(engine) = crate::blocking::current() else { return Ok(()) };
                let req = args.Request()?;
                let mut uri = PWSTR::null();
                req.Uri(&mut uri)?;
                let url = take_pwstr(uri);
                if !url.starts_with("http") {
                    return Ok(());
                }
                let page_url = page.lock().map(|g| g.clone()).unwrap_or_default();
                if url == page_url {
                    return Ok(()); // never block the page itself
                }
                let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                args.ResourceContext(&mut ctx)?;
                if engine.should_block(&url, &page_url, kind(ctx)) {
                    blocked.fetch_add(1, Ordering::Relaxed);
                    if !private {
                        crate::stats::record(stat_kind(ctx), host(&url));
                    }
                    let resp = env.CreateWebResourceResponse(None, 403, w!("Blocked by Ferrow"), w!(""))?;
                    args.SetResponse(&resp)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

/// An extension as WebView2 knows it.
#[derive(Debug, Clone)]
pub struct ExtState {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

fn profile(wv: &wry::WebView) -> windows::core::Result<ICoreWebView2Profile7> {
    unsafe { wv.webview().cast::<ICoreWebView2_13>()?.Profile()?.cast::<ICoreWebView2Profile7>() }
}

fn ext_state(e: &ICoreWebView2BrowserExtension) -> windows::core::Result<ExtState> {
    unsafe {
        let (mut id, mut name, mut on) = (PWSTR::null(), PWSTR::null(), BOOL::default());
        e.Id(&mut id)?;
        e.Name(&mut name)?;
        e.IsEnabled(&mut on)?;
        Ok(ExtState { id: take_pwstr(id), name: take_pwstr(name), enabled: on.as_bool() })
    }
}

/// Installs the unpacked extension in `dir` into the profile of `wv` (it stays installed across
/// restarts; WebView2 keeps using the folder, so it must not be deleted).
pub fn add_extension(wv: &wry::WebView, dir: &std::path::Path, done: impl FnOnce(Result<ExtState, String>) + 'static) {
    let r = profile(wv).and_then(|p| unsafe {
        let mut done = Some(done);
        let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |res, ext| {
            let out = match (res, ext) {
                (Ok(()), Some(e)) => ext_state(&e).map_err(|e| e.message().to_string()),
                (Err(e), _) => Err(e.message().to_string()),
                _ => Err("WebView2 did not return the extension.".into()),
            };
            if let Some(d) = done.take() {
                d(out);
            }
            Ok(())
        }));
        p.AddBrowserExtension(&HSTRING::from(dir), &handler)
    });
    if let Err(e) = r {
        eprintln!("extensions: {e}");
    }
}

/// Lists the profile's extensions. `done` gets `None` when this WebView2 runtime has no extension support.
pub fn extensions(wv: &wry::WebView, done: impl FnOnce(Option<Vec<ExtState>>) + 'static) {
    let mut done = Some(done);
    let p = match profile(wv) {
        Ok(p) => p,
        Err(_) => {
            if let Some(d) = done.take() {
                d(None);
            }
            return;
        }
    };
    let cell = std::rc::Rc::new(std::cell::RefCell::new(done));
    let c2 = cell.clone();
    let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |res, list| {
        let mut out = Vec::new();
        if let (Ok(()), Some(list)) = (res, list) {
            unsafe {
                let mut n = 0u32;
                list.Count(&mut n)?;
                for i in 0..n {
                    if let Ok(s) = list.GetValueAtIndex(i).and_then(|e| ext_state(&e)) {
                        out.push(s);
                    }
                }
            }
        }
        if let Some(d) = c2.borrow_mut().take() {
            d(Some(out));
        }
        Ok(())
    }));
    if unsafe { p.GetBrowserExtensions(&handler) }.is_err() {
        if let Some(d) = cell.borrow_mut().take() {
            d(None);
        }
    }
}

/// Finds extension `id` in the profile and runs `f` on it.
fn with_ext(wv: &wry::WebView, id: String, f: impl FnOnce(Option<ICoreWebView2BrowserExtension>) + 'static) {
    let Ok(p) = profile(wv) else { return f(None) };
    let mut f = Some(f);
    let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_, list| {
        let mut found = None;
        if let Some(list) = list {
            unsafe {
                let mut n = 0u32;
                list.Count(&mut n)?;
                for i in 0..n {
                    let e = list.GetValueAtIndex(i)?;
                    if ext_state(&e).is_ok_and(|s| s.id == id) {
                        found = Some(e);
                        break;
                    }
                }
            }
        }
        if let Some(f) = f.take() {
            f(found);
        }
        Ok(())
    }));
    let _ = unsafe { p.GetBrowserExtensions(&handler) };
}

/// Uninstalls extension `id` from the profile; `done` runs when WebView2 has removed it.
pub fn remove_extension(wv: &wry::WebView, id: &str, done: impl FnOnce() + 'static) {
    with_ext(wv, id.to_string(), move |e| {
        let Some(e) = e else { return done() };
        let mut done = Some(done);
        let handler = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |_| {
            if let Some(d) = done.take() {
                d();
            }
            Ok(())
        }));
        let _ = unsafe { e.Remove(&handler) };
    });
}

/// Turns extension `id` on or off; `done` runs when WebView2 has applied it.
pub fn enable_extension(wv: &wry::WebView, id: &str, on: bool, done: impl FnOnce() + 'static) {
    with_ext(wv, id.to_string(), move |e| {
        let Some(e) = e else { return done() };
        let mut done = Some(done);
        let handler = BrowserExtensionEnableCompletedHandler::create(Box::new(move |_| {
            if let Some(d) = done.take() {
                d();
            }
            Ok(())
        }));
        let _ = unsafe { e.Enable(on, &handler) };
    });
}

/// Windows 11 22H2 and later: Mica system backdrop for the window, shown through the transparent
/// chrome webviews. False (nothing changed) on older Windows, where the attribute is unknown; the
/// chrome then stays opaque with its CSS gradient.
pub fn mica(window: &tao::window::Window) -> bool {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMSBT_AUTO, DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows::Win32::UI::Controls::MARGINS;
    let hwnd = HWND(window.hwnd() as _);
    let set = |kind: windows::Win32::Graphics::Dwm::DWM_SYSTEMBACKDROP_TYPE| unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &kind as *const _ as *const _, std::mem::size_of_val(&kind) as u32)
    };
    if set(DWMSBT_MAINWINDOW).is_err() {
        return false;
    }
    // The whole client area is "frame", so the backdrop shows wherever nothing opaque is drawn.
    let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    if unsafe { DwmExtendFrameIntoClientArea(hwnd, &m) }.is_err() {
        let _ = set(DWMSBT_AUTO);
        return false;
    }
    // Transparent black = backdrop in the extended frame (tao fills the client with it).
    window.set_background_color(Some((0, 0, 0, 0)));
    true
}

/// Shows the window behind all others without activating it (`--automation`).
pub fn show_behind(window: &tao::window::Window) {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_BOTTOM, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW};
    // SAFETY: tao's own live window handle on its thread.
    let _ = unsafe { SetWindowPos(HWND(window.hwnd() as _), Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW) };
}
