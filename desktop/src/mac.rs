//! Ferrow for Mac (WKWebView). wry has no request interception on macOS, so ad blocking is done
//! by WebKit itself: the filter lists are converted to content-blocker JSON (`ferrow_core::webkit`),
//! compiled into `WKContentRuleList`s (cached in `<data>/ContentRules`, recompiled when the lists
//! change) and added to every tab's `WKUserContentController`. Cosmetic filtering is the same
//! `page_script` as on Windows. Also here: the menu bar (muda), the find bar, zoom, reopening
//! closed tabs and the blocked-request estimate.
//!
//! Blocked-request statistics: WebKit does not report what a content rule list blocked. A
//! document-start script reports `error` events of script, image, frame, style and media elements;
//! a request counts as blocked when the Rust engine also says it should be. fetch, XHR, beacons,
//! CSS-loaded resources and requests of subframes are not counted.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use ferrow_core::webkit::{self, WebKitRules};
use muda::accelerator::KeyAccelerator;
use muda::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_foundation::{NSArray, NSError, NSString, NSURL};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore};
use sha2::{Digest, Sha256};
use tao::event_loop::EventLoopProxy;
use wry::{WebView, WebViewBuilder, WebViewExtMacOS};

use crate::{blocking, stats, update, App, Ev, STATS, VERSION};

/// WebKit compiles one rule list in one go; big lists take long and may hit its rule limit, so
/// the rules are split into lists of at most this many rules.
const MAX_RULES: usize = 50_000;
/// Bump when the conversion changes, so cached rule lists are rebuilt.
const CONVERTER: &str = "1";
/// Most blocked requests counted per page (a page could post anything over IPC).
const MAX_COUNT_PER_PAGE: u32 = 2000;

/// Reports failed element loads to the shell (see the module doc). Main frame only.
const REPORT_JS: &str = r#"(function(){if(window.__ferrowReq)return;window.__ferrowReq=1;var q=[],t=0,n=0,
K={SCRIPT:'script',IMG:'image',IFRAME:'sub_frame',FRAME:'sub_frame',LINK:'stylesheet',VIDEO:'media',AUDIO:'media',SOURCE:'media',EMBED:'object',OBJECT:'object',INPUT:'image'};
function send(){t=0;if(q.length&&window.ipc)window.ipc.postMessage(JSON.stringify({t:'req',data:JSON.stringify(q)}));q=[]}
window.addEventListener('error',function(e){var el=e.target,k=el&&K[el.tagName];if(!k||n>2000)return;
var u=el.currentSrc||el.src||el.href||el.data;if(typeof u!=='string'||!/^https?:/.test(u))return;n++;q.push([u,k]);if(!t)t=setTimeout(send,300)},true);})();"#;

/// Find bar inside the page (shadow DOM, CSS Custom Highlights; window.find on older WebKit).
/// Glass card that slides in; follows the light/dark appearance; no motion with reduced motion.
const FIND_JS: &str = r#"(function(){var F=window.__ferrowFind;if(!F){
var h=document.createElement('div');h.style.cssText='all:initial;position:fixed;top:10px;right:18px;z-index:2147483647';
var r=h.attachShadow({mode:'closed'});
r.innerHTML='<style>div{display:flex;gap:4px;align-items:center;background:rgba(31,34,38,.74);-webkit-backdrop-filter:saturate(180%) blur(20px);backdrop-filter:saturate(180%) blur(20px);color:#eceef1;font:13px -apple-system,system-ui,sans-serif;padding:6px 8px;border-radius:10px;border:1px solid rgba(255,255,255,.08);box-shadow:0 10px 30px -8px rgba(0,0,0,.45),inset 0 1px 0 rgba(255,255,255,.06);animation:in .32s cubic-bezier(.34,1.45,.64,1)}@keyframes in{from{opacity:0;transform:translateY(-10px) scale(.97)}}input{width:220px;height:26px;border:1px solid color-mix(in srgb,var(--a) 80%,transparent);border-radius:7px;background:rgba(0,0,0,.25);color:inherit;padding:0 8px;outline:none;font:inherit;transition:box-shadow .25s}input:focus{box-shadow:0 0 0 3px color-mix(in srgb,var(--a) 25%,transparent)}button{all:unset;cursor:default;width:24px;height:24px;display:grid;place-items:center;border-radius:6px;color:inherit;transition:background-color .18s}button:hover{background:rgba(255,255,255,.1)}span{color:#8a9099;min-width:70px;text-align:center}@media (prefers-color-scheme:light){div{background:rgba(250,251,252,.78);color:#1b1d21;border-color:rgba(0,0,0,.08)}input{background:rgba(255,255,255,.7)}button:hover{background:rgba(0,0,0,.06)}span{color:#646a73}}@media (prefers-reduced-motion:reduce){div{animation:none}}</style><div><input placeholder="Find in page" spellcheck="false"><span></span><button title="Previous (Shift+Cmd+G)">&#9650;</button><button title="Next (Cmd+G)">&#9660;</button><button title="Close (Esc)">&#10005;</button></div>';
var st=document.createElement('style');st.textContent='::highlight(ferrow-find){background:#fde68a;color:#111}::highlight(ferrow-find-cur){background:#fb923c;color:#111}';
var i=r.querySelector('input'),s=r.querySelector('span'),b=r.querySelectorAll('button'),R=[],cur=-1,HL=!!(window.Highlight&&window.CSS&&CSS.highlights);
function clear(){R=[];cur=-1;if(HL){CSS.highlights.delete('ferrow-find');CSS.highlights.delete('ferrow-find-cur')}}
function search(){clear();var t=i.value.toLowerCase();if(!t){s.textContent='';return}
var w=document.createTreeWalker(document.body||document.documentElement,NodeFilter.SHOW_TEXT,{acceptNode:function(n){var p=n.parentElement;return !p||/^(SCRIPT|STYLE|NOSCRIPT|TEXTAREA|TEMPLATE)$/.test(p.tagName)?2:1}}),n;
while((n=w.nextNode())&&R.length<2000){var v=n.data.toLowerCase(),k=0;while((k=v.indexOf(t,k))>=0){var g=document.createRange();g.setStart(n,k);g.setEnd(n,k+t.length);if(g.getClientRects().length)R.push(g);k+=t.length}}
cur=R.length?0:-1;show()}
function show(){if(HL){if(R.length)CSS.highlights.set('ferrow-find',new Highlight(...R));else CSS.highlights.delete('ferrow-find');if(cur>=0)CSS.highlights.set('ferrow-find-cur',new Highlight(R[cur]))}
else if(cur>=0){var sel=getSelection();sel.removeAllRanges();sel.addRange(R[cur])}
if(cur>=0){var e=R[cur].startContainer.parentElement;if(e)e.scrollIntoView({block:'center',inline:'nearest'})}
s.textContent=i.value?(R.length?(cur+1)+' of '+R.length:'Not found'):''}
var card=r.querySelector('div'),out=null;
function gone(){h.remove();st.remove();if(out){out.cancel();out=null}}
F=window.__ferrowFind={open:function(a){if(a)h.style.setProperty('--a',a);
if(out){out.onfinish=null;var c=getComputedStyle(card),o=c.opacity,m=c.transform;out.cancel();out=null;card.animate([{opacity:o,transform:m},{opacity:1,transform:'none'}],{duration:200,easing:'cubic-bezier(.22,1,.36,1)'})}
if(!h.isConnected){document.documentElement.appendChild(h);(document.head||document.documentElement).appendChild(st)}i.focus();i.select();if(i.value)search()},
step:function(d){if(!h.isConnected||out){F.open();return}if(!R.length){search();return}cur=(cur+d+R.length)%R.length;show()},
close:function(){if(out||!h.isConnected)return;clear();i.blur();
if(matchMedia('(prefers-reduced-motion:reduce)').matches||document.hidden){gone();return}
out=card.animate([{opacity:1,transform:'none'},{opacity:0,transform:'translateY(-8px) scale(.98)'}],{duration:160,easing:'cubic-bezier(.4,0,1,1)',fill:'forwards'});out.onfinish=gone}};
i.addEventListener('input',search);
i.addEventListener('keydown',function(e){if(e.key==='Enter'){e.preventDefault();F.step(e.shiftKey?-1:1)}else if(e.key==='Escape'){e.preventDefault();F.close()}e.stopPropagation()});
b[0].onclick=function(){F.step(-1)};b[1].onclick=function(){F.step(1)};b[2].onclick=function(){F.close()};}
F.open('__ACCENT__');})();"#;

const SMOKE_PROBE_JS: &str =
    "JSON.stringify({cos:!!window.__ferrowCosDone,probe:window.__ferrowProbe||null,title:document.title})";

/// Events from Mac-only code to the event loop.
#[derive(Debug)]
pub enum MacEv {
    /// Lists converted (or found unchanged) off the main thread; compile or load them.
    Rules(Prepared),
    /// Cached rule lists were missing: convert again.
    Reconvert,
    /// Rule lists compiled and ready; attach them to every tab.
    RulesReady,
    /// A menu item was chosen.
    Menu(String),
    /// Smoke test: page state after loading.
    Probe(String),
}

pub struct Prepared {
    hash: String,
    /// `None` when a cached compile of the same lists exists.
    rules: Option<WebKitRules>,
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.rules.as_ref().map(|r| r.blocks.len() + r.tail.len());
        write!(f, "Prepared({}, {n:?} rules)", self.hash)
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Manifest {
    hash: String,
    ids: Vec<String>,
    rules: usize,
    dropped: usize,
}

/// One compile: some rules, either exceptions being checked on their own (`tail`) or a slice of
/// block rules that is compiled together with all good exceptions.
struct Job {
    rules: Vec<String>,
    tail: bool,
}

struct Compile {
    store: Retained<WKContentRuleListStore>,
    hash: String,
    jobs: VecDeque<Job>,
    blocks: Vec<String>,
    good_tail: Vec<String>,
    done: Vec<(String, Retained<WKContentRuleList>, usize)>,
    n: usize,
    dropped: usize,
    started: std::time::Instant,
}

#[derive(Default)]
struct State {
    lists: Vec<Retained<WKContentRuleList>>,
    rules: usize,
    ready: bool,
    compile: Option<Compile>,
    /// A compile or cache lookup is running; newer lists wait in `pending`.
    busy: bool,
    pending: Option<Prepared>,
    proxy: Option<EventLoopProxy<Ev>>,
    data: PathBuf,
    zoom: HashMap<u32, f64>,
    probe: Option<String>,
    menu: Option<Menu>,
    /// Menu bar "Account": this profile's Google account + the profiles; lines last shown.
    account: Option<Submenu>,
    account_lines: Option<Vec<crate::sync_ui::Line>>,
    /// Webviews (by address) that carry the ad rules now.
    filtered: HashMap<usize, bool>,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
}

fn send(ev: MacEv) {
    let p = ST.with(|s| s.borrow().proxy.clone());
    if let Some(p) = p {
        let _ = p.send_event(Ev::Mac(ev));
    }
}

fn manifest_path(data: &Path) -> PathBuf {
    data.join("content-rules.json")
}

fn store_dir(data: &Path) -> PathBuf {
    let d = data.join("ContentRules");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Hash of the converter version and the list texts.
fn hash_lists(texts: &[String]) -> String {
    let mut h = Sha256::new();
    h.update(CONVERTER.as_bytes());
    for t in texts {
        h.update((t.len() as u64).to_le_bytes());
        h.update(t.as_bytes());
    }
    format!("{:x}", h.finalize())[..16].to_string()
}

/// Off the main thread: converts the lists unless a compile of the same lists is cached.
pub fn prepare(data: &Path, texts: &[String], force: bool) -> Prepared {
    let hash = hash_lists(texts);
    let cached = !force
        && std::fs::read_to_string(manifest_path(data))
            .ok()
            .and_then(|s| serde_json::from_str::<Manifest>(&s).ok())
            .is_some_and(|m| m.hash == hash && !m.ids.is_empty());
    let rules = (!cached).then(|| webkit::convert(texts.iter().map(String::as_str)));
    if let Some(r) = &rules {
        eprintln!("ferrow: lists converted to {} block rules and {} exceptions", r.blocks.len(), r.tail.len());
    }
    Prepared { hash, rules }
}

/// Converts the current lists on a worker thread and hands them to the main thread.
pub fn prepare_async(data: PathBuf, force: bool) {
    let proxy = ST.with(|s| s.borrow().proxy.clone());
    std::thread::spawn(move || {
        let texts = blocking::list_texts(&data);
        let p = prepare(&data, &texts, force);
        if let Some(proxy) = proxy {
            let _ = proxy.send_event(Ev::Mac(MacEv::Rules(p)));
        }
    });
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn rule_store(data: &Path) -> Option<Retained<WKContentRuleListStore>> {
    let mtm = MainThreadMarker::new()?;
    let url = NSURL::fileURLWithPath(&ns(&store_dir(data).to_string_lossy()));
    unsafe { WKContentRuleListStore::storeWithURL(Some(&url), mtm) }
}

fn error_text(err: *mut NSError) -> String {
    unsafe { Retained::retain(err) }.map(|e| e.localizedDescription().to_string()).unwrap_or_else(|| "unknown error".into())
}

/// Main thread: loads cached rule lists or starts compiling new ones.
fn install(p: Prepared) {
    let Some(p) = ST.with(|s| {
        let mut s = s.borrow_mut();
        if s.busy {
            s.pending = Some(p); // the newest lists win
            None
        } else {
            s.busy = true;
            Some(p)
        }
    }) else {
        return;
    };
    let data = ST.with(|s| s.borrow().data.clone());
    let Some(store) = rule_store(&data) else {
        ST.with(|s| s.borrow_mut().busy = false);
        return;
    };
    match p.rules {
        None => {
            let m: Manifest =
                std::fs::read_to_string(manifest_path(&data)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            look_up(store, m);
        }
        Some(rules) => {
            let jobs = if rules.tail.is_empty() { VecDeque::new() } else { VecDeque::from([Job { rules: rules.tail, tail: true }]) };
            let c = Compile {
                store,
                hash: p.hash,
                jobs,
                blocks: rules.blocks,
                good_tail: Vec::new(),
                done: Vec::new(),
                n: 0,
                dropped: 0,
                started: std::time::Instant::now(),
            };
            ST.with(|s| s.borrow_mut().compile = Some(c));
            step();
        }
    }
}

/// Loads every cached list; any missing one means converting again.
fn look_up(store: Retained<WKContentRuleListStore>, m: Manifest) {
    let total = m.ids.len();
    let found: Rc<RefCell<Vec<Option<Retained<WKContentRuleList>>>>> = Rc::new(RefCell::new(Vec::new()));
    for id in &m.ids {
        let found = found.clone();
        let rules = m.rules;
        let block = RcBlock::new(move |list: *mut WKContentRuleList, _err: *mut NSError| {
            let mut f = found.borrow_mut();
            f.push(unsafe { Retained::retain(list) });
            if f.len() == total {
                if f.iter().all(Option::is_some) {
                    let lists: Vec<_> = f.drain(..).flatten().collect();
                    let info = format!("WebKit: {} rules in {} lists (cached)", rules, lists.len());
                    ST.with(|s| {
                        let mut s = s.borrow_mut();
                        s.lists = lists;
                        s.rules = rules;
                        s.ready = true;
                    });
                    blocking::set_extra_info(&info);
                    send(MacEv::RulesReady);
                } else {
                    send(MacEv::Reconvert);
                }
                idle();
            }
        });
        unsafe { store.lookUpContentRuleListForIdentifier_completionHandler(Some(&ns(id)), Some(&block)) };
    }
}

/// Starts the next compile job, or finishes.
fn step() {
    enum Next {
        Compile(Retained<WKContentRuleListStore>, String, String, Job),
        Finish,
        Idle,
    }
    let next = ST.with(|s| {
        let mut s = s.borrow_mut();
        let Some(c) = s.compile.as_mut() else { return Next::Idle };
        // Exceptions checked: split the block rules into lists that each end with them.
        if !c.jobs.iter().any(|j| j.tail) && !c.blocks.is_empty() && c.jobs.is_empty() {
            let room = MAX_RULES.saturating_sub(c.good_tail.len()).max(1);
            let blocks = std::mem::take(&mut c.blocks);
            for chunk in blocks.chunks(room) {
                c.jobs.push_back(Job { rules: chunk.to_vec(), tail: false });
            }
        }
        let Some(job) = c.jobs.pop_front() else { return Next::Finish };
        let (id, json) = if job.tail {
            ("ferrow-check".to_string(), webkit::rule_list(&job.rules))
        } else {
            (format!("ferrow-{}-{}", c.hash, c.n), webkit::rule_list(job.rules.iter().chain(&c.good_tail)))
        };
        c.n += 1;
        Next::Compile(c.store.clone(), id, json, job)
    });
    match next {
        Next::Idle => {}
        Next::Finish => finish(),
        Next::Compile(store, id, json, job) => {
            let cell = RefCell::new(Some((job, id.clone())));
            let block = RcBlock::new(move |list: *mut WKContentRuleList, err: *mut NSError| {
                let Some((job, id)) = cell.borrow_mut().take() else { return };
                let res = unsafe { Retained::retain(list) }.ok_or_else(|| error_text(err));
                done(job, id, res);
            });
            unsafe {
                store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                    Some(&ns(&id)),
                    Some(&ns(&json)),
                    Some(&block),
                )
            };
        }
    }
}

fn done(job: Job, id: String, res: Result<Retained<WKContentRuleList>, String>) {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let Some(c) = s.compile.as_mut() else { return };
        match res {
            Ok(_) if job.tail => c.good_tail.extend(job.rules),
            Ok(list) => {
                let n = job.rules.len() + c.good_tail.len();
                c.done.push((id, list, n));
            }
            Err(e) if job.rules.len() > 1 => {
                // One bad rule fails the whole list: split and try both halves.
                let mut a = job.rules;
                let b = a.split_off(a.len() / 2);
                if a.len() + b.len() > 5000 {
                    eprintln!("ferrow: rule list {id} failed ({e}), splitting");
                }
                c.jobs.push_front(Job { rules: b, tail: job.tail });
                c.jobs.push_front(Job { rules: a, tail: job.tail });
            }
            Err(e) => {
                c.dropped += 1;
                eprintln!("ferrow: dropped a rule WebKit rejects ({e}): {}", job.rules.first().map(String::as_str).unwrap_or(""));
            }
        }
    });
    step();
}

fn finish() {
    let Some(c) = ST.with(|s| s.borrow_mut().compile.take()) else { return };
    let rules: usize = c.done.iter().map(|d| d.2).sum();
    let ids: Vec<String> = c.done.iter().map(|d| d.0.clone()).collect();
    let data = ST.with(|s| s.borrow().data.clone());
    let m = Manifest { hash: c.hash.clone(), ids: ids.clone(), rules, dropped: c.dropped };
    if let Ok(j) = serde_json::to_string(&m) {
        let _ = std::fs::write(manifest_path(&data), j);
    }
    let info = format!(
        "WebKit: {} rules in {} lists, {} dropped, compiled in {} s",
        rules,
        c.done.len(),
        c.dropped,
        c.started.elapsed().as_secs()
    );
    eprintln!("ferrow: {info}");
    blocking::set_extra_info(&info);
    // Remove rule lists of older list versions.
    let store = c.store.clone();
    let keep = ids;
    let block = RcBlock::new(move |arr: *mut NSArray<NSString>| {
        let Some(arr) = (unsafe { Retained::retain(arr) }) else { return };
        for id in arr.iter() {
            let id = id.to_string();
            if !keep.contains(&id) {
                // WebKit calls the handler without a nil check: always pass one.
                let noop = RcBlock::new(|_: *mut NSError| {});
                unsafe { store.removeContentRuleListForIdentifier_completionHandler(Some(&ns(&id)), Some(&noop)) };
            }
        }
    });
    unsafe { c.store.getAvailableContentRuleListIdentifiers(Some(&block)) };
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.lists = c.done.into_iter().map(|d| d.1).collect();
        s.rules = rules;
        s.ready = true;
    });
    send(MacEv::RulesReady);
    idle();
}

/// A compile or lookup ended: start the lists that came in meanwhile.
fn idle() {
    let next = ST.with(|s| {
        let mut s = s.borrow_mut();
        s.busy = false;
        s.pending.take()
    });
    if let Some(p) = next {
        install(p);
    }
}

/// Whether a webview paints WebKit's white base under its page. Off until a tab's first web page
/// has painted: the themed glass shows instead of a white rectangle (`Ev::Paper` switches it on).
/// `drawsBackground` is the private key wry's `with_transparent` uses too, so the App Store build
/// leaves the base alone.
pub fn white_base(view: &WebView, on: bool) {
    #[cfg(feature = "mas")]
    let _ = (view, on);
    #[cfg(not(feature = "mas"))]
    use objc2_foundation::{NSNumber, NSObjectNSKeyValueCoding, ns_string};
    // SAFETY: the key wry sets at build time on every supported macOS; main thread.
    #[cfg(not(feature = "mas"))]
    unsafe {
        view.webview().setValue_forKey(Some(&NSNumber::numberWithBool(on)), ns_string!("drawsBackground"))
    };
}

/// "Developer tools" in Settings: Safari's Develop menu may inspect the page (public API). Outside the
/// App Store build the page menu also gets "Inspect Element" (the key wry sets for its `devtools` feature).
pub fn dev_tools(view: &WebView, on: bool) {
    use objc2_foundation::NSObjectProtocol;
    // SAFETY: main thread, live webview; the setter exists from macOS 13.3 on.
    unsafe {
        let v = view.webview();
        if v.respondsToSelector(objc2::sel!(setInspectable:)) {
            v.setInspectable(on);
        }
        #[cfg(not(feature = "mas"))]
        {
            use objc2_foundation::{NSNumber, NSObjectNSKeyValueCoding, ns_string};
            v.configuration().preferences().setValue_forKey(Some(&NSNumber::numberWithBool(on)), ns_string!("developerExtrasEnabled"));
        }
    }
}

/// Puts the compiled rule lists on a webview that shows `url` (or takes them off while ad blocking is off
/// for its site or everywhere).
pub fn attach_rules(view: &WebView, url: &str, private: bool) {
    put_rules(&view.webview(), blocking::active(url, private));
}

fn put_rules(view: &objc2_web_kit::WKWebView, on: bool) {
    // SAFETY: main thread, live view.
    let manager = unsafe { view.configuration().userContentController() };
    unsafe { manager.removeAllContentRuleLists() };
    add_rules(&manager, on);
    ST.with(|s| s.borrow_mut().filtered.insert(view as *const objc2_web_kit::WKWebView as usize, on));
}

/// `view` goes to `url`: the rules change when only one of the two sites is filtered.
pub fn follow_site(view: &objc2_web_kit::WKWebView, url: &str) {
    if blocking::site(url).is_none() {
        return;
    }
    // SAFETY: main thread, live view.
    let private = unsafe { !view.configuration().websiteDataStore().isPersistent() };
    let on = blocking::active(url, private);
    if ST.with(|s| s.borrow().filtered.get(&(view as *const objc2_web_kit::WKWebView as usize)).copied()) != Some(on) {
        put_rules(view, on);
    }
}

/// [`follow_site`] for a tab's view.
pub fn follow_tab(view: &WebView, url: &str) {
    follow_site(&view.webview(), url);
}

/// The compiled rule lists for a script controller without any; `on` = with Ferrow's ad rules.
pub fn add_rules(manager: &objc2_web_kit::WKUserContentController, on: bool) {
    // Extensions' declarativeNetRequest rules apply whether Ferrow's ad blocking is on or not.
    for l in crate::ext::rt_mac::rule_lists() {
        unsafe { manager.addContentRuleList(&l) };
    }
    if !on {
        return;
    }
    ST.with(|s| {
        for l in &s.borrow().lists {
            unsafe { manager.addContentRuleList(l) };
        }
    });
}

/// Adds the Mac page scripts to a tab's builder.
pub fn tab_builder(b: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
    b.with_initialization_script(REPORT_JS)
}

/// Called before the event loop runs: event proxy, data dir and menu events.
pub fn init(proxy: EventLoopProxy<Ev>, data: &Path) {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.proxy = Some(proxy.clone());
        s.data = data.to_path_buf();
    });
    let p = Mutex::new(proxy);
    muda::MenuEvent::set_event_handler(Some(Arc::new(move |e: muda::MenuEvent| {
        if let Ok(p) = p.lock() {
            let _ = p.send_event(Ev::Mac(MacEv::Menu(e.id.0)));
        }
    })));
}

/// Menu item with a shortcut by character (`KeyAccelerator`). AppKit still localizes shortcuts
/// for the keyboard layout (on a Turkish keyboard Cmd+, shows as Cmd+Ö, like in Safari).
fn item(id: &str, text: &str, accel: Option<&str>) -> MenuItem {
    let it = MenuItem::with_id(id, text, true, None);
    if let Some(a) = accel {
        match a.parse::<KeyAccelerator>() {
            Ok(k) => {
                let _ = it.set_key_accelerator(Some(k));
            }
            Err(e) => eprintln!("ferrow: bad shortcut {a}: {e}"),
        }
    }
    it
}

/// Builds the menu bar. Must run after NSApp is set up (tao's `StartCause::Init`).
pub fn build_menu() {
    pdf_undo_keys();
    let about = AboutMetadata {
        name: Some("Ferrow".into()),
        version: Some(VERSION.into()),
        copyright: Some("Erdevir Labs. MIT License. No ads, ever.".into()),
        ..Default::default()
    };
    let sep = PredefinedMenuItem::separator;
    let app = Submenu::with_items(
        "Ferrow",
        true,
        &[
            &PredefinedMenuItem::about(Some("About Ferrow"), Some(about)),
            #[cfg(not(feature = "mas"))]
            &item("check_update", "Check for Updates…", None),
            &sep(),
            &item("settings", "Settings…", Some("Cmd+,")),
            &sep(),
            &PredefinedMenuItem::services(None),
            &sep(),
            &PredefinedMenuItem::hide(Some("Hide Ferrow")),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::show_all(None),
            &sep(),
            &item("quit", "Quit Ferrow", Some("Cmd+Q")),
        ],
    );
    let file = Submenu::with_items(
        "File",
        true,
        &[
            &item("new_tab", "New Tab", Some("Cmd+T")),
            &item("new_private", "New Incognito Tab", Some("Cmd+Shift+N")),
            &item("open_location", "Open Location…", Some("Cmd+L")),
            &sep(),
            &item("close_tab", "Close Tab", Some("Cmd+W")),
            &item("close_window", "Close Window", Some("Cmd+Shift+W")),
            &item("reopen", "Reopen Closed Tab", Some("Cmd+Shift+T")),
            &sep(),
            &item("import", "Import from Another Browser…", None),
            &sep(),
            &item("print", "Print…", Some("Cmd+P")),
        ],
    );
    let edit = Submenu::with_items(
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(None),
            &PredefinedMenuItem::redo(None),
            &sep(),
            &PredefinedMenuItem::cut(None),
            &PredefinedMenuItem::copy(None),
            &PredefinedMenuItem::paste(None),
            &PredefinedMenuItem::paste_and_match_style(None),
            &PredefinedMenuItem::select_all(None),
            &sep(),
            &item("find", "Find…", Some("Cmd+F")),
            &item("find_next", "Find Next", Some("Cmd+G")),
            &item("find_prev", "Find Previous", Some("Cmd+Shift+G")),
            &sep(),
            &PredefinedMenuItem::emoji_and_symbols(None),
        ],
    );
    let view = Submenu::with_items(
        "View",
        true,
        &[
            &item("reload", "Reload Page", Some("Cmd+R")),
            &item("stop", "Stop", Some("Cmd+.")),
            &sep(),
            &item("zoom_reset", "Actual Size", Some("Cmd+0")),
            &item("zoom_in", "Zoom In", Some("Cmd+=")),
            &item("zoom_out", "Zoom Out", Some("Cmd+-")),
            &sep(),
            &item("shield:site", "Turn Ad Blocking On/Off for This Site", None),
            &item("adblock", "Turn Ad Blocking On/Off Everywhere", None),
            &item("stats", "Blocking Statistics", Some("Cmd+Shift+B")),
            &item("downloads", "Downloads", Some("Cmd+J")),
            &item("main:askai", "Ask AI About This Page", None),
            &item("passwords", "Passwords", None),
            &sep(),
            &PredefinedMenuItem::fullscreen(None),
        ],
    );
    let history = Submenu::with_items(
        "History",
        true,
        &[
            &item("back", "Back", Some("Cmd+[")),
            &item("fwd", "Forward", Some("Cmd+]")),
            &item("home", "Home", Some("Cmd+Shift+H")),
            &sep(),
            &item("history", "Show History", Some("Cmd+Y")),
            &item("bookmarks", "Show Bookmarks", Some("Cmd+Shift+O")),
            &item("bookmark", "Bookmark This Page", Some("Cmd+D")),
            &sep(),
            &item("clear", "Clear Browsing Data…", Some("Cmd+Shift+Backspace")),
        ],
    );
    let mut tab_items: Vec<MenuItem> = (1..=8).map(|n| item(&format!("tab{n}"), &format!("Tab {n}"), Some(&format!("Cmd+{n}")))).collect();
    tab_items.push(item("tab9", "Last Tab", Some("Cmd+9")));
    let window = Submenu::with_items(
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(None),
            &PredefinedMenuItem::zoom(None),
            &sep(),
            &item("next_tab", "Show Next Tab", Some("Ctrl+Tab")),
            &item("prev_tab", "Show Previous Tab", Some("Ctrl+Shift+Tab")),
            &item("next_tab2", "Next Tab", Some("Cmd+Shift+]")),
            &item("prev_tab2", "Previous Tab", Some("Cmd+Shift+[")),
            &sep(),
        ],
    );
    if let Ok(w) = window.as_ref() {
        for t in &tab_items {
            let _ = w.append(t);
        }
        let _ = w.append(&sep());
        let _ = w.append(&PredefinedMenuItem::bring_all_to_front(None));
    }
    let help = Submenu::with_items("Help", true, &[&item("help", "Ferrow Help", None)]);
    // Filled by `set_account_menu` (sign in to sync, account, profiles).
    let account = Submenu::new("Account", true);
    let (Ok(app), Ok(file), Ok(edit), Ok(view), Ok(history), Ok(window), Ok(help)) = (app, file, edit, view, history, window, help)
    else {
        eprintln!("ferrow: menu could not be built");
        return;
    };
    let Ok(menu) = Menu::with_items(&[&app, &file, &edit, &view, &history, &account, &window, &help]) else { return };
    menu.init_for_nsapp();
    window.set_as_windows_menu_for_nsapp();
    help.set_as_help_menu_for_nsapp();
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.menu = Some(menu);
        s.account = Some(account);
        s.account_lines = None;
    });
}

/// Native glass: an `NSVisualEffectView` (behind-window blur, sidebar material) at the bottom of
/// the window's content view, under every webview. Only the chrome webviews are transparent, so
/// it shows through the toolbar, tab list, sidebar strip and nowhere else. It is not a webview and
/// never moves: the layout rule (no overlapping webviews, rects from `layout::compute`) still holds.
pub fn vibrancy(window: &tao::window::Window) -> bool {
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode};
    use tao::platform::macos::WindowExtMacOS;
    let Some(mtm) = MainThreadMarker::new() else { return false };
    // SAFETY: tao's content view lives as long as the window; we only add a subview on the main thread.
    let Some(view) = (unsafe { (window.ns_view() as *const NSView).as_ref() }) else { return false };
    let fx = NSVisualEffectView::initWithFrame(mtm.alloc(), view.bounds());
    fx.setMaterial(NSVisualEffectMaterial::Sidebar);
    fx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    fx.setState(NSVisualEffectState::FollowsWindowActiveState);
    fx.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    view.addSubview_positioned_relativeTo(&fx, NSWindowOrderingMode::Below, None);
    true
}

/// Window buttons in the tab row (tabs on top): left edge and top gap, logical points. The tab row
/// is 40 pt high with tabs from 6 to 40; AppKit centres the 14 pt buttons in a (14 + top) pt
/// container; top 25 puts their centre on the tab centre (23 pt, measured on screen).
const LIGHTS_IN_ROW: (f64, f64) = (14.0, 25.0);

thread_local! {
    /// Standard window-button position (x, container height minus button height), read once
    /// before any inset so the normal title bar can be restored.
    static LIGHTS_DEFAULT: std::cell::Cell<Option<(f64, f64)>> = const { std::cell::Cell::new(None) };
}

/// Tabs on top: transparent, title-less title bar over full-size content, window buttons moved
/// into the tab row (`shell::mac_frame`, the chrome leaves room for them). Off: the normal title bar.
pub fn unified_titlebar(window: &tao::window::Window, on: bool) {
    use objc2_app_kit::{NSView, NSWindow, NSWindowButton, NSWindowStyleMask, NSWindowTitleVisibility};
    use tao::dpi::LogicalPosition;
    use tao::platform::macos::WindowExtMacOS;
    // SAFETY: tao's NSWindow lives as long as `window`; called on the main thread (event loop).
    let Some(w) = (unsafe { (window.ns_window() as *const NSWindow).as_ref() }) else { return };
    let default = LIGHTS_DEFAULT.with(|d| {
        if d.get().is_none() {
            if let Some(close) = w.standardWindowButton(NSWindowButton::CloseButton) {
                let f = NSView::frame(&close);
                // SAFETY: plain view-tree reads on the main thread; the buttons live in the title bar container.
                let h = unsafe { close.superview().and_then(|s| s.superview()) }.map(|c| NSView::frame(&c).size.height).unwrap_or(28.0);
                d.set(Some((f.origin.x, (h - f.size.height).max(0.0))));
            }
        }
        d.get()
    });
    let mut mask = w.styleMask();
    if on {
        mask |= NSWindowStyleMask::FullSizeContentView;
    } else {
        mask &= !NSWindowStyleMask::FullSizeContentView;
    }
    w.setStyleMask(mask);
    w.setTitlebarAppearsTransparent(on);
    w.setTitleVisibility(if on { NSWindowTitleVisibility::Hidden } else { NSWindowTitleVisibility::Visible });
    if on {
        window.set_traffic_light_inset(LogicalPosition::new(LIGHTS_IN_ROW.0, LIGHTS_IN_ROW.1));
    } else if let Some((x, y)) = default {
        window.set_traffic_light_inset(LogicalPosition::new(x, y));
    }
}

/// True once the menu bar exists and its "Account" menu was filled.
pub fn account_menu_ready() -> bool {
    ST.with(|s| {
        let s = s.borrow();
        s.account.is_none() || s.account_lines.is_some()
    })
}

/// Rebuilds the menu bar "Account" menu when its lines changed.
pub fn set_account_menu(lines: Vec<crate::sync_ui::Line>) {
    use muda::MenuItemKind as K;
    ST.with(|s| {
        let mut s = s.borrow_mut();
        if s.account_lines.as_ref() == Some(&lines) {
            return;
        }
        let Some(sub) = s.account.clone() else { return };
        for k in sub.items() {
            let _ = match &k {
                K::MenuItem(i) => sub.remove(i),
                K::Submenu(i) => sub.remove(i),
                K::Predefined(i) => sub.remove(i),
                K::Check(i) => sub.remove(i),
                K::Icon(i) => sub.remove(i),
            };
        }
        crate::shell::append_lines(&mut |i| {
            let _ = sub.append(i);
        }, &lines);
        s.account_lines = Some(lines);
    });
}

/// `--update-marker <path>`: tell the updating Ferrow that this one started.
pub fn startup_marker(args: &[String]) {
    if let Some(p) = args.iter().position(|a| a == "--update-marker").and_then(|i| args.get(i + 1)) {
        let _ = std::fs::write(p, "started");
    }
}

impl App {
    /// Handles a Mac event. Returns an exit code when Ferrow should quit.
    pub(crate) fn mac_event(&mut self, ev: MacEv) -> Option<i32> {
        match ev {
            MacEv::Rules(p) => install(p),
            MacEv::Reconvert => prepare_async(self.data.clone(), true),
            MacEv::RulesReady => {
                for t in &self.tabs {
                    if let Some(v) = &t.view {
                        attach_rules(v, &t.url, t.private);
                    }
                }
                self.render_settings();
                if let Some(s) = self.smoke.as_mut() {
                    if s.tab == 0 {
                        // Rules are on: the smoke test page may open now.
                        s.started = std::time::Instant::now();
                        let _ = self.proxy.send_event(Ev::SmokeExt(Err("not part of the Mac smoke test (scripts/ext_store_test.py)".into())));
                    }
                }
            }
            MacEv::Probe(p) => {
                ST.with(|s| s.borrow_mut().probe = Some(p));
                let _ = self.proxy.send_event(Ev::SmokeExtRan(false));
            }
            MacEv::Menu(id) => return self.menu(&id),
        }
        None
    }

    fn menu(&mut self, id: &str) -> Option<i32> {
        // The settings window is active: close commands mean it, page commands mean nothing.
        if self.settings_focused() {
            match id {
                "close_tab" | "close_window" => {
                    self.close_settings();
                    return None;
                }
                "reload" | "stop" | "back" | "fwd" | "home" | "print" | "bookmark" | "find" | "find_next" | "find_prev" | "zoom_in" | "zoom_out" | "zoom_reset" => return None,
                "new_tab" | "new_private" | "open_location" | "reopen" | "history" | "bookmarks" | "stats" | "downloads" | "next_tab" | "next_tab2" | "prev_tab" | "prev_tab2" | "help" => self.window.set_focus(),
                _ => {}
            }
        }
        if self.pdf_command(id) {
            return None;
        }
        match id {
            "quit" | "close_window" => {
                if !self.pdf_leave_all() {
                    return None;
                }
                self.save_session();
                self.save_settings_frame();
                stats::save();
                return Some(self.exit_code);
            }
            "new_tab" => self.key("t"),
            "new_private" => self.key("n"),
            "open_location" => self.key("l"),
            "close_tab" => self.key("w"),
            "reopen" | "print" | "history" | "bookmarks" | "bookmark" | "home" | "clear" => self.key(id),
            "reload" => self.key("r"),
            "stop" => {
                if let Some(v) = self.active_view() {
                    crate::loading::stop(v);
                }
            }
            "back" => self.key("back"),
            "fwd" => self.key("fwd"),
            "find" => self.eval_active(&FIND_JS.replace("__ACCENT__", &self.look.accent)),
            "find_next" => self.eval_active("window.__ferrowFind?__ferrowFind.step(1):0"),
            "find_prev" => self.eval_active("window.__ferrowFind?__ferrowFind.step(-1):0"),
            "zoom_in" | "zoom_out" | "zoom_reset" => self.zoom(id),
            "settings" => self.open_settings(),
            #[cfg(not(feature = "mas"))]
            "check_update" => {
                self.status = "Checking for updates…".into();
                self.open_settings_at("about");
                self.render_settings();
                let p = self.proxy.clone();
                std::thread::spawn(move || {
                    let _ = p.send_event(Ev::Update(update::newer_release(VERSION), true));
                });
            }
            "adblock" => self.toggle_adblock(),
            "stats" => self.open_page(STATS),
            "downloads" => self.toggle_downloads(),
            "passwords" => self.open_page(crate::pw_ui::PASSWORDS),
            "import" => self.open_page(crate::pw_ui::IMPORT),
            "next_tab" | "next_tab2" => self.key("tab"),
            "prev_tab" | "prev_tab2" => self.key("stab"),
            "help" => self.new_tab("https://erdevirlabs.com/ferrow/support.html"),
            // Native (fallback) popup menus (`tab:`, `panel:`, `profile:`) arrive here through muda's handler.
            t if self.on_menu(t) => {}
            t if t.starts_with("tab") => {
                if let Ok(n) = t[3..].parse::<usize>() {
                    let i = if n == 9 { self.tabs.len().saturating_sub(1) } else { n - 1 };
                    if i < self.tabs.len() {
                        self.switch_to(i);
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn zoom(&mut self, how: &str) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let id = t.id;
        let z = ST.with(|s| {
            let mut s = s.borrow_mut();
            let z = s.zoom.entry(id).or_insert(1.0);
            *z = match how {
                "zoom_in" => (*z * 1.1).min(5.0),
                "zoom_out" => (*z / 1.1).max(0.3),
                _ => 1.0,
            };
            *z
        });
        if let Some(v) = &t.view {
            let _ = v.zoom(z);
        }
    }

    /// Ad blocking switched: put the rule lists on or take them off every tab.
    pub(crate) fn mac_apply_rules(&self) {
        for t in &self.tabs {
            if let Some(v) = &t.view {
                attach_rules(v, &t.url, t.private);
            }
        }
    }

    /// Failed element loads reported by a tab (see the module doc): counts the blocked ones.
    pub(crate) fn mac_requests(&mut self, tab: u32, data: &str) {
        let Some(engine) = blocking::current() else { return };
        let Some(i) = self.index_of(tab) else { return };
        let page = self.tabs[i].url.clone();
        let private = self.tabs[i].private;
        if !blocking::active(&page, private) {
            return;
        }
        let list: Vec<(String, String)> = serde_json::from_str(data).unwrap_or_default();
        for (url, kind) in list {
            if self.tabs[i].blocked.load(Ordering::Relaxed) >= MAX_COUNT_PER_PAGE {
                break;
            }
            if engine.should_block(&url, &page, &kind) {
                self.tabs[i].blocked.fetch_add(1, Ordering::Relaxed);
                if !private {
                    stats::record(stat_kind(&kind), host(&url));
                }
            }
        }
    }

    /// Smoke test: reads the page state, then continues like the Windows extension check.
    pub(crate) fn mac_smoke_probe(&self) {
        let p = self.proxy.clone();
        let tab = self.smoke.as_ref().map(|s| s.tab).and_then(|id| self.index_of(id));
        match tab.and_then(|i| self.tabs[i].view.as_ref()) {
            Some(v) => {
                let p = Arc::new(Mutex::new(p));
                let _ = v.evaluate_script_with_callback(SMOKE_PROBE_JS, move |r| {
                    if let Ok(p) = p.lock() {
                        let _ = p.send_event(Ev::Mac(MacEv::Probe(r)));
                    }
                });
            }
            None => {
                let _ = p.send_event(Ev::Mac(MacEv::Probe(String::new())));
            }
        }
    }
}

/// Smoke report part: rule count and page probe.
pub fn smoke_report() -> String {
    ST.with(|s| {
        let s = s.borrow();
        format!(" webkit_rules={} webkit_lists={} probe={}", s.rules, s.lists.len(), s.probe.clone().unwrap_or_default())
    })
}

/// True when the smoke test page reported that its ad script did not run.
pub fn smoke_probe_blocked() -> bool {
    ST.with(|s| s.borrow().probe.as_deref().is_some_and(|p| p.contains(r#"\"ad\":0"#) || p.contains(r#""ad":0"#)))
}

fn stat_kind(kind: &str) -> usize {
    match kind {
        "script" => 1,
        "image" | "media" => 2,
        "sub_frame" => 3,
        "xmlhttprequest" | "ping" | "websocket" => 4,
        _ => 5,
    }
}

pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let h = rest.split(['/', '?', '#']).next().unwrap_or_default();
    h.rsplit_once('@').map(|(_, h)| h).unwrap_or(h).split(':').next().unwrap_or_default()
}

/// Agent screenshot: the webview's visible area as PNG.
pub fn snapshot_png(v: &WebView, done: Box<dyn FnOnce(Result<Vec<u8>, String>)>) {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    let done = RefCell::new(Some(done));
    let block = RcBlock::new(move |img: *mut NSImage, _err: *mut NSError| {
        let Some(done) = done.borrow_mut().take() else { return };
        // SAFETY: WebKit passes a valid NSImage (or null) for the duration of the call.
        let img = unsafe { img.as_ref() };
        let png = img
            .and_then(|i| i.TIFFRepresentation())
            .and_then(|tiff| NSBitmapImageRep::imageRepWithData(&tiff))
            .and_then(|rep| unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new()) });
        done(png.map(|d| d.to_vec()).ok_or_else(|| "Screenshot failed.".to_string()));
    });
    let wk = v.webview();
    unsafe { wk.takeSnapshotWithConfiguration_completionHandler(None, &block) };
}

const BUNDLE_ID: &str = "com.erdevirlabs.ferrow.desktop";

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyDefaultHandlerForURLScheme(scheme: *const NSString) -> *mut NSString;
    fn LSSetDefaultHandlerForURLScheme(scheme: *const NSString, handler: *const NSString) -> i32;
    fn LSSetDefaultRoleHandlerForContentType(content_type: *const NSString, role: u32, handler: *const NSString) -> i32;
}

/// Ferrow opens http links (LaunchServices default handler).
pub fn is_default_browser() -> bool {
    let scheme = NSString::from_str("http");
    // SAFETY: CFStringRef and NSString are toll-free bridged; the copy is returned +1.
    let h = unsafe { LSCopyDefaultHandlerForURLScheme(&*scheme) };
    if h.is_null() {
        return false;
    }
    let h = unsafe { Retained::from_raw(h) }.map(|s| s.to_string()).unwrap_or_default();
    h.eq_ignore_ascii_case(BUNDLE_ID)
}

/// `url` in Safari (Google sign-in fallback of the sandboxed build).
#[cfg(feature = "mas")]
pub fn open_in_safari(url: &str) -> bool {
    use objc2_app_kit::{NSWorkspace, NSWorkspaceOpenConfiguration};
    let ws = NSWorkspace::sharedWorkspace();
    let Some(u) = NSURL::URLWithString(&NSString::from_str(url)) else { return false };
    let Some(app) = ws.URLForApplicationWithBundleIdentifier(&NSString::from_str("com.apple.Safari")) else { return false };
    let list = objc2_foundation::NSArray::from_retained_slice(&[u]);
    ws.openURLs_withApplicationAtURL_configuration_completionHandler(&list, &app, &NSWorkspaceOpenConfiguration::configuration(), None);
    true
}

/// A second instance of this app (the sandbox allows it, but drops the arguments).
#[cfg(feature = "mas")]
pub fn open_new_instance(background: bool) -> bool {
    use objc2_app_kit::{NSWorkspace, NSWorkspaceOpenConfiguration};
    let Ok(exe) = std::env::current_exe() else { return false };
    let Some(app) = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")) else { return false };
    let url = NSURL::fileURLWithPath(&NSString::from_str(&app.to_string_lossy()));
    let c = NSWorkspaceOpenConfiguration::configuration();
    c.setCreatesNewApplicationInstance(true);
    c.setActivates(!background);
    NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(&url, &c, None);
    true
}

/// Opens a file with its app, or selects it in Finder (`reveal`).
pub fn open_file(p: &Path, reveal: bool) {
    use objc2_app_kit::NSWorkspace;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()));
    let ws = NSWorkspace::sharedWorkspace();
    if reveal {
        ws.activateFileViewerSelectingURLs(&objc2_foundation::NSArray::from_retained_slice(&[url]));
    } else {
        ws.openURL(&url);
    }
}

/// The sandbox refuses the LaunchServices call: System Settings > Desktop & Dock has the choice.
#[cfg(feature = "mas")]
pub fn make_default_browser() {
    if let Some(u) = NSURL::URLWithString(&NSString::from_str("x-apple.systempreferences:com.apple.Desktop-Settings.extension")) {
        objc2_app_kit::NSWorkspace::sharedWorkspace().openURL(&u);
    }
}

/// Asks macOS to make Ferrow the default browser (macOS shows its own confirmation).
#[cfg(not(feature = "mas"))]
pub fn make_default_browser() {
    let id = NSString::from_str(BUNDLE_ID);
    for s in ["http", "https"] {
        let scheme = NSString::from_str(s);
        unsafe { LSSetDefaultHandlerForURLScheme(&*scheme, &*id) };
    }
    // kLSRolesViewer: HTML files too.
    let html = NSString::from_str("public.html");
    unsafe { LSSetDefaultRoleHandlerForContentType(&*html, 0x0000_0002, &*id) };
}

/// One-time question on start. True = the user chose "Make default".
pub fn ask_default_browser() -> bool {
    use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn};
    let Some(mtm) = MainThreadMarker::new() else { return false };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("Make Ferrow your default browser?"));
    alert.setInformativeText(&NSString::from_str("Links from other apps then open in Ferrow, with ad blocking. You can change this any time in Settings."));
    alert.addButtonWithTitle(&NSString::from_str("Make default"));
    alert.addButtonWithTitle(&NSString::from_str("Not now"));
    alert.runModal() == NSAlertFirstButtonReturn
}

/// Cmd+Z and Shift+Cmd+Z in the PDF viewer. The Edit menu takes them before the page sees them, and WebKit's own undo
/// knows nothing of the viewer's.
fn pdf_undo_keys() {
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};
    use objc2_web_kit::WKWebView;
    let block = block2::RcBlock::new(|ev: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a live event on the main thread.
        let e = unsafe { ev.as_ref() };
        let flags = e.modifierFlags();
        let only = |f: NSEventModifierFlags| !flags.contains(f);
        let z = flags.contains(NSEventModifierFlags::Command) && only(NSEventModifierFlags::Control) && only(NSEventModifierFlags::Option) && e.charactersIgnoringModifiers().is_some_and(|c| c.to_string().eq_ignore_ascii_case("z"));
        if z && let Some(r) = MainThreadMarker::new().and_then(|m| e.window(m)).and_then(|w| w.firstResponder())
            && let Ok(v) = r.downcast::<WKWebView>()
            && unsafe { v.URL() }.and_then(|u| u.absoluteString()).is_some_and(|u| crate::pdf::is_viewer(&u.to_string()))
        {
            let js = if flags.contains(NSEventModifierFlags::Shift) { "window.ferrowPdf&&ferrowPdf.redo()" } else { "window.ferrowPdf&&ferrowPdf.undo()" };
            unsafe { v.evaluateJavaScript_completionHandler(&NSString::from_str(js), None) };
            return std::ptr::null_mut();
        }
        ev.as_ptr()
    });
    // SAFETY: the block returns the event or null.
    if let Some(m) = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block) } {
        std::mem::forget(m); // as long as Ferrow runs
    }
}

/// Cmd and a letter as if typed in the main window (`ui_test.rs`).
pub fn press(window: &tao::window::Window, key: &str) {
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSWindow};
    use tao::platform::macos::WindowExtMacOS;
    const CODES: [(char, u16); 8] = [('a', 0), ('s', 1), ('f', 3), ('g', 5), ('z', 6), ('c', 8), ('v', 9), ('p', 35)];
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(c) = key.chars().next() else { return };
    let Some(code) = CODES.iter().find(|k| k.0 == c.to_ascii_lowercase()).map(|k| k.1) else { return };
    let flags = NSEventModifierFlags::Command | if c.is_uppercase() { NSEventModifierFlags::Shift } else { NSEventModifierFlags::empty() };
    // SAFETY: the live main window; documented NSEvent factory.
    let (app, number) = unsafe { (NSApplication::sharedApplication(mtm), (*window.ns_window().cast::<NSWindow>()).windowNumber()) };
    let text = NSString::from_str(key);
    for t in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let ev: Option<objc2::rc::Retained<NSEvent>> = unsafe {
            objc2::msg_send![objc2::class!(NSEvent), keyEventWithType: t, location: objc2_foundation::NSPoint::new(0.0, 0.0), modifierFlags: flags, timestamp: 0.0f64, windowNumber: number,
                context: std::ptr::null::<objc2::runtime::AnyObject>(), characters: &*text, charactersIgnoringModifiers: &*text, isARepeat: false, keyCode: code]
        };
        if let Some(ev) = ev {
            app.sendEvent(&ev);
        }
    }
}

/// A question with Yes and No; No is preset (Return).
pub fn confirm(_: &tao::window::Window, title: &str, text: &str) -> bool {
    use objc2_app_kit::{NSAlert, NSAlertSecondButtonReturn};
    // No dialogs in tests.
    if crate::secure::testing() {
        return std::env::var_os("FERROW_CONFIRM").is_some();
    }
    let Some(mtm) = MainThreadMarker::new() else { return false };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    alert.addButtonWithTitle(&NSString::from_str("No"));
    alert.addButtonWithTitle(&NSString::from_str("Yes"));
    alert.runModal() == NSAlertSecondButtonReturn
}

/// CoreGraphics colour, only passed from one AppKit call to the next.
#[repr(C)]
pub struct CGColor {
    _p: [u8; 0],
}

// SAFETY: `CGColorRef` is an opaque pointer with this encoding.
unsafe impl objc2::RefEncode for CGColor {
    const ENCODING_REF: objc2::Encoding = objc2::Encoding::Pointer(&objc2::Encoding::Struct("CGColor", &[]));
}

/// Paints the part of a resized page that WebKit has not drawn yet in the page's own background
/// colour: a plain layer below WebKit's content, as large as the view (WebKit resets the colour of
/// the view's own layer). Without it a page that grows (the side panel closes) shows WebKit's grey
/// or white for a few frames.
pub fn page_backdrop(v: &WebView) {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send, sel};
    use objc2_foundation::NSRect;
    let wk = v.webview();
    let name = NSString::from_str("ferrow-backdrop");
    // SAFETY: main thread (all window code); plain AppKit and Core Animation calls with the
    // documented signatures on live objects, every pointer is nil-checked before use.
    unsafe {
        let has: bool = msg_send![&*wk, respondsToSelector: sel!(underPageBackgroundColor)]; // macOS 12
        if !has {
            return;
        }
        let color: *mut AnyObject = msg_send![&*wk, underPageBackgroundColor];
        let root: *mut AnyObject = msg_send![&*wk, layer];
        if color.is_null() || root.is_null() {
            return;
        }
        let cg: *mut CGColor = msg_send![color, CGColor];
        let bounds: NSRect = msg_send![root, bounds];
        let _: () = msg_send![class!(CATransaction), begin];
        let _: () = msg_send![class!(CATransaction), setDisableActions: true];
        let subs: *mut AnyObject = msg_send![root, sublayers];
        let first: *mut AnyObject = if subs.is_null() { subs } else { msg_send![subs, firstObject] };
        let first_name: *mut NSString = if first.is_null() { std::ptr::null_mut() } else { msg_send![first, name] };
        let back = if first_name.as_ref().is_some_and(|n| *n == *name) {
            first
        } else {
            let l: *mut AnyObject = msg_send![class!(CALayer), layer];
            let _: () = msg_send![l, setName: &*name];
            let _: () = msg_send![root, insertSublayer: l, atIndex: 0u32];
            l
        };
        let _: () = msg_send![back, setFrame: bounds];
        let _: () = msg_send![back, setBackgroundColor: cg];
        let _: () = msg_send![class!(CATransaction), commit];
    }
}
