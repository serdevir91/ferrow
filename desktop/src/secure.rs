//! What passwords need from the operating system: a place for the store's key (macOS Keychain,
//! a DPAPI file on Windows), the system's user check before a password is shown, copied or
//! exported, the key other Chromium browsers keep their passwords under, file dialogs and a
//! clipboard copy that clipboard managers skip.
//!
//! Test runs (`FERROW_DATA` set) touch none of it: the key is a file in the data folder, the user
//! check answers `FERROW_AUTH` (refused unless `allow`), the file dialogs return `FERROW_PICK` /
//! `FERROW_SAVE`, and other browsers are only looked for under `FERROW_IMPORT_ROOT` (`import.rs`).
//! A real store opened that way has no key in its folder, so these variables open nothing.

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::vault::{Key, KeyError, KeyStore};

/// A test run with its own data folder.
pub fn testing() -> bool {
    std::env::var_os("FERROW_DATA").is_some()
}

/// Key store for the profile in `data`.
pub fn keys(data: &Path) -> Box<dyn KeyStore> {
    if testing() || cfg!(test) {
        return Box::new(FileKeys(data.to_path_buf()));
    }
    #[cfg(target_os = "macos")]
    return Box::new(mac::KeychainKeys::default());
    #[cfg(windows)]
    return Box::new(win::DpapiKeys(data.to_path_buf()));
}

/// Key as a plain file, for test runs only.
struct FileKeys(PathBuf);

impl FileKeys {
    fn path(&self, id: &str) -> PathBuf {
        self.0.join(format!("test-key-{id}"))
    }
}

impl KeyStore for FileKeys {
    fn load(&self, id: &str) -> Result<Key, KeyError> {
        key_of(&std::fs::read(self.path(id)).map_err(|_| KeyError::Missing)?)
    }
    fn create(&self, id: &str, key: &Key) -> Result<(), KeyError> {
        std::fs::write(self.path(id), key.as_slice()).map_err(|e| KeyError::Other(e.to_string()))
    }
}

fn key_of(b: &[u8]) -> Result<Key, KeyError> {
    <[u8; 32]>::try_from(b).map(Zeroizing::new).map_err(|_| KeyError::Other("the key is damaged".into()))
}

/// Answer of the system's user check.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Check {
    Ok,
    /// Cancelled or wrong.
    No,
}

/// Asks the system who is at the computer: Touch ID or the Mac password, Windows Hello or the
/// Windows password. An account without a password has nothing to check and passes. Blocks.
/// `why` finishes "Ferrow is trying to …". `owner` is the window handle (Windows).
pub fn check_user(why: &str, owner: isize) -> Check {
    if testing() {
        let allow = std::env::var("FERROW_AUTH").is_ok_and(|v| v == "allow");
        println!("ferrow-test: user check ({why}) {}", if allow { "allowed" } else { "refused" });
        return if allow { Check::Ok } else { Check::No };
    }
    let _ = owner;
    #[cfg(target_os = "macos")]
    return mac::check_user(why);
    #[cfg(windows)]
    return win::check_user(why, owner);
}

/// Files picked in the system dialog (UI thread only). Several files unless `save` names a new one.
pub fn pick_files(window: &tao::window::Window) -> Vec<PathBuf> {
    if testing() {
        return std::env::var_os("FERROW_PICK").map(|v| std::env::split_paths(&v).collect()).unwrap_or_default();
    }
    #[cfg(target_os = "macos")]
    let r = mac::pick_files(window);
    #[cfg(windows)]
    let r = win::file_dialog(window, None);
    r
}

/// A `.torrent` file picked in the system dialog (UI thread only).
#[cfg(feature = "torrent")]
pub fn pick_torrent(window: &tao::window::Window) -> Option<PathBuf> {
    if testing() {
        return std::env::var_os("FERROW_PICK").map(PathBuf::from);
    }
    #[cfg(target_os = "macos")]
    let r = mac::pick_one(window, false);
    #[cfg(windows)]
    let r = win::pick_one(window, false);
    r
}

/// A folder picked in the system dialog (UI thread only).
#[cfg(feature = "torrent")]
pub fn pick_folder(window: &tao::window::Window) -> Option<PathBuf> {
    if testing() {
        return std::env::var_os("FERROW_PICK_DIR").map(PathBuf::from);
    }
    #[cfg(target_os = "macos")]
    let r = mac::pick_one(window, true);
    #[cfg(windows)]
    let r = win::pick_one(window, true);
    r
}

/// Where to save a new file (UI thread only); the dialog asks before replacing one.
pub fn pick_save(window: &tao::window::Window, name: &str) -> Option<PathBuf> {
    if testing() {
        return std::env::var_os("FERROW_SAVE").map(PathBuf::from);
    }
    #[cfg(target_os = "macos")]
    let r = mac::pick_save(window, name);
    #[cfg(windows)]
    let r = win::file_dialog(window, Some(name)).pop();
    r
}

/// Puts a password on the clipboard, marked as secret for clipboard managers and history. Returns
/// a number that [`clear_clipboard`] uses to see whether something else was copied since.
pub fn copy_secret(window: &tao::window::Window, s: &str) -> Option<i64> {
    let _ = window;
    #[cfg(target_os = "macos")]
    return mac::copy_secret(s);
    #[cfg(windows)]
    return win::copy_secret(window, s);
}

/// Empties the clipboard if it still holds what [`copy_secret`] put there.
pub fn clear_clipboard(window: &tao::window::Window, mark: i64) {
    let _ = window;
    #[cfg(target_os = "macos")]
    mac::clear_clipboard(mark);
    #[cfg(windows)]
    win::clear_clipboard(window, mark);
}

/// The password a Chromium browser keeps in the Keychain ("Chrome Safe Storage"). macOS shows its
/// own dialog, so this is called only after the user pressed Import. Blocks until it is answered.
#[cfg(all(target_os = "macos", not(feature = "mas")))]
pub fn safe_storage(service: &str, account: &str) -> Result<crate::vault::Secret, KeyError> {
    mac::find_password(service, account, &[]).and_then(|b| String::from_utf8(b.to_vec()).map(Zeroizing::new).map_err(|_| KeyError::Other("unexpected key format".into())))
}

/// Opens data protected for this Windows user (the key in a Chromium browser's `Local State`).
#[cfg(windows)]
pub fn unprotect(blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    win::unprotect(blob)
}

/// Protects data for this Windows user.
#[cfg(windows)]
pub fn protect(data: &[u8]) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    win::protect(data)
}

/// Waits for a user check on Windows need COM on the calling thread.
pub fn init_thread() {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
}

// ---------------------------------------------------------------- macOS

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send, MainThreadMarker};
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel, NSPasteboard, NSPasteboardTypeString, NSSavePanel};
    use objc2_foundation::{NSData, NSError, NSMutableDictionary, NSString};
    use std::ffi::c_void;

    // The dictionary keys and values are CFStrings, toll-free bridged to NSString.
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: &'static NSString;
        static kSecClassGenericPassword: &'static NSString;
        static kSecAttrService: &'static NSString;
        static kSecAttrAccount: &'static NSString;
        static kSecAttrLabel: &'static NSString;
        static kSecValueData: &'static NSString;
        static kSecReturnData: &'static NSString;
        fn SecItemAdd(attrs: *const c_void, result: *mut *mut c_void) -> i32;
        fn SecItemCopyMatching(query: *const c_void, result: *mut *mut c_void) -> i32;
    }

    #[link(name = "LocalAuthentication", kind = "framework")]
    unsafe extern "C" {}

    const NOT_FOUND: i32 = -25300;
    const CANCELED: i32 = -128;
    const AUTH_FAILED: i32 = -25293;
    const NO_INTERACTION: i32 = -25308;

    type Extra<'a> = &'a [(&'static NSString, &'a AnyObject)];

    fn failed(code: i32) -> KeyError {
        match code {
            NOT_FOUND => KeyError::Missing,
            CANCELED | AUTH_FAILED | NO_INTERACTION => KeyError::Denied,
            c => KeyError::Other(format!("Keychain error {c}")),
        }
    }

    fn query(service: &str, account: &str, extra: Extra) -> Retained<NSMutableDictionary<NSString, AnyObject>> {
        let d = NSMutableDictionary::<NSString, AnyObject>::new();
        let set = |k: &NSString, v: &AnyObject| unsafe {
            let _: () = msg_send![&*d, setObject: v, forKey: k];
        };
        // SAFETY: constants of Security.framework.
        unsafe {
            set(kSecClass, kSecClassGenericPassword);
            set(kSecAttrService, &NSString::from_str(service));
            set(kSecAttrAccount, &NSString::from_str(account));
        }
        for (k, v) in extra {
            set(k, v);
        }
        d
    }

    /// Reads a generic password. macOS asks the user when another app made the item.
    pub fn find_password(service: &str, account: &str, extra: Extra) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        let q = query(service, account, extra);
        let yes: Retained<AnyObject> = unsafe { msg_send![class!(NSNumber), numberWithBool: Bool::YES] };
        unsafe {
            let _: () = msg_send![&*q, setObject: &*yes, forKey: kSecReturnData];
            let mut out: *mut c_void = std::ptr::null_mut();
            let r = SecItemCopyMatching(Retained::as_ptr(&q).cast(), &mut out);
            if r != 0 {
                return Err(failed(r));
            }
            let data: Retained<NSData> = Retained::from_raw(out.cast()).ok_or(KeyError::Missing)?;
            Ok(Zeroizing::new(data.to_vec()))
        }
    }

    pub fn add_password(service: &str, account: &str, value: &[u8], extra: Extra) -> Result<(), KeyError> {
        let q = query(service, account, extra);
        unsafe {
            let _: () = msg_send![&*q, setObject: &*NSData::with_bytes(value), forKey: kSecValueData];
            let _: () = msg_send![&*q, setObject: &*NSString::from_str(service), forKey: kSecAttrLabel];
            match SecItemAdd(Retained::as_ptr(&q).cast(), std::ptr::null_mut()) {
                0 => Ok(()),
                c => Err(failed(c)),
            }
        }
    }

    /// One Keychain item per profile, readable by Ferrow only. Ferrow is signed ad hoc, so macOS
    /// sees every update as another app and asks once ("Always Allow" ends it until the next one).
    #[derive(Default)]
    pub struct KeychainKeys;

    const SERVICE: &str = "Ferrow Passwords";

    impl KeyStore for KeychainKeys {
        fn load(&self, id: &str) -> Result<Key, KeyError> {
            key_of(&find_password(SERVICE, id, &[])?)
        }
        fn create(&self, id: &str, key: &Key) -> Result<(), KeyError> {
            add_password(SERVICE, id, key.as_slice(), &[])
        }
    }

    /// LAPolicyDeviceOwnerAuthentication: Touch ID, Apple Watch or the account password.
    pub fn check_user(why: &str) -> Check {
        const POLICY: isize = 2;
        const PASSCODE_NOT_SET: isize = -5;
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), isize>>();
        unsafe {
            let ctx: Retained<AnyObject> = msg_send![class!(LAContext), new];
            let reply = RcBlock::new(move |ok: Bool, err: *mut NSError| {
                let _ = tx.send(if ok.as_bool() { Ok(()) } else { Err(err.as_ref().map(|e| e.code()).unwrap_or(0)) });
            });
            let why = NSString::from_str(why);
            let _: () = msg_send![&*ctx, evaluatePolicy: POLICY, localizedReason: &*why, reply: &*reply];
            match rx.recv() {
                Ok(Ok(())) | Ok(Err(PASSCODE_NOT_SET)) => Check::Ok,
                _ => Check::No,
            }
        }
    }

    pub fn pick_files(_window: &tao::window::Window) -> Vec<PathBuf> {
        let Some(mtm) = MainThreadMarker::new() else { return Vec::new() };
        let p = NSOpenPanel::openPanel(mtm);
        p.setAllowsMultipleSelection(true);
        p.setCanChooseDirectories(false);
        p.setMessage(Some(&NSString::from_str("Pick bookmark, password or history files, or a Ferrow backup.")));
        p.setPrompt(Some(&NSString::from_str("Import")));
        if p.runModal() != NSModalResponseOK {
            return Vec::new();
        }
        p.URLs().iter().filter_map(|u| u.path()).map(|s| PathBuf::from(s.to_string())).collect()
    }

    /// One folder, or one `.torrent` file.
    #[cfg(feature = "torrent")]
    pub fn pick_one(_window: &tao::window::Window, folder: bool) -> Option<PathBuf> {
        let p = NSOpenPanel::openPanel(MainThreadMarker::new()?);
        p.setCanChooseDirectories(folder);
        p.setCanChooseFiles(!folder);
        p.setCanCreateDirectories(folder);
        p.setMessage(Some(&NSString::from_str(if folder { "Choose where to save the files." } else { "Choose a .torrent file." })));
        p.setPrompt(Some(&NSString::from_str(if folder { "Choose" } else { "Open" })));
        if p.runModal() != NSModalResponseOK {
            return None;
        }
        p.URL()?.path().map(|s| PathBuf::from(s.to_string()))
    }

    pub fn pick_save(_window: &tao::window::Window, name: &str) -> Option<PathBuf> {
        let p = NSSavePanel::savePanel(MainThreadMarker::new()?);
        p.setNameFieldStringValue(&NSString::from_str(name));
        if name.to_ascii_lowercase().ends_with(".pdf") {
            // The panel adds the ending itself and asks before it replaces that file.
            let types = objc2_foundation::NSArray::from_retained_slice(&[NSString::from_str("pdf")]);
            // SAFETY: NSSavePanel takes an array of strings.
            let _: () = unsafe { objc2::msg_send![&p, setAllowedFileTypes: &*types] };
        }
        if p.runModal() != NSModalResponseOK {
            return None;
        }
        p.URL()?.path().map(|s| PathBuf::from(s.to_string()))
    }

    pub fn copy_secret(s: &str) -> Option<i64> {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        // SAFETY: constant of AppKit.
        let ok = pb.setString_forType(&NSString::from_str(s), unsafe { NSPasteboardTypeString });
        // The mark clipboard managers look for (nspasteboard.org).
        pb.setString_forType(&NSString::from_str(""), &NSString::from_str("org.nspasteboard.ConcealedType"));
        ok.then(|| pb.changeCount() as i64)
    }

    pub fn clear_clipboard(mark: i64) {
        let pb = NSPasteboard::generalPasteboard();
        if pb.changeCount() as i64 == mark {
            pb.clearContents();
        }
    }

    /// The real Keychain calls against a throwaway keychain file, never the login keychain.
    #[cfg(test)]
    mod tests {
        use super::*;

        unsafe extern "C" {
            static kSecUseKeychain: &'static NSString;
            static kSecMatchSearchList: &'static NSString;
            fn SecKeychainOpen(path: *const std::ffi::c_char, out: *mut *mut AnyObject) -> i32;
        }

        fn security(args: &[&str]) {
            assert!(std::process::Command::new("/usr/bin/security").args(args).status().unwrap().success(), "security {}", args[0]);
        }

        #[test]
        fn keychain_round_trip() {
            let d = crate::vault::tests::tmp("keychain");
            let file = d.join("t.keychain").to_string_lossy().into_owned();
            security(&["create-keychain", "-p", "made-up", &file]);
            // What another browser would have stored; `-A`: no dialog for this made-up item.
            security(&["add-generic-password", "-s", "Chrome Safe Storage", "-a", "Chrome", "-w", "fake-secret", "-A", &file]);
            unsafe {
                let mut kc: *mut AnyObject = std::ptr::null_mut();
                let path = std::ffi::CString::new(file.clone()).unwrap();
                assert_eq!(SecKeychainOpen(path.as_ptr(), &mut kc), 0);
                let kc = Retained::from_raw(kc).unwrap();
                let list: Retained<AnyObject> = msg_send![class!(NSArray), arrayWithObject: &*kc];
                let find: Extra = &[(kSecMatchSearchList, &*list)];
                assert_eq!(find_password("Ferrow Passwords", "x", find), Err(KeyError::Missing));
                add_password("Ferrow Passwords", "x", &[7; 32], &[(kSecUseKeychain, &*kc)]).unwrap();
                assert_eq!(find_password("Ferrow Passwords", "x", find).unwrap().as_slice(), [7; 32]);
                assert_eq!(find_password("Chrome Safe Storage", "Chrome", find).unwrap().as_slice(), b"fake-secret");
            }
            security(&["delete-keychain", &file]);
        }
    }
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
mod win {
    use super::*;
    use tao::platform::windows::WindowExtWindows;
    use windows::core::{w, HSTRING, PCWSTR, PWSTR};
    use windows::Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability};
    use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_ACCOUNT_RESTRICTION, ERROR_CANCELLED, HANDLE, HLOCAL, HWND};
    use windows::Win32::Security::Credentials::{
        CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW, CREDUIWIN_ENUMERATE_CURRENT_USER, CREDUI_INFOW, CRED_PACK_FLAGS,
    };
    use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    use windows::Win32::Security::{EqualSid, GetTokenInformation, LogonUserW, TokenUser, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OPENFILENAMEW,
    };

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 }
    }

    /// Copies and frees a buffer DPAPI returned.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
        unsafe {
            let s = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let v = Zeroizing::new(s.to_vec());
            s.fill(0);
            let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
            v
        }
    }

    pub fn unprotect(b: &[u8]) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            // Fails when the file comes from another Windows user or computer.
            CryptUnprotectData(&blob(b), None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|_| KeyError::Missing)?;
            Ok(take(out))
        }
    }

    pub fn protect(b: &[u8]) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(&blob(b), w!("Ferrow"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|e| KeyError::Other(e.message().to_string()))?;
            Ok(take(out))
        }
    }

    /// `passwords-<id>.key`: the key, protected for this Windows user (DPAPI).
    pub struct DpapiKeys(pub PathBuf);

    impl DpapiKeys {
        fn path(&self, id: &str) -> PathBuf {
            self.0.join(format!("passwords-{id}.key"))
        }
    }

    impl KeyStore for DpapiKeys {
        fn load(&self, id: &str) -> Result<Key, KeyError> {
            key_of(&unprotect(&std::fs::read(self.path(id)).map_err(|_| KeyError::Missing)?)?)
        }
        fn create(&self, id: &str, key: &Key) -> Result<(), KeyError> {
            std::fs::write(self.path(id), protect(key.as_slice())?.as_slice()).map_err(|e| KeyError::Other(e.to_string()))
        }
    }

    /// Windows Hello when it is set up, else the Windows password prompt.
    pub fn check_user(why: &str, owner: isize) -> Check {
        let hwnd = HWND(owner as _);
        let text = HSTRING::from(format!("Ferrow is trying to {why}."));
        let hello = || -> windows::core::Result<UserConsentVerificationResult> {
            if UserConsentVerifier::CheckAvailabilityAsync()?.join()? != UserConsentVerifierAvailability::Available {
                return Ok(UserConsentVerificationResult::DeviceNotPresent);
            }
            let f: IUserConsentVerifierInterop = windows::core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
            let op: windows_future::IAsyncOperation<UserConsentVerificationResult> = unsafe { f.RequestVerificationForWindowAsync(hwnd, &text)? };
            op.join()
        };
        match hello() {
            Ok(UserConsentVerificationResult::Verified) => Check::Ok,
            Ok(UserConsentVerificationResult::Canceled) | Ok(UserConsentVerificationResult::RetriesExhausted) => Check::No,
            // No Hello on this PC, busy or blocked by policy: the account password.
            _ => password_prompt(hwnd, &text),
        }
    }

    fn password_prompt(hwnd: HWND, text: &HSTRING) -> Check {
        let mut error = 0u32;
        for _ in 0..3 {
            let ui = CREDUI_INFOW {
                cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
                hwndParent: hwnd,
                pszMessageText: PCWSTR(text.as_ptr()),
                pszCaptionText: w!("Ferrow"),
                ..Default::default()
            };
            let (mut package, mut buf, mut len) = (0u32, std::ptr::null_mut(), 0u32);
            let r = unsafe { CredUIPromptForWindowsCredentialsW(Some(&ui), error, &mut package, None, 0, &mut buf, &mut len, None, CREDUIWIN_ENUMERATE_CURRENT_USER) };
            if r == ERROR_CANCELLED.0 || r != 0 {
                return Check::No;
            }
            let (mut user, mut domain, mut pass) = ([0u16; 514], [0u16; 338], Zeroizing::new([0u16; 514]));
            let (mut nu, mut nd, mut np) = (user.len() as u32, domain.len() as u32, pass.len() as u32);
            let ok = unsafe {
                let r = CredUnPackAuthenticationBufferW(
                    CRED_PACK_FLAGS(1), // CRED_PACK_PROTECTED_CREDENTIALS
                    buf,
                    len,
                    Some(PWSTR(user.as_mut_ptr())),
                    &mut nu,
                    Some(PWSTR(domain.as_mut_ptr())),
                    Some(&mut nd),
                    Some(PWSTR(pass.as_mut_ptr())),
                    &mut np,
                );
                std::slice::from_raw_parts_mut(buf as *mut u8, len as usize).fill(0);
                CoTaskMemFree(Some(buf));
                r.is_ok() && logs_on(&user, &domain, &pass[..])
            };
            if ok {
                return Check::Ok;
            }
            error = 1326; // ERROR_LOGON_FAILURE: the next prompt says the password was wrong
        }
        Check::No
    }

    /// The typed account must be the one Ferrow runs as.
    unsafe fn logs_on(user: &[u16], domain: &[u16], pass: &[u16]) -> bool {
        unsafe {
            let mut token = HANDLE::default();
            let d = if domain[0] == 0 { PCWSTR::null() } else { PCWSTR(domain.as_ptr()) };
            if let Err(e) = LogonUserW(PCWSTR(user.as_ptr()), d, PCWSTR(pass.as_ptr()), LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, &mut token) {
                // An account without a password cannot log on this way: Windows answers the empty
                // field with "account restriction" instead of "wrong password".
                let name = String::from_utf16_lossy(user.split(|c| *c == 0).next().unwrap_or_default());
                let own = std::env::var("USERNAME").is_ok_and(|u| u.eq_ignore_ascii_case(name.rsplit('\\').next().unwrap_or_default()));
                return pass[0] == 0 && own && e.code() == ERROR_ACCOUNT_RESTRICTION.to_hresult();
            }
            let same = same_user(token);
            let _ = CloseHandle(token);
            same
        }
    }

    unsafe fn token_user(token: HANDLE) -> Option<Vec<u64>> {
        unsafe {
            let mut n = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut n);
            let mut buf = vec![0u64; (n as usize).div_ceil(8)]; // aligned for TOKEN_USER
            GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), n, &mut n).ok()?;
            Some(buf)
        }
    }

    unsafe fn same_user(token: HANDLE) -> bool {
        unsafe {
            let mut own = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut own).is_err() {
                return false;
            }
            let (a, b) = (token_user(token), token_user(own));
            let _ = CloseHandle(own);
            match (a, b) {
                (Some(a), Some(b)) => EqualSid((*a.as_ptr().cast::<TOKEN_USER>()).User.Sid, (*b.as_ptr().cast::<TOKEN_USER>()).User.Sid).is_ok(),
                _ => false,
            }
        }
    }

    /// Open dialog (several files), or a save dialog when `save` gives a file name.
    pub fn file_dialog(window: &tao::window::Window, save: Option<&str>) -> Vec<PathBuf> {
        let mut buf = vec![0u16; 32 * 1024];
        if let Some(n) = save {
            for (d, s) in buf.iter_mut().zip(n.encode_utf16()) {
                *d = s;
            }
        }
        let mut o = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: HWND(window.hwnd() as _),
            lpstrFile: PWSTR(buf.as_mut_ptr()),
            nMaxFile: buf.len() as u32,
            ..Default::default()
        };
        let ok = unsafe {
            if save.is_some() {
                let pdf = save.is_some_and(|n| n.to_ascii_lowercase().ends_with(".pdf"));
                o.lpstrFilter = if pdf { w!("PDF document\0*.pdf\0") } else { w!("CSV file\0*.csv\0") };
                o.lpstrDefExt = if pdf { w!("pdf") } else { w!("csv") };
                o.Flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_OVERWRITEPROMPT;
                GetSaveFileNameW(&mut o)
            } else {
                o.lpstrFilter = w!("All files\0*.*\0");
                o.Flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_FILEMUSTEXIST | OFN_ALLOWMULTISELECT;
                GetOpenFileNameW(&mut o)
            }
        };
        if !ok.as_bool() {
            return Vec::new();
        }
        // One file: its path. Several: the folder, then the names, each ending with a zero.
        let mut parts: Vec<String> = buf.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(String::from_utf16_lossy).collect();
        if parts.len() < 2 || save.is_some() {
            parts.truncate(1);
            return parts.into_iter().map(PathBuf::from).collect();
        }
        let dir = PathBuf::from(parts.remove(0));
        parts.into_iter().map(|n| dir.join(n)).collect()
    }

    /// One folder, or one `.torrent` file.
    #[cfg(feature = "torrent")]
    pub fn pick_one(window: &tao::window::Window, folder: bool) -> Option<PathBuf> {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
        use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
        use windows::Win32::UI::Shell::{FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
        // SAFETY: UI thread (COM is running there for WebView2); the path is freed once.
        unsafe {
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let flags = d.GetOptions().ok()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | if folder { FOS_PICKFOLDERS } else { FOS_FILEMUSTEXIST };
            d.SetOptions(flags).ok()?;
            if !folder {
                d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Torrent files"), pszSpec: w!("*.torrent") }]).ok()?;
            }
            d.Show(Some(HWND(window.hwnd() as _))).ok()?;
            let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let r = p.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(p.0 as *const _));
            r
        }
    }

    const CF_UNICODETEXT: u32 = 13;

    unsafe fn put(format: u32, bytes: &[u8]) -> bool {
        unsafe {
            let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
            let p = GlobalLock(h);
            if p.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast(), bytes.len());
            let _ = GlobalUnlock(h);
            SetClipboardData(format, Some(HANDLE(h.0))).is_ok() // the clipboard owns the memory now
        }
    }

    pub fn copy_secret(window: &tao::window::Window, s: &str) -> Option<i64> {
        unsafe {
            OpenClipboard(Some(HWND(window.hwnd() as _))).ok()?;
            let _ = EmptyClipboard();
            let text: Zeroizing<Vec<u8>> = Zeroizing::new(s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect());
            let ok = put(CF_UNICODETEXT, &text);
            // Not in clipboard history (Win+V), not on other devices.
            put(RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")), &[0; 4]);
            put(RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")), &[0; 4]);
            put(RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")), &[0; 4]);
            let _ = CloseClipboard();
            ok.then(|| GetClipboardSequenceNumber() as i64)
        }
    }

    pub fn clear_clipboard(window: &tao::window::Window, mark: i64) {
        unsafe {
            if GetClipboardSequenceNumber() as i64 == mark && OpenClipboard(Some(HWND(window.hwnd() as _))).is_ok() {
                let _ = EmptyClipboard();
                let _ = CloseClipboard();
            }
        }
    }
}
