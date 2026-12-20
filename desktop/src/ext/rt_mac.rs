//! Ferrow's Chrome extension runtime for macOS. WKWebView has no extension API, so Ferrow runs
//! extensions itself:
//!
//! - Content scripts: one `WKContentWorld` per extension (`ferrow-ext-<id>`, isolated from the
//!   page like Chrome's isolated worlds; `world: "MAIN"` scripts go to the page world). Every
//!   tab gets the `chrome.*` shim (`api.js`) and one `WKUserScript` per script file at
//!   document start or end, in every frame for `all_frames`. WebKit user scripts have no match
//!   patterns, so each file starts with a guard that throws on pages it does not match.
//! - `ferrow-ext://<id>/...` = the extension's files (wry custom protocol). Tabs only get
//!   `web_accessible_resources`; extension pages get their own files.
//! - Messages: a `WKScriptMessageHandlerWithReply` (`ferrowExt`) in each extension world of a tab
//!   and in the page world of extension pages. The world (content scripts) or the frame's
//!   security origin (extension pages) says which extension is talking, never the message.
//!   Calls go to the event loop (`ExtEv::Call`), answers come back through the saved reply block.
//! - Background: one hidden webview per enabled extension in a never-shown window. An MV3
//!   service worker runs as a dedicated `Worker` of a generated host page.
//! - Popup: small borderless window under the toolbar button; options: a normal window.
//! - `declarativeNetRequest` static rules: converted to filter lines (`ferrow_core::extension`),
//!   then to WebKit content rule lists like the ad-block lists.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use block2::{DynBlock, RcBlock};
use ferrow_core::extension::{self as fx, Background, ContentScript, Manifest, RunAt};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSError, NSString};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKFrameInfo, WKScriptMessage, WKScriptMessageHandlerWithReply,
    WKUserContentController, WKUserScript, WKUserScriptInjectionTime,
};
use serde_json::{Value, json};
use tao::event_loop::EventLoopProxy;
use tao::window::Window;
use wry::http::{Request, Response};
use wry::{WebView, WebViewBuilder, WebViewExtMacOS};

use crate::Ev;

use super::ExtEv;

const API_JS: &str = include_str!("api.js");
const MARK: &str = "/*ferrow-ext:";

// ---------------------------------------------------------------- loaded extensions (any thread)

/// An enabled extension as the runtime uses it.
pub struct Loaded {
    pub id: String,
    pub dir: PathBuf,
    pub m: Manifest,
    pub msgs: HashMap<String, Value>,
}

impl Loaded {
    /// The extension's name in the UI language (`__MSG_` resolved).
    pub fn name(&self) -> String {
        fx::localize(&self.m.name, &self.msgs, &self.id)
    }
}

fn loaded() -> &'static Mutex<HashMap<String, Arc<Loaded>>> {
    static L: OnceLock<Mutex<HashMap<String, Arc<Loaded>>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

pub fn get(id: &str) -> Option<Arc<Loaded>> {
    loaded().lock().ok()?.get(id).cloned()
}

pub fn all() -> Vec<Arc<Loaded>> {
    loaded().lock().map(|l| l.values().cloned().collect()).unwrap_or_default()
}

// ---------------------------------------------------------------- main-thread state

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageKind {
    Background,
    Popup,
    Options,
}

#[derive(Debug, Clone)]
enum View {
    Tab(u32),
    Page(String, PageKind),
}

/// Who sent a call.
#[derive(Debug, Clone)]
pub enum Ctx {
    Content { ext: String, tab: u32, frame: u32, url: String },
    Page { ext: String, kind: PageKind, url: String },
}

impl Ctx {
    pub fn ext(&self) -> &str {
        match self {
            Ctx::Content { ext, .. } | Ctx::Page { ext, .. } => ext,
        }
    }
}

struct Frame {
    id: u32,
    ext: String,
    token: String,
    info: Retained<WKFrameInfo>,
    url: String,
}

pub struct Page {
    pub view: WebView,
    ready: bool,
    queue: Vec<String>,
}

#[derive(Default)]
struct Rt {
    handler: Option<Retained<Handler>>,
    worlds: HashMap<String, Retained<WKContentWorld>>,
    scripts: HashMap<String, Vec<Retained<WKUserScript>>>,
    views: HashMap<usize, View>,
    handled: HashSet<(usize, String)>,
    frames: HashMap<usize, Vec<Frame>>,
    next_frame: u32,
    replies: HashMap<u64, RcBlock<dyn Fn(*mut AnyObject, *mut NSString)>>,
    next_reply: u64,
    proxy: Option<EventLoopProxy<Ev>>,
    host: Option<Window>,
    popup_win: Option<Window>,
    options_win: Option<Window>,
    pages: HashMap<(String, PageKind), Page>,
    rules: HashMap<String, Vec<Retained<WKContentRuleList>>>,
}

thread_local! {
    static RT: RefCell<Rt> = RefCell::new(Rt::default());
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn ptr<T: objc2::Message>(r: &Retained<T>) -> usize {
    Retained::as_ptr(r) as *const () as usize
}

// ---------------------------------------------------------------- message handler class

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FerrowExtMessageHandler"]
    struct Handler;

    unsafe impl NSObjectProtocol for Handler {}

    unsafe impl WKScriptMessageHandlerWithReply for Handler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:replyHandler:))]
        fn did_receive(&self, _c: &WKUserContentController, message: &WKScriptMessage, reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>) {
            on_message(message, reply);
        }
    }
);

impl Handler {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn handler() -> Option<Retained<Handler>> {
    let mtm = MainThreadMarker::new()?;
    Some(RT.with(|r| r.borrow_mut().handler.get_or_insert_with(|| Handler::new(mtm)).clone()))
}

fn world(id: &str) -> Option<Retained<WKContentWorld>> {
    let mtm = MainThreadMarker::new()?;
    Some(RT.with(|r| {
        r.borrow_mut().worlds.entry(id.to_string()).or_insert_with(|| unsafe { WKContentWorld::worldWithName(&ns(&format!("ferrow-ext-{id}")), mtm) }).clone()
    }))
}

fn send_reply(block: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>, v: &Value) {
    if debug() {
        eprintln!("ferrow-ext -> reply {}", v.to_string().chars().take(200).collect::<String>());
    }
    let s = ns(&v.to_string());
    block.call((Retained::as_ptr(&s) as *mut AnyObject, std::ptr::null_mut()));
}

/// `FERROW_EXT_DEBUG=1`: log every extension call (stderr).
pub fn debug() -> bool {
    static D: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *D.get_or_init(|| std::env::var("FERROW_EXT_DEBUG").as_deref() == Ok("1"))
}

fn on_message(msg: &WKScriptMessage, reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>) {
    let deny = |why: &str| send_reply(reply, &json!({"error": why}));
    let body = unsafe { msg.body() };
    let Some(text) = body.downcast_ref::<NSString>().map(|s| s.to_string()) else { return deny("bad message") };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return deny("bad message") };
    let Some(wv) = (unsafe { msg.webView() }) else { return deny("no view") };
    let vp = ptr(&wv);
    let frame = unsafe { msg.frameInfo() };
    let main = unsafe { frame.isMainFrame() };
    let url = unsafe { frame.request() }.URL().and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
    let wname = unsafe { msg.world().name() }.map(|n| n.to_string()).unwrap_or_default();
    if debug() {
        eprintln!("ferrow-ext <- [{wname}] main={main} {url}: {}", text.chars().take(300).collect::<String>());
    }
    let view = RT.with(|r| r.borrow().views.get(&vp).cloned());
    let ctx = if let Some(ext) = wname.strip_prefix("ferrow-ext-") {
        let Some(View::Tab(tab)) = view else { return deny("not a tab") };
        let token = v.get("_fr").and_then(Value::as_str).unwrap_or_default().to_string();
        let fid = RT.with(|r| {
            let mut r = r.borrow_mut();
            let next = r.next_frame + 1;
            let list = r.frames.entry(vp).or_default();
            if main {
                // A new main document: older frames of this extension are gone.
                list.retain(|f| f.ext != ext || f.token == token);
            }
            if let Some(f) = list.iter_mut().find(|f| f.ext == ext && f.token == token) {
                f.info = frame.clone();
                f.url = url.clone();
                return f.id;
            }
            let id = if main { 0 } else { next };
            list.push(Frame { id, ext: ext.to_string(), token, info: frame.clone(), url: url.clone() });
            if !main {
                r.next_frame = next;
            }
            id
        });
        Ctx::Content { ext: ext.to_string(), tab, frame: fid, url }
    } else {
        // Extension pages: the frame must be the extension's own origin.
        let origin = unsafe { frame.securityOrigin() };
        let (proto, host) = unsafe { (origin.protocol().to_string(), origin.host().to_string()) };
        match view {
            Some(View::Page(ext, kind)) if proto == "ferrow-ext" && host == ext => Ctx::Page { ext, kind, url },
            _ => return deny("not an extension page"),
        }
    };
    let rid = RT.with(|r| {
        let mut r = r.borrow_mut();
        r.next_reply += 1;
        let id = r.next_reply;
        r.replies.insert(id, reply.copy());
        id
    });
    let proxy = RT.with(|r| r.borrow().proxy.clone());
    if let Some(p) = proxy {
        let _ = p.send_event(Ev::Ext(ExtEv::Call(ctx, v, rid)));
    }
}

/// Answers a call with a ready reply object (`{"value", "undef"}` or `{"error"}`).
pub fn reply_raw(rid: u64, v: Value) {
    if let Some(block) = RT.with(|r| r.borrow_mut().replies.remove(&rid)) {
        send_reply(&block, &v);
    }
}

/// Answers a call (`Ok` value or `Err` message).
pub fn reply(rid: u64, res: Result<Value, String>) {
    let Some(block) = RT.with(|r| r.borrow_mut().replies.remove(&rid)) else { return };
    let v = match res {
        Ok(Value::Null) => json!({"value": null, "undef": true}),
        Ok(v) => json!({ "value": v }),
        Err(e) => json!({ "error": e }),
    };
    send_reply(&block, &v);
}

// ---------------------------------------------------------------- setup

pub fn init(proxy: EventLoopProxy<Ev>, host: Window, popup: Window, options: Window) {
    // A mouse click in any other window, of Ferrow or another app, closes the popup (Chrome
    // behaviour). Not focus loss: closing the toolbar menu gives the key window back to the
    // browser window right after the popup opened, and a click in the browser window does not
    // always take key status from the popup.
    {
        use objc2_app_kit::{NSEvent, NSEventMask, NSWindow};
        use tao::platform::macos::WindowExtMacOS;
        let num = unsafe { &*(popup.ns_window() as *const NSWindow) }.windowNumber();
        let p = proxy.clone();
        let block = RcBlock::new(move |e: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            if unsafe { e.as_ref() }.windowNumber() != num && POPUP_OPEN.with(|o| o.get()) {
                let _ = p.send_event(Ev::Ext(ExtEv::ClosePopup));
            }
            e.as_ptr()
        });
        let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        if let Some(m) = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) } {
            std::mem::forget(m);
        }
        let p = proxy.clone();
        let outside = RcBlock::new(move |_e: std::ptr::NonNull<NSEvent>| {
            if POPUP_OPEN.with(|o| o.get()) {
                let _ = p.send_event(Ev::Ext(ExtEv::ClosePopup));
            }
        });
        if let Some(m) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &outside) {
            std::mem::forget(m);
        }
    }
    RT.with(|r| {
        let mut r = r.borrow_mut();
        r.proxy = Some(proxy);
        r.host = Some(host);
        r.popup_win = Some(popup);
        r.options_win = Some(options);
    });
}

/// Config object for the shim in one context.
fn cfg(l: &Loaded, kind: &str, extra: Value) -> String {
    let mut c = json!({
        "id": l.id, "kind": kind, "manifest": l.m.raw, "messages": l.msgs,
    });
    if let (Some(o), Value::Object(e)) = (c.as_object_mut(), extra) {
        o.extend(e);
    }
    format!("globalThis.__FERROW_CFG={c};\n{API_JS}")
}

/// Code of an extension file, `__MSG_` replaced in CSS.
fn file(l: &Loaded, path: &str) -> Option<String> {
    let p = fx::resolve(&l.dir, path)?;
    let bytes = std::fs::read(p).ok()?;
    let s = String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_string();
    Some(if path.ends_with(".css") { fx::localize(&s, &l.msgs, &l.id).replace("chrome-extension://", "ferrow-ext://") } else { s })
}

fn starts_strict(src: &str) -> bool {
    let mut s = src.trim_start();
    loop {
        if let Some(r) = s.strip_prefix("//") {
            s = r.split_once('\n').map(|x| x.1).unwrap_or("").trim_start();
        } else if let Some(r) = s.strip_prefix("/*") {
            s = r.split_once("*/").map(|x| x.1).unwrap_or("").trim_start();
        } else {
            break;
        }
    }
    s.starts_with("'use strict'") || s.starts_with("\"use strict\"")
}

/// Guard of a MAIN-world entry (no shim there): the same test as `__ferrowExt.go`.
fn main_guard(g: &Value) -> String {
    format!(
        "if(!(function(g){{var h=String(location.href);if(/^(about:|data:|blob:|javascript:)/.test(h)){{if(!g.blank)return false;try{{h=window.parent!==window?String(parent.location.href):h}}catch(e){{return false}}}}var t=function(l){{return l.some(function(s){{return new RegExp(s).test(h)}})}};return t(g.m)&&!t(g.x)&&(!g.ig.length||t(g.ig))&&!t(g.xg)}})({g}))throw new Error('Ferrow: content script not for this page');"
    )
}

/// All user scripts of an extension (shim + content scripts).
fn build_scripts(l: &Loaded) -> Vec<Retained<WKUserScript>> {
    let Some(mtm) = MainThreadMarker::new() else { return Vec::new() };
    let Some(w) = world(&l.id) else { return Vec::new() };
    let page = unsafe { WKContentWorld::pageWorld(mtm) };
    let guards: Vec<Value> = l.m.content_scripts.iter().map(|c| c.js_guard()).collect();
    let mut out = Vec::new();
    let mk = |src: String, start: bool, main_only: bool, wld: &WKContentWorld| unsafe {
        let t = if start { WKUserScriptInjectionTime::AtDocumentStart } else { WKUserScriptInjectionTime::AtDocumentEnd };
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(WKUserScript::alloc(mtm), &ns(&src), t, main_only, wld)
    };
    let mark = format!("{MARK}{}*/", l.id);
    // The shim also serves `scripting.executeScript` functions that call the extension API.
    if l.m.content_scripts.iter().any(|c| !c.main_world) || l.m.permissions.iter().any(|p| p == "scripting") {
        out.push(mk(format!("{mark}{}", cfg(l, "content", json!({ "guards": guards }))), true, false, &w));
    }
    for (i, c) in l.m.content_scripts.iter().enumerate() {
        let start = c.run_at == RunAt::Start;
        let main_only = !c.all_frames;
        let guard = if c.main_world { main_guard(&guards[i]) } else { format!("if(!globalThis.__ferrowExt||!__ferrowExt.go({i}))throw new Error('Ferrow: content script not for this page');") };
        let wld: &WKContentWorld = if c.main_world { &page } else { &w };
        if !c.css.is_empty() && !c.main_world {
            let css: String = c.css.iter().filter_map(|p| file(l, p)).collect::<Vec<_>>().join("\n");
            // CSS goes in at document start (Chrome injects it before the page renders).
            out.push(mk(format!("{mark}{guard}__ferrowExt.css({});", serde_json::to_string(&css).unwrap_or_default()), true, main_only, wld));
        }
        for p in &c.js {
            let Some(src) = file(l, p) else { continue };
            let strict = if starts_strict(&src) { "'use strict';" } else { "" };
            let src = format!("{mark}{strict}{guard}\n{src}\n//# sourceURL=ferrow-ext://{}/{p}", l.id);
            out.push(mk(src, start, main_only, wld));
        }
    }
    out
}

/// Loads (or reloads) an enabled extension into the runtime. `dynamic` = scripts registered
/// with `scripting.registerContentScripts` (Chrome format), after the manifest's own.
pub fn load(id: &str, dir: PathBuf, dynamic: &[Value]) -> Result<Arc<Loaded>, String> {
    let mut m = Manifest::load(&dir).ok_or("manifest.json is missing or broken")?;
    m.content_scripts.extend(dynamic.iter().map(ContentScript::from_registered));
    let lang = ui_language();
    let msgs = fx::messages(&dir, m.default_locale.as_deref(), &lang);
    let l = Arc::new(Loaded { id: id.to_string(), dir, m, msgs });
    if let Ok(mut map) = loaded().lock() {
        map.insert(id.to_string(), l.clone());
    }
    let scripts = build_scripts(&l);
    RT.with(|r| r.borrow_mut().scripts.insert(id.to_string(), scripts));
    Ok(l)
}

/// New set of registered content scripts of a loaded extension (future page loads use it).
pub fn set_dynamic(id: &str, dynamic: &[Value]) {
    let Some(old) = get(id) else { return };
    let Some(mut m) = Manifest::load(&old.dir) else { return };
    m.content_scripts.extend(dynamic.iter().map(ContentScript::from_registered));
    let l = Arc::new(Loaded { id: id.to_string(), dir: old.dir.clone(), m, msgs: old.msgs.clone() });
    if let Ok(mut map) = loaded().lock() {
        map.insert(id.to_string(), l.clone());
    }
    let scripts = build_scripts(&l);
    RT.with(|r| r.borrow_mut().scripts.insert(id.to_string(), scripts));
}

/// Takes an extension out of the runtime (disabled or removed).
pub fn unload(id: &str) {
    if let Ok(mut map) = loaded().lock() {
        map.remove(id);
    }
    let pages: Vec<Page> = RT.with(|r| {
        let mut r = r.borrow_mut();
        r.scripts.remove(id);
        r.rules.remove(id);
        let keys: Vec<_> = r.pages.keys().filter(|(e, _)| e == id).cloned().collect();
        keys.into_iter().filter_map(|k| r.pages.remove(&k)).collect()
    });
    for p in pages {
        forget_view(&p.view);
    }
    hide_windows_for(id);
}

fn ui_language() -> String {
    // The macOS preferred language (en-US style).
    let out = std::process::Command::new("defaults").args(["read", "-g", "AppleLanguages"]).output().ok();
    out.and_then(|o| {
        let s = String::from_utf8_lossy(&o.stdout).to_string();
        s.split('"').nth(1).map(str::to_string).or_else(|| s.lines().nth(1).map(|l| l.trim().trim_end_matches(',').to_string()))
    })
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "en".into())
}

// ---------------------------------------------------------------- tabs

/// Tab webviews: the ferrow-ext scheme (web accessible resources only).
pub fn tab_builder(b: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
    b.with_custom_protocol("ferrow-ext".into(), |_, req| serve(None, req))
}

/// Puts the extensions' scripts and message handlers on a tab (not on incognito tabs).
pub fn attach_tab(view: &WebView, tab: u32, private: bool) {
    let wv = view.webview();
    let vp = ptr(&wv);
    RT.with(|r| {
        let mut r = r.borrow_mut();
        r.views.insert(vp, View::Tab(tab));
        r.frames.remove(&vp);
        r.handled.retain(|(p, _)| *p != vp);
    });
    if private {
        return;
    }
    sync_tab(view);
}

/// Brings a tab's extension scripts in line with the loaded extensions (next page load).
pub fn sync_tab(view: &WebView) {
    let Some(h) = handler() else { return };
    let mgr = view.manager();
    let vp = ptr(&view.webview());
    let ids: Vec<String> = RT.with(|r| r.borrow().scripts.keys().cloned().collect());
    // Remove Ferrow extension scripts, keep everything else (wry, Ferrow's own page scripts).
    let keep: Vec<Retained<WKUserScript>> =
        unsafe { mgr.userScripts() }.iter().filter(|s| !unsafe { s.source() }.to_string().starts_with(MARK)).collect();
    unsafe { mgr.removeAllUserScripts() };
    for s in &keep {
        unsafe { mgr.addUserScript(s) };
    }
    for id in ids {
        let Some(w) = world(&id) else { continue };
        let first = RT.with(|r| r.borrow_mut().handled.insert((vp, id.clone())));
        if first {
            unsafe { mgr.addScriptMessageHandlerWithReply_contentWorld_name(objc2::runtime::ProtocolObject::from_ref(&*h), &w, &ns("ferrowExt")) };
        }
        let scripts = RT.with(|r| r.borrow().scripts.get(&id).cloned().unwrap_or_default());
        for s in &scripts {
            unsafe { mgr.addUserScript(s) };
        }
    }
}

/// Runs `js` in the extension's content world of a tab: one frame, or every known frame of the
/// extension (`None`). Returns how many frames got it.
pub fn eval_frames(view: &WebView, ext: &str, frame: Option<u32>, js: &str) -> usize {
    if debug() {
        eprintln!("ferrow-ext -> {ext} frame {frame:?}: {}", js.chars().take(200).collect::<String>());
    }
    let Some(w) = world(ext) else { return 0 };
    let wv = view.webview();
    let vp = ptr(&wv);
    let infos: Vec<(u32, Retained<WKFrameInfo>)> = RT.with(|r| {
        r.borrow().frames.get(&vp).map(|l| l.iter().filter(|f| f.ext == ext && frame.is_none_or(|x| x == f.id)).map(|f| (f.id, f.info.clone())).collect()).unwrap_or_default()
    });
    let s = ns(js);
    for (id, info) in &infos {
        // The main frame by nil (its frame info may be from an older document).
        let fi = if *id == 0 { None } else { Some(&**info) };
        unsafe { wv.evaluateJavaScript_inFrame_inContentWorld_completionHandler(&s, fi, &w, None) };
    }
    infos.len()
}

/// Frames of a tab that run scripts of `ext`: (frame id, url).
pub fn frames(view: &WebView, ext: &str) -> Vec<(u32, String)> {
    let vp = ptr(&view.webview());
    RT.with(|r| r.borrow().frames.get(&vp).map(|l| l.iter().filter(|f| f.ext == ext).map(|f| (f.id, f.url.clone())).collect()).unwrap_or_default())
}

/// `scripting.executeScript` with a function: runs `body` (an async function body) in a frame
/// of the extension's world or the page world; `done` gets the JSON result.
pub fn call_async(view: &WebView, ext: &str, frame: Option<u32>, main_world: bool, body: &str, done: impl Fn(Result<String, String>) + 'static) {
    let Some(mtm) = MainThreadMarker::new() else { return done(Err("not on the main thread".into())) };
    let w = if main_world { unsafe { WKContentWorld::pageWorld(mtm) } } else { match world(ext) { Some(w) => w, None => return done(Err("no world".into())) } };
    let wv = view.webview();
    let vp = ptr(&wv);
    let info = frame.filter(|f| *f != 0).and_then(|f| RT.with(|r| r.borrow().frames.get(&vp).and_then(|l| l.iter().find(|x| x.id == f && x.ext == ext).map(|x| x.info.clone()))));
    let block = RcBlock::new(move |res: *mut AnyObject, err: *mut NSError| {
        if !err.is_null() {
            let e = unsafe { Retained::retain(err) }.map(|e| e.localizedDescription().to_string()).unwrap_or_default();
            return done(Err(e));
        }
        let s = unsafe { res.as_ref() }.and_then(|o| o.downcast_ref::<NSString>()).map(|s| s.to_string()).unwrap_or_else(|| "null".into());
        done(Ok(s));
    });
    unsafe { wv.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(&ns(body), None, info.as_deref(), &w, Some(&block)) };
}

// ---------------------------------------------------------------- extension pages

/// The ferrow-ext scheme. `owner` = the extension whose page asks (full access to its files);
/// `None` = a web page (web accessible resources only).
fn serve(owner: Option<&str>, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let uri = req.uri();
    let host = uri.host().unwrap_or_default().to_string();
    let path = uri.path().to_string();
    let query = uri.query().unwrap_or_default().to_string();
    let not_found = || Response::builder().status(404).header("Content-Type", "text/plain").body(Cow::Borrowed(&b"Not found"[..])).unwrap();
    let Some(l) = get(&host) else { return not_found() };
    let own = owner == Some(host.as_str());
    let ok = |ctype: &str, body: Vec<u8>| {
        let mut b = Response::builder().header("Content-Type", ctype).header("Cache-Control", "no-cache");
        if !own {
            b = b.header("Access-Control-Allow-Origin", "*");
        }
        b.body(Cow::Owned(body)).unwrap()
    };
    // The MV3 service worker runs from its own path (relative importScripts/imports resolve like
    // in Chrome); the marker query serves the wrapper that loads the shim first.
    if own && query == "__ferrow_sw" {
        let Background::Worker(sw, module) = &l.m.background else { return not_found() };
        let sw = sw.trim_start_matches("./").trim_start_matches('/');
        if path.trim_start_matches('/') != sw {
            return not_found();
        }
        let src = if *module {
            format!("import '/__ferrow/api.js?worker';\nimport '/{sw}';\n")
        } else {
            format!("importScripts('/__ferrow/api.js?worker');\nimportScripts('/{sw}');\n")
        };
        return ok("text/javascript; charset=utf-8", src.into_bytes());
    }
    if own && path.starts_with("/__ferrow/") {
        return match path.as_str() {
            "/__ferrow/api.js" => ok("text/javascript; charset=utf-8", cfg(&l, if query.contains("worker") { "worker" } else { "page" }, json!({})).into_bytes()),
            "/__ferrow/bg.html" => {
                let scripts = match &l.m.background {
                    Background::Scripts(s) => s.iter().map(|p| format!("<script src=\"/{p}\"></script>")).collect::<String>(),
                    _ => String::new(),
                };
                ok("text/html; charset=utf-8", format!("<!doctype html><meta charset=\"utf-8\"><title>{}</title>{scripts}", l.name().replace('&', "&amp;").replace('<', "&lt;")).into_bytes())
            }
            _ => not_found(),
        };
    }
    if !own && !l.m.web_accessible(&path, None) {
        return not_found();
    }
    let Some(full) = fx::resolve(&l.dir, &path) else { return not_found() };
    let Ok(mut bytes) = std::fs::read(&full) else { return not_found() };
    if path.ends_with(".css") {
        bytes = file(&l, &path).map(String::into_bytes).unwrap_or(bytes);
    }
    ok(fx::content_type(&path), bytes)
}

fn page_builder<'a>(l: &Loaded, kind: PageKind) -> WebViewBuilder<'a> {
    let owner = l.id.clone();
    let shim = match (kind, &l.m.background) {
        (PageKind::Background, Background::Worker(sw, module)) => cfg(l, "host", json!({ "module": module, "sw": sw.trim_start_matches("./").trim_start_matches('/') })),
        (PageKind::Background, _) => cfg(l, "page", json!({ "background": true })),
        (PageKind::Popup, _) => cfg(l, "page", json!({ "popup": true })),
        (PageKind::Options, _) => cfg(l, "page", json!({})),
    };
    let proxy = RT.with(|r| r.borrow().proxy.clone());
    let b = crate::profiles::builder(WebViewBuilder::new())
        .with_custom_protocol("ferrow-ext".into(), move |_, req| serve(Some(&owner), req))
        .with_initialization_script_for_main_only(shim, false)
        .with_new_window_req_handler(move |url, _| {
            if let Some(p) = &proxy {
                let _ = p.send_event(Ev::Open(url, 0));
            }
            wry::NewWindowResponse::Deny
        });
    b
}

fn register_page(view: &WebView, ext: &str, kind: PageKind) {
    let Some(h) = handler() else { return };
    let Some(mtm) = MainThreadMarker::new() else { return };
    let vp = ptr(&view.webview());
    RT.with(|r| r.borrow_mut().views.insert(vp, View::Page(ext.to_string(), kind)));
    let page = unsafe { WKContentWorld::pageWorld(mtm) };
    unsafe { view.manager().addScriptMessageHandlerWithReply_contentWorld_name(objc2::runtime::ProtocolObject::from_ref(&*h), &page, &ns("ferrowExt")) };
}

fn forget_view(view: &WebView) {
    let vp = ptr(&view.webview());
    RT.with(|r| {
        let mut r = r.borrow_mut();
        r.views.remove(&vp);
        r.frames.remove(&vp);
    });
    // The handler holds no reference to the view; WebKit drops it with the view.
    unsafe { view.manager().removeAllScriptMessageHandlers() };
}

/// Starts (or restarts) an extension's background page in the hidden host window.
pub fn start_background(id: &str) -> Result<(), String> {
    let l = get(id).ok_or("not loaded")?;
    let url = match &l.m.background {
        Background::None => return Ok(()),
        Background::Page(p) => format!("ferrow-ext://{id}/{p}"),
        Background::Scripts(_) | Background::Worker(..) => format!("ferrow-ext://{id}/__ferrow/bg.html"),
    };
    stop_page(id, PageKind::Background);
    let view = RT.with(|r| {
        let r = r.borrow();
        let host = r.host.as_ref().ok_or("no host window")?;
        let rect = wry::Rect { position: wry::dpi::LogicalPosition::new(0, 0).into(), size: wry::dpi::LogicalSize::new(400, 300).into() };
        page_builder(&l, PageKind::Background).with_bounds(rect).with_url(&url).build_as_child(host).map_err(|e| e.to_string())
    })?;
    register_page(&view, id, PageKind::Background);
    RT.with(|r| r.borrow_mut().pages.insert((id.to_string(), PageKind::Background), Page { view, ready: false, queue: Vec::new() }));
    Ok(())
}

pub fn stop_page(id: &str, kind: PageKind) {
    if let Some(p) = RT.with(|r| r.borrow_mut().pages.remove(&(id.to_string(), kind))) {
        forget_view(&p.view);
    }
}

pub fn has_page(id: &str, kind: PageKind) -> bool {
    RT.with(|r| r.borrow().pages.contains_key(&(id.to_string(), kind)))
}

/// Pages of an extension that are open (for messages).
pub fn pages_of(id: &str) -> Vec<PageKind> {
    RT.with(|r| r.borrow().pages.keys().filter(|(e, _)| e == id).map(|(_, k)| *k).collect())
}

/// The page finished loading its scripts: send what waited.
pub fn page_ready(id: &str, kind: PageKind) {
    let flush = RT.with(|r| {
        let mut r = r.borrow_mut();
        let p = r.pages.get_mut(&(id.to_string(), kind))?;
        p.ready = true;
        Some((std::mem::take(&mut p.queue), ptr(&p.view.webview())))
    });
    if let Some((queue, _)) = flush {
        for js in queue {
            eval_page_now(id, kind, &js);
        }
    }
}

fn eval_page_now(id: &str, kind: PageKind, js: &str) {
    RT.with(|r| {
        if let Some(p) = r.borrow().pages.get(&(id.to_string(), kind)) {
            let _ = p.view.evaluate_script(js);
        }
    });
}

/// Delivers an event to an extension page (queued until the page is ready).
pub fn deliver_page(id: &str, kind: PageKind, evt: &Value) -> bool {
    let js = format!("window.__ferrowExt&&__ferrowExt.deliver({evt})");
    if debug() {
        eprintln!("ferrow-ext -> page {id} {kind:?}: {}", evt.to_string().chars().take(200).collect::<String>());
    }
    let state = RT.with(|r| {
        let mut r = r.borrow_mut();
        let p = r.pages.get_mut(&(id.to_string(), kind))?;
        if p.ready {
            Some(true)
        } else {
            p.queue.push(js.clone());
            Some(false)
        }
    });
    match state {
        Some(true) => {
            eval_page_now(id, kind, &js);
            true
        }
        Some(false) => true,
        None => false,
    }
}

/// Opens a popup or options page in its window. `anchor` = top-left (physical px, screen) for
/// the popup.
pub fn open_page(id: &str, kind: PageKind, path: &str, anchor: Option<(i32, i32)>) -> Result<(), String> {
    let l = get(id).ok_or("This extension is off.")?;
    // One popup at a time.
    if kind == PageKind::Popup {
        close_popup();
    } else {
        stop_page(id, kind);
        let others: Vec<String> = RT.with(|r| r.borrow().pages.keys().filter(|(_, k)| *k == PageKind::Options).map(|(e, _)| e.clone()).collect());
        for o in others {
            stop_page(&o, PageKind::Options);
        }
    }
    let url = format!("ferrow-ext://{id}/{}", path.trim_start_matches('/'));
    let view = RT.with(|r| -> Result<WebView, String> {
        let r = r.borrow();
        let win = if kind == PageKind::Popup { r.popup_win.as_ref() } else { r.options_win.as_ref() }.ok_or("no window")?;
        if kind == PageKind::Popup {
            win.set_inner_size(tao::dpi::LogicalSize::new(360.0, 240.0));
            POPUP_OPEN.with(|o| o.set(true));
            if let Some((x, y)) = anchor {
                win.set_outer_position(tao::dpi::PhysicalPosition::new(x, y));
                POPUP_AT.with(|p| p.set(Some((x + (360.0 * win.scale_factor()).round() as i32, y))));
            } else {
                POPUP_AT.with(|p| p.set(None));
            }
        } else {
            win.set_title(&format!("{} - Options", l.name()));
        }
        let v = page_builder(&l, kind).with_url(&url).build(win).map_err(|e| e.to_string())?;
        win.set_visible(true);
        win.set_focus();
        Ok(v)
    })?;
    register_page(&view, id, kind);
    let _ = view.focus();
    RT.with(|r| r.borrow_mut().pages.insert((id.to_string(), kind), Page { view, ready: false, queue: Vec::new() }));
    Ok(())
}

thread_local! {
    /// Popup anchor: right edge and top (physical px) under the toolbar button.
    static POPUP_AT: std::cell::Cell<Option<(i32, i32)>> = const { std::cell::Cell::new(None) };
    static POPUP_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Popup content size (CSS px) from the page: Chrome's 25x25 .. 800x600.
pub fn popup_size(w: f64, h: f64) {
    RT.with(|r| {
        if let Some(win) = r.borrow().popup_win.as_ref() {
            // The right edge stays under the toolbar button (the popup grows to the left).
            let (w, h) = (w.clamp(25.0, 800.0), h.clamp(25.0, 600.0));
            if let Some((right, y)) = POPUP_AT.with(|p| p.get()) {
                win.set_outer_position(tao::dpi::PhysicalPosition::new(right - (w * win.scale_factor()).round() as i32, y));
            }
            win.set_inner_size(tao::dpi::LogicalSize::new(w, h));
        }
    });
}

/// Closes the popup; returns the extension whose popup it was.
pub fn close_popup() -> Option<String> {
    POPUP_OPEN.with(|o| o.set(false));
    let id = RT.with(|r| r.borrow().pages.keys().find(|(_, k)| *k == PageKind::Popup).map(|(e, _)| e.clone()));
    if let Some(id) = &id {
        stop_page(id, PageKind::Popup);
    }
    RT.with(|r| {
        if let Some(w) = r.borrow().popup_win.as_ref() {
            w.set_visible(false);
        }
    });
    id
}

pub fn close_options() -> Option<String> {
    let id = RT.with(|r| r.borrow().pages.keys().find(|(_, k)| *k == PageKind::Options).map(|(e, _)| e.clone()));
    if let Some(id) = &id {
        stop_page(id, PageKind::Options);
    }
    RT.with(|r| {
        if let Some(w) = r.borrow().options_win.as_ref() {
            w.set_visible(false);
        }
    });
    id
}

fn hide_windows_for(id: &str) {
    let (p, o) = RT.with(|r| {
        let r = r.borrow();
        (r.pages.contains_key(&(id.to_string(), PageKind::Popup)), r.pages.contains_key(&(id.to_string(), PageKind::Options)))
    });
    if !p {
        RT.with(|r| {
            if let Some(w) = r.borrow().popup_win.as_ref() {
                if !r.borrow().pages.keys().any(|(_, k)| *k == PageKind::Popup) {
                    w.set_visible(false);
                }
            }
        });
    }
    if !o {
        RT.with(|r| {
            if let Some(w) = r.borrow().options_win.as_ref() {
                if !r.borrow().pages.keys().any(|(_, k)| *k == PageKind::Options) {
                    w.set_visible(false);
                }
            }
        });
    }
}

/// Which extension window an event belongs to: popup or options.
pub fn window_kind(id: tao::window::WindowId) -> Option<PageKind> {
    RT.with(|r| {
        let r = r.borrow();
        if r.popup_win.as_ref().is_some_and(|w| w.id() == id) {
            Some(PageKind::Popup)
        } else if r.options_win.as_ref().is_some_and(|w| w.id() == id) {
            Some(PageKind::Options)
        } else if r.host.as_ref().is_some_and(|w| w.id() == id) {
            Some(PageKind::Background)
        } else {
            None
        }
    })
}

// ---------------------------------------------------------------- declarativeNetRequest

/// Compiles converted rule-list JSON chunks of an extension; `done` gets how many failed.
pub fn compile_rules(data: &std::path::Path, id: &str, hash: &str, chunks: Vec<String>, done: impl Fn(usize, usize) + 'static) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let dir = data.join("ContentRules");
    let _ = std::fs::create_dir_all(&dir);
    let url = objc2_foundation::NSURL::fileURLWithPath(&ns(&dir.to_string_lossy()));
    let Some(store) = (unsafe { WKContentRuleListStore::storeWithURL(Some(&url), mtm) }) else { return };
    let total = chunks.len();
    let state = std::rc::Rc::new(RefCell::new((Vec::<Retained<WKContentRuleList>>::new(), 0usize, 0usize)));
    let done = std::rc::Rc::new(done);
    if total == 0 {
        done(0, 0);
        return;
    }
    for (n, json) in chunks.into_iter().enumerate() {
        let (st, d, ext) = (state.clone(), done.clone(), id.to_string());
        let block = RcBlock::new(move |list: *mut WKContentRuleList, err: *mut NSError| {
            let mut s = st.borrow_mut();
            match unsafe { Retained::retain(list) } {
                Some(l) => s.0.push(l),
                None => {
                    s.2 += 1;
                    let e = unsafe { Retained::retain(err) }.map(|e| e.localizedDescription().to_string()).unwrap_or_default();
                    eprintln!("ferrow: extension {ext} rule list {n} failed: {e}");
                }
            }
            s.1 += 1;
            if s.1 == total {
                let lists = std::mem::take(&mut s.0);
                let failed = s.2;
                let ok = lists.len();
                RT.with(|r| r.borrow_mut().rules.insert(ext.clone(), lists));
                d(ok, failed);
            }
        });
        let rid = format!("ferrow-x-{id}-{hash}-{n}");
        unsafe { store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(Some(&ns(&rid)), Some(&ns(&json)), Some(&block)) };
    }
}

/// Rule lists of every enabled extension (added to each tab next to the ad-block lists).
pub fn rule_lists() -> Vec<Retained<WKContentRuleList>> {
    RT.with(|r| r.borrow().rules.values().flatten().cloned().collect())
}
