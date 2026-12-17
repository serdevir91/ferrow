//! Windows-only WebView2 hooks: network ad blocking via WebResourceRequested, page tracking via
//! NavigationStarting, and Edge's built-in password save/fill.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{take_pwstr, NavigationStartingEventHandler, WebResourceRequestedEventHandler};
use windows::core::{w, Interface, PWSTR};
use wry::WebViewExtWindows;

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
/// `blocked` counts blocked requests for the current page.
pub fn attach(wv: &wry::WebView, page: Arc<Mutex<String>>, blocked: Arc<AtomicU32>) -> windows::core::Result<()> {
    let core = wv.webview();
    let env = wv.environment();
    unsafe {
        if let Ok(s) = core.Settings().and_then(|s| s.cast::<ICoreWebView2Settings4>()) {
            let _ = s.SetIsPasswordAutosaveEnabled(true);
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
