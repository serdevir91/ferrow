//! macOS: the key WebKit wraps a site's stored WebCrypto keys with (IndexedDB holds them wrapped).
//!
//! Without an answer WebKit keeps that key in the login Keychain. Ferrow is signed ad hoc, so every update is
//! another app to macOS: it asked for the Mac password again and again, and the page (often a sign-in page) stood
//! still until somebody answered. Ferrow therefore has its own key per profile, a file only the user can read.
//! It lies next to the cookies, which open the same sites. Saved passwords are not touched: their key stays in
//! the Keychain (`secure.rs`). Keys a site stored before are gone for it and it makes new ones.
//!
//! Private WebKit methods, so not in the Mac App Store build (its signature is stable and it is never asked twice).

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use block2::Block;
use objc2::ffi::class_addMethod;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;
use objc2_foundation::NSData;

/// The length of WebKit's own key (AES-128 key wrap).
type Key = [u8; 16];

static DATA: OnceLock<PathBuf> = OnceLock::new();
static KEY: OnceLock<Option<Key>> = OnceLock::new();

/// The profile's folder; call before the first webview.
pub fn init(data: &Path) {
    let _ = DATA.set(data.to_path_buf());
}

fn read(path: &Path) -> Option<Key> {
    std::fs::read(path).ok()?.try_into().ok()
}

/// The key in `dir`, made on first use. Two starts at once end with the same key: `hard_link` never replaces a file.
fn load(dir: &Path) -> std::io::Result<Key> {
    let path = dir.join("site-keys.key");
    if let Some(k) = read(&path) {
        return Ok(k);
    }
    let key: Key = crate::vault::random().map_err(std::io::Error::other)?;
    let tmp = dir.join(format!("site-keys.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(&key)?;
    f.sync_all()?;
    let mut done = std::fs::hard_link(&tmp, &path);
    if done.is_err() && path.exists() && read(&path).is_none() {
        // Damaged: nothing can be opened with it any more.
        done = std::fs::rename(&tmp, &path);
    }
    let _ = std::fs::remove_file(&tmp);
    read(&path).ok_or_else(|| done.err().unwrap_or_else(|| std::io::Error::other("the key is damaged")))
}

/// When the file cannot be written the key lives as long as the process. None = WebKit asks the Keychain.
fn key() -> Option<Retained<NSData>> {
    let key = KEY.get_or_init(|| {
        let saved = DATA.get().ok_or_else(|| std::io::Error::other("no data folder")).and_then(|d| load(d));
        saved.map_err(|e| eprintln!("site keys: {e}")).ok().or_else(|| crate::vault::random().ok())
    });
    key.as_ref().map(|k| NSData::with_bytes(k))
}

type Ask = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut Block<dyn Fn(*mut NSData)>);
type Get = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> *mut NSData;

unsafe extern "C-unwind" fn ask(_: *mut AnyObject, _: Sel, _: *mut AnyObject, done: *mut Block<dyn Fn(*mut NSData)>) {
    // SAFETY: WebKit passes a live block.
    if let Some(done) = unsafe { done.as_ref() } {
        let key = key();
        done.call((key.as_ref().map_or(std::ptr::null_mut(), |k| Retained::as_ptr(k) as *mut _),));
    }
}

unsafe extern "C-unwind" fn get(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> *mut NSData {
    key().map_or(std::ptr::null_mut(), Retained::autorelease_return)
}

/// Adds the answers to a navigation delegate class (newer and older name of the same question).
///
/// # Safety
/// `class` must be the class of a `WKNavigationDelegate`; call before the delegate is set on a view.
pub unsafe fn add(class: &AnyClass) {
    let class = class as *const _ as *mut _;
    // SAFETY: the signatures are those of WebKit's `WKNavigationDelegatePrivate`.
    unsafe {
        class_addMethod(class, sel!(_webCryptoMasterKeyForWebView:completionHandler:), std::mem::transmute::<Ask, Imp>(ask), c"v@:@@?".as_ptr());
        class_addMethod(class, sel!(_webCryptoMasterKeyForWebView:), std::mem::transmute::<Get, Imp>(get), c"@@:@".as_ptr());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn key_stays_and_is_private() {
        let d = crate::vault::tests::tmp("site-keys");
        let k = load(&d).unwrap();
        assert_ne!(k, [0; 16]);
        assert_eq!(load(&d).unwrap(), k);
        let f = d.join("site-keys.key");
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&f, b"short").unwrap();
        let n = load(&d).unwrap();
        assert_ne!(n, k);
        assert_eq!(load(&d).unwrap(), n);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }
}
