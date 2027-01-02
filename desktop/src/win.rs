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

/// Ferrow is a window program: `println!` reaches the terminal it was started from only after this.
/// Output that goes to a file or a pipe stays as it is.
pub fn console() {
    use windows::Win32::System::Console::{AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE};
    // SAFETY: plain calls without pointers.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).map_or(true, |h| h.is_invalid() || h.0.is_null()) {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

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
                let page_url = page.lock().map(|g| g.clone()).unwrap_or_default();
                if !crate::blocking::active(&page_url, private) {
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

/// What a tab's page does besides loading: new address without a load, full screen, a dead process.
pub fn follow(wv: &wry::WebView, id: u32, proxy: &tao::event_loop::EventLoopProxy<crate::Ev>) {
    use crate::{nav::NavEv, Ev};
    use webview2_com::{ContainsFullScreenElementChangedEventHandler, ProcessFailedEventHandler, SourceChangedEventHandler};
    let core = wv.webview();
    let (p1, p2, p3, p4) = (proxy.clone(), proxy.clone(), proxy.clone(), proxy.clone());
    let mut token = 0i64;
    // SAFETY: UI thread, live view; WebView2 keeps the handlers for the life of the view.
    unsafe {
        let _ = core.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |core, args| {
                let (Some(core), Some(args)) = (core, args) else { return Ok(()) };
                let (mut new, mut uri) = (BOOL(0), PWSTR::null());
                args.IsNewDocument(&mut new)?;
                if !new.as_bool() {
                    core.Source(&mut uri)?;
                    let _ = p1.send_event(Ev::Nav(NavEv::Address(id, take_pwstr(uri))));
                }
                Ok(())
            })),
            &mut token,
        );
        // Without this WebView2 asks Windows for a torrent app.
        let _ = core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let uri = take_pwstr(uri);
                if crate::torrents::is_link(&uri) {
                    let mut user = BOOL(0);
                    args.IsUserInitiated(&mut user)?;
                    args.SetCancel(true)?;
                    let _ = p4.send_event(Ev::Nav(NavEv::App(uri, id, user.as_bool())));
                }
                Ok(())
            })),
            &mut token,
        );
        let _ = core.add_ContainsFullScreenElementChanged(
            &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |core, _| {
                let Some(core) = core else { return Ok(()) };
                let mut on = BOOL(0);
                core.ContainsFullScreenElement(&mut on)?;
                let _ = p2.send_event(Ev::Nav(NavEv::PageFull(id, on.as_bool())));
                Ok(())
            })),
            &mut token,
        );
        let _ = core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                args.ProcessFailedKind(&mut kind)?;
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                    let _ = p3.send_event(Ev::Nav(NavEv::BrowserGone));
                } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                    let _ = p3.send_event(Ev::Nav(NavEv::Crashed(id)));
                }
                Ok(())
            })),
            &mut token,
        );
    }
}

/// Browser shortcuts (`keys.rs`), taken before the page sees them.
pub fn accelerators(wv: &wry::WebView, proxy: &tao::event_loop::EventLoopProxy<crate::Ev>) {
    use webview2_com::AcceleratorKeyPressedEventHandler;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
    let p = proxy.clone();
    let mut token = 0i64;
    // SAFETY: UI thread, live view.
    unsafe {
        let _ = wv.controller().add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let (mut kind, mut vk) = (COREWEBVIEW2_KEY_EVENT_KIND::default(), 0u32);
                args.KeyEventKind(&mut kind)?;
                args.VirtualKey(&mut vk)?;
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
                    return Ok(());
                }
                let down = |k: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
                if let Some(k) = crate::keys::command(vk, crate::keys::Held { ctrl: down(VK_CONTROL), shift: down(VK_SHIFT), alt: down(VK_MENU) }) {
                    args.SetHandled(true)?;
                    let _ = p.send_event(crate::Ev::Nav(crate::nav::NavEv::Key(k)));
                }
                Ok(())
            })),
            &mut token,
        );
    }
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

/// Clears browsing data from `from` (Unix time) on (`clear.rs`).
pub fn clear_data(wv: &wry::WebView, what: crate::clear::What, from: u64, done: impl Fn(bool) + 'static) -> windows::core::Result<()> {
    let mut kinds = 0;
    if what.history {
        kinds |= COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY.0 | COREWEBVIEW2_BROWSING_DATA_KINDS_DOWNLOAD_HISTORY.0;
    }
    if what.cookies {
        kinds |= COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE.0;
    }
    if what.cache {
        kinds |= COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0;
    }
    let handler = webview2_com::ClearBrowsingDataCompletedHandler::create(Box::new(move |r| {
        done(r.is_ok());
        Ok(())
    }));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or_default();
    unsafe { profile(wv)?.cast::<ICoreWebView2Profile2>()?.ClearBrowsingDataInTimeRange(COREWEBVIEW2_BROWSING_DATA_KINDS(kinds), from as f64, now + 86_400.0, &handler) }
}

/// "Developer tools" in Settings: F12, Ctrl+Shift+I and "Inspect" in the page menu (from the next page on).
pub fn dev_tools(wv: &wry::WebView, on: bool) {
    unsafe {
        if let Ok(s) = wv.webview().Settings() {
            let _ = s.SetAreDevToolsEnabled(on);
        }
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
