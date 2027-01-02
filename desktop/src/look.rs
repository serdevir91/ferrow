//! Customizable desktop look: tab bar side, sidebar, panel, theme and colours.
//! Saved as `ui.json` in the data folder. The current theme style is kept in a static so the
//! `ferrow://` protocol handler can inject it into every internal page it serves.

use std::path::Path;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

use crate::layout::{Edge, TabSide};

pub const DEFAULT_ACCENT: &str = "#38BDF8";
/// Accent presets, same set as Android `Palette.ACCENTS`.
pub const PRESETS: [(&str, &str); 7] = [
    ("Sky", "#38BDF8"),
    ("Orange", "#FF7A1A"),
    ("Blue", "#3D8BFF"),
    ("Green", "#2DBE6C"),
    ("Purple", "#9B6BFF"),
    ("Red", "#FF4D5E"),
    ("Teal", "#14B8A6"),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebPanel {
    pub id: u32,
    pub url: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub tabs: TabSide,
    /// Sidebar strip edge; `None` = off.
    pub sidebar: Option<Edge>,
    /// Open panel ("bookmarks", "history", "downloads", "profiles", "notes", "add", "web:<id>"); empty = closed.
    pub panel: String,
    pub panel_width: f64,
    pub tab_width: f64,
    /// "system", "light" or "dark".
    pub theme: String,
    /// `#RRGGBB`.
    pub accent: String,
    /// Optional chrome background `#RRGGBB`; empty = theme default.
    pub chrome_bg: String,
    pub web_panels: Vec<WebPanel>,
    /// Settings > AI agents: local MCP bridge answers tool calls.
    pub ai_agents: bool,
    /// The web AI of "Ask AI about this page" (`ask_ai.rs`).
    pub ask_ai: String,
    /// Address bar searches: an id of `address::ENGINES`, or "custom" with `custom_search`.
    pub search_engine: String,
    /// Own search address with `%s`; empty = none.
    pub custom_search: String,
    /// "Inspect Element" and the engine's developer tools in tabs.
    pub dev_tools: bool,
    /// PDFs open in Ferrow's own viewer (`pdf.rs`), else in the engine's.
    pub pdf_viewer: bool,
    /// The default-browser question was shown once.
    pub default_asked: bool,
    /// Translucent window (macOS vibrancy, Windows 11 Mica) behind the chrome. Read at start.
    pub glass: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            tabs: TabSide::Top,
            sidebar: Some(Edge::Left),
            panel: String::new(),
            panel_width: 320.0,
            tab_width: crate::layout::VTABS,
            theme: "system".into(),
            accent: DEFAULT_ACCENT.into(),
            chrome_bg: String::new(),
            web_panels: Vec::new(),
            // Mac App Store: off until the owner turns it on (review notes say so).
            ai_agents: !cfg!(feature = "mas"),
            ask_ai: "claude".into(),
            search_engine: "google".into(),
            custom_search: String::new(),
            dev_tools: false,
            pdf_viewer: true,
            default_asked: false,
            glass: true,
        }
    }
}

impl Prefs {
    pub fn load(path: &Path) -> Prefs {
        let mut p: Prefs = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        p.sanitize();
        p
    }

    pub fn save(&self, path: &Path) {
        if let Ok(j) = serde_json::to_string_pretty(self) {
            let _ = crate::system::write_atomic(path, j.as_bytes());
        }
    }

    /// Repairs values a hand-edited or older file may carry.
    pub fn sanitize(&mut self) {
        self.accent = parse_hex(&self.accent).map(hex).unwrap_or_else(|| DEFAULT_ACCENT.into());
        self.chrome_bg = parse_hex(&self.chrome_bg).map(hex).unwrap_or_default();
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".into();
        }
        if !crate::ask_ai::known(&self.ask_ai) {
            self.ask_ai = "claude".into();
        }
        self.custom_search = crate::address::custom_template(&self.custom_search).unwrap_or_default();
        if !crate::address::known_engine(&self.search_engine) && (self.search_engine != "custom" || self.custom_search.is_empty()) {
            self.search_engine = "google".into();
        }
        self.panel_width = if self.panel_width.is_finite() { self.panel_width.clamp(crate::layout::PANEL_MIN, crate::layout::PANEL_MAX) } else { 320.0 };
        self.tab_width = if self.tab_width.is_finite() { self.tab_width.clamp(crate::layout::VTABS_MIN, crate::layout::VTABS_MAX) } else { crate::layout::VTABS };
        if self.sidebar.is_none() {
            self.panel.clear();
        }
    }

    /// Applies one setting from the settings page (`key`, `value` strings). Returns false for an unknown key.
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        match key {
            "tabs" => match serde_json::from_value::<TabSide>(serde_json::Value::String(value.into())) {
                Ok(t) => self.tabs = t,
                Err(_) => return false,
            },
            "sidebar" => {
                self.sidebar = match value {
                    "left" => Some(Edge::Left),
                    "right" => Some(Edge::Right),
                    _ => None,
                }
            }
            "theme" => self.theme = value.into(),
            "accent" => self.accent = value.into(),
            "chromeBg" => self.chrome_bg = value.into(),
            "aiAgents" => self.ai_agents = value == "true",
            "askAi" => self.ask_ai = value.into(),
            "glass" => self.glass = value == "true",
            "devTools" => self.dev_tools = value == "true",
            "pdfViewer" => self.pdf_viewer = value == "true",
            "searchEngine" => self.search_engine = value.into(),
            // A valid own address is also the one that gets used.
            "customSearch" => {
                self.custom_search = value.into();
                if crate::address::custom_template(value).is_some() {
                    self.search_engine = "custom".into();
                }
            }
            _ => return false,
        }
        self.sanitize();
        true
    }

    /// Name of the search engine in use, for "Search with …".
    pub fn engine_name(&self) -> String {
        crate::address::ENGINES.iter().find(|e| e.0 == self.search_engine).map_or("your search engine", |e| e.1).into()
    }

    /// State sent to the chrome and the internal pages.
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "tabs": self.tabs, "sidebar": self.sidebar, "panel": self.panel, "theme": self.theme,
            "accent": self.accent, "onAccent": on_accent(&self.accent), "chromeBg": self.chrome_bg,
            "chromeFg": if self.chrome_bg.is_empty() { "" } else { on_background(&self.chrome_bg) },
            "webPanels": self.web_panels, "aiAgents": self.ai_agents, "askAi": self.ask_ai, "searchEngine": self.search_engine, "customSearch": self.custom_search, "devTools": self.dev_tools, "pdfViewer": self.pdf_viewer,
            "engines": crate::address::ENGINES.iter().map(|(id, name, _)| serde_json::json!({"id": id, "name": name})).collect::<Vec<_>>(), "glass": self.glass, "glassMode": glass_mode(), "presets": PRESETS.iter().map(|(n, c)| serde_json::json!({"name": n, "color": c})).collect::<Vec<_>>(),
        })
    }
}

pub fn parse_hex(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

fn hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Text colour on an accent fill, the exact Android `Palette.onAccent` rule (YIQ brightness).
pub fn on_accent(accent: &str) -> &'static str {
    let (r, g, b) = parse_hex(accent).unwrap_or((0x38, 0xBD, 0xF8));
    if r as u32 * 299 + g as u32 * 587 + b as u32 * 114 > 153_000 { "#0B1220" } else { "#FFFFFF" }
}

/// Main text colour on a custom chrome background (same rule, softer near-white).
pub fn on_background(bg: &str) -> &'static str {
    if on_accent(bg) == "#FFFFFF" { "#ECEEF1" } else { "#1B1D21" }
}

static STYLE: RwLock<String> = RwLock::new(String::new());

/// Shared motion and glass base for every internal page: registered colour tokens (so theme and
/// accent changes crossfade), spring easings, hover/press transitions, reduced motion. Only
/// zero-specificity rules (`:where`), so a page's own styles always win.
pub const MOTION_CSS: &str = include_str!("motion.css");
/// Motion helpers of the pages (`window.Motion`); the nonce is for the new tab page's CSP (`home.rs`).
const MOTION_JS: &str = include_str!("motion.js");

static THEME: RwLock<String> = RwLock::new(String::new());
/// Search address with `%s` of the current look.
static SEARCH: RwLock<String> = RwLock::new(String::new());

pub fn search_template() -> String {
    SEARCH.read().map(|t| t.clone()).ok().filter(|t| !t.is_empty()).unwrap_or_else(|| crate::address::template("google").into())
}

/// Theme pref of the current look ("system", "light", "dark").
pub fn current_theme() -> String {
    THEME.read().map(|t| t.clone()).unwrap_or_default()
}

/// `glass` pref at start (the chrome webviews are built transparent or not once).
static GLASS_WANTED: AtomicBool = AtomicBool::new(true);
/// 0 = not decided yet, 1 = native backdrop under transparent chrome, 2 = CSS only.
static GLASS: AtomicU8 = AtomicU8::new(0);

/// Whether the chrome should try a native backdrop (pref on, `FERROW_GLASS` not `0`).
pub fn glass_wanted() -> bool {
    !cfg!(feature = "mas") && GLASS_WANTED.load(Ordering::Relaxed) && std::env::var("FERROW_GLASS").map_or(true, |v| v != "0")
}

pub fn set_native_glass(on: bool) {
    GLASS.store(if on { 1 } else { 2 }, Ordering::Relaxed);
}

/// "native" (system backdrop shows through the chrome) or "css" (opaque gradient chrome).
pub fn glass_mode() -> &'static str {
    if GLASS.load(Ordering::Relaxed) == 1 { "native" } else { "css" }
}

/// CSS for the internal pages (settings, stats, extensions, home, panels): accent, text on accent
/// and, for a fixed theme, the full palette (overrides the pages' own `prefers-color-scheme` rules).
pub fn page_css(p: &Prefs) -> String {
    let (r, g, b) = parse_hex(&p.accent).unwrap_or((0x38, 0xBD, 0xF8));
    let mut css = String::from(MOTION_CSS);
    css.push_str(&format!(
        ":root{{--accent:{};--on-accent:{};--soft:rgba({r},{g},{b},.14)}}",
        p.accent,
        on_accent(&p.accent)
    ));
    match p.theme.as_str() {
        "light" => css.push_str(":root{--bg:#f4f1ec;--card:#fff;--fg:#1d2024;--muted:#6b7079;--line:#e3ded6;--track:#ece7df;color-scheme:light}"),
        "dark" => css.push_str(":root{--bg:#101215;--card:#1b1e22;--fg:#eceef1;--muted:#8a9099;--line:#2a2e34;--track:#262a30;color-scheme:dark}"),
        _ => css.push_str(":root{color-scheme:light dark}"),
    }
    css
}

/// Makes `p` the look the protocol handler injects into internal pages from now on.
pub fn set_current(p: &Prefs) {
    if GLASS.load(Ordering::Relaxed) == 0 {
        GLASS_WANTED.store(p.glass, Ordering::Relaxed);
    }
    crate::pdf::set_on(p.pdf_viewer);
    if let Ok(mut t) = THEME.write() {
        *t = p.theme.clone();
    }
    if let Ok(mut t) = SEARCH.write() {
        *t = if p.search_engine == "custom" { p.custom_search.clone() } else { crate::address::template(&p.search_engine).into() };
    }
    if let Ok(mut s) = STYLE.write() {
        *s = page_css(p);
    }
}

/// Inserts the current theme style and the motion helpers right before `</head>` (after the page's own styles, so it wins).
pub fn inject(html: &str) -> String {
    let css = STYLE.read().map(|s| s.clone()).unwrap_or_default();
    let tag = format!("<style id=\"ferrow-theme\">{css}</style><script nonce=\"__NONCE__\">{MOTION_JS}</script>");
    match html.find("</head>") {
        Some(i) => format!("{}{tag}{}", &html[..i], &html[i..]),
        None => format!("{tag}{html}"),
    }
}

/// A Ferrow page for the side panel: starts in the "out" state, `side_panel.rs` slides it in.
pub fn panel_page(html: &str) -> String {
    inject(html).replacen("<html", "<html class=\"fpanel out\"", 1)
}

/// Script that swaps the theme style of an already open internal page.
pub fn apply_script() -> String {
    let css = STYLE.read().map(|s| s.clone()).unwrap_or_default();
    format!(
        "(function(){{let s=document.getElementById('ferrow-theme');if(!s){{s=document.createElement('style');s.id='ferrow-theme';document.head.appendChild(s)}}s.textContent={}}})()",
        serde_json::Value::String(css)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_accent_matches_android_rule() {
        assert_eq!(on_accent("#38BDF8"), "#0B1220"); // sky: dark text
        assert_eq!(on_accent("#FFFFFF"), "#0B1220");
        assert_eq!(on_accent("#3D8BFF"), "#FFFFFF"); // blue: 61*299+139*587+255*114 = 128,902
        assert_eq!(on_accent("#9B6BFF"), "#FFFFFF");
        assert_eq!(on_accent("#000000"), "#FFFFFF");
        assert_eq!(on_accent("#FF7A1A"), "#FFFFFF"); // orange: 150,823, just under the line
        assert_eq!(on_accent("#FACC15"), "#0B1220"); // yellow
    }

    #[test]
    fn sanitize_repairs_bad_values() {
        let mut p = Prefs { accent: "red".into(), chrome_bg: "#12".into(), theme: "neon".into(), panel_width: f64::NAN, sidebar: None, panel: "notes".into(), ..Prefs::default() };
        p.sanitize();
        assert_eq!(p.accent, DEFAULT_ACCENT);
        assert_eq!(p.chrome_bg, "");
        assert_eq!(p.theme, "system");
        assert_eq!(p.panel_width, 320.0);
        assert!(p.panel.is_empty());
        assert!(p.set("accent", "#ff4d5e"));
        assert_eq!(p.accent, "#FF4D5E");
        assert!(p.set("tabs", "left"));
        assert_eq!(p.tabs, TabSide::Left);
        assert!(!p.set("tabs", "middle"));
        assert!(p.set("sidebar", "off"));
        assert_eq!(p.sidebar, None);
    }

    #[test]
    fn inject_goes_before_head_end() {
        set_current(&Prefs { accent: "#3D8BFF".into(), theme: "dark".into(), ..Prefs::default() });
        let out = inject("<html><head><style>a{}</style></head><body></body></html>");
        let i = out.find("ferrow-theme").unwrap();
        assert!(i > out.find("a{}").unwrap() && i < out.find("</head>").unwrap());
        assert!(out.contains("--on-accent:#FFFFFF") && out.contains("color-scheme:dark"));
    }

    #[test]
    fn desktop_pages_keep_radius_at_most_10px() {
        // Owner rule: every corner radius <= 10 px (circles in % are fine).
        let pages = [("ui.html", include_str!("ui.html")), ("settings.html", include_str!("settings.html")), ("menu.html", include_str!("menu.html")), ("stats.html", include_str!("stats.html")),
            ("extensions.html", include_str!("extensions.html")), ("downloads.html", include_str!("downloads.html")), ("panel.html", include_str!("panel.html")), ("profiles.html", include_str!("profiles.html")), ("passwords.html", include_str!("passwords.html")), ("import.html", include_str!("import.html")), ("error.html", include_str!("error.html")), ("motion.css", MOTION_CSS),
            ("viewer.html", include_str!("../../android/app/src/main/assets/pdf/viewer.html")), ("viewer.css", include_str!("../../android/app/src/main/assets/pdf/viewer.css"))];
        for (name, text) in pages {
            for part in text.split("border-radius:").skip(1) {
                let value: String = part.chars().take_while(|c| *c != ';' && *c != '}' && *c != '"' && *c != '\'').collect();
                for v in value.split_whitespace() {
                    if let Some(px) = v.strip_suffix("px") {
                        let n: f64 = px.parse().unwrap_or(0.0);
                        assert!(n <= 10.0, "{name}: border-radius:{value}");
                    }
                }
            }
        }
    }

    #[test]
    fn page_css_has_motion_base_and_glass_pref() {
        let css = page_css(&Prefs::default());
        assert!(css.starts_with("@property --bg") && css.contains("prefers-reduced-motion"));
        let mut p = Prefs::default();
        assert!(p.glass);
        assert!(p.set("glass", "false") && !p.glass);
        assert_eq!(p.json()["glass"], false);
    }

    #[test]
    fn old_file_without_new_fields_loads() {
        let p: Prefs = serde_json::from_str(r#"{"tabs":"right"}"#).unwrap();
        assert_eq!(p.tabs, TabSide::Right);
        assert_eq!(p.accent, DEFAULT_ACCENT);
    }
}
