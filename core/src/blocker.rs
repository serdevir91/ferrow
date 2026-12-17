//! Ad/tracker blocking on Brave's `adblock` engine. Reads EasyList and uBlock Origin syntax,
//! including site-specific cosmetic (`##`) rules. Scriptlets (`##+js`) need resources (not shipped yet).

use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::resources::Resource;
use adblock::Engine;

pub struct Blocker {
    engine: Engine,
    pub rule_count: usize,
}

/// What a page needs injected for cosmetic filtering.
pub struct Cosmetics {
    /// Style sheet that hides matched elements; empty when nothing applies.
    pub css: String,
    /// Scriptlet code to run at document start; empty when nothing applies.
    pub script: String,
}

impl Blocker {
    /// Builds an engine from filter-list texts (each item is one whole list) and optional
    /// scriptlet resources (JSON array of adblock `Resource`). Without resources, `##+js(...)`
    /// rules are ignored.
    pub fn new<'a>(lists: impl IntoIterator<Item = &'a str>, resources_json: Option<&str>) -> Self {
        let mut set = FilterSet::new(false);
        let mut rule_count = 0;
        for list in lists {
            rule_count += list.lines().count();
            set.add_filter_list(list.to_string(), ParseOptions::default());
        }
        let mut engine = Engine::new_with_filter_set(set);
        if let Some(json) = resources_json {
            if let Ok(res) = serde_json::from_str::<Vec<Resource>>(json) {
                engine.use_resources(res);
            }
        }
        Self { engine, rule_count }
    }

    /// `request_type` is a Chromium-style type ("script", "image", "xmlhttprequest", "sub_frame", ...).
    pub fn should_block(&self, url: &str, source_url: &str, request_type: &str) -> bool {
        match Request::new(url, source_url, request_type, "GET") {
            Ok(req) => self.engine.check_network_request(&req).should_block(),
            Err(_) => false,
        }
    }

    /// Site-specific hiding rules and scriptlets for a page URL.
    pub fn cosmetics(&self, page_url: &str) -> Cosmetics {
        let r = self.engine.url_cosmetic_resources(page_url);
        let mut selectors: Vec<&str> = r
            .hide_selectors
            .iter()
            .filter(|s| !r.exceptions.contains(*s))
            .map(String::as_str)
            .collect();
        selectors.sort_unstable();
        let css = if selectors.is_empty() {
            String::new()
        } else {
            // Chunk so one invalid selector only disables its own group.
            selectors
                .chunks(100)
                .map(|c| format!("{}{{display:none!important}}", c.join(",")))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Cosmetics { css, script: r.injected_script }
    }

    /// JavaScript for document start: scriptlets, then a style element with the hiding rules.
    pub fn page_script(&self, page_url: &str) -> String {
        let c = self.cosmetics(page_url);
        if c.css.is_empty() && c.script.is_empty() {
            return String::new();
        }
        let mut js = String::new();
        if !c.script.is_empty() {
            js.push_str("try{");
            js.push_str(&c.script);
            js.push_str("}catch(e){}\n");
        }
        if !c.css.is_empty() {
            let css = serde_json::to_string(&c.css).unwrap_or_default();
            js.push_str(&format!(
                "(function(){{var s=document.createElement('style');s.textContent={css};\
                 (document.head||document.documentElement).appendChild(s);}})();"
            ));
        }
        js
    }
}

/// Guesses a request type from the URL path and the Accept header (Android WebView gives none).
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
        let b = Blocker::new(["||ads.example.com^\n@@||ads.example.com/ok.js"], None);
        assert!(b.should_block("https://ads.example.com/x.js", "https://site.com", "script"));
        assert!(!b.should_block("https://ads.example.com/ok.js", "https://site.com", "script"));
        assert!(!b.should_block("https://cdn.site.com/app.js", "https://site.com", "script"));
    }

    #[test]
    fn ubo_syntax_network_options() {
        // uBlock Origin-only option names: 3p, 1p, xhr, frame.
        let b = Blocker::new(["||tracker.net^$3p,xhr\n||banner.org^$frame,1p"], None);
        assert!(b.should_block("https://tracker.net/a", "https://news.com", "xmlhttprequest"));
        assert!(!b.should_block("https://tracker.net/a", "https://tracker.net", "xmlhttprequest"));
        assert!(b.should_block("https://banner.org/f", "https://banner.org", "sub_frame"));
    }

    #[test]
    fn cosmetic_hiding() {
        let b = Blocker::new(["example.com##.ad-banner\nexample.com#@#.keep\n##.keep\nother.com##.x"], None);
        let c = b.cosmetics("https://www.example.com/page");
        assert!(c.css.contains(".ad-banner"));
        assert!(!c.css.contains(".x{"));
        assert!(b.page_script("https://www.example.com/").contains("createElement('style')"));
        assert!(b.page_script("https://nothing.org/").is_empty());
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
