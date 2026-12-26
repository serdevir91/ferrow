//! Ad/tracker blocking on Brave's `adblock` engine. Reads EasyList and uBlock Origin syntax,
//! including cosmetic (`##`) rules: site-specific, generic class/id and procedural ones. Scriptlets (`##+js`) need resources (not shipped yet).

use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::resources::{PermissionMask, Resource};
use adblock::Engine;

/// Permission bit of `trusted-*` scriptlets and of the lists that may use them.
const TRUSTED: PermissionMask = PermissionMask::from_bits(1);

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
        Self::with_trust(lists.into_iter().map(|l| (l, false)), resources_json)
    }

    /// Like [`Blocker::new`] with (list, trusted). Only trusted lists (uBlock Origin's own) may use
    /// uBO's `trusted-*` scriptlets: those can write page content and rewrite requests on any site.
    pub fn with_trust<'a>(lists: impl IntoIterator<Item = (&'a str, bool)>, resources_json: Option<&str>) -> Self {
        let mut set = FilterSet::new(false);
        let mut rule_count = 0;
        for (list, trusted) in lists {
            rule_count += list.lines().count();
            let permissions = if trusted { TRUSTED } else { PermissionMask::default() };
            set.add_filter_list(list.to_string(), ParseOptions { permissions, ..ParseOptions::default() });
        }
        let mut engine = Engine::new_with_filter_set(set);
        if let Some(json) = resources_json {
            if let Ok(mut res) = serde_json::from_str::<Vec<Resource>>(json) {
                for r in res.iter_mut().filter(|r| r.name.starts_with("trusted-") && r.name.ends_with(".js")) {
                    r.permission = TRUSTED;
                }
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

    /// Blocking decision plus, for `$redirect` rules, the body to serve instead
    /// ("data:<mime>;base64,..."): no-op IMA / VAST / ad scripts, so players skip the ad and play the video
    /// instead of breaking or noticing the blocker. Needs resources (see [`Blocker::new`]).
    pub fn check(&self, url: &str, source_url: &str, request_type: &str) -> (bool, Option<String>) {
        match Request::new(url, source_url, request_type, "GET") {
            Ok(req) => {
                let r = self.engine.check_network_request(&req);
                let block = r.should_block();
                (block, if block { r.redirect } else { None })
            }
            Err(_) => (false, None),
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
        Cosmetics { css: hide_css(&selectors), script: r.injected_script }
    }

    /// JavaScript for the page: scriptlets, a style element with the site's hiding rules, procedural
    /// filters (`:has-text`, `:upward`, `:remove()` ...), and a watcher that asks the host for generic
    /// class/id rules through `window.__ferrowCos.css(classesJson, idsJson)` when that bridge exists.
    /// Runs once per document (guarded), so injecting it at page start, commit and load is safe.
    pub fn page_script(&self, page_url: &str) -> String {
        let r = self.engine.url_cosmetic_resources(page_url);
        let c = self.cosmetics(page_url);
        let generic = !r.generichide;
        if c.css.is_empty() && c.script.is_empty() && r.procedural_actions.is_empty() && !generic {
            return String::new();
        }
        // Scriptlets first and on their own guard: the host injects this as early as it can (page start), before
        // the page's scripts look for ad-block traces; the hiding part waits until the document has a root.
        let mut js = String::from("(function(){\n");
        if !c.script.is_empty() {
            // uBO scriptlets share state through `scriptletGlobals` (uBO's injector defines it; adblock-rust does not).
            js.push_str("if(!window.__ferrowJsDone){window.__ferrowJsDone=1;var scriptletGlobals={};try{");
            js.push_str(&c.script);
            js.push_str("}catch(e){}}\n");
        }
        js.push_str("if(window.__ferrowCosDone||!document.documentElement)return;window.__ferrowCosDone=1;\n");
        let css = serde_json::to_string(&c.css).unwrap_or_default();
        let mut procs: Vec<&str> = r.procedural_actions.iter().map(String::as_str).collect();
        procs.sort_unstable();
        let procs = format!("[{}]", procs.join(","));
        js.push_str(&format!("var CSS={css},P={procs},G={generic};\n"));
        js.push_str(PAGE_RUNTIME);
        js.push_str("})();");
        js
    }

    /// Generic hiding rules (`##.ad`, `###banner`) that match the classes and ids seen on a page.
    /// Inputs are JSON string arrays from the page script. Returns CSS, empty when nothing matches.
    pub fn generic_css(&self, page_url: &str, classes_json: &str, ids_json: &str) -> String {
        let r = self.engine.url_cosmetic_resources(page_url);
        if r.generichide {
            return String::new();
        }
        let classes: Vec<String> = serde_json::from_str(classes_json).unwrap_or_default();
        let ids: Vec<String> = serde_json::from_str(ids_json).unwrap_or_default();
        if classes.is_empty() && ids.is_empty() {
            return String::new();
        }
        let sel = self.engine.hidden_class_id_selectors(&classes, &ids, &r.exceptions);
        if sel.is_empty() {
            return String::new();
        }
        hide_css(&sel)
    }
}

/// uBlock Origin pseudo-classes that are not CSS. Selectors with them are skipped in style rules
/// (procedural ones reach the page through `procedural_actions` instead).
const NOT_CSS: [&str; 11] = [
    ":has-text(", ":upward(", ":xpath(", ":matches-css", ":min-text-length(", ":-abp-", ":remove(", ":style(", ":matches-path(",
    ":watch-attr(", ":others(",
];

/// One `display:none` rule per selector. A selector list is dropped whole by the browser when any
/// selector in it is invalid, so grouping lets one bad entry disable every other rule of the page
/// (this hid nothing on Google search before 0.0.5).
fn hide_css<S: AsRef<str>>(selectors: &[S]) -> String {
    let mut css = String::new();
    for s in selectors {
        let s = s.as_ref();
        if s.is_empty() || NOT_CSS.iter().any(|p| s.contains(p)) {
            continue;
        }
        css.push_str(s);
        css.push_str("{display:none!important}\n");
    }
    css
}

/// Page side of [`Blocker::page_script`]: needs `CSS` (string), `P` (procedural filters) and `G`
/// (ask for generic rules) in scope.
const PAGE_RUNTIME: &str = include_str!("page_runtime.js");

/// Guesses a request type from the URL path and the Accept header (Android WebView gives none).
pub fn guess_type(url: &str, accept: &str, is_main_frame: bool) -> &'static str {
    if is_main_frame {
        return "document";
    }
    // Asked by the pop-up guard: only `$popup` rules match this type.
    if accept == "popup" {
        return "popup";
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
mod redirect_tests {
    use super::*;

    #[test]
    fn popup_rules_match_new_windows_only() {
        let b = Blocker::new(["||pop.example.com^$popup\n||ads.example.com^"], None);
        assert!(b.should_block("https://pop.example.com/x", "https://site.com/", guess_type("https://pop.example.com/x", "popup", false)));
        assert!(!b.should_block("https://pop.example.com/x", "https://site.com/", "sub_frame"));
        assert!(!b.should_block("https://pop.example.com/x", "https://site.com/", "document"));
        assert!(!b.should_block("https://other.com/x", "https://site.com/", "popup"));
    }

    #[test]
    fn redirect_rule_serves_resource() {
        let res = r#"[{"name":"noop.js","aliases":["noopjs"],"kind":{"mime":"application/javascript"},"content":"KGZ1bmN0aW9uKCl7fSkoKQ=="}]"#;
        let b = Blocker::new(["||ads.example.com^$script,redirect=noop.js", "||track.example.com^"], Some(res));
        let (block, red) = b.check("https://ads.example.com/ima3.js", "https://site.com/", "script");
        assert!(block);
        assert!(red.unwrap().starts_with("data:application/javascript;base64,"));
        let (block, red) = b.check("https://track.example.com/p.js", "https://site.com/", "script");
        assert!(block && red.is_none());
    }

    #[test]
    fn only_trusted_lists_use_trusted_scriptlets() {
        let res = r#"[{"name":"trusted-x.js","aliases":["tx.js"],"kind":{"mime":"application/javascript"},"content":"ZnVuY3Rpb24gdHgoYSl7d2luZG93Ll9fdD1hfQ=="}]"#;
        for rule in ["example.com##+js(trusted-x, 1)", "example.com##+js(tx, 1)"] {
            let js = |trusted| Blocker::with_trust([(rule, trusted)], Some(res)).cosmetics("https://example.com/").script;
            assert!(js(true).contains("__t"), "{rule}");
            assert!(!js(false).contains("__t"), "{rule}");
        }
    }

    #[test]
    fn fn_scriptlet_injects() {
        // base64 of: function tt(a){window.X=a}
        let res = r#"[{"name":"tt.js","kind":{"mime":"application/javascript"},"content":"ZnVuY3Rpb24gdHQoYSl7d2luZG93Llg9YX0="}]"#;
        let b = Blocker::new(["example.com##+js(tt, 1)"], Some(res));
        let js = b.page_script("https://example.com/");
        assert!(js.contains("tt("), "fn scriptlet missing: {}", &js[..js.len().min(200)]);
    }

    /// Real resources (uBO, scripts/make_resources.mjs) when FERROW_RESOURCES points at them.
    #[test]
    fn real_resources_scriptlets() {
        let Ok(path) = std::env::var("FERROW_RESOURCES") else { return };
        let json = std::fs::read_to_string(path).unwrap();
        let b = Blocker::new(["example.com##+js(set-constant, adblockDetected, false)",
            "||imasdk.googleapis.com/js/sdkloader/ima3.js$script,redirect=google-ima.js"], Some(&json));
        if let Err(e) = serde_json::from_str::<Vec<Resource>>(&json) { panic!("resources parse: {e}"); }
        let js = b.page_script("https://example.com/");
        assert!(js.contains("adblockDetected"), "scriptlet missing: {}", &js[..js.len().min(300)]);
        // Short alias names (uBO "set" = set-constant) and a host with a port.
        let a = Blocker::new(["localhost##+js(set, __x, 42)"], Some(&json));
        let ps = a.page_script("http://localhost:8765/sl.html");
        assert!(ps.contains("__x"), "alias scriptlet missing");
        assert!(ps.contains("var scriptletGlobals="), "uBO scriptlets need scriptletGlobals");
        if let Ok(out) = std::env::var("FERROW_DUMP") { std::fs::write(out, &ps).unwrap(); }
        let (block, red) = b.check("https://imasdk.googleapis.com/js/sdkloader/ima3.js", "https://example.com/", "script");
        assert!(block && red.map(|r| r.len() > 1000).unwrap_or(false), "ima redirect missing");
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
        // Generic class rules come from the page watcher, not the static style sheet.
        assert!(!b.cosmetics("https://nothing.org/").css.contains(".keep"));
        let g = b.generic_css("https://nothing.org/", r#"["keep","x"]"#, "[]");
        assert!(g.contains(".keep"));
        assert!(b.generic_css("https://www.example.com/", r#"["keep"]"#, "[]").is_empty());
    }

    #[test]
    fn procedural_filters_reach_the_page() {
        let b = Blocker::new(["example.com##div:has-text(Sponsored)"], None);
        let js = b.page_script("https://example.com/");
        assert!(js.contains("has-text"), "{js}");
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

    #[test]
    fn one_bad_selector_does_not_disable_the_rest() {
        let css = hide_css(&["#ad", "div:has-text(/promo/)", "span:upward(2)", ".x:has(> .y)"]);
        assert_eq!(css, "#ad{display:none!important}\n.x:has(> .y){display:none!important}\n");
    }

    /// Real lists: `FERROW_LISTS=<dir with *.txt> cargo test -p ferrow-core -- --ignored google`.
    /// Google's sponsored-results blocks must be hidden on google.com and country domains.
    #[test]
    #[ignore]
    fn google_serp_ads_hidden_with_real_lists() {
        let dir = std::env::var("FERROW_LISTS").expect("FERROW_LISTS");
        let texts: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect();
        let b = Blocker::new(texts.iter().map(String::as_str), None);
        if let Ok(out) = std::env::var("FERROW_SCRIPT_OUT") {
            std::fs::write(out, b.page_script("https://www.google.com/search?q=kredi+karti")).unwrap();
        }
        for url in ["https://www.google.com/search?q=hotel", "https://www.google.com.tr/search?q=otel"] {
            let js = b.page_script(url);
            let css = b.cosmetics(url).css;
            for rule in ["#tads[aria-label]{display:none!important}", "#tadsb[aria-label]{display:none!important}", "div[data-text-ad]{display:none!important}"] {
                assert!(css.contains(rule), "{url}: {rule} missing");
            }
            assert!(!css.contains(":has-text(") && !css.contains(":upward("), "{url}: uBO-only selector in CSS");
            assert!(js.contains("#tads"));
        }
    }
}
