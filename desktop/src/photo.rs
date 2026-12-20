//! Google account photo of each profile: `<profile data>/account_photo`, a local cache (never
//! synced). Fetched at sign-in and at most once a day after a start; deleted at sign-out and when
//! another account signs in. Any failure leaves the profile's initial, never an error message.

use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine;
use ferrow_core::drive::{self, Tokens};

use crate::{App, Ev, profiles, sync};

const REFRESH_AFTER: Duration = Duration::from_secs(24 * 3600);

fn path(data: &Path) -> PathBuf {
    data.join("account_photo")
}

/// Change time of the cached photo in seconds, 0 = no photo. Pages use it as a cache key.
pub fn stamp(data: &Path) -> u64 {
    std::fs::metadata(path(data)).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

/// Cached photo with its MIME type; anything that is not a photo counts as none.
pub fn read(data: &Path) -> Option<(&'static str, Vec<u8>)> {
    let b = std::fs::read(path(data)).ok()?;
    Some((drive::photo_type(&b)?, b))
}

/// `ferrow://profiles/avatar/<id>`: the photo of a profile in the profile list.
pub fn serve(uri: &str) -> Option<(&'static str, Vec<u8>)> {
    let base = profiles::current_base();
    let reg = profiles::Registry::load(&base);
    read(&profiles::dir(&base, &reg.get(&avatar_id(uri)?)?.id))
}

fn avatar_id(uri: &str) -> Option<String> {
    let url = crate::logical_url(uri);
    let id = url.strip_prefix("ferrow://profiles/avatar/")?.split(['?', '#']).next()?;
    profiles::valid_id(id).then(|| id.to_string())
}

fn download(api: &sync::Api, t: &Tokens, signin: bool) -> Option<Vec<u8>> {
    // Test server base (`sync::api`), `None` = Google.
    let base = api.api.as_ref().and_then(|(a, _)| a.strip_suffix("/drive/v3"));
    let url = match &t.picture {
        Some(u) => u.clone(),
        None if signin => drive::userinfo_picture(&t.access_token, base).ok()??,
        None => return None, // linked before Ferrow asked for the photo
    };
    drive::fetch_photo(&url, base).ok()
}

impl App {
    /// Fetches the photo of the signed-in account in the background. `signin` = just signed in.
    pub fn photo_fetch(&self, signin: bool) {
        let (Some(api), Some(t)) = (self.sync.api.clone(), self.sync.tokens.clone()) else { return };
        let age = UNIX_EPOCH.elapsed().unwrap_or_default().saturating_sub(Duration::from_secs(stamp(&self.data)));
        if !signin && age < REFRESH_AFTER {
            return;
        }
        let (p, email) = (self.proxy.clone(), self.sync.email().to_string());
        std::thread::spawn(move || {
            if let Some(bytes) = download(&api, &t, signin) {
                let _ = p.send_event(Ev::Photo(email, bytes));
            }
        });
    }

    /// A photo arrived; ignored when the account changed meanwhile.
    pub fn on_photo(&mut self, email: &str, bytes: &[u8]) {
        if self.sync.email() != email || !self.sync.signed_in() {
            return;
        }
        let tmp = path(&self.data).with_extension("tmp");
        if std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path(&self.data))).is_ok() {
            self.photo_changed();
        }
    }

    /// Signed out, or another account signs in.
    pub fn photo_clear(&mut self) {
        let _ = std::fs::remove_file(path(&self.data));
        self.photo_changed();
    }

    fn photo_changed(&mut self) {
        self.photo = stamp(&self.data);
        self.render();
        self.push_profiles();
    }

    /// The toolbar asked for the photo behind `profile.photo` (its page has no `ferrow://`).
    pub fn send_chip_photo(&self) {
        let uri = read(&self.data).map(|(t, b)| format!("data:{t};base64,{}", base64::engine::general_purpose::STANDARD.encode(b))).unwrap_or_default();
        let _ = self.ui.evaluate_script(&format!("window.F&&F.photo({},{})", self.photo, serde_json::Value::String(uri)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_photos_are_read_back() {
        let d = std::env::temp_dir().join(format!("ferrow-photo-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!((stamp(&d), read(&d)), (0, None));
        std::fs::write(path(&d), b"<svg onload='x()'/>").unwrap();
        assert!(stamp(&d) > 0 && read(&d).is_none());
        std::fs::write(path(&d), b"\x89PNG\r\n\x1a\n123").unwrap();
        assert_eq!(read(&d).unwrap().0, "image/png");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn avatar_addresses_stay_in_the_profile_list() {
        assert_eq!(avatar_id("ferrow://profiles/avatar/work?v=1").as_deref(), Some("work"));
        assert_eq!(avatar_id("http://ferrow.profiles/avatar/work?v=1").as_deref(), Some("work"));
        for bad in ["ferrow://profiles/?panel", "ferrow://profiles/avatar/../../etc/passwd", "ferrow://profiles/avatar/%2e%2e", "https://example.com/avatar/work"] {
            assert_eq!(avatar_id(bad), None, "{bad}");
        }
    }
}
