//! Passkeys of a phone (`hybrid.rs`), the Mac's part: the Bluetooth scan, the window with the code and the
//! way from a page's request to its answer.
//!
//! The scan runs in a second process of this program (`ferrow --ble-scan`) that is its own "responsible
//! process": macOS ends a program at once when it, or the script that started it, uses Bluetooth without the
//! usage text in its Info.plist. The helper only prints adverts; keys and pages stay in Ferrow.

use std::cell::RefCell;
use std::ffi::CString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAccessibility, NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSImage, NSImageView, NSModalResponse, NSTextField, NSView, NSWindow};
use objc2_core_bluetooth::{
    CBAdvertisementDataServiceDataKey, CBCentralManager, CBCentralManagerDelegate, CBCentralManagerScanOptionAllowDuplicatesKey, CBManagerState, CBPeripheral, CBUUID,
};
use objc2_foundation::{NSBundle, NSData, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString};
use tao::event_loop::EventLoopProxy;

use crate::hybrid::{self, Code, End, Request, Signed, LIMIT};
use crate::pw_ui::PwEv;
use crate::{App, Ev};

/// A page's request that a phone can answer.
pub struct Need {
    pub tab: u32,
    pub origin: String,
    pub id: u32,
    /// The request as the page sent it, for "Use this Mac".
    pub data: String,
    pub host: String,
    pub rp: String,
    pub client: Vec<u8>,
    pub allow: Vec<Vec<u8>>,
}

pub enum PhoneEv {
    /// Show the code; `true` = this Mac has a passkey too, ask first.
    Need(Box<Need>, bool),
    /// Button of the window with this number.
    Pressed(u32, NSModalResponse),
    Say(u32, &'static str, bool),
    Done(u32, Result<Signed, End>),
    /// An error was shown long enough.
    Old(u32),
}

// ---- the helper process

struct Ivars;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = AnyThread]
    #[name = "FerrowBluetoothScan"]
    #[ivars = Ivars]
    struct Scan;

    unsafe impl NSObjectProtocol for Scan {}

    unsafe impl CBCentralManagerDelegate for Scan {
        #[unsafe(method(centralManagerDidUpdateState:))]
        fn state(&self, m: &CBCentralManager) {
            // SAFETY: calls on the live manager, on its own queue. The option's value is a number, as documented.
            unsafe {
                say(match m.state() {
                    CBManagerState::PoweredOn => {
                        let yes = NSNumber::new_bool(true);
                        let options = NSDictionary::<NSString, AnyObject>::from_slices(&[CBCentralManagerScanOptionAllowDuplicatesKey], &[yes.as_ref()]);
                        // All services: some phones send only the data, not the service's number.
                        m.scanForPeripheralsWithServices_options(None, Some(&options));
                        "on"
                    }
                    CBManagerState::PoweredOff => "off",
                    CBManagerState::Unauthorized => "refused",
                    CBManagerState::Unsupported => "none",
                    _ => return,
                });
            }
        }

        #[unsafe(method(centralManager:didDiscoverPeripheral:advertisementData:RSSI:))]
        fn found(&self, _m: &CBCentralManager, _p: &CBPeripheral, ad: &NSDictionary<NSString, AnyObject>, _rssi: &NSNumber) {
            // SAFETY: a constant of the framework.
            let Some(all) = ad.objectForKey(unsafe { CBAdvertisementDataServiceDataKey }) else { return };
            let Ok(all) = all.downcast::<NSDictionary>() else { return };
            // FIDO's service number, and the one phones used before.
            for name in ["FFF9", "FDE2"] {
                // SAFETY: a valid short number; the dictionary is only asked.
                let data = unsafe { all.objectForKey(&CBUUID::UUIDWithString(&NSString::from_str(name))) };
                if let Some(Ok(d)) = data.map(|d| d.downcast::<NSData>()) {
                    say(&d.to_vec().iter().map(|b| format!("{b:02x}")).collect::<String>());
                }
            }
        }
    }
);

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|_| out.flush());
}

/// `ferrow --ble-scan`: prints what it hears until its input is closed.
pub fn helper() -> i32 {
    if !usage_text() {
        say("none");
        return 1;
    }
    let queue = dispatch2::DispatchQueue::new("com.erdevirlabs.ferrow.ble", None);
    // SAFETY: plain `init`; the manager keeps a weak reference to the delegate, which lives as long as this function.
    let _manager = unsafe {
        let delegate: Retained<Scan> = msg_send![super(Scan::alloc().set_ivars(Ivars)), init];
        let m = CBCentralManager::initWithDelegate_queue(CBCentralManager::alloc(), Some(ProtocolObject::from_ref(&*delegate)), Some(&queue));
        (m, delegate)
    };
    let _ = std::io::stdin().read(&mut [0]);
    0
}

/// macOS ends the process that uses Bluetooth without this (a binary outside its app).
fn usage_text() -> bool {
    NSBundle::mainBundle().objectForInfoDictionaryKey(&NSString::from_str("NSBluetoothAlwaysUsageDescription")).is_some()
}

struct Helper {
    pid: libc::pid_t,
    /// Closed = the helper ends, also when Ferrow is killed.
    _input: std::io::PipeWriter,
}

impl Drop for Helper {
    fn drop(&mut self) {
        // SAFETY: our own child, not waited for anywhere else, so the number is still its own.
        unsafe {
            libc::kill(self.pid, libc::SIGKILL);
            libc::waitpid(self.pid, std::ptr::null_mut(), 0);
        }
    }
}

/// Starts the helper; `std::process` cannot make it its own responsible process.
fn start_helper() -> Option<(Helper, std::io::PipeReader)> {
    let exe = CString::new(std::env::current_exe().ok()?.into_os_string().into_encoded_bytes()).ok()?;
    let (child_in, input) = std::io::pipe().ok()?;
    let (output, child_out) = std::io::pipe().ok()?;
    let args = [exe.as_ptr(), c"--ble-scan".as_ptr(), std::ptr::null()];
    let mut pid = 0;
    // SAFETY: documented calls on local objects that are initialised first and destroyed after; every pointer
    // outlives the spawn. The disclaim call is looked up by name (Chrome and Qt use it too), signature as in both.
    let failed = unsafe {
        let mut attr: libc::posix_spawnattr_t = std::mem::zeroed();
        let mut files: libc::posix_spawn_file_actions_t = std::mem::zeroed();
        libc::posix_spawnattr_init(&mut attr);
        libc::posix_spawn_file_actions_init(&mut files);
        libc::posix_spawnattr_setflags(&mut attr, libc::POSIX_SPAWN_CLOEXEC_DEFAULT as _);
        libc::posix_spawn_file_actions_adddup2(&mut files, child_in.as_raw_fd(), 0);
        libc::posix_spawn_file_actions_adddup2(&mut files, child_out.as_raw_fd(), 1);
        libc::posix_spawn_file_actions_addopen(&mut files, 2, c"/dev/null".as_ptr(), libc::O_WRONLY, 0);
        let disclaim = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_spawnattrs_setdisclaim".as_ptr());
        if !disclaim.is_null() {
            let disclaim: extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int = std::mem::transmute(disclaim);
            disclaim(&mut attr, 1);
        }
        let r = libc::posix_spawn(&mut pid, exe.as_ptr(), &files, &attr, args.as_ptr() as *const *mut libc::c_char, *libc::_NSGetEnviron());
        libc::posix_spawn_file_actions_destroy(&mut files);
        libc::posix_spawnattr_destroy(&mut attr);
        r != 0
    };
    (!failed).then_some((Helper { pid, _input: input }, output))
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    (s.is_ascii() && s.len().is_multiple_of(2)).then_some(())?;
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

// ---- one request, on its own thread

const SCAN_IT: &str = "Scan this code with the camera of your phone. Bluetooth must be on, on both.";

/// `FERROW_PHONE` (tests, only with `FERROW_DATA`): a folder for the code's text and the advert, instead of a
/// screen and Bluetooth. The relay's address is in the file `relay`.
fn test_dir() -> Option<PathBuf> {
    std::env::var_os("FERROW_DATA")?;
    std::env::var_os("FERROW_PHONE").map(PathBuf::from)
}

/// Waits for the advert of the phone that saw `code`.
fn hear(code: &Code, stop: &AtomicBool, until: Instant, say: &dyn Fn(&'static str, bool)) -> Result<Vec<u8>, End> {
    let (tx, rx) = mpsc::channel::<String>();
    let test = test_dir();
    let _helper = match &test {
        Some(_) => None,
        None => {
            let (helper, output) = start_helper().ok_or(End::BluetoothFailed)?;
            std::thread::spawn(move || BufReader::new(output).lines().map_while(Result::ok).try_for_each(|l| tx.send(l)));
            Some(helper)
        }
    };
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(End::Stopped);
        }
        if Instant::now() > until {
            return Err(End::TimedOut);
        }
        let line = match &test {
            Some(d) => {
                std::thread::sleep(Duration::from_millis(100));
                std::fs::read_to_string(d.join("advert")).unwrap_or_default()
            }
            None => match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(l) => l,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err(End::BluetoothFailed),
            },
        };
        match line.trim() {
            "on" => say(SCAN_IT, true),
            // The user can turn it on now; the helper tells.
            "off" => say(End::BluetoothOff.text(), true),
            "refused" => return Err(End::BluetoothRefused),
            "none" => return Err(End::BluetoothFailed),
            l => {
                if let Some(ad) = unhex(l).filter(|a| code.hears(a)) {
                    return Ok(ad);
                }
            }
        }
    }
}

fn work(code: &Code, r: &Request, stop: Arc<AtomicBool>, say: &dyn Fn(&'static str, bool)) -> Result<Signed, End> {
    let until = Instant::now() + LIMIT;
    let ad = hear(code, &stop, until, say)?;
    say("Connecting to your phone\u{2026}", false);
    let relay = test_dir().and_then(|d| std::fs::read_to_string(d.join("relay")).ok());
    hybrid::finish(code, &ad, r, relay.as_deref(), stop, until, &|| say("Connected. Confirm on your phone.", false))
}

// ---- the window

/// The request on the screen: there is one at a time.
struct Open {
    /// Number of the window; late events of an older one are ignored.
    no: u32,
    need: Box<Need>,
    alert: Retained<NSAlert>,
    parent: Retained<NSWindow>,
    /// Label and code; None while Ferrow asks which device to use.
    code: Option<(Retained<NSTextField>, Retained<NSImageView>)>,
    stop: Arc<AtomicBool>,
    /// An error is shown.
    failed: bool,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

/// A BMP picture: black on white with the empty edge scanners need.
fn picture(text: &str) -> Option<Vec<u8>> {
    let q = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::L).ok()?;
    let (n, dots) = (q.width(), q.to_colors());
    let side = n + 8;
    let px = 520 / side + 1;
    let size = side * px;
    let row = (size * 3).div_ceil(4) * 4;
    let mut out = b"BM".to_vec();
    for v in [54 + row * size, 0, 54, 40, size, size, 1 | 24 << 16, 0, row * size, 0, 0, 0, 0] {
        out.extend((v as u32).to_le_bytes());
    }
    // Rows go from the bottom up.
    for y in (0..size).rev() {
        let start = out.len();
        for x in 0..size {
            let at = |v: usize| (v / px).checked_sub(4).filter(|v| *v < n);
            let dark = at(y).zip(at(x)).is_some_and(|(y, x)| dots[y * n + x] == qrcode::Color::Dark);
            out.extend([if dark { 0 } else { 255 }; 3]);
        }
        out.resize(start + row, 0);
    }
    Some(out)
}

/// Can a page get the code? Called before the store is asked.
pub fn ready() -> bool {
    (test_dir().is_some() || usage_text()) && OPEN.with(|o| o.borrow().is_none())
}

/// Shows `alert` on `parent`; the pressed button comes back as an event.
fn sheet(alert: &NSAlert, parent: &NSWindow, no: u32, proxy: &EventLoopProxy<Ev>) {
    let p = proxy.clone();
    let done = RcBlock::new(move |r: NSModalResponse| {
        let _ = p.send_event(Ev::Pw(PwEv::Phone(PhoneEv::Pressed(no, r))));
    });
    alert.beginSheetModalForWindow_completionHandler(parent, Some(&done));
}

fn next() -> u32 {
    static NO: AtomicU32 = AtomicU32::new(1);
    NO.fetch_add(1, Ordering::Relaxed)
}

/// Takes the window down and ends the work behind it.
fn close() -> Option<Box<Need>> {
    let o = OPEN.with(|o| o.borrow_mut().take())?;
    o.stop.store(true, Ordering::Relaxed);
    // Gone already when its own button was pressed.
    let sheet = o.alert.window();
    if sheet.sheetParent().is_some() {
        o.parent.endSheet(&sheet);
    }
    Some(o.need)
}

impl App {
    pub fn on_phone(&mut self, ev: PhoneEv) {
        let now = |no: u32| OPEN.with(|o| o.borrow().as_ref().is_some_and(|o| o.no == no));
        match ev {
            PhoneEv::Need(need, choose) => {
                if choose {
                    self.phone_choose(need)
                } else {
                    self.phone_code(need)
                }
            }
            PhoneEv::Pressed(no, button) if now(no) => {
                let Some((code, failed)) = OPEN.with(|o| o.borrow().as_ref().map(|o| (o.code.is_some(), o.failed))) else { return };
                let Some(need) = close() else { return };
                match button {
                    b if !code && b == NSAlertFirstButtonReturn => self.pk_run(need.tab, need.origin, need.id, "get".into(), need.data, false),
                    b if !code && b == NSAlertSecondButtonReturn => self.phone_code(need),
                    _ => self.phone_no(&need, !failed),
                }
            }
            PhoneEv::Say(no, text, code) if now(no) => OPEN.with(|o| {
                if let Some((label, image)) = o.borrow().as_ref().and_then(|o| o.code.as_ref()) {
                    label.setStringValue(&ns(text));
                    image.setAlphaValue(if code { 1.0 } else { 0.12 });
                }
            }),
            PhoneEv::Done(no, Ok(s)) if now(no) => {
                let Some(n) = close() else { return };
                let out = crate::passkey::signed(&n.client, &s);
                self.on_pk_done(n.tab, &n.origin, n.id, &out, false);
            }
            PhoneEv::Done(no, Err(e)) if now(no) => OPEN.with(|o| {
                let mut o = o.borrow_mut();
                let Some(o) = o.as_mut() else { return };
                o.failed = true;
                if let Some((label, image)) = &o.code {
                    label.setStringValue(&ns(e.text()));
                    image.setAlphaValue(0.12);
                }
                if let Some(b) = o.alert.buttons().firstObject() {
                    b.setTitle(&ns("Close"));
                }
            }),
            PhoneEv::Old(no) if now(no) => {
                if let Some(n) = close() {
                    self.phone_no(&n, false);
                }
            }
            _ => {}
        }
    }

    fn phone_no(&mut self, n: &Need, said_no: bool) {
        self.on_pk_done(n.tab, &n.origin, n.id, &crate::passkey::refused(), said_no);
    }

    /// The page left, or gave this request up (`id`): nobody waits for the answer any more.
    pub fn phone_gone(&mut self, tab: u32, id: Option<u32>) {
        if OPEN.with(|o| o.borrow().as_ref().is_some_and(|o| o.need.tab == tab && id.is_none_or(|i| i == o.need.id))) {
            close();
            self.pk_busy(tab, false);
        }
    }

    /// Requests of popup windows that are closed now.
    pub fn phone_sweep(&mut self) {
        let tab = OPEN.with(|o| o.borrow().as_ref().map(|o| o.need.tab));
        if let Some(tab) = tab.filter(|t| self.pk_window(*t).is_none()) {
            self.phone_gone(tab, None);
        }
    }

    /// A new sheet for `n`, unless its page is gone or another one is open.
    fn phone_alert(&mut self, n: &Need) -> Option<(MainThreadMarker, Retained<NSAlert>, Retained<NSWindow>)> {
        let free = OPEN.with(|o| o.borrow().is_none()) && self.pk_origin(n.tab).as_deref() == Some(n.origin.as_str());
        let mtm = MainThreadMarker::new()?;
        let window = self.pk_window(n.tab).filter(|_| free)?;
        Some((mtm, NSAlert::new(mtm), window))
    }

    fn phone_choose(&mut self, need: Box<Need>) {
        let Some((_, alert, parent)) = self.phone_alert(&need) else { return self.phone_no(&need, false) };
        alert.setMessageText(&ns(&format!("Sign in to {}", need.host)));
        alert.setInformativeText(&ns("There is a passkey on this Mac. The site also accepts one that is not on this Mac, for example on your phone."));
        for b in ["Use this Mac", "Use a phone", "Cancel"] {
            alert.addButtonWithTitle(&ns(b));
        }
        let no = next();
        sheet(&alert, &parent, no, &self.proxy);
        OPEN.with(|o| *o.borrow_mut() = Some(Open { no, need, alert, parent, code: None, stop: Arc::default(), failed: false }));
    }

    fn phone_code(&mut self, need: Box<Need>) {
        let Some((mtm, alert, parent)) = self.phone_alert(&need) else { return self.phone_no(&need, false) };
        let code = Code::new();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let text = code.as_ref().map(|c| c.text(now)).unwrap_or_default();
        let image = picture(&text).and_then(|b| NSImage::initWithData(NSImage::alloc(), &NSData::from_vec(b)));
        let (Some(code), Some(image)) = (code, image) else { return self.phone_no(&need, false) };
        if let Some(d) = test_dir() {
            let _ = std::fs::write(d.join("code"), &text);
        }
        alert.setMessageText(&ns("Use a passkey from your phone"));
        alert.setInformativeText(&ns(&format!("Sign in to {}", need.host)));
        alert.addButtonWithTitle(&ns("Cancel"));
        let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let holder = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, 280.0, 320.0));
        let view = NSImageView::initWithFrame(NSImageView::alloc(mtm), rect(10.0, 60.0, 260.0, 260.0));
        image.setSize(NSSize::new(260.0, 260.0));
        view.setImage(Some(&image));
        view.setAccessibilityLabel(Some(&ns("QR code for your phone")));
        let label = NSTextField::wrappingLabelWithString(&ns(SCAN_IT), mtm);
        label.setFrame(rect(0.0, 0.0, 280.0, 52.0));
        holder.addSubview(&view);
        holder.addSubview(&label);
        alert.setAccessoryView(Some(&holder));
        let (no, stop) = (next(), Arc::<AtomicBool>::default());
        sheet(&alert, &parent, no, &self.proxy);
        let r = Request { rp: need.rp.clone(), client_hash: crate::passkey::hash(&need.client), allow: need.allow.clone() };
        OPEN.with(|o| *o.borrow_mut() = Some(Open { no, need, alert, parent, code: Some((label, view)), stop: stop.clone(), failed: false }));
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            let send = |e| drop(p.send_event(Ev::Pw(PwEv::Phone(e))));
            let out = work(&code, &r, stop.clone(), &|t, c| send(PhoneEv::Say(no, t, c)));
            let failed = out.is_err();
            send(PhoneEv::Done(no, out));
            if failed && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(60));
                send(PhoneEv::Old(no));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn picture_is_a_square_bmp() {
        let b = super::picture("FIDO:/0123456789").unwrap();
        let n = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!((&b[..2], n(2), n(18)), (&b"BM"[..], b.len(), n(22)));
        assert!(n(18) >= 520 && b[54..60] == [255; 6], "white edge");
    }

    #[test]
    fn lines_of_the_helper() {
        assert_eq!(super::unhex("0aff\n"), Some(vec![10, 255]));
        assert_eq!((super::unhex("0"), super::unhex("on"), super::unhex("é")), (None, None, None));
    }
}
