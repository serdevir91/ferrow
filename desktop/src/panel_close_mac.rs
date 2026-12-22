//! macOS: a side panel closes without a jump. The page gets its full width once, hidden below a picture of how it
//! looked and below the panel. When it has painted, the panel slides off and the picture dissolves. Resizing the page
//! frame by frame instead leaves a blank strip on heavy pages, which need longer than a frame to lay out.
//!
//! The order of the layers is only changed while this runs; [`Cover::drop`] puts everything back.

use std::cell::RefCell;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send, MainThreadMarker};
use objc2_app_kit::{NSImage, NSView, NSWorkspace};
use objc2_foundation::{NSError, NSRect, NSString};
use objc2_web_kit::{WKContentWorld, WKSnapshotConfiguration};
use wry::{WebView, WebViewExtMacOS};

const KEY: &str = "ferrow-close";
const SHIFT: &str = "transform.translation.x";

/// Picture of the page, filled when WebKit has taken it.
pub type Picture = Rc<RefCell<Option<Retained<NSImage>>>>;

pub fn reduced_motion() -> bool {
    // SAFETY: plain property of the shared workspace.
    unsafe { msg_send![&*NSWorkspace::sharedWorkspace(), accessibilityDisplayShouldReduceMotion] }
}

/// Takes a picture of `page` as it is on the screen; `done` runs when it is there (or failed).
pub fn picture(page: &WebView, done: impl Fn() + 'static) -> Picture {
    let out: Picture = Rc::default();
    let Some(mtm) = MainThreadMarker::new() else { return out };
    let slot = out.clone();
    let block = RcBlock::new(move |img: *mut NSImage, _err: *mut NSError| {
        // SAFETY: WebKit passes a valid image or null.
        *slot.borrow_mut() = unsafe { Retained::retain(img) };
        done();
    });
    // SAFETY: main thread, live webview, documented signature.
    unsafe {
        let cfg = WKSnapshotConfiguration::new(mtm);
        cfg.setAfterScreenUpdates(false);
        page.webview().takeSnapshotWithConfiguration_completionHandler(Some(&cfg), &block);
    }
    out
}

/// Runs `done` when `page` has laid out and painted its new size.
pub fn painted(page: &WebView, done: impl Fn() + 'static) {
    let Some(mtm) = MainThreadMarker::new() else { return done() };
    let js = "await new Promise(r=>{let n=0;const f=()=>{if(n++)return;requestAnimationFrame(()=>requestAnimationFrame(r))};addEventListener('resize',f,{once:true});setTimeout(f,60)})";
    let block = RcBlock::new(move |_v: *mut AnyObject, _e: *mut NSError| done());
    // SAFETY: as above; Ferrow's own content world, so the page does not see the script.
    unsafe {
        let world = WKContentWorld::defaultClientWorld(mtm);
        let _: () = msg_send![&*page.webview(), callAsyncJavaScript: &*NSString::from_str(js), arguments: std::ptr::null::<AnyObject>(),
            inFrame: std::ptr::null::<AnyObject>(), inContentWorld: &*world, completionHandler: &*block];
    }
}

/// The picture over the page, and the panel above both.
pub struct Cover {
    over: Retained<NSView>,
    panel: Retained<NSView>,
    strip: Option<Retained<NSView>>,
}

fn view(v: &WebView) -> Retained<NSView> {
    Retained::into_super(Retained::into_super(v.webview()))
}

unsafe fn raise(v: &NSView, z: f64) {
    let layer: *mut AnyObject = msg_send![v, layer];
    if !layer.is_null() {
        let _: () = msg_send![layer, setZPosition: z];
    }
}

/// One animation on `layer` that keeps its end value until it is removed.
unsafe fn animate(layer: *mut AnyObject, path: &str, from: f64, to: f64, secs: f64) {
    let a: *mut AnyObject = msg_send![class!(CABasicAnimation), animationWithKeyPath: &*NSString::from_str(path)];
    let num = |v: f64| -> *mut AnyObject { msg_send![class!(NSNumber), numberWithDouble: v] };
    let ease: *mut AnyObject = msg_send![class!(CAMediaTimingFunction), functionWithName: &*NSString::from_str("easeInEaseOut")];
    let _: () = msg_send![a, setFromValue: num(from)];
    let _: () = msg_send![a, setToValue: num(to)];
    let _: () = msg_send![a, setDuration: secs];
    let _: () = msg_send![a, setTimingFunction: ease];
    let _: () = msg_send![a, setFillMode: &*NSString::from_str("forwards")];
    let _: () = msg_send![a, setRemovedOnCompletion: false];
    let _: () = msg_send![layer, addAnimation: a, forKey: &*NSString::from_str(KEY)];
}

/// Value of an animated property on the screen now (`or` before the first frame).
unsafe fn now(layer: *mut AnyObject, path: &str, or: f64) -> f64 {
    let shown: *mut AnyObject = msg_send![layer, presentationLayer];
    if shown.is_null() {
        return or;
    }
    let v: *mut AnyObject = msg_send![shown, valueForKeyPath: &*NSString::from_str(path)];
    if v.is_null() { or } else { msg_send![v, doubleValue] }
}

impl Cover {
    /// Puts the picture where the page is now. The caller may resize the page right after.
    pub fn new(page: &WebView, panel: &WebView, strip: Option<&WebView>, picture: &NSImage) -> Option<Cover> {
        let mtm = MainThreadMarker::new()?;
        let (page, panel, strip) = (view(page), view(panel), strip.map(view));
        // SAFETY: main thread, live views of one window, documented signatures.
        unsafe {
            let parent = page.superview()?;
            let over = NSView::initWithFrame(mtm.alloc::<NSView>(), page.frame());
            over.setWantsLayer(true);
            let layer: *mut AnyObject = msg_send![&*over, layer];
            if layer.is_null() {
                return None;
            }
            let _: () = msg_send![layer, setContents: picture];
            parent.addSubview(&over);
            raise(&over, 1.0);
            raise(&panel, 2.0);
            if let Some(s) = &strip {
                raise(s, 3.0);
            }
            Some(Cover { over, panel, strip })
        }
    }

    /// Slides the panel off to the left or right and dissolves the picture, or brings both `back`, from
    /// where they are now. Returns how long it takes: a turn halfway needs less than `secs`.
    pub fn slide(&self, left: bool, back: bool, secs: f64) -> f64 {
        // SAFETY: as in `new`.
        unsafe {
            let over: *mut AnyObject = msg_send![&*self.over, layer];
            let panel: *mut AnyObject = msg_send![&*self.panel, layer];
            let opacity = now(over, "opacity", 1.0);
            let secs = secs * (if back { 1.0 - opacity } else { opacity }).clamp(0.4, 1.0);
            animate(over, "opacity", opacity, if back { 1.0 } else { 0.0 }, secs);
            if panel.is_null() {
                return secs;
            }
            let bounds: NSRect = msg_send![panel, bounds];
            let at = now(panel, SHIFT, 0.0);
            let way = if back { 0.0 } else if left { -bounds.size.width } else { bounds.size.width };
            // The mask moves against the panel, so it stays in place: the panel disappears at the edge of its
            // own area and never runs below the see-through strip.
            let mut mask: *mut AnyObject = msg_send![panel, mask];
            if mask.is_null() {
                mask = msg_send![class!(CALayer), layer];
                let black: *mut AnyObject = msg_send![class!(NSColor), blackColor];
                let cg: *mut crate::mac::CGColor = msg_send![black, CGColor];
                let _: () = msg_send![mask, setBackgroundColor: cg];
                let _: () = msg_send![mask, setFrame: bounds];
                let _: () = msg_send![panel, setMask: mask];
            }
            animate(mask, SHIFT, -at, -way, secs);
            animate(panel, SHIFT, at, way, secs);
            secs
        }
    }
}

/// Fades a whole webview to `to`, from `from` or from what is on the screen now.
pub fn fade(v: &WebView, from: Option<f64>, to: f64, secs: f64) {
    let v = view(v);
    // SAFETY: main thread, live view, documented signatures.
    unsafe {
        let layer: *mut AnyObject = msg_send![&*v, layer];
        if !layer.is_null() {
            let from = from.unwrap_or_else(|| now(layer, "opacity", 1.0));
            animate(layer, "opacity", from, to, secs);
        }
        let _: () = msg_send![&*v, setAlphaValue: to];
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        // SAFETY: as in `new`.
        unsafe {
            self.over.removeFromSuperview();
            let panel: *mut AnyObject = msg_send![&*self.panel, layer];
            if !panel.is_null() {
                let _: () = msg_send![panel, removeAnimationForKey: &*NSString::from_str(KEY)];
                let _: () = msg_send![panel, setMask: std::ptr::null::<AnyObject>()];
            }
            raise(&self.panel, 0.0);
            if let Some(s) = &self.strip {
                raise(s, 0.0);
            }
        }
    }
}
