//! Chrome extension manifests for Ferrow's own extension runtime (macOS desktop, where WebKit has
//! no extension API) and the install/update flow of every desktop platform: manifest model,
//! match patterns, `web_accessible_resources`, localized messages, permission summary, support
//! level, `declarativeNetRequest` static rules as filter-list lines, and Web Store update checks.
//!
//! Pure Rust (no engine): the desktop app turns this into WebKit user scripts, a URL scheme
//! handler and content rule lists.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

// ---------------------------------------------------------------- match patterns

/// A Chrome match pattern (`<all_urls>`, `*://*.example.com/path*`, `file:///*`).
#[derive(Debug, Clone, PartialEq)]
pub struct MatchPattern {
    /// `*` = http or https; `all` = `<all_urls>`.
    scheme: String,
    /// Empty = any host; a leading `*.` = the domain and its subdomains.
    host: String,
    path: String,
}

impl MatchPattern {
    pub fn parse(p: &str) -> Option<Self> {
        let p = p.trim();
        if p == "<all_urls>" {
            return Some(MatchPattern { scheme: "all".into(), host: String::new(), path: "/*".into() });
        }
        let (scheme, rest) = p.split_once("://")?;
        if !matches!(scheme, "*" | "http" | "https" | "file" | "ftp" | "ws" | "wss" | "urn") {
            return None;
        }
        let (host, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None if scheme == "file" => ("", "/*"),
            None => return None,
        };
        // A port in the pattern is allowed by Chrome and ignored here.
        let host = host.split(':').next().unwrap_or_default();
        if host != "*" && host.contains('*') && !host.starts_with("*.") {
            return None;
        }
        Some(MatchPattern { scheme: scheme.into(), host: if host == "*" { String::new() } else { host.to_ascii_lowercase() }, path: path.into() })
    }

    pub fn matches(&self, url: &str) -> bool {
        let Some((scheme, rest)) = url.split_once("://") else { return false };
        let scheme = scheme.to_ascii_lowercase();
        let ok_scheme = match self.scheme.as_str() {
            "all" => matches!(scheme.as_str(), "http" | "https" | "file" | "ftp" | "ws" | "wss"),
            "*" => matches!(scheme.as_str(), "http" | "https" | "ws" | "wss"),
            s => s == scheme,
        };
        if !ok_scheme {
            return false;
        }
        let (authority, path) = match rest.find(['/', '?', '#']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let host = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
        let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
        if !self.host.is_empty() {
            match self.host.strip_prefix("*.") {
                Some(d) => {
                    if !(host == d || host.ends_with(&format!(".{d}"))) {
                        return false;
                    }
                }
                None => {
                    if host != self.host {
                        return false;
                    }
                }
            }
        }
        let path = path.split('#').next().unwrap_or("/");
        let path = if path.starts_with('?') { format!("/{path}") } else { path.to_string() };
        glob(&self.path, &path)
    }

    /// The same test as a JavaScript regular expression source (for the content-script guard).
    pub fn js_regex(&self) -> String {
        let scheme = match self.scheme.as_str() {
            "all" => "(?:https?|file|ftp|wss?)".to_string(),
            "*" => "(?:https?|wss?)".to_string(),
            s => regex_escape(s),
        };
        let host = if self.host.is_empty() {
            "[^/?#]*".to_string()
        } else if let Some(d) = self.host.strip_prefix("*.") {
            format!("(?:[^/?#@]*@)?(?:[^/?#.:]+\\.)*{}(?::\\d+)?", regex_escape(d))
        } else {
            format!("(?:[^/?#@]*@)?{}(?::\\d+)?", regex_escape(&self.host))
        };
        let path: String = self.path.split('*').map(regex_escape).collect::<Vec<_>>().join(".*");
        format!("^{scheme}://{host}{path}(?:#.*)?$")
    }
}

fn regex_escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if "\\^$.|?*+()[]{}/".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// `*` = any characters (Chrome match-pattern paths and globs; `?` = one character in globs only).
fn glob(pattern: &str, s: &str) -> bool {
    glob_with(pattern, s, false)
}

fn glob_with(pattern: &str, s: &str, question: bool) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = s.chars().collect();
    let (mut pi, mut ti, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == t[ti] || (question && p[pi] == '?')) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Glob (`*`, `?`) as a JavaScript regex source (include_globs / exclude_globs).
pub fn glob_js_regex(g: &str) -> String {
    let mut o = String::from("^");
    for c in g.chars() {
        match c {
            '*' => o.push_str(".*"),
            '?' => o.push('.'),
            c => o.push_str(&regex_escape(&c.to_string())),
        }
    }
    o.push('$');
    o
}

// ---------------------------------------------------------------- manifest model

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunAt {
    Start,
    End,
    Idle,
}

#[derive(Debug, Clone)]
pub struct ContentScript {
    pub matches: Vec<MatchPattern>,
    pub exclude_matches: Vec<MatchPattern>,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
    pub js: Vec<String>,
    pub css: Vec<String>,
    pub run_at: RunAt,
    pub all_frames: bool,
    pub match_about_blank: bool,
    /// `world: "MAIN"`: runs in the page's own JavaScript world, without the extension API.
    pub main_world: bool,
    /// Registered scripts (`scripting.registerContentScripts`) only run where the extension
    /// has host access (Chrome); `None` for the manifest's own scripts.
    pub host_limit: Option<Vec<MatchPattern>>,
}

impl ContentScript {
    /// One `content_scripts` entry of manifest.json.
    pub fn from_manifest(c: &Value) -> Self {
        let pats = |v: Option<&Value>| strs(v).iter().filter_map(|p| MatchPattern::parse(p)).collect::<Vec<_>>();
        ContentScript {
            matches: pats(c.get("matches")),
            exclude_matches: pats(c.get("exclude_matches")),
            include_globs: strs(c.get("include_globs")),
            exclude_globs: strs(c.get("exclude_globs")),
            js: strs(c.get("js")).iter().map(|p| clean_path(p)).collect(),
            css: strs(c.get("css")).iter().map(|p| clean_path(p)).collect(),
            run_at: match c.get("run_at").and_then(Value::as_str) {
                Some("document_start") => RunAt::Start,
                Some("document_end") => RunAt::End,
                _ => RunAt::Idle,
            },
            all_frames: c.get("all_frames").and_then(Value::as_bool).unwrap_or(false),
            match_about_blank: c.get("match_about_blank").and_then(Value::as_bool).unwrap_or(false)
                || c.get("match_origin_as_fallback").and_then(Value::as_bool).unwrap_or(false),
            main_world: c.get("world").and_then(Value::as_str) == Some("MAIN"),
            host_limit: None,
        }
    }

    /// A script registered with `chrome.scripting.registerContentScripts` (camelCase keys).
    pub fn from_registered(c: &Value) -> Self {
        let g = |k: &str| c.get(k).cloned().unwrap_or(Value::Null);
        Self::from_manifest(&json!({
            "matches": g("matches"),
            "exclude_matches": g("excludeMatches"),
            "js": g("js"),
            "css": g("css"),
            "run_at": g("runAt"),
            "all_frames": g("allFrames"),
            "match_origin_as_fallback": g("matchOriginAsFallback"),
            "world": g("world"),
        }))
    }

    /// Whether this entry runs on `url` (top-level check; about:blank frames are handled in JS).
    pub fn applies(&self, url: &str) -> bool {
        self.host_limit.as_ref().is_none_or(|l| l.iter().any(|m| m.matches(url)))
            && self.matches.iter().any(|m| m.matches(url))
            && !self.exclude_matches.iter().any(|m| m.matches(url))
            && (self.include_globs.is_empty() || self.include_globs.iter().any(|g| glob_with(g, url, true)))
            && !self.exclude_globs.iter().any(|g| glob_with(g, url, true))
    }

    /// `{m:[regex], x:[regex], ig:[regex], xg:[regex], blank:bool}` for the JavaScript guard.
    pub fn js_guard(&self) -> Value {
        json!({
            "m": self.matches.iter().map(MatchPattern::js_regex).collect::<Vec<_>>(),
            "x": self.exclude_matches.iter().map(MatchPattern::js_regex).collect::<Vec<_>>(),
            "ig": self.include_globs.iter().map(|g| glob_js_regex(g)).collect::<Vec<_>>(),
            "xg": self.exclude_globs.iter().map(|g| glob_js_regex(g)).collect::<Vec<_>>(),
            "blank": self.match_about_blank,
            "h": self.host_limit.as_ref().map(|l| l.iter().map(MatchPattern::js_regex).collect::<Vec<_>>()),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Background {
    None,
    /// MV2 `background.page`.
    Page(String),
    /// MV2 `background.scripts`.
    Scripts(Vec<String>),
    /// MV3 `background.service_worker`; `true` = `type: "module"`.
    Worker(String, bool),
}

#[derive(Debug, Clone)]
pub struct WebAccessible {
    pub resources: Vec<String>,
    /// Empty = any page (MV2 lists have no matches).
    pub matches: Vec<MatchPattern>,
}

#[derive(Debug, Clone)]
pub struct Ruleset {
    pub id: String,
    pub path: String,
    pub enabled: bool,
}

/// What Ferrow needs from an unpacked extension's `manifest.json`.
#[derive(Debug, Clone)]
pub struct Manifest {
    pub raw: Value,
    pub version: u8,
    pub name: String,
    /// The manifest's content scripts, then registered ones (see `add_registered`).
    pub content_scripts: Vec<ContentScript>,
    /// How many of `content_scripts` come from manifest.json.
    pub static_scripts: usize,
    pub background: Background,
    pub popup: Option<String>,
    pub options: Option<String>,
    /// Action title (tooltip / menu text).
    pub action_title: Option<String>,
    /// Best toolbar icon path (largest <= 38 px, else the smallest).
    pub icon: Option<String>,
    pub permissions: Vec<String>,
    pub host_permissions: Vec<MatchPattern>,
    pub war: Vec<WebAccessible>,
    pub rulesets: Vec<Ruleset>,
    pub default_locale: Option<String>,
}

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Path inside the extension without a leading `/` or `./`.
pub fn clean_path(p: &str) -> String {
    let p = p.split(['?', '#']).next().unwrap_or_default();
    p.trim_start_matches("./").trim_start_matches('/').to_string()
}

impl Manifest {
    pub fn parse(raw: Value) -> Self {
        let version = raw.get("manifest_version").and_then(Value::as_u64).unwrap_or(2) as u8;
        let s = |k: &str| raw.get(k).and_then(Value::as_str).map(str::to_string);
        let pats = |v: Option<&Value>| strs(v).iter().filter_map(|p| MatchPattern::parse(p)).collect::<Vec<_>>();
        let content_scripts: Vec<ContentScript> = raw.get("content_scripts").and_then(Value::as_array).map(|a| a.iter().map(ContentScript::from_manifest).collect()).unwrap_or_default();
        let bg = raw.get("background");
        let background = if let Some(w) = bg.and_then(|b| b.get("service_worker")).and_then(Value::as_str) {
            Background::Worker(clean_path(w), bg.and_then(|b| b.get("type")).and_then(Value::as_str) == Some("module"))
        } else if let Some(p) = bg.and_then(|b| b.get("page")).and_then(Value::as_str) {
            Background::Page(clean_path(p))
        } else {
            let sc: Vec<String> = strs(bg.and_then(|b| b.get("scripts"))).iter().map(|p| clean_path(p)).collect();
            if sc.is_empty() { Background::None } else { Background::Scripts(sc) }
        };
        let action = ["action", "browser_action", "page_action"].iter().find_map(|k| raw.get(*k));
        let popup = action.and_then(|a| a.get("default_popup")).and_then(Value::as_str).filter(|p| !p.is_empty()).map(clean_path);
        let options = raw
            .get("options_ui")
            .and_then(|o| o.get("page"))
            .or_else(|| raw.get("options_page"))
            .and_then(Value::as_str)
            .map(clean_path);
        let icons = action.and_then(|a| a.get("default_icon")).cloned().or_else(|| raw.get("icons").cloned());
        let icon = match icons {
            Some(Value::String(p)) => Some(clean_path(&p)),
            Some(Value::Object(o)) => {
                let mut sizes: Vec<(u32, String)> =
                    o.iter().filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, clean_path(v.as_str()?)))).collect();
                sizes.sort();
                sizes.iter().rev().find(|(n, _)| *n <= 38).or(sizes.first()).map(|(_, p)| p.clone())
            }
            _ => None,
        };
        let perms = strs(raw.get("permissions"));
        let (mut permissions, mut host_permissions) = (Vec::new(), Vec::new());
        for p in &perms {
            match MatchPattern::parse(p) {
                Some(m) => host_permissions.push(m),
                None => permissions.push(p.clone()),
            }
        }
        host_permissions.extend(pats(raw.get("host_permissions")));
        let war = match raw.get("web_accessible_resources").and_then(Value::as_array) {
            Some(a) if a.iter().all(Value::is_string) => {
                vec![WebAccessible { resources: strs(raw.get("web_accessible_resources")).iter().map(|p| clean_path(p)).collect(), matches: Vec::new() }]
            }
            Some(a) => a
                .iter()
                .map(|w| WebAccessible {
                    resources: strs(w.get("resources")).iter().map(|p| clean_path(p)).collect(),
                    matches: pats(w.get("matches")),
                })
                .collect(),
            None => Vec::new(),
        };
        let rulesets = raw
            .get("declarative_net_request")
            .and_then(|d| d.get("rule_resources"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|r| {
                        Some(Ruleset {
                            id: r.get("id")?.as_str()?.to_string(),
                            path: clean_path(r.get("path")?.as_str()?),
                            enabled: r.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Manifest {
            version,
            name: s("name").unwrap_or_default(),
            static_scripts: content_scripts.len(),
            content_scripts,
            background,
            popup,
            options,
            action_title: action.and_then(|a| a.get("default_title")).and_then(Value::as_str).map(str::to_string),
            icon,
            permissions,
            host_permissions,
            war,
            rulesets,
            default_locale: s("default_locale"),
            raw,
        }
    }

    pub fn load(dir: &Path) -> Option<Self> {
        let bytes = std::fs::read(dir.join("manifest.json")).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok().map(Manifest::parse)
    }

    /// Whether `path` may be loaded by web pages (`page` = the page URL when known).
    pub fn web_accessible(&self, path: &str, page: Option<&str>) -> bool {
        let path = clean_path(path);
        self.war.iter().any(|w| {
            w.resources.iter().any(|r| glob(&clean_path(r), &path))
                && (w.matches.is_empty() || page.is_none_or(|p| w.matches.iter().any(|m| m.matches(p))))
        })
    }

    /// Whether the extension may read pages at `url` without CORS (host permissions or
    /// content-script matches, as Chrome grants both).
    pub fn has_host(&self, url: &str) -> bool {
        self.host_patterns().any(|m| m.matches(url))
    }

    /// Host permissions plus the manifest's content-script matches (not registered scripts).
    fn host_patterns(&self) -> impl Iterator<Item = &MatchPattern> {
        self.host_permissions.iter().chain(self.content_scripts[..self.static_scripts].iter().flat_map(|c| c.matches.iter()))
    }

    /// Adds scripts registered with `chrome.scripting.registerContentScripts` (Chrome format),
    /// limited to the hosts the extension has access to.
    pub fn add_registered(&mut self, list: &[Value]) {
        let limit: Vec<MatchPattern> = self.host_patterns().cloned().collect();
        self.content_scripts.extend(list.iter().map(|c| ContentScript { host_limit: Some(limit.clone()), ..ContentScript::from_registered(c) }));
    }

    /// Readable permission lines for the install question.
    /// What this version may do that `old` could not: new sites (host permissions and content scripts) or
    /// permissions with a line in [`Self::permission_summary`]. Empty = no new rights.
    pub fn new_rights(&self, old: &Manifest) -> Vec<String> {
        let hosts = |m: &Manifest| -> Vec<String> {
            m.host_permissions.iter().chain(m.content_scripts.iter().flat_map(|c| c.matches.iter())).map(|p| p.host.clone()).collect()
        };
        let had = hosts(old);
        let covered = |h: &String| {
            had.iter().any(|o| o.is_empty() || o == h || o.strip_prefix("*.").is_some_and(|d| !h.is_empty() && (h.trim_start_matches("*.") == d || h.ends_with(&format!(".{d}")))))
        };
        let sites = hosts(self).iter().any(|h| !covered(h));
        let before = old.permission_summary();
        self.permission_summary()
            .into_iter()
            .filter(|l| if l.starts_with("Read and change all your data on") || l.starts_with("Read and change your data on") { sites } else { !before.contains(l) })
            .collect()
    }

    pub fn permission_summary(&self) -> Vec<String> {
        let mut out = Vec::new();
        let all = self.host_permissions.iter().any(|m| m.host.is_empty())
            || self.content_scripts.iter().any(|c| c.matches.iter().any(|m| m.host.is_empty()));
        if all {
            out.push("Read and change all your data on all websites".to_string());
        } else {
            let mut hosts: Vec<String> = self
                .host_permissions
                .iter()
                .chain(self.content_scripts.iter().flat_map(|c| c.matches.iter()))
                .map(|m| m.host.trim_start_matches("*.").to_string())
                .filter(|h| !h.is_empty())
                .collect();
            hosts.sort();
            hosts.dedup();
            if !hosts.is_empty() {
                let shown: Vec<_> = hosts.iter().take(4).cloned().collect();
                let more = if hosts.len() > 4 { format!(" and {} more", hosts.len() - 4) } else { String::new() };
                out.push(format!("Read and change your data on {}{more}", shown.join(", ")));
            }
        }
        for p in &self.permissions {
            let line = match p.as_str() {
                "tabs" => "Read your browsing history (open tab addresses)",
                "history" => "Read and change your browsing history",
                "bookmarks" => "Read and change your bookmarks",
                "downloads" => "Manage your downloads",
                "clipboardRead" => "Read data you copy and paste",
                "clipboardWrite" => "Change data you copy and paste",
                "notifications" => "Show notifications",
                "cookies" => "Read and change cookies",
                "declarativeNetRequest" | "declarativeNetRequestWithHostAccess" => "Block content on any page",
                "webRequest" => "Watch your network requests",
                "nativeMessaging" => "Talk to programs on your computer",
                "management" => "Manage your apps and extensions",
                "proxy" => "Change your proxy settings",
                "privacy" => "Change privacy settings",
                "geolocation" => "Detect your location",
                "identity" | "identity.email" => "Know your email address",
                _ => continue,
            };
            out.push(line.to_string());
        }
        out.dedup();
        out
    }
}

// ---------------------------------------------------------------- support level (macOS runtime)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Supported,
    Partly,
    NotSupported,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Supported => "Supported",
            Level::Partly => "Partly supported",
            Level::NotSupported => "Not supported",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Level::Supported => "supported",
            Level::Partly => "partly",
            Level::NotSupported => "unsupported",
        }
    }
}

/// Permissions Ferrow's runtime implements.
const FULL: &[&str] = &[
    "storage", "unlimitedStorage", "alarms", "activeTab", "tabs", "scripting", "i18n", "declarativeNetRequest",
    "declarativeNetRequestWithHostAccess", "clipboardWrite", "clipboardRead",
];
/// Permissions whose API is missing; the extension still loads.
const PARTIAL: &[(&str, &str)] = &[
    ("contextMenus", "right-click menu items (chrome.contextMenus)"),
    ("menus", "right-click menu items (chrome.menus)"),
    ("notifications", "notifications"),
    ("fontSettings", "font settings"),
    ("offscreen", "offscreen documents"),
    ("identity", "sign-in (chrome.identity)"),
    ("sidePanel", "side panel"),
    ("downloads", "downloads API"),
    ("history", "history API"),
    ("bookmarks", "bookmarks API"),
    ("cookies", "cookies API"),
    ("webNavigation", "navigation events (chrome.webNavigation)"),
    ("webRequest", "request events (chrome.webRequest)"),
    ("tts", "text to speech (chrome.tts)"),
    ("idle", "idle detection"),
    ("management", "extension management"),
    ("declarativeNetRequestFeedback", "blocked-request feedback"),
    ("userScripts", "user scripts API"),
    ("privacy", "privacy settings"),
    ("search", "search API"),
    ("sessions", "sessions API"),
    ("topSites", "top sites"),
    ("tabGroups", "tab groups"),
    ("debugger", "debugger API"),
    ("power", "power API"),
    ("system.display", "display info"),
    ("geolocation", "geolocation"),
];
/// Without these the extension cannot do its main job.
const BREAKING: &[(&str, &str)] = &[
    ("webRequestBlocking", "blocking network requests (webRequestBlocking)"),
    ("proxy", "proxy settings"),
    ("nativeMessaging", "talking to a native app"),
    ("vpnProvider", "VPN"),
    ("ttsEngine", "speech engine"),
    ("input", "input methods"),
];

/// Support of an extension in Ferrow's macOS runtime and what is missing.
pub fn support(m: &Manifest) -> (Level, Vec<String>) {
    let mut missing = Vec::new();
    let mut level = Level::Supported;
    for p in &m.permissions {
        if let Some((_, what)) = BREAKING.iter().find(|(k, _)| k == p) {
            missing.push((*what).to_string());
            level = Level::NotSupported;
        } else if let Some((_, what)) = PARTIAL.iter().find(|(k, _)| k == p) {
            missing.push((*what).to_string());
            if level == Level::Supported {
                level = Level::Partly;
            }
        } else if !FULL.contains(&p.as_str()) && !p.starts_with("declarativeNetRequest") {
            missing.push(format!("permission \"{p}\""));
            if level == Level::Supported {
                level = Level::Partly;
            }
        }
    }
    let r = &m.raw;
    for (k, what, breaking) in [
        ("devtools_page", "developer tools page", false),
        ("chrome_url_overrides", "new tab / page overrides", false),
        ("side_panel", "side panel", false),
        ("commands", "keyboard shortcuts (chrome.commands)", false),
        ("omnibox", "address bar keyword", false),
        ("externally_connectable", "messages from websites", false),
        ("chrome_settings_overrides", "search engine / home page overrides", false),
        ("theme", "browser themes", true),
        ("tts_engine", "speech engine", true),
        ("input_components", "input methods", true),
    ] {
        if r.get(k).is_some() {
            missing.push(what.to_string());
            if breaking {
                level = Level::NotSupported;
            } else if level == Level::Supported {
                level = Level::Partly;
            }
        }
    }
    if m.version >= 3 && r.get("background").and_then(|b| b.get("service_worker")).is_some() {
        // A worker runs as a dedicated web worker: no `fetch` events, no `clients`.
    }
    // Nothing Ferrow can run: no content scripts, popup, background or rules.
    let runs_something =
        !m.content_scripts.is_empty() || m.popup.is_some() || m.background != Background::None || !m.rulesets.is_empty() || m.options.is_some();
    if !runs_something {
        level = Level::NotSupported;
        missing.push("nothing Ferrow can run (no scripts, popup or rules)".into());
    }
    missing.dedup();
    (level, missing)
}

// ---------------------------------------------------------------- i18n

/// `_locales/<lang>/messages.json` merged: the UI language first, then the default locale.
pub fn messages(dir: &Path, default_locale: Option<&str>, ui_lang: &str) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    let lang = ui_lang.replace('-', "_");
    let base = lang.split('_').next().unwrap_or_default().to_string();
    let mut order = vec![default_locale.unwrap_or("en").to_string()];
    if base != order[0] {
        order.push(base.clone());
    }
    if lang != base && lang != order[0] {
        order.push(lang.clone());
    }
    // Later locales win: default, then language, then language_region.
    for l in order {
        let p = dir.join("_locales").join(&l).join("messages.json");
        let Ok(bytes) = std::fs::read(&p) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        let Ok(Value::Object(o)) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else { continue };
        for (k, v) in o {
            out.insert(k.to_lowercase(), v);
        }
    }
    out
}

/// Replaces `__MSG_name__` in `s` (CSS files, manifest strings).
pub fn localize(s: &str, msgs: &HashMap<String, Value>, ext_id: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("__MSG_") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 6..];
        match after.find("__") {
            Some(j) => {
                let key = &after[..j];
                let v = if key == "@@extension_id" {
                    Some(ext_id.to_string())
                } else {
                    msgs.get(&key.to_lowercase()).and_then(|m| m.get("message")).and_then(Value::as_str).map(str::to_string)
                };
                match v {
                    Some(v) => out.push_str(&v),
                    None => out.push_str(&rest[i..i + 6 + j + 2]),
                }
                rest = &after[j + 2..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------- declarativeNetRequest

/// One `declarativeNetRequest` rule as an Adblock-style filter line (the WebKit conversion in
/// `webkit.rs` takes it from there). `None` = an action Ferrow cannot map (redirect,
/// modifyHeaders, upgradeScheme) or a rule without a usable condition.
pub fn dnr_filter(rule: &Value) -> Option<Vec<String>> {
    let action = rule.get("action")?.get("type")?.as_str()?;
    let prefix = match action {
        "block" => "",
        "allow" | "allowAllRequests" => "@@",
        _ => return None,
    };
    let c = rule.get("condition").cloned().unwrap_or(json!({}));
    let mut opts: Vec<String> = Vec::new();
    let types = |k: &str| strs(c.get(k));
    let map_type = |t: &str| -> Option<&'static str> {
        Some(match t {
            "main_frame" => "document",
            "sub_frame" => "subdocument",
            "stylesheet" => "stylesheet",
            "script" => "script",
            "image" => "image",
            "font" => "font",
            "object" => "object",
            "xmlhttprequest" => "xmlhttprequest",
            "ping" => "ping",
            "media" => "media",
            "websocket" => "websocket",
            "other" | "csp_report" | "webtransport" | "webbundle" => "other",
            _ => return None,
        })
    };
    for t in types("resourceTypes") {
        if let Some(t) = map_type(&t) {
            opts.push(t.into());
        }
    }
    if action == "allowAllRequests" && opts.is_empty() {
        opts.push("document".into());
    }
    for t in types("excludedResourceTypes") {
        if let Some(t) = map_type(&t) {
            opts.push(format!("~{t}"));
        }
    }
    let mut domains: Vec<String> = types("initiatorDomains");
    domains.extend(types("domains"));
    let mut excluded = types("excludedInitiatorDomains");
    excluded.extend(types("excludedDomains"));
    if !domains.is_empty() || !excluded.is_empty() {
        let d: Vec<String> = domains.into_iter().chain(excluded.into_iter().map(|d| format!("~{d}"))).collect();
        opts.push(format!("domain={}", d.join("|")));
    }
    match c.get("domainType").and_then(Value::as_str) {
        Some("thirdParty") => opts.push("third-party".into()),
        Some("firstParty") => opts.push("~third-party".into()),
        _ => {}
    }
    if c.get("isUrlFilterCaseSensitive").and_then(Value::as_bool) == Some(true) {
        opts.push("match-case".into());
    }
    let opt = if opts.is_empty() { String::new() } else { format!("${}", opts.join(",")) };
    let mut patterns: Vec<String> = Vec::new();
    if let Some(u) = c.get("urlFilter").and_then(Value::as_str) {
        // A filter that looks like a regex literal would be read as one: anchor it.
        patterns.push(if u.starts_with('/') && u.ends_with('/') && u.len() > 1 { format!("*{u}") } else { u.to_string() });
    } else if let Some(r) = c.get("regexFilter").and_then(Value::as_str) {
        patterns.push(format!("/{r}/"));
    } else {
        let req = types("requestDomains");
        if req.is_empty() {
            if prefix.is_empty() && opts.is_empty() {
                return None; // "block everything" is never meant literally
            }
            patterns.push("*".into());
        } else {
            patterns.extend(req.iter().map(|d| format!("||{d}^")));
        }
    }
    Some(patterns.into_iter().map(|p| format!("{prefix}{p}{opt}")).collect())
}

/// Filter lines of a ruleset file (JSON array of rules) and how many rules were skipped.
pub fn dnr_ruleset(json_text: &str) -> (Vec<String>, usize) {
    let Ok(Value::Array(rules)) = serde_json::from_str::<Value>(json_text.trim_start_matches('\u{feff}')) else { return (Vec::new(), 0) };
    let (mut lines, mut skipped) = (Vec::new(), 0);
    for r in &rules {
        match dnr_filter(r) {
            Some(l) => lines.extend(l),
            None => skipped += 1,
        }
    }
    (lines, skipped)
}

// ---------------------------------------------------------------- Web Store updates

/// Chrome version the Web Store is told (it serves the newest package that version can run).
pub const DEFAULT_CHROME_MAJOR: u32 = 159;

/// Chrome major version from a user agent (`Chrome/131.0...`), if any.
pub fn chrome_major(ua: &str) -> Option<u32> {
    let i = ua.find("Chrome/")? + 7;
    ua[i..].split('.').next()?.parse().ok()
}

/// CRX download URL of a Web Store id for a Chrome major version.
pub fn download_url(id: &str, major: u32) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion={major}.0.0.0&acceptformat=crx3&x=id%3D{id}%26uc"
    )
}

/// Update check URL: the server answers XML with the newest version for `version`.
pub fn update_check_url(id: &str, version: &str, major: u32) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=updatecheck&prodversion={major}.0.0.0&acceptformat=crx3&x=id%3D{id}%26v%3D{version}%26uc"
    )
}

/// `(version, codebase)` of an `<updatecheck status="ok">` answer; `None` = no update.
pub fn parse_update_check(xml: &str) -> Option<(String, String)> {
    let i = xml.find("<updatecheck")?;
    let tag = &xml[i..i + xml[i..].find('>')?];
    let attr = |name: &str| -> Option<String> {
        let k = format!(" {name}=\"");
        let s = tag.find(&k)? + k.len();
        Some(tag[s..s + tag[s..].find('"')?].replace("&amp;", "&"))
    };
    if attr("status").as_deref() != Some("ok") {
        return None;
    }
    Some((attr("version")?, attr("codebase")?))
}

/// Chrome version ordering ("1.10" > "1.9").
pub fn newer(a: &str, b: &str) -> bool {
    let p = |s: &str| s.split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (x, y) = (p(a), p(b));
    for i in 0..x.len().max(y.len()) {
        let (u, v) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if u != v {
            return u > v;
        }
    }
    false
}

/// Content type of an extension file by its name.
pub fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

/// A file inside `dir` for an extension URL path; `None` for traversal or a missing file.
pub fn resolve(dir: &Path, path: &str) -> Option<PathBuf> {
    let p = clean_path(&percent_decode(path));
    if p.split('/').any(|s| s == ".." || s.contains('\\') || s.contains(':')) {
        return None;
    }
    let full = dir.join(if p.is_empty() { "index.html" } else { &p });
    let canon = full.canonicalize().ok()?;
    let root = dir.canonicalize().ok()?;
    (canon.starts_with(&root) && canon.is_file()).then_some(canon)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_check_real_answer() {
        // Shape of the Web Store answer (2026-12-20): attributes before status, &amp; in URLs.
        let ok = r#"<gupdate protocol="2.0"><app appid="x" status="ok"><updatecheck _esbAllowlist="true" codebase="https://clients2.googleusercontent.com/crx/blobs/A/X_4_9_135_0.crx?a=1&amp;b=2" fp="1.0b" hash_sha256="0b" protocol="3.1" size="1" status="ok" version="4.9.135"/></app></gupdate>"#;
        assert_eq!(parse_update_check(ok), Some(("4.9.135".into(), "https://clients2.googleusercontent.com/crx/blobs/A/X_4_9_135_0.crx?a=1&b=2".into())));
        assert_eq!(parse_update_check(r#"<app status="ok"><updatecheck _esbAllowlist="true" status="noupdate"/></app>"#), None);
    }

    #[test]
    fn an_update_that_wants_more_is_noticed() {
        let m = |v: Value| Manifest::parse(v);
        let old = m(json!({"manifest_version": 3, "name": "a", "permissions": ["storage"], "host_permissions": ["https://*.example.com/*"]}));
        let same = m(json!({"manifest_version": 3, "name": "a", "permissions": ["storage"], "host_permissions": ["https://www.example.com/*"]}));
        assert!(same.new_rights(&old).is_empty());
        let all = m(json!({"manifest_version": 3, "name": "a", "permissions": ["storage"], "host_permissions": ["<all_urls>"]}));
        assert_eq!(all.new_rights(&old).len(), 1);
        assert!(old.new_rights(&all).is_empty());
        let other = m(json!({"manifest_version": 3, "name": "a", "permissions": ["storage"], "host_permissions": ["https://*.example.com/*", "https://bank.test/*"]}));
        assert!(!other.new_rights(&old).is_empty());
    }

    #[test]
    fn registered_content_scripts() {
        let c = ContentScript::from_registered(&json!({"id": "css-specific", "matches": ["https://*.example.com/*"], "excludeMatches": ["https://a.example.com/*"], "js": ["/js/x.js"], "runAt": "document_start", "allFrames": true, "world": "ISOLATED"}));
        assert_eq!(c.js, vec!["js/x.js"]);
        assert_eq!(c.run_at, RunAt::Start);
        assert!(c.all_frames && !c.main_world);
        assert!(c.applies("https://b.example.com/p") && !c.applies("https://a.example.com/p"));
        let d = ContentScript::from_registered(&json!({"id": "x", "matches": ["<all_urls>"], "js": ["m.js"], "world": "MAIN"}));
        assert!(d.main_world && d.run_at == RunAt::Idle && !d.all_frames);
        // A registered <all_urls> script must not widen the extension's host access.
        let mut m = Manifest::parse(json!({"manifest_version": 3, "name": "a", "permissions": ["scripting"], "host_permissions": ["https://example.com/*"]}));
        m.add_registered(&[json!({"id": "all", "matches": ["<all_urls>"], "js": ["a.js"]})]);
        assert!(!m.has_host("https://other.test/"));
        assert!(m.has_host("https://example.com/x"));
        let r = &m.content_scripts[m.static_scripts];
        assert!(r.applies("https://example.com/x") && !r.applies("https://other.test/"));
        assert_eq!(r.js_guard()["h"].as_array().map(Vec::len), Some(1));
        let none = Manifest::parse(json!({"manifest_version": 3, "name": "b", "permissions": ["scripting"]}));
        let mut none = none;
        none.add_registered(&[json!({"id": "all", "matches": ["<all_urls>"], "js": ["a.js"]})]);
        assert!(!none.content_scripts[0].applies("https://example.com/"));
    }

    #[test]
    fn match_patterns() {
        let m = |p: &str, u: &str| MatchPattern::parse(p).unwrap().matches(u);
        assert!(m("<all_urls>", "https://a.com/x"));
        assert!(m("<all_urls>", "file:///Users/x.html"));
        assert!(!m("<all_urls>", "ferrow://settings/"));
        assert!(m("*://*.youtube.com/*", "https://www.youtube.com/watch?v=1"));
        assert!(m("*://*.youtube.com/*", "https://youtube.com/"));
        assert!(!m("*://*.youtube.com/*", "https://notyoutube.com/"));
        assert!(m("*://youtube.com/*", "http://youtube.com"));
        assert!(!m("https://*/*", "http://a.com/"));
        assert!(m("https://a.com/foo*", "https://a.com/foobar?x=1"));
        assert!(!m("https://a.com/foo*", "https://a.com/bar"));
        assert!(m("*://*/*", "https://user@a.com:8443/p"));
        assert!(MatchPattern::parse("https://a*.com/*").is_none());
        assert!(MatchPattern::parse("chrome://*/*").is_none());
    }

    #[test]
    fn js_regex_shape() {
        let r = MatchPattern::parse("*://*.youtube.com/*").unwrap().js_regex();
        assert!(r.starts_with("^(?:https?|wss?)://"), "{r}");
        assert!(r.contains("youtube\\.com"), "{r}");
        assert_eq!(glob_js_regex("*a?b*"), "^.*a.b.*$");
    }

    fn manifest() -> Manifest {
        Manifest::parse(json!({
            "manifest_version": 3, "name": "T", "version": "1.0",
            "permissions": ["storage", "contextMenus", "https://api.example.com/*"],
            "host_permissions": ["*://*.example.org/*"],
            "background": {"service_worker": "/bg.js", "type": "module"},
            "action": {"default_popup": "./popup.html", "default_icon": {"16": "i16.png", "32": "i32.png", "48": "i48.png"}},
            "options_ui": {"page": "opt.html"},
            "content_scripts": [{"matches": ["*://*.example.org/*"], "exclude_matches": ["*://*.example.org/skip*"], "js": ["/a.js", "b.js"], "css": ["c.css"], "run_at": "document_start", "all_frames": true}],
            "web_accessible_resources": [{"resources": ["img/*", "x.html"], "matches": ["*://*.example.org/*"]}],
            "declarative_net_request": {"rule_resources": [{"id": "r1", "path": "rules.json", "enabled": true}]}
        }))
    }

    #[test]
    fn parses_manifest() {
        let m = manifest();
        assert_eq!(m.background, Background::Worker("bg.js".into(), true));
        assert_eq!(m.popup.as_deref(), Some("popup.html"));
        assert_eq!(m.options.as_deref(), Some("opt.html"));
        assert_eq!(m.icon.as_deref(), Some("i32.png"));
        assert_eq!(m.permissions, vec!["storage", "contextMenus"]);
        assert_eq!(m.host_permissions.len(), 2);
        let cs = &m.content_scripts[0];
        assert_eq!((cs.js.clone(), cs.run_at, cs.all_frames), (vec!["a.js".to_string(), "b.js".to_string()], RunAt::Start, true));
        assert!(cs.applies("https://www.example.org/page"));
        assert!(!cs.applies("https://www.example.org/skip/1"));
        assert!(m.web_accessible("img/a.png", Some("https://example.org/")));
        assert!(!m.web_accessible("img/a.png", Some("https://evil.com/")));
        assert!(!m.web_accessible("secret.js", None));
        assert!(m.has_host("https://api.example.com/v1"));
        assert!(!m.has_host("https://other.com/"));
        assert_eq!(m.rulesets[0].path, "rules.json");
        let (level, missing) = support(&m);
        assert_eq!(level, Level::Partly);
        assert!(missing.iter().any(|s| s.contains("contextMenus")), "{missing:?}");
        assert!(m.permission_summary().iter().any(|s| s.contains("example.org")));
    }

    #[test]
    fn support_levels() {
        let ok = Manifest::parse(json!({"manifest_version": 3, "name": "a", "permissions": ["storage", "alarms"], "content_scripts": [{"matches": ["<all_urls>"], "js": ["a.js"]}]}));
        assert_eq!(support(&ok).0, Level::Supported);
        let bad = Manifest::parse(json!({"manifest_version": 2, "name": "a", "permissions": ["webRequest", "webRequestBlocking", "<all_urls>"], "background": {"scripts": ["b.js"]}}));
        assert_eq!(support(&bad).0, Level::NotSupported);
        let theme = Manifest::parse(json!({"manifest_version": 3, "name": "a", "theme": {}}));
        assert_eq!(support(&theme).0, Level::NotSupported);
        assert!(ok.permission_summary()[0].contains("all websites"));
    }

    #[test]
    fn dnr_rules() {
        let f = |v: Value| dnr_filter(&v);
        assert_eq!(f(json!({"id":1,"action":{"type":"block"},"condition":{"urlFilter":"||ads.com^","resourceTypes":["script","image"]}})), Some(vec!["||ads.com^$script,image".to_string()]));
        assert_eq!(
            f(json!({"id":2,"action":{"type":"allow"},"condition":{"urlFilter":"||ads.com/ok","initiatorDomains":["a.com"],"excludedInitiatorDomains":["b.a.com"],"domainType":"thirdParty"}})),
            Some(vec!["@@||ads.com/ok$domain=a.com|~b.a.com,third-party".to_string()])
        );
        assert_eq!(f(json!({"id":3,"action":{"type":"block"},"condition":{"requestDomains":["x.com","y.com"]}})), Some(vec!["||x.com^".to_string(), "||y.com^".to_string()]));
        assert_eq!(f(json!({"id":4,"action":{"type":"redirect","redirect":{"url":"https://a"}},"condition":{"urlFilter":"x"}})), None);
        assert_eq!(f(json!({"id":5,"action":{"type":"block"},"condition":{"regexFilter":"^https://a\\.com/\\d+"}})), Some(vec!["/^https://a\\.com/\\d+/".to_string()]));
        assert_eq!(f(json!({"id":6,"action":{"type":"block"},"condition":{}})), None);
        let (lines, skipped) = dnr_ruleset(r#"[{"id":1,"action":{"type":"block"},"condition":{"urlFilter":"||a.com^"}},{"id":2,"action":{"type":"modifyHeaders"},"condition":{}}]"#);
        assert_eq!((lines.len(), skipped), (1, 1));
    }

    #[test]
    fn updates_and_versions() {
        let xml = r#"<?xml version="1.0"?><gupdate xmlns="http://www.google.com/update2/response" protocol="2.0"><app appid="abc" status="ok"><updatecheck codebase="https://edge.example/x.crx?a=1&amp;b=2" fp="1" hash_sha256="00" size="10" status="ok" version="4.9.136"/></app></gupdate>"#;
        assert_eq!(parse_update_check(xml), Some(("4.9.136".into(), "https://edge.example/x.crx?a=1&b=2".into())));
        assert_eq!(parse_update_check(r#"<app><updatecheck status="noupdate"/></app>"#), None);
        assert!(newer("1.10", "1.9"));
        assert!(!newer("1.0", "1.0.0"));
        assert!(newer("2026.1218.1630", "2026.1201.1"));
        assert_eq!(chrome_major("Mozilla/5.0 ... Chrome/131.0.6778.86 Safari/537.36 Edg/131.0"), Some(131));
        assert_eq!(chrome_major("Mozilla/5.0 (Macintosh) AppleWebKit/605.1.15 Safari/605.1.15"), None);
        assert!(download_url("abc", 140).contains("prodversion=140.0.0.0"));
    }

    #[test]
    fn i18n_and_files() {
        let dir = std::env::temp_dir().join(format!("ferrow-ext-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("_locales/en"));
        let _ = std::fs::create_dir_all(dir.join("_locales/de"));
        std::fs::write(dir.join("_locales/en/messages.json"), r#"{"appName":{"message":"Hello"},"other":{"message":"O"}}"#).unwrap();
        std::fs::write(dir.join("_locales/de/messages.json"), "\u{feff}{\"appName\":{\"message\":\"Hallo\"}}").unwrap();
        std::fs::write(dir.join("a b.css"), "x").unwrap();
        let m = messages(&dir, Some("en"), "de-DE");
        assert_eq!(m["appname"]["message"], "Hallo");
        assert_eq!(m["other"]["message"], "O");
        assert_eq!(localize("url(chrome-extension://__MSG_@@extension_id__/i.png) __MSG_appName__ __MSG_x__", &m, "id1"), "url(chrome-extension://id1/i.png) Hallo __MSG_x__");
        assert!(resolve(&dir, "/a%20b.css").is_some());
        assert!(resolve(&dir, "/../etc/passwd").is_none());
        assert!(resolve(&dir, "missing.js").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
