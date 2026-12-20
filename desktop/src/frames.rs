//! Frames of other sites for AI agents (`list_frames`, `evaluate` with `frame`): the page's own scripts cannot see
//! into them. Reading and scripts only, no native input.

pub use imp::{eval_in, page_frames};

#[cfg(all(target_os = "macos", not(feature = "mas")))]
mod imp {
    use std::cell::RefCell;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObjectProtocol};
    use objc2::{msg_send, sel, MainThreadMarker};
    use objc2_foundation::{NSArray, NSError, NSString};
    use objc2_web_kit::{WKContentWorld, WKFrameInfo};
    use serde_json::{json, Value};
    use wry::{WebView, WebViewExtMacOS};

    /// Every frame below the page, also those of other sites: `f` gets (id, WebKit's handle of the frame).
    /// WebKit has no public call for this (`_frames:` exists since macOS 11), so not in the App Store build.
    fn with_frames(v: &WebView, f: impl FnOnce(Option<Vec<(u64, Retained<WKFrameInfo>)>>) + 'static) {
        fn walk(node: &AnyObject, top: bool, out: &mut Vec<(u64, Retained<WKFrameInfo>)>) {
            // SAFETY: `_WKFrameTreeNode` (`info`, `childFrames`) and `_WKFrameHandle` (`frameID`) properties on live objects.
            unsafe {
                let info: Option<Retained<WKFrameInfo>> = msg_send![node, info];
                if let Some(i) = info.filter(|_| !top) {
                    let handle: Option<Retained<AnyObject>> = msg_send![&*i, _handle];
                    if let Some(h) = handle {
                        out.push((msg_send![&*h, frameID], i));
                    }
                }
                let below: Option<Retained<NSArray<AnyObject>>> = msg_send![node, childFrames];
                below.iter().flat_map(|a| a.iter()).for_each(|n| walk(&n, false, out));
            }
        }
        let wk = v.webview();
        if !wk.respondsToSelector(sel!(_frames:)) {
            return f(None);
        }
        let f = RefCell::new(Some(f));
        let block = RcBlock::new(move |node: *mut AnyObject| {
            let Some(f) = f.borrow_mut().take() else { return };
            // SAFETY: WebKit passes a valid node (or null) for the duration of the call.
            f(unsafe { node.as_ref() }.map(|n| {
                let mut out = Vec::new();
                walk(n, true, &mut out);
                out
            }));
        });
        // SAFETY: the selector was checked; it takes one block with one object argument.
        let _: () = unsafe { msg_send![&*wk, _frames: &*block] };
    }

    /// Agents' `list_frames`: [{id, url}].
    pub fn page_frames(v: &WebView, done: impl FnOnce(Result<Value, String>) + 'static) {
        with_frames(v, |list| {
            done(list.ok_or("This macOS version does not list frames.".to_string()).map(|l| {
                // SAFETY: property of a live frame info.
                let url = |i: &WKFrameInfo| unsafe { i.request() }.URL().and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
                l.iter().map(|(id, i)| json!({"id": id, "url": url(i)})).collect()
            }))
        });
    }

    /// Runs a script in one of these frames; its answer comes back like `evaluate_script_with_callback`'s.
    pub fn eval_in(v: &WebView, frame: u64, js: &str, done: impl FnOnce(Result<String, String>) + 'static) {
        let (wk, js) = (v.webview(), NSString::from_str(js));
        with_frames(v, move |list| {
            let Some(info) = list.and_then(|l| l.into_iter().find(|(id, _)| *id == frame)).map(|(_, i)| i) else {
                return done(Err(format!("No frame {frame}: call list_frames.")));
            };
            let Some(mtm) = MainThreadMarker::new() else { return done(Err("not on the main thread".into())) };
            let done = RefCell::new(Some(done));
            let block = RcBlock::new(move |res: *mut AnyObject, _err: *mut NSError| {
                let Some(done) = done.borrow_mut().take() else { return };
                // SAFETY: WebKit passes a valid object (or null) for the duration of the call.
                let s = unsafe { res.as_ref() }.and_then(|o| o.downcast_ref::<NSString>()).map(|s| s.to_string());
                done(Ok(serde_json::to_string(&s).unwrap_or_default())); // a JSON string, or null = no answer
            });
            // SAFETY: documented WKWebView call with a live frame info.
            unsafe { wk.evaluateJavaScript_inFrame_inContentWorld_completionHandler(&js, Some(&info), &WKContentWorld::pageWorld(mtm), Some(&block)) };
        });
    }
}

#[cfg(not(all(target_os = "macos", not(feature = "mas"))))]
mod imp {
    use serde_json::Value;

    const NO: &str = "Frames of other sites can be read on macOS only (not in the App Store version).";

    pub fn page_frames(_: &wry::WebView, done: impl FnOnce(Result<Value, String>) + 'static) {
        done(Err(NO.into()));
    }

    pub fn eval_in(_: &wry::WebView, _: u64, _: &str, done: impl FnOnce(Result<String, String>) + 'static) {
        done(Err(NO.into()));
    }
}
