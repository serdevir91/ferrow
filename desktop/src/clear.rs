//! "Clear browsing data" (Settings > Privacy): history, cookies and site data, cache, for a time range.

use std::time::{SystemTime, UNIX_EPOCH};

use wry::WebView;

use crate::nav::NavEv;
use crate::{App, Ev};

/// What to clear.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct What {
    pub history: bool,
    pub cookies: bool,
    pub cache: bool,
}

impl What {
    /// Comma list of the settings page.
    pub fn parse(s: &str) -> What {
        let has = |k: &str| s.split(',').any(|p| p == k);
        What { history: has("history"), cookies: has("cookies"), cache: has("cache") }
    }
}

/// Start of the range `seconds` back from `now` (Unix time); 0 = everything.
fn since(now: u64, seconds: u64) -> u64 {
    if seconds == 0 { 0 } else { now.saturating_sub(seconds) }
}

impl App {
    /// `k` = seconds back (0 = all time), `what` = comma list.
    pub fn clear_data(&mut self, k: &str, what: &str) {
        let (Ok(seconds), what) = (k.parse::<u64>(), What::parse(what)) else { return };
        let from = since(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0), seconds);
        if what.history {
            if from == 0 {
                self.stores.clear_history();
            } else {
                self.stores.clear_history_since(from);
            }
            self.home.forget_closed();
            self.render_panel();
        }
        // WebView2 keeps a history of its own; WebKit has none.
        if !what.cookies && !what.cache && !(cfg!(windows) && what.history) {
            return self.cleared(true);
        }
        // Any webview of this profile leads to its data; incognito tabs have their own.
        let view = self.tabs.iter().filter(|t| !t.private).find_map(|t| t.view.as_ref()).unwrap_or(&self.ui);
        let p = self.proxy.clone();
        if !engine(view, what, from, move |ok| drop(p.send_event(Ev::Nav(NavEv::Cleared(ok))))) {
            self.cleared(false);
        }
    }

    pub fn cleared(&self, ok: bool) {
        let text = if ok { "Done. Pages that are open keep what they show until you reload them." } else { "The web engine could not clear its data. Restart Ferrow and try again." };
        self.settings_look(&format!("window.F&&F.cleared({})", serde_json::Value::from(text)));
    }
}

/// Clears the engine's data from `from` (Unix time) on; false = could not start.
#[cfg(target_os = "macos")]
fn engine(view: &WebView, what: What, from: u64, done: impl Fn(bool) + 'static) -> bool {
    use objc2_foundation::{NSDate, NSSet, NSString};
    use objc2_web_kit::*;
    use wry::WebViewExtMacOS;
    // SAFETY: constant names of WebKit; called on the main thread with a live webview.
    unsafe {
        let mut kinds: Vec<&NSString> = Vec::new();
        if what.cache {
            kinds.extend([WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache]);
        }
        if what.cookies {
            kinds.extend([
                WKWebsiteDataTypeCookies,
                WKWebsiteDataTypeLocalStorage,
                WKWebsiteDataTypeSessionStorage,
                WKWebsiteDataTypeIndexedDBDatabases,
                WKWebsiteDataTypeWebSQLDatabases,
                WKWebsiteDataTypeOfflineWebApplicationCache,
                WKWebsiteDataTypeServiceWorkerRegistrations,
                WKWebsiteDataTypeFetchCache,
            ]);
        }
        let store = view.webview().configuration().websiteDataStore();
        let date = NSDate::dateWithTimeIntervalSince1970(from as f64);
        store.removeDataOfTypes_modifiedSince_completionHandler(&NSSet::from_slice(&kinds), &date, &block2::RcBlock::new(move || done(true)));
    }
    true
}

#[cfg(windows)]
fn engine(view: &WebView, what: What, from: u64, done: impl Fn(bool) + 'static) -> bool {
    crate::win::clear_data(view, what, from, done).is_ok()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn engine(_: &WebView, _: What, _: u64, _: impl Fn(bool) + 'static) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_and_kinds() {
        assert_eq!((since(1000, 0), since(1000, 100), since(1000, 5000)), (0, 900, 0));
        assert_eq!(What::parse("history,cache"), What { history: true, cookies: false, cache: true });
        assert_eq!(What::parse(""), What::default());
    }
}
