//! Native input for AI agents on macOS: real `NSEvent`s handed straight to one tab's WKWebView
//! (`mouseDown:`, `keyDown:`, `insertText:`...), so the page sees trusted events.
//!
//! Nothing goes through the window server: the owner's mouse pointer does not move, no window is
//! activated or raised, the window's keyboard focus (first responder) stays where the owner left it
//! and no Accessibility permission is needed. A tab in the background works because its webview is
//! un-hidden but parked left of the window (`App::lease`), and because these answers given to
//! WebKit (not to AppKit or the owner) differ while an agent works ([`wake`] until [`release`]):
//! - `isKeyWindow` of the window is yes, otherwise WebKit drops mouse moves in inactive windows.
//! - Occlusion detection of the webview is off, so a covered window keeps rendering.
//! - While one mouse move is delivered, the window's hit test finds the webview and its
//!   `visibleRect` is the whole view; WebKit ignores moves outside of them (hover).
//! - After an agent's mouse move the window answers "where is the mouse" with the agent's point, until the
//!   owner moves the real one. WebKit asks right after the move and would take the hover back at once.
//! - The webview does not become first responder by itself: a page that focuses a field would
//!   otherwise take the keyboard from the address bar or from the tab the owner types in. A real
//!   click or a tab switch by the owner still does it ([`by_owner`]).
//! - Key events the page does not use are handed back by WebKit to `NSApp sendEvent:`, which would
//!   beep or reach another view: events made here are dropped there.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use block2::{Block, RcBlock};
use objc2::ffi::{class_addMethod, class_getInstanceMethod, method_getImplementation, method_setImplementation};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{ClassType, Encoding, RefEncode, msg_send, sel};
use objc2_app_kit::{NSEvent, NSEventType, NSView, NSWindow};
use objc2_foundation::{NSActivityOptions, NSArray, NSPoint, NSProcessInfo, NSRect, NSString, NSURL};
use wry::{WebView, WebViewExtMacOS};

use crate::agent::{Key, Mouse};

thread_local! {
    /// The window that answers "key window" to WebKit while an agent works in it.
    static ACTIVE: Cell<*const AnyObject> = const { Cell::new(std::ptr::null()) };
    /// Key events made here (newest last); WebKit hands unused ones back to the app.
    static MADE: RefCell<Vec<Retained<NSEvent>>> = const { RefCell::new(Vec::new()) };
    /// Where an agent moved the mouse last (as WebKit reads it) and where the real pointer was then (screen point).
    static POINTER: Cell<Option<(NSPoint, NSPoint)>> = const { Cell::new(None) };
    /// The webview a mouse move is being delivered to.
    static HIT: Cell<*mut AnyObject> = const { Cell::new(std::ptr::null_mut()) };
    static HIT_TEST: Cell<Option<Imp>> = const { Cell::new(None) };
    static SEND_EVENT: Cell<Option<Imp>> = const { Cell::new(None) };
    /// Keeps macOS from slowing Ferrow down in the background (App Nap) while an agent works.
    static AWAKE: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(None) };
}

thread_local! {
    /// Webviews agents use now.
    static USED: RefCell<Vec<*const AnyObject>> = const { RefCell::new(Vec::new()) };
    /// The owner's own action runs ([`by_owner`]).
    static OWNER: Cell<bool> = const { Cell::new(false) };
}

type FirstFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool;

unsafe extern "C-unwind" fn make_first(this: *mut AnyObject, _: Sel, r: *mut AnyObject) -> Bool {
    // SAFETY: NSApplication/NSWindow messages on live objects.
    unsafe {
        if !OWNER.get() && USED.with(|u| u.borrow().contains(&(r as *const AnyObject))) {
            let app: *mut AnyObject = msg_send![objc2_app_kit::NSApplication::class(), sharedApplication];
            let ev: *mut NSEvent = msg_send![&*app, currentEvent];
            if ev.as_ref().is_none_or(|e| !matches!(e.r#type(), NSEventType::LeftMouseDown | NSEventType::RightMouseDown | NSEventType::OtherMouseDown)) {
                return Bool::NO;
            }
        }
        msg_send![super(&*this, NSWindow::class()), makeFirstResponder: r]
    }
}

/// Runs `f` as something the owner did: it may move the keyboard focus.
pub fn by_owner<T>(f: impl FnOnce() -> T) -> T {
    OWNER.set(true);
    let r = f();
    OWNER.set(false);
    r
}

type SendFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut NSEvent);
type HitFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSPoint) -> *mut AnyObject;
type RectFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> NSRect;
type BoolFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool;

unsafe extern "C-unwind" fn send_event(this: *mut AnyObject, cmd: Sel, ev: *mut NSEvent) {
    if MADE.with(|m| m.borrow().iter().any(|e| std::ptr::eq(Retained::as_ptr(e), ev))) {
        return;
    }
    if let Some(imp) = SEND_EVENT.get() {
        // SAFETY: the saved implementation of the same selector on the same class.
        unsafe { std::mem::transmute::<Imp, SendFn>(imp)(this, cmd, ev) };
    }
}

unsafe extern "C-unwind" fn hit_test(this: *mut AnyObject, cmd: Sel, p: NSPoint) -> *mut AnyObject {
    if !HIT.get().is_null() {
        return HIT.get();
    }
    match HIT_TEST.get() {
        // SAFETY: the saved implementation of the same selector on the same class.
        Some(i) => unsafe { std::mem::transmute::<Imp, HitFn>(i)(this, cmd, p) },
        None => std::ptr::null_mut(),
    }
}

unsafe extern "C-unwind" fn visible_rect(this: *mut AnyObject, _: Sel) -> NSRect {
    // SAFETY: NSView property reads on the live view the runtime called this for.
    unsafe {
        if std::ptr::eq(HIT.get(), this) {
            return msg_send![&*this, bounds];
        }
        msg_send![super(&*this, wry::WryWebView::class().superclass().unwrap_or(NSView::class())), visibleRect]
    }
}

unsafe extern "C-unwind" fn is_key_window(this: *mut AnyObject, _: Sel) -> Bool {
    if std::ptr::eq(ACTIVE.get(), this) {
        return Bool::YES;
    }
    // SAFETY: NSWindow's own implementation on a live window.
    unsafe { msg_send![super(&*this, NSWindow::class()), isKeyWindow] }
}

type PointFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> NSPoint;

unsafe extern "C-unwind" fn mouse_location(this: *mut AnyObject, _: Sel) -> NSPoint {
    match POINTER.get().filter(|(_, real)| std::ptr::eq(ACTIVE.get(), this) && *real == NSEvent::mouseLocation()) {
        Some((agent, _)) => agent,
        // SAFETY: NSWindow's own implementation on a live window.
        None => unsafe { msg_send![super(&*this, NSWindow::class()), mouseLocationOutsideOfEventStream] },
    }
}

/// Puts the hooks in place (once): `NSApp sendEvent:`, `hitTest:` of the content view's class,
/// and overrides of `visibleRect` (wry's webview class), `isKeyWindow`, `makeFirstResponder:` and
/// `mouseLocationOutsideOfEventStream` (tao's window class).
fn install(window: &NSWindow) {
    if SEND_EVENT.get().is_some() {
        return;
    }
    // SAFETY: main thread; every replacement has the signature of the method it replaces, and the
    // overrides are added to classes tao and wry define for this app.
    unsafe {
        let app: *mut AnyObject = msg_send![objc2_app_kit::NSApplication::class(), sharedApplication];
        if let Some(app) = app.as_ref() {
            let m = class_getInstanceMethod(app.class(), sel!(sendEvent:));
            if !m.is_null() {
                SEND_EVENT.set(method_getImplementation(m));
                method_setImplementation(m as *mut _, std::mem::transmute::<SendFn, Imp>(send_event));
            }
        }
        if let Some(cv) = window.contentView() {
            let o: &AnyObject = &cv;
            let c = o.class();
            let m = class_getInstanceMethod(c, sel!(hitTest:));
            if !m.is_null() {
                HIT_TEST.set(method_getImplementation(m));
                let f = std::mem::transmute::<HitFn, Imp>(hit_test);
                if !class_addMethod(c as *const _ as *mut _, sel!(hitTest:), f, c"@@:{CGPoint=dd}".as_ptr()).as_bool() {
                    method_setImplementation(m as *mut _, f);
                }
            }
        }
        class_addMethod(wry::WryWebView::class() as *const _ as *mut _, sel!(visibleRect), std::mem::transmute::<RectFn, Imp>(visible_rect), c"{CGRect={CGPoint=dd}{CGSize=dd}}@:".as_ptr());
        let w: &AnyObject = window;
        class_addMethod(w.class() as *const _ as *mut _, sel!(makeFirstResponder:), std::mem::transmute::<FirstFn, Imp>(make_first), c"B@:@".as_ptr());
        class_addMethod(w.class() as *const _ as *mut _, sel!(mouseLocationOutsideOfEventStream), std::mem::transmute::<PointFn, Imp>(mouse_location), c"{CGPoint=dd}@:".as_ptr());
        class_addMethod(w.class() as *const _ as *mut _, sel!(isKeyWindow), std::mem::transmute::<BoolFn, Imp>(is_key_window), c"B@:".as_ptr());
    }
}

fn now() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

fn occlusion(v: &WebView, on: bool) {
    #[cfg(not(feature = "mas"))]
    // SAFETY: WKWebView SPI taking one BOOL, only when this WebKit has it.
    unsafe {
        let wk = v.webview();
        if msg_send![&*wk, respondsToSelector: sel!(_setWindowOcclusionDetectionEnabled:)] {
            let _: () = msg_send![&*wk, _setWindowOcclusionDetectionEnabled: on];
        }
    }
    #[cfg(feature = "mas")]
    let _ = (v, on);
}

/// Makes WebKit treat the page as the one in front (see the module doc), until [`release`].
pub fn wake(v: &WebView) {
    let (wk, window) = (v.webview(), v.ns_window());
    install(&window);
    AWAKE.with(|a| {
        a.borrow_mut().get_or_insert_with(|| {
            NSProcessInfo::processInfo().beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep, &NSString::from_str("AI agent"))
        });
    });
    ACTIVE.set(Retained::as_ptr(&window) as *const AnyObject);
    USED.with(|u| {
        let (mut u, p) = (u.borrow_mut(), &*wk as *const _ as *const AnyObject);
        if !u.contains(&p) {
            u.push(p);
        }
    });
    occlusion(v, false);
    // SAFETY: NSView callback; WebKit reads the window's state again here.
    unsafe {
        let _: () = msg_send![&*wk, viewDidMoveToWindow];
    }
}

/// The size is the webview's own (`App::front_place`, `App::parked`).
pub fn size(_: &WebView, _: Option<(u32, u32)>) {}

/// The page sees dark (true) or light colours as the system's choice.
pub fn scheme(v: &WebView, dark: Option<bool>) {
    use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua};
    // SAFETY: AppKit's constant names.
    let look = dark.and_then(|d| NSAppearance::appearanceNamed(unsafe { if d { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } }));
    let wk = v.webview();
    let view: &NSView = &wk;
    view.setAppearance(look.as_deref());
}

/// No agent uses this webview any more.
pub fn release(v: &WebView) {
    let wk = v.webview();
    USED.with(|u| u.borrow_mut().retain(|p| !std::ptr::eq(*p, &*wk as *const _ as *const AnyObject)));
    occlusion(v, true);
}

/// No agent works in the window any more; `views` re-read the window's real state.
pub fn release_all<'a>(views: impl Iterator<Item = &'a WebView>) {
    ACTIVE.set(std::ptr::null());
    POINTER.set(None);
    USED.with(|u| u.borrow_mut().clear());
    if let Some(t) = AWAKE.with(|a| a.borrow_mut().take()) {
        // SAFETY: the token `beginActivityWithOptions:reason:` returned.
        unsafe { NSProcessInfo::processInfo().endActivity(&t) };
    }
    for v in views {
        // SAFETY: see `wake`.
        unsafe {
            let _: () = msg_send![&*v.webview(), viewDidMoveToWindow];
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

pub fn mouse(v: &WebView, kind: Mouse, x: f64, y: f64, clicks: u32, held: &Key) -> Result<(), String> {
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
        let ev: Option<Retained<NSEvent>> = msg_send![NSEvent::class(), mouseEventWithType: t, location: point(v, x, y), modifierFlags: flags(held),
            timestamp: now(), windowNumber: window.windowNumber(), context: std::ptr::null::<AnyObject>(), eventNumber: 0isize, clickCount: clicks as isize, pressure: pressure];
        let ev = ev.ok_or("no mouse event")?;
        match kind {
            // Mouse moves reach newer WebKit through the owner of its tracking area (option bit 2 =
            // mouse moved), not through the view.
            Mouse::Move => {
                // WebKit reads the answer as a point of the page, counted from the window's height (macOS 27).
                let zoom: f64 = msg_send![&*wk, pageZoom];
                let height = window.contentView().map_or(0.0, |c| c.frame().size.height);
                POINTER.set(Some((NSPoint::new(x * zoom, height - y * zoom), NSEvent::mouseLocation())));
                let areas: Retained<NSArray<AnyObject>> = msg_send![&*wk, trackingAreas];
                let owner = areas.iter().find_map(|a| {
                    let (owner, opts): (*mut AnyObject, usize) = (msg_send![&*a, owner], msg_send![&*a, options]);
                    (opts & 2 != 0 && !owner.is_null()).then_some(owner)
                });
                HIT.set(&*wk as *const _ as *mut AnyObject);
                match owner {
                    Some(o) => {
                        let _: () = msg_send![&*o, mouseMoved: &*ev];
                    }
                    None => {
                        let _: () = msg_send![&*wk, mouseMoved: &*ev];
                    }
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
        let h = screens
            .firstObject()
            .map(|s| {
                let f: NSRect = msg_send![&*s, frame];
                f.size.height
            })
            .unwrap_or(0.0);
        CGEventSetLocation(cg, NSPoint::new(p.x, h - p.y));
        let ev: Option<Retained<NSEvent>> = msg_send![NSEvent::class(), eventWithCGEvent: cg];
        CFRelease(cg);
        let ev = ev.ok_or("no wheel event")?;
        let _: () = msg_send![&*wk, scrollWheel: &*ev];
    }
    Ok(())
}

/// Text at the caret or over the selection, like an input method does it: trusted
/// `beforeinput`/`input` events. The clipboard is not used.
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
/// `NSEventModifierFlags` of the modifiers held.
fn flags(k: &Key) -> usize {
    [(k.shift, 17), (k.ctrl, 18), (k.alt, 19), (k.meta, 20)].iter().filter(|(on, _)| *on).map(|(_, bit)| 1usize << bit).sum()
}

pub fn key(v: &WebView, k: &Key) -> Result<(), String> {
    let (wk, window) = (v.webview(), v.ns_window());
    let (code, chars) = key_code(&k.key).ok_or_else(|| format!("no native key for {}", k.key))?;
    let mut flags = flags(k);
    if (123..=126).contains(&code) {
        flags |= (1 << 21) | (1 << 23); // arrow keys: numeric pad + function
    }
    let chars = if k.shift && code == 48 { "\u{19}".into() } else { chars }; // Shift+Tab = back tab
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

// ---------------------------------------------------------------- file dialogs

/// The panel's answer: file URLs, or nil = cancelled.
type PanelBlock = Block<dyn Fn(*const NSArray<NSURL>)>;
type PanelFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject, *mut AnyObject, *mut PanelBlock);
pub type Done = Box<dyn FnOnce(Result<(), String>)>;

/// A file dialog the page asked for and the agent has not answered yet.
struct Open {
    handler: Option<RcBlock<dyn Fn(*const NSArray<NSURL>)>>,
    multiple: bool,
    since: Instant,
}

impl Open {
    fn answer(mut self, paths: &[PathBuf]) {
        if let Some(h) = self.handler.take() {
            let urls: Vec<_> = paths.iter().map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))).collect();
            let a = NSArray::from_retained_slice(&urls);
            h.call((if paths.is_empty() { std::ptr::null() } else { Retained::as_ptr(&a) },));
        }
    }
}

impl Drop for Open {
    /// WebKit needs exactly one answer per dialog.
    fn drop(&mut self) {
        if let Some(h) = self.handler.take() {
            h.call((std::ptr::null(),));
        }
    }
}

#[derive(Default)]
struct Watch {
    until: Option<Instant>,
    /// Files for the dialog the agent itself is about to open.
    armed: Option<(Vec<PathBuf>, Done)>,
    open: Option<Open>,
}

thread_local! {
    /// Per webview (address of the WKWebView).
    static FILES: RefCell<HashMap<usize, Watch>> = RefCell::new(HashMap::new());
    static PANEL: Cell<Option<Imp>> = const { Cell::new(None) };
}

fn id(v: &WebView) -> usize {
    &*v.webview() as *const _ as *const u8 as usize
}

unsafe extern "C-unwind" fn run_panel(this: *mut AnyObject, cmd: Sel, wk: *mut AnyObject, params: *mut AnyObject, frame: *mut AnyObject, handler: *mut PanelBlock) {
    // SAFETY: WebKit passes a live WKOpenPanelParameters.
    let multiple: bool = unsafe { msg_send![&*params, allowsMultipleSelection] };
    let automation = crate::agent::AUTOMATION.load(Ordering::Relaxed);
    enum Do {
        Owner,
        Keep,
        Answer(Vec<PathBuf>, Done),
    }
    let act = FILES.with(|f| {
        let mut f = f.borrow_mut();
        let w = f.entry(wk as usize).or_default();
        match w.armed.take() {
            Some((p, done)) => Do::Answer(p, done),
            None if automation || w.until.is_some_and(|t| t > Instant::now()) => Do::Keep,
            None => Do::Owner,
        }
    });
    if let Do::Owner = act {
        if let Some(i) = PANEL.get() {
            // SAFETY: wry's own implementation, same arguments.
            unsafe { std::mem::transmute::<Imp, PanelFn>(i)(this, cmd, wk, params, frame, handler) };
        }
        return;
    }
    // SAFETY: a live block from WebKit; `copy` keeps it until it was answered.
    let open = Open { handler: unsafe { RcBlock::copy(handler) }, multiple, since: Instant::now() };
    match act {
        Do::Answer(p, done) if multiple || p.len() == 1 => {
            open.answer(&p);
            done(Ok(()));
        }
        Do::Answer(_, done) => done(Err("This file field takes one file only.".into())),
        _ => {
            let old = FILES.with(|f| f.borrow_mut().entry(wk as usize).or_default().open.replace(open));
            drop(old);
        }
    }
}

/// wry shows a modal NSOpenPanel for every file field; dialogs an agent caused go to the agent.
fn hook_panel(v: &WebView) {
    if PANEL.get().is_some() {
        return;
    }
    // SAFETY: replaces one method of wry's own UI delegate class with the same signature.
    unsafe {
        let d: *mut AnyObject = msg_send![&*v.webview(), UIDelegate];
        let Some(d) = d.as_ref() else { return };
        let m = class_getInstanceMethod(d.class(), sel!(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:));
        if !m.is_null() {
            PANEL.set(method_getImplementation(m));
            method_setImplementation(m as *mut _, std::mem::transmute::<PanelFn, Imp>(run_panel));
        }
    }
}

/// The agent acts in the page now: a file dialog that opens in the next seconds is the agent's, no
/// panel appears (`files_answer`).
pub fn files_watch(v: &WebView) {
    hook_panel(v);
    FILES.with(|f| f.borrow_mut().entry(id(v)).or_default().until = Some(Instant::now() + Duration::from_secs(10)));
}

/// Puts files into the field the page script found (`__ferrowHook.inp`) through WebKit's own file
/// dialog path, so the page gets real files of any size.
pub fn files_put(v: &WebView, paths: Vec<PathBuf>, done: Done) {
    hook_panel(v);
    FILES.with(|f| f.borrow_mut().entry(id(v)).or_default().armed = Some((paths, done)));
    let _ = v.evaluate_script("window.__ferrowHook.inp.click()");
}

/// Answers the open file dialog (no paths = cancel). `Ok(false)` = none is open.
pub fn files_answer(v: &WebView, paths: &[PathBuf]) -> Result<bool, String> {
    let open = FILES.with(|f| f.borrow_mut().get_mut(&id(v)).and_then(|w| w.open.take()));
    let Some(open) = open else { return Ok(false) };
    if paths.len() > 1 && !open.multiple {
        FILES.with(|f| f.borrow_mut().entry(id(v)).or_default().open = Some(open));
        return Err("This file dialog takes one file only.".into());
    }
    open.answer(paths);
    Ok(true)
}

/// A file dialog waits for the agent; `Some(true)` = it takes several files.
pub fn files_pending(v: &WebView) -> Option<bool> {
    FILES.with(|f| f.borrow().get(&id(v)).and_then(|w| w.open.as_ref()).map(|o| o.multiple))
}

/// Every second: forgotten dialogs are cancelled, closed tabs dropped.
pub fn files_tick<'a>(views: impl Iterator<Item = &'a WebView>) {
    if FILES.with(|f| f.borrow().is_empty()) {
        return;
    }
    let live: Vec<usize> = views.map(id).collect();
    let old: Vec<Watch> = FILES.with(|f| {
        let mut f = f.borrow_mut();
        let gone: Vec<usize> = f
            .iter()
            .filter(|(k, w)| !live.contains(k) || w.open.as_ref().map_or(w.armed.is_none() && w.until.is_none_or(|t| t < Instant::now()), |o| o.since.elapsed() > Duration::from_secs(300)))
            .map(|(k, _)| *k)
            .collect();
        gone.iter().filter_map(|k| f.remove(k)).collect()
    });
    drop(old); // outside of the borrow: answering may run page code
}

/// The armed files were not asked for in time.
pub fn files_disarm(v: &WebView) {
    let old = FILES.with(|f| f.borrow_mut().get_mut(&id(v)).and_then(|w| w.armed.take()));
    drop(old);
}
