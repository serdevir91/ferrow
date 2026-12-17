//! Network ad/tracker blocking on Brave's `adblock` engine.

use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::Engine;

pub struct Blocker {
    engine: Engine,
    pub rule_count: usize,
}

impl Blocker {
    /// Builds an engine from filter-list texts (EasyList syntax). Each item is one whole list.
    pub fn from_lists<'a>(lists: impl IntoIterator<Item = &'a str>) -> Self {
        let mut set = FilterSet::new(false);
        let mut rule_count = 0;
        for list in lists {
            rule_count += list.lines().count();
            set.add_filter_list(list.to_string(), ParseOptions::default());
        }
        Self { engine: Engine::new_with_filter_set(set), rule_count }
    }

    /// `request_type` is a Chromium-style type ("script", "image", "xhr", "sub_frame", ...).
    /// Android WebView gives no type, so the caller guesses it (see `guess_type`).
    pub fn should_block(&self, url: &str, source_url: &str, request_type: &str) -> bool {
        match Request::new(url, source_url, request_type, "GET") {
            Ok(req) => self.engine.check_network_request(&req).should_block(),
            Err(_) => false,
        }
    }
}

/// Guesses a request type from the URL path and the Accept header.
pub fn guess_type(url: &str, accept: &str, is_main_frame: bool) -> &'static str {
    if is_main_frame {
        return "document";
    }
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    let ext = path.rsplit('/').next().and_then(|f| f.rsplit_once('.')).map(|(_, e)| e).unwrap_or("");
    match ext {
        "js" | "mjs" => "script",
        "css" => "stylesheet",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "avif" => "image",
        "woff" | "woff2" | "ttf" | "otf" => "font",
        "mp4" | "webm" | "m3u8" | "mpd" | "ts" | "m4s" | "mp3" => "media",
        _ if accept.starts_with("text/html") => "sub_frame",
        _ if accept.contains("text/css") => "stylesheet",
        _ if accept.starts_with("image/") => "image",
        _ => "xmlhttprequest",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_ad_rule() {
        let b = Blocker::from_lists(["||ads.example.com^", "@@||ads.example.com/ok.js"]);
        assert!(b.should_block("https://ads.example.com/x.js", "https://site.com", "script"));
        assert!(!b.should_block("https://ads.example.com/ok.js", "https://site.com", "script"));
        assert!(!b.should_block("https://cdn.site.com/app.js", "https://site.com", "script"));
    }

    #[test]
    fn engine_is_send_sync() {
        fn check<T: Send + Sync>() {}
        check::<Blocker>();
    }

    #[test]
    fn guesses_types() {
        assert_eq!(guess_type("https://a.com/x.JS?v=1", "*/*", false), "script");
        assert_eq!(guess_type("https://a.com/p", "text/html,*/*", false), "sub_frame");
        assert_eq!(guess_type("https://a.com/p", "text/html", true), "document");
        assert_eq!(guess_type("https://a.com/api", "*/*", false), "xmlhttprequest");
    }
}
