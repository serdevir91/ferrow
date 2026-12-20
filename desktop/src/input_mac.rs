//! Native input for AI agents on macOS: real `NSEvent`s handed straight to one tab's WKWebView
//! (`mouseDown:`, `keyDown:`, `insertText:`...), so the page sees trusted events.
//!
//! Nothing goes through the window server: the owner's mouse pointer does not move, no window is
//! activated or raised, no Accessibility permission is needed. Three things make a page in the
//! background behave like the page in front:
//! - [`wake`]: the tab's webview is un-hidden but parked left of the window (only the active tab is
//!   shown), so WebKit keeps it visible: timers, rendering and `requestAnimationFrame` run.
//! - The window's `isKeyWindow` answers yes to WebKit while an agent works, otherwise WebKit drops
//!   hover (mouse moves) in inactive windows. AppKit's own key window does not change.
//! - Key events the page does not use are handed back by WebKit to `NSApp sendEvent:`, which would
//!   beep or reach another view: [`install`] drops those (only events made here).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use block2::RcBlock;
use objc2::ffi::{class_addMethod, class_getInstanceMethod, method_getImplementation, method_setImplementation};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{ClassType, Encoding, RefEncode, msg_send, sel};
use objc2_app_kit::{NSEvent, NSEventType, NSView, NSWindow};
use objc2_foundation::{NSArray, NSPoint, NSProcessInfo, NSString, NSURL};
use wry::{WebView, WebViewExtMacOS};

use crate::agent::{Key, Mouse};

thread_local! {
    /// The window that answers "key window" to WebKit while an agent works in it.
    static ACTIVE: Cell<*const AnyObject> = const { Cell::new(std::ptr::null()) };
    /// Key events made here that WebKit has not handed back yet (newest last).
    static MADE: RefCell<Vec<Retained<NSEvent>>> = const { RefCell::new(Vec::new()) };
    /// Answer of the window's hit test while a mouse move is delivered.
    static HIT: Cell<*mut AnyObject> = const { Cell::new(std::ptr::null_mut()) };
    static HIT_TEST: RefCell<Vec<(*const AnyClass, Option<Imp>)>> = const { RefCell::new(Vec::new()) };
    static SEND_EVENT: Cell<Option<Imp>> = const { Cell::new(None) };
}

type SendFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut NSEvent);

unsafe extern "C-unwind" fn send_event(this: *mut AnyObject, cmd: Sel, ev: *mut NSEvent) {
    if MADE.with(|m| m.borrow().iter().any(|e| std::ptr::eq(Retained::as_ptr(e), ev))) {
        return;
    }
    if let Some(imp) = SEND_EVENT.get() {
        // SAFETY: the saved implementation of the same selector on the same class.
        unsafe { std::mem::transmute::<Imp, SendFn>(imp)(this, cmd, ev) };
    }
}

type HitFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSPoint) -> *mut AnyObject;

unsafe extern "C-unwind" fn hit_test(this: *mut AnyObject, cmd: Sel, p: NSPoint) -> *mut AnyObject {
    if std::env::var_os("FX").is_some() && !HIT.get().is_null() { eprintln!("hitTest {:?}", (*this).class().name()); }
    if !HIT.get().is_null() {
        return HIT.get();
    }
    let imp = HIT_TEST.with(|h| h.borrow().iter().find(|(c, _)| std::ptr::eq(*c, (*this).class())).and_then(|(_, i)| *i));
    match imp {
        Some(i) => std::mem::transmute::<Imp, HitFn>(i)(this, cmd, p),
        None => std::ptr::null_mut(),
    }
}

unsafe extern "C-unwind" fn visible_rect(this: *mut AnyObject, _: Sel) -> objc2_foundation::NSRect {
    if std::ptr::eq(HIT.get(), this) {
        return msg_send![&*this, bounds];
    }
    msg_send![super(&*this, AnyClass::get(c"WKWebView").unwrap()), visibleRect]
}

unsafe fn hook_hit(o: &AnyObject) {
    let c: &AnyClass = o.class();
    let m = class_getInstanceMethod(c, sel!(hitTest:));
    if m.is_null() { return; }
    let old = method_getImplementation(m);
    HIT_TEST.with(|h| h.borrow_mut().push((c, old)));
    let f: HitFn = hit_test;
    if !class_addMethod(c as *const _ as *mut _, sel!(hitTest:), std::mem::transmute::<HitFn, Imp>(f), c"@@:{CGPoint=dd}".as_ptr()).as_bool() {
        method_setImplementation(m as *mut _, std::mem::transmute::<HitFn, Imp>(f));
    }
    eprintln!("hooked {:?}", c.name());
}

unsafe extern "C-unwind" fn is_key_window(this: *mut AnyObject, _: Sel) -> Bool {
    if std::ptr::eq(ACTIVE.get(), this) {
        return Bool::YES;
    }
    // SAFETY: NSWindow's own implementation on a live window.
    unsafe { msg_send![super(&*this, AnyClass::get(c"NSWindow").unwrap()), isKeyWindow] }
}

/// Hooks `NSApp sendEvent:` and the window class' `isKeyWindow` (once).
fn install(window: &NSWindow) {
    if SEND_EVENT.get().is_some() {
        return;
    }
    // SAFETY: main thread; replaces one method on the app's class with the same signature and adds
    // an override to tao's own window class.
    unsafe {
        let app: *mut AnyObject = msg_send![AnyClass::get(c"NSApplication").unwrap(), sharedApplication];
        if let Some(app) = app.as_ref() {
            let m = class_getInstanceMethod(app.class(), sel!(sendEvent:));
            if !m.is_null() {
                SEND_EVENT.set(method_getImplementation(m));
                method_setImplementation(m as *mut _, std::mem::transmute::<SendFn, Imp>(send_event));
            }
        }
        let f: unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> objc2_foundation::NSRect = visible_rect;
        eprintln!("vr {:?}", class_addMethod(wry::WryWebView::class() as *const _ as *mut _, sel!(visibleRect), std::mem::transmute::<_, Imp>(f), c"{CGRect={CGPoint=dd}{CGSize=dd}}@:".as_ptr()));
        let w: &AnyObject = window;
        if let Some(cv) = window.contentView() {
            hook_hit(&cv);
            if let Some(f) = cv.superview() { hook_hit(&f); }
        }
        let f: unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool = is_key_window;
        class_addMethod(w.class() as *const _ as *mut _, sel!(isKeyWindow), std::mem::transmute::<_, Imp>(f), c"B@:".as_ptr());
    }
}

fn now() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// Makes WebKit treat the page as the one in front (see the module doc). Call before input.
pub fn wake(v: &WebView) {
    let (wk, window) = (v.webview(), v.ns_window());
    install(&window);
    let before = window.isKeyWindow();
    ACTIVE.set(Retained::as_ptr(&window) as *const AnyObject);
    // SAFETY: plain NSView/WKWebView messages on the main thread.
    unsafe {
        if !before {
            // Not the window the owner types in: the page may have its keyboard focus.
            let _: bool = msg_send![&*window, makeFirstResponder: &*wk];
        }
        #[cfg(not(feature = "mas"))]
        {
            let s = sel!(_setWindowOcclusionDetectionEnabled:);
            if msg_send![&*wk, respondsToSelector: s] {
                let _: () = msg_send![&*wk, _setWindowOcclusionDetectionEnabled: false];
            }
        }
        // WebKit re-reads window and focus state here.
        let _: () = msg_send![&*wk, viewDidMoveToWindow];
        match std::env::var("WK").as_deref() {
            Ok("note") => {
                let nc: Retained<AnyObject> = msg_send![AnyClass::get(c"NSNotificationCenter").unwrap(), defaultCenter];
                let _: () = msg_send![&*nc, postNotificationName: &*NSString::from_str("NSWindowDidBecomeKeyNotification"), object: &*window];
            }
            Ok("hide") => { wk.setHidden(true); wk.setHidden(false); }
            Ok("fr") => { let _: bool = msg_send![&*window, makeFirstResponder: &*wk]; }
            _ => {}
        }
    }
}

/// Window point of a page point (CSS px of the top frame's viewport).
fn point(v: &WebView, x: f64, y: f64) -> NSPoint {
    let wk = v.webview();
    // SAFETY: property reads on a live WKWebView.
    let zoom: f64 = unsafe { msg_send![&*wk, pageZoom] };
    let view: &NSView = &wk;
    view.convertPoint_toView(NSPoint::new(x * zoom, y * zoom), None)
}

pub fn mouse(v: &WebView, kind: Mouse, x: f64, y: f64, clicks: u32) -> Result<(), String> {
    let (wk, window) = (v.webview(), v.ns_window());
    let t = match kind {
        Mouse::Move => NSEventType::MouseMoved,
        Mouse::Down => NSEventType::LeftMouseDown,
        Mouse::Drag => NSEventType::LeftMouseDragged,
        Mouse::Up => NSEventType::LeftMouseUp,
    };
    let pressure: f32 = if matches!(kind, Mouse::Down | Mouse::Drag) { 1.0 } else { 0.0 };
    // SAFETY: documented NSEvent factory with a nil context; events go to the view's own handlers.
    unsafe {
        let ev: Option<Retained<NSEvent>> = msg_send![NSEvent::class(), mouseEventWithType: t, location: point(v, x, y), modifierFlags: 0usize,
            timestamp: now(), windowNumber: window.windowNumber(), context: std::ptr::null::<AnyObject>(), eventNumber: 0isize, clickCount: clicks as isize, pressure: pressure];
        let ev = ev.ok_or("no mouse event")?;
        match kind {
            // Mouse moves reach newer WebKit through the owner of its tracking area, not the view.
            Mouse::Move => {
                let areas: Retained<NSArray<AnyObject>> = msg_send![&*wk, trackingAreas];
                let mut sent = false;
                HIT.set(&*wk as *const _ as *mut AnyObject);
                if std::env::var_os("FX").is_some() {
                    let fr: *const AnyObject = msg_send![&*window, firstResponder];
                    let vr = wk.visibleRect();
                    eprintln!("MOVE fr={} key={} vis={:?} areas={}", std::ptr::eq(fr as *const u8, &*wk as *const _ as *const u8), window.isKeyWindow(), vr, areas.len());
                }
                for a in areas.iter() {
                    let owner: *mut AnyObject = msg_send![&*a, owner];
                    let opts: usize = msg_send![&*a, options];
                    if let Some(o) = owner.as_ref() {
                        if std::env::var_os("FXA").is_some() { eprintln!("area {:?} opts {opts:x} view={}", o.class().name(), std::ptr::eq(owner as *const u8, &*wk as *const _ as *const u8)); }
                        if opts & 2 != 0 && !sent {
                            sent = true;
                            if std::env::var("MV").is_ok_and(|v| v.contains('e')) {
                                let en: Option<Retained<NSEvent>> = msg_send![NSEvent::class(), enterExitEventWithType: NSEventType::MouseEntered, location: point(v, x, y), modifierFlags: 0usize,
                                    timestamp: now(), windowNumber: window.windowNumber(), context: std::ptr::null::<AnyObject>(), eventNumber: 0isize, trackingNumber: 0isize, userData: std::ptr::null_mut::<std::ffi::c_void>()];
                                let _: () = msg_send![o, mouseEntered: &*en.unwrap()];
                            }
                            let _: () = msg_send![o, mouseMoved: &*ev];
                            if std::env::var("MV").is_ok_and(|v| v.contains('v')) {
                                let _: () = msg_send![&*wk, mouseMoved: &*ev];
                            }
                        }
                    }
                }
                if !sent {
                    let _: () = msg_send![&*wk, mouseMoved: &*ev];
                }
                HIT.set(std::ptr::null_mut());
            }
            Mouse::Down => { let _: () = msg_send![&*wk, mouseDown: &*ev]; }
            Mouse::Drag => { let _: () = msg_send![&*wk, mouseDragged: &*ev]; }
            Mouse::Up => { let _: () = msg_send![&*wk, mouseUp: &*ev]; }
        }
    }
    Ok(())
}

/// Opaque `CGEvent`.
#[repr(C)]
struct CGEvent([u8; 0]);

// SAFETY: the encoding the runtime reports for `CGEventRef`.
unsafe impl RefEncode for CGEvent {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CGEvent", &[]));
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateScrollWheelEvent2(source: *const AnyObject, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> *mut CGEvent;
    fn CGEventSetLocation(ev: *mut CGEvent, p: NSPoint);
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const CGEvent);
}

/// Wheel event at a page point; positive `dy` scrolls down.
pub fn wheel(v: &WebView, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), String> {
    let wk = v.webview();
    let p = point(v, x, y);
    // SAFETY: CGEvent create/release pair; the event is never posted, only turned into an NSEvent.
    unsafe {
        let cg = CGEventCreateScrollWheelEvent2(std::ptr::null(), 0, 2, -dy as i32, -dx as i32, 0);
        if cg.is_null() {
            return Err("no wheel event".into());
        }
        // An NSEvent made from a CGEvent has no window: its location is the flipped CG location.
        let screens: Retained<NSArray<AnyObject>> = msg_send![AnyClass::get(c"NSScreen").unwrap(), screens];
        let h = screens.firstObject().map(|s| { let f: objc2_foundation::NSRect = msg_send![&*s, frame]; f.size.height }).unwrap_or(0.0);
        CGEventSetLocation(cg, NSPoint::new(p.x, h - p.y));
        let ev: Option<Retained<NSEvent>> = msg_send![NSEvent::class(), eventWithCGEvent: cg];
        CFRelease(cg);
        let ev = ev.ok_or("no wheel event")?;
        let _: () = msg_send![&*wk, scrollWheel: &*ev];
    }
    Ok(())
}

/// Text at the caret or over the selection, like a paste: trusted `beforeinput`/`input` events.
pub fn text(v: &WebView, s: &str) -> Result<(), String> {
    let wk = v.webview();
    let range = objc2_foundation::NSRange { location: isize::MAX as usize, length: 0 };
    // SAFETY: NSTextInputClient method of WKWebView.
    unsafe {
        let _: () = msg_send![&*wk, insertText: &*NSString::from_str(s), replacementRange: range];
    }
    Ok(())
}

/// Key down + up for the focused element.
pub fn key(v: &WebView, k: &Key) -> Result<(), String> {
    let (wk, window) = (v.webview(), v.ns_window());
    let (code, chars) = key_code(&k.key).ok_or_else(|| format!("no native key for {}", k.key))?;
    let mut flags = 0usize;
    for (on, f) in [(k.shift, 1 << 17), (k.ctrl, 1 << 18), (k.alt, 1 << 19), (k.meta, 1 << 20)] {
        if on {
            flags |= f;
        }
    }
    if (123..=126).contains(&code) {
        flags |= (1 << 21) | (1 << 23); // arrow keys: numeric pad + function
    }
    let chars = NSString::from_str(&if k.shift && chars.chars().count() == 1 { chars.to_uppercase() } else { chars });
    for t in [NSEventType::KeyDown, NSEventType::KeyUp] {
        // SAFETY: documented NSEvent factory; the event goes to the view's own handler.
        unsafe {
            let ev: Option<Retained<NSEvent>> = msg_send![NSEvent::class(), keyEventWithType: t, location: NSPoint::new(0.0, 0.0), modifierFlags: flags,
                timestamp: now(), windowNumber: window.windowNumber(), context: std::ptr::null::<AnyObject>(), characters: &*chars,
                charactersIgnoringModifiers: &*chars, isARepeat: false, keyCode: code];
            let ev = ev.ok_or("no key event")?;
            MADE.with(|m| {
                let mut m = m.borrow_mut();
                m.push(ev.clone());
                if m.len() > 64 {
                    m.remove(0);
                }
            });
            if t == NSEventType::KeyDown {
                let _: () = msg_send![&*wk, keyDown: &*ev];
            } else {
                let _: () = msg_send![&*wk, keyUp: &*ev];
            }
        }
    }
    Ok(())
}

/// Menu commands a page expects behind Cmd+A / Cmd+Z / Shift+Cmd+Z.
pub fn command(v: &WebView, name: &str) {
    let wk = v.webview();
    // SAFETY: standard responder actions of WKWebView.
    unsafe {
        let none = std::ptr::null::<AnyObject>();
        match name {
            "selectAll" => { let _: () = msg_send![&*wk, selectAll: none]; }
            "undo" => { let _: () = msg_send![&*wk, undo: none]; }
            "redo" => { let _: () = msg_send![&*wk, redo: none]; }
            _ => {}
        }
    }
}

/// Virtual key code (US layout position) and characters of a key name.
fn key_code(key: &str) -> Option<(u16, String)> {
    let named = match key {
        "Enter" => (36, "\r"),
        "Tab" => (48, "\t"),
        "Escape" => (53, "\u{1b}"),
        "Backspace" => (51, "\u{7f}"),
        "Delete" => (117, "\u{f728}"),
        " " | "Space" => (49, " "),
        "ArrowLeft" => (123, "\u{f702}"),
        "ArrowRight" => (124, "\u{f703}"),
        "ArrowDown" => (125, "\u{f701}"),
        "ArrowUp" => (126, "\u{f700}"),
        "Home" => (115, "\u{f729}"),
        "End" => (119, "\u{f72b}"),
        "PageUp" => (116, "\u{f72c}"),
        "PageDown" => (121, "\u{f72d}"),
        _ => (u16::MAX, ""),
    };
    if named.0 != u16::MAX {
        return Some((named.0, named.1.into()));
    }
    let mut it = key.chars();
    let c = it.next().filter(|_| it.next().is_none())?;
    const ROWS: &[(char, u16)] = &[
        ('a', 0), ('s', 1), ('d', 2), ('f', 3), ('h', 4), ('g', 5), ('z', 6), ('x', 7), ('c', 8), ('v', 9), ('b', 11), ('q', 12), ('w', 13), ('e', 14), ('r', 15),
        ('y', 16), ('t', 17), ('1', 18), ('2', 19), ('3', 20), ('4', 21), ('6', 22), ('5', 23), ('=', 24), ('9', 25), ('7', 26), ('-', 27), ('8', 28), ('0', 29),
        (']', 30), ('o', 31), ('u', 32), ('[', 33), ('i', 34), ('p', 35), ('l', 37), ('j', 38), ('\'', 39), ('k', 40), (';', 41), ('\\', 42), (',', 43), ('/', 44),
        ('n', 45), ('m', 46), ('.', 47), ('`', 50),
    ];
    let low = c.to_lowercase().next().unwrap_or(c);
    let code = ROWS.iter().find(|(k, _)| *k == low).map(|(_, n)| *n)?;
    Some((code, c.to_string()))
}
#[allow(dead_code)]
fn unused(_: RcBlock<dyn Fn()>, _: PathBuf, _: &NSURL) {}
