//! Native input for AI agents on Windows: WebView2's DevTools `Input.*` commands, sent straight to one
//! tab, so the page sees trusted events. Nothing goes through the system input queue: the owner's
//! mouse pointer does not move, no window is activated and the keyboard focus stays where it is.
//! Focus emulation makes a tab in the background behave like the page in front; its webview is shown
//! but parked left of the window (`App::lease`). Same functions as `input_mac.rs`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use webview2_com::{take_pwstr, CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler};
use windows::core::{HSTRING, PWSTR};
use wry::{WebView, WebViewExtWindows};

use crate::agent::{Key, Mouse};

pub type Done = Box<dyn FnOnce(Result<(), String>)>;

/// One DevTools command; `done` gets its result.
fn cdp(v: &WebView, method: &str, params: Value, done: impl FnOnce(Result<Value, String>) + 'static) -> Result<(), String> {
    let core = v.webview();
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |r, out| {
        done(r.map(|()| serde_json::from_str(&out).unwrap_or(Value::Null)).map_err(|e| e.to_string()));
        Ok(())
    }));
    // SAFETY: plain WebView2 call on the UI thread; the strings live until it returns.
    unsafe { core.CallDevToolsProtocolMethod(&HSTRING::from(method), &HSTRING::from(params.to_string()), &handler) }.map_err(|e| e.to_string())
}

fn send(v: &WebView, method: &str, params: Value) -> Result<(), String> {
    cdp(v, method, params, |_| {})
}

/// Makes the page act as the focused page in front, until [`release`].
pub fn wake(v: &WebView) {
    let _ = send(v, "Emulation.setFocusEmulationEnabled", json!({"enabled": true}));
}

pub fn release(v: &WebView) {
    let _ = send(v, "Emulation.setFocusEmulationEnabled", json!({"enabled": false}));
}

/// The page is laid out for this size, whatever the window's.
pub fn size(v: &WebView, s: Option<(u32, u32)>) {
    let _ = match s {
        Some((w, h)) => send(v, "Emulation.setDeviceMetricsOverride", json!({"width": w, "height": h, "deviceScaleFactor": 0, "mobile": false})),
        None => send(v, "Emulation.clearDeviceMetricsOverride", json!({})),
    };
}

/// The page sees dark (true) or light colours as the system's choice.
pub fn scheme(v: &WebView, dark: Option<bool>) {
    let features = match dark {
        Some(d) => json!([{"name": "prefers-color-scheme", "value": if d { "dark" } else { "light" }}]),
        None => json!([]),
    };
    let _ = send(v, "Emulation.setEmulatedMedia", json!({"features": features}));
}

pub fn release_all<'a>(_: impl Iterator<Item = &'a WebView>) {}

/// Runs `f` as something the owner did (macOS: it may move the keyboard focus).
pub fn by_owner<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// DevTools bits of the modifiers held.
fn mods(k: &Key) -> u8 {
    u8::from(k.alt) | u8::from(k.ctrl) << 1 | u8::from(k.meta) << 2 | u8::from(k.shift) << 3
}

pub fn mouse(v: &WebView, kind: Mouse, x: f64, y: f64, clicks: u32, held: &Key) -> Result<(), String> {
    let (t, button, buttons) = match kind {
        Mouse::Move => ("mouseMoved", "none", 0),
        Mouse::Down => ("mousePressed", "left", 1),
        Mouse::Drag => ("mouseMoved", "left", 1),
        Mouse::Up => ("mouseReleased", "left", 0),
    };
    send(v, "Input.dispatchMouseEvent", json!({"type": t, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": clicks, "modifiers": mods(held), "pointerType": "mouse"}))
}

/// Wheel event at a page point; positive `dy` scrolls down.
pub fn wheel(v: &WebView, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), String> {
    send(v, "Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "pointerType": "mouse"}))
}

/// Text at the caret or over the selection, like an input method does it (no clipboard).
pub fn text(v: &WebView, s: &str) -> Result<(), String> {
    send(v, "Input.insertText", json!({"text": s}))
}

/// Key down + up for the focused element.
pub fn key(v: &WebView, k: &Key) -> Result<(), String> {
    for p in key_params(k).ok_or_else(|| format!("no native key for {}", k.key))? {
        send(v, "Input.dispatchKeyEvent", p)?;
    }
    Ok(())
}

/// Select all, undo and redo are part of the key itself on Windows.
pub fn command(_: &WebView, _: &str) {}

/// `Input.dispatchKeyEvent` parameters of a key press.
fn key_params(k: &Key) -> Option<[Value; 2]> {
    let (code, vk, text): (String, u32, String) = match k.key.as_str() {
        "Enter" => ("Enter".into(), 13, "\r".into()),
        "Tab" => ("Tab".into(), 9, String::new()),
        "Escape" => ("Escape".into(), 27, String::new()),
        "Backspace" => ("Backspace".into(), 8, String::new()),
        "Delete" => ("Delete".into(), 46, String::new()),
        " " | "Space" => ("Space".into(), 32, " ".into()),
        "ArrowLeft" => ("ArrowLeft".into(), 37, String::new()),
        "ArrowUp" => ("ArrowUp".into(), 38, String::new()),
        "ArrowRight" => ("ArrowRight".into(), 39, String::new()),
        "ArrowDown" => ("ArrowDown".into(), 40, String::new()),
        "Home" => ("Home".into(), 36, String::new()),
        "End" => ("End".into(), 35, String::new()),
        "PageUp" => ("PageUp".into(), 33, String::new()),
        "PageDown" => ("PageDown".into(), 34, String::new()),
        one => {
            let mut it = one.chars();
            let c = it.next().filter(|c| it.next().is_none() && (c.is_ascii_graphic()))?;
            let up = c.to_ascii_uppercase();
            let code = if c.is_ascii_alphabetic() {
                format!("Key{up}")
            } else if c.is_ascii_digit() {
                format!("Digit{c}")
            } else {
                String::new()
            };
            let vk = if c.is_ascii_alphanumeric() { up as u32 } else { 0 };
            (code, vk, if k.shift { up.to_string() } else { c.to_string() })
        }
    };
    let plain = !(k.ctrl || k.alt || k.meta);
    let key = if k.key == "Space" { " ".into() } else if k.key.chars().count() == 1 { text.clone() } else { k.key.clone() };
    let mods = mods(k);
    let mut down = json!({"type": "rawKeyDown", "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk, "modifiers": mods});
    let up = json!({"type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk, "modifiers": mods});
    if plain && !text.is_empty() {
        down["type"] = "keyDown".into();
        down["text"] = text.clone().into();
        down["unmodifiedText"] = text.into();
    }
    Some([down, up])
}

// ---------------------------------------------------------------- file dialogs

#[derive(Default)]
struct Watch {
    until: Option<Instant>,
    /// The dialog the page asked for: (DOM node, several files).
    open: Rc<RefCell<Option<(i64, bool, Instant)>>>,
    on: bool,
}

thread_local! {
    /// Per webview (address of the ICoreWebView2).
    static FILES: RefCell<HashMap<usize, Watch>> = RefCell::new(HashMap::new());
}

fn id(v: &WebView) -> usize {
    use windows::core::Interface;
    v.webview().as_raw() as usize
}

fn intercept(v: &WebView, on: bool) {
    let _ = send(v, "Page.setInterceptFileChooserDialog", json!({"enabled": on}));
}

/// The agent acts in the page now: a file dialog that opens in the next seconds is the agent's, no
/// system dialog appears (`files_answer`).
pub fn files_watch(v: &WebView) {
    let until = Instant::now() + Duration::from_secs(10);
    let (new, off, open) = FILES.with(|f| {
        let mut f = f.borrow_mut();
        let new = !f.contains_key(&id(v));
        let w = f.entry(id(v)).or_default();
        w.until = Some(until);
        (new, !std::mem::replace(&mut w.on, true), w.open.clone())
    });
    if new {
        let _ = send(v, "Page.enable", json!({}));
        // SAFETY: WebView2 event registration on the UI thread; the handler only touches its own cell.
        unsafe {
            if let Ok(r) = v.webview().GetDevToolsProtocolEventReceiver(&HSTRING::from("Page.fileChooserOpened")) {
                let mut token = 0i64;
                let _ = r.add_DevToolsProtocolEventReceived(
                    &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                        if let Some(args) = args {
                            let mut s = PWSTR::null();
                            args.ParameterObjectAsJson(&mut s)?;
                            let p: Value = serde_json::from_str(&take_pwstr(s)).unwrap_or(Value::Null);
                            if let Some(node) = p["backendNodeId"].as_i64() {
                                *open.borrow_mut() = Some((node, p["mode"] == "selectMultiple", Instant::now()));
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                );
            }
        }
    }
    if off {
        intercept(v, true);
    }
}

/// Puts files into the field the page script found (`__ferrowHook.inp`); files of any size.
pub fn files_put(v: &WebView, paths: Vec<PathBuf>, done: Done) {
    let core = v.webview();
    let done = Rc::new(RefCell::new(Some(done)));
    let finish = {
        let done = done.clone();
        move |r: Result<(), String>| {
            if let Some(d) = done.borrow_mut().take() {
                d(r);
            }
        }
    };
    let f2 = finish.clone();
    let r = cdp(v, "Runtime.evaluate", json!({"expression": "window.__ferrowHook.inp"}), move |r| {
        let Some(obj) = r.as_ref().ok().and_then(|v| v["result"]["objectId"].as_str().map(String::from)) else {
            return f2(Err("The file field is gone.".into()));
        };
        let f3 = f2.clone();
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |r, _| {
            f3(r.map_err(|e| e.to_string()));
            Ok(())
        }));
        let p = json!({"files": names(&paths), "objectId": obj}).to_string();
        // SAFETY: as in `cdp`.
        if let Err(e) = unsafe { core.CallDevToolsProtocolMethod(&HSTRING::from("DOM.setFileInputFiles"), &HSTRING::from(p), &handler) } {
            f2(Err(e.to_string()));
        }
    });
    if let Err(e) = r {
        finish(Err(e));
    }
}

fn names(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

/// Answers the open file dialog (no paths = cancel). `Ok(false)` = none is open.
pub fn files_answer(v: &WebView, paths: &[PathBuf]) -> Result<bool, String> {
    let Some(open) = FILES.with(|f| f.borrow().get(&id(v)).map(|w| w.open.clone())) else { return Ok(false) };
    let Some((node, multiple, since)) = open.borrow_mut().take() else { return Ok(false) };
    if paths.len() > 1 && !multiple {
        *open.borrow_mut() = Some((node, multiple, since));
        return Err("This file dialog takes one file only.".into());
    }
    if !paths.is_empty() {
        send(v, "DOM.setFileInputFiles", json!({"files": names(paths), "backendNodeId": node}))?;
    }
    Ok(true)
}

/// A file dialog waits for the agent; `Some(true)` = it takes several files.
pub fn files_pending(v: &WebView) -> Option<bool> {
    FILES.with(|f| f.borrow().get(&id(v)).and_then(|w| *w.open.borrow()).map(|o| o.1))
}

/// Every second: the owner gets the normal file dialog back once the agent is done.
pub fn files_tick<'a>(views: impl Iterator<Item = &'a WebView>) {
    if FILES.with(|f| f.borrow().is_empty()) || crate::agent::AUTOMATION.load(Ordering::Relaxed) {
        return;
    }
    let mut live = Vec::new();
    for v in views {
        live.push(id(v));
        let off = FILES.with(|f| {
            let mut f = f.borrow_mut();
            let Some(w) = f.get_mut(&id(v)) else { return false };
            if w.open.borrow().is_some_and(|o| o.2.elapsed() > Duration::from_secs(300)) {
                *w.open.borrow_mut() = None;
            }
            w.until.is_none_or(|t| t < Instant::now()) && std::mem::replace(&mut w.on, false)
        });
        if off {
            intercept(v, false);
        }
    }
    FILES.with(|f| f.borrow_mut().retain(|k, _| live.contains(k)));
}

pub fn files_disarm(_: &WebView) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_events() {
        let k = |key: &str| Key { key: key.into(), ..Key::default() };
        let [d, u] = key_params(&k("a")).unwrap();
        assert_eq!((d["type"].as_str(), d["text"].as_str(), d["code"].as_str(), u["type"].as_str()), (Some("keyDown"), Some("a"), Some("KeyA"), Some("keyUp")));
        let [d, _] = key_params(&Key { ctrl: true, ..k("a") }).unwrap();
        assert_eq!((d["type"].as_str(), d["modifiers"].as_u64(), d.get("text")), (Some("rawKeyDown"), Some(2), None));
        assert_eq!(key_params(&k("Enter")).unwrap()[0]["text"], "\r");
        assert!(key_params(&k("ğ")).is_none());
    }
}
