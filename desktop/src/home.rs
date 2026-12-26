//! New tab page (`ferrow://home/`): layout model, widget data and the glue between the page and the app.
//!
//! The layout is one versioned JSON document, the same model as Android `Home.kt` (both sides are
//! tested against `home_fixture.json`): `<data>/home.json`. The user's picture (`home_bg.jpg`),
//! to-dos (`home_todos.json`) and the last weather answer (`home_weather.json`) sit next to it, so
//! everything belongs to one profile. Layout and data are written into the page while it is served
//! ([`serve`]), so the first paint needs no message round trip. Incognito tabs get [`serve_private`],
//! which knows nothing about the user. The page itself cannot make network requests (CSP); weather is
//! fetched here, only while the widget is on the page and has a city.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wry::http::{Request, Response};

use crate::sidebar::Entry;
use crate::{App, Ev, HOME, Msg, downloads, is_internal, logical_url, look, stats};

const HOME_HTML: &str = include_str!("home.html");
/// Layout version this build writes.
pub const VERSION: u64 = 1;
const WIDGETS: [&str; 10] = ["search", "shortcuts", "clock", "stats", "notes", "bookmarks", "closed", "downloads", "todo", "weather"];
const GRADIENTS: [&str; 8] = ["aurora", "dusk", "ocean", "meadow", "ember", "lilac", "graphite", "accent"];
const MAX_WIDGETS: usize = 24;
const MAX_SHORTCUTS: usize = 24;
const MAX_TODOS: usize = 200;
/// Largest picture accepted from the page (it sends at most 2560 px JPEG, usually below 1 MB).
const MAX_PICTURE: usize = 12 << 20;
const WEATHER_FRESH: u64 = 30 * 60;

/// Work finished outside the event loop.
#[derive(Debug)]
pub enum HomeEv {
    /// Forecast for a place key ([`place_key`]).
    Weather(String, Result<Value, String>),
    /// City search: the query and the places found.
    Cities(String, Result<Vec<Value>, String>),
    /// The new tab's page did not report in time: show it anyway.
    Reveal(u32),
}

// ------------------------------------------------------------------ layout model

fn text(v: &Value, max: usize) -> String {
    v.as_str().unwrap_or("").trim().chars().filter(|c| !c.is_control()).take(max).collect()
}

fn pick(v: &Value, allowed: &[&str], def: &str) -> String {
    v.as_str().filter(|s| allowed.contains(s)).unwrap_or(def).to_string()
}

fn int(v: &Value, lo: i64, hi: i64, def: i64) -> i64 {
    v.as_f64().map(|n| n.round() as i64).unwrap_or(def).clamp(lo, hi)
}

fn web_url(v: &Value) -> Option<String> {
    let u = v.as_str()?.trim();
    let ok = u.len() <= 2000 && (u.starts_with("https://") || u.starts_with("http://")) && !u.chars().any(|c| c.is_control() || c.is_whitespace());
    ok.then(|| u.to_string())
}

fn shortcut(name: &str, url: &str) -> Value {
    json!({"name": name, "url": url})
}

/// What a new user sees: search, shortcuts and one quiet line about blocked ads.
pub fn default_layout() -> Value {
    json!({
        "v": VERSION,
        "bg": {"kind": "theme", "gradient": "aurora", "dim": 0, "blur": 0},
        "align": "center", "width": "normal", "show": true, "brand": true,
        "shortcuts": [
            shortcut("Google", "https://www.google.com"), shortcut("YouTube", "https://www.youtube.com"),
            shortcut("Wikipedia", "https://www.wikipedia.org"), shortcut("GitHub", "https://github.com"),
            shortcut("Reddit", "https://www.reddit.com"), shortcut("News", "https://news.google.com"),
            shortcut("Maps", "https://maps.google.com"), shortcut("Translate", "https://translate.google.com"),
        ],
        "widgets": [
            {"type": "search", "size": "wide"},
            {"type": "shortcuts", "size": "wide", "top": false},
            {"type": "stats", "size": "wide", "line": true},
        ],
    })
}

/// Picture facts kept next to the layout: file revision, average colour, dark and bright luma
/// (10th and 90th percentile, for the automatic scrim) and a tiny preview for the first paint.
fn sanitize_image(v: &Value) -> Option<Value> {
    let rev = v["rev"].as_u64().filter(|r| *r > 0)?;
    let color = v["color"].as_str().filter(|c| look::parse_hex(c).is_some()).unwrap_or("#808080").to_string();
    let preview = v["preview"].as_str().filter(|p| {
        p.len() <= 6000 && p.strip_prefix("data:image/jpeg;base64,").is_some_and(|b| b.bytes().all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c)))
    });
    Some(json!({"rev": rev, "color": color, "lo": int(&v["lo"], 0, 255, 0), "hi": int(&v["hi"], 0, 255, 255), "preview": preview.unwrap_or("")}))
}

fn sanitize_widget(w: &Value) -> Option<Value> {
    let t = w["type"].as_str()?;
    if !WIDGETS.contains(&t) {
        // From a newer Ferrow: kept as it is, the page skips it.
        let ok = !t.is_empty() && t.len() <= 32 && t.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        return (ok && w.to_string().len() <= 4096).then(|| w.clone());
    }
    let mut o = json!({"type": t, "size": pick(&w["size"], &["small", "medium", "wide"], "medium")});
    match t {
        "shortcuts" => o["top"] = w["top"].as_bool().unwrap_or(false).into(),
        "stats" => o["line"] = w["line"].as_bool().unwrap_or(false).into(),
        "clock" => {
            o["hours"] = pick(&w["hours"], &["auto", "12", "24"], "auto").into();
            o["greeting"] = w["greeting"].as_bool().unwrap_or(true).into();
        }
        "weather" => {
            o["unit"] = pick(&w["unit"], &["c", "f"], "c").into();
            let c = &w["city"];
            if let (Some(lat), Some(lon)) = (c["lat"].as_f64(), c["lon"].as_f64()) {
                let name = text(&c["name"], 80);
                if !name.is_empty() && lat.abs() <= 90.0 && lon.abs() <= 180.0 {
                    // Two decimals (about 1 km): enough for a forecast.
                    let r = |x: f64| (x * 100.0).round() / 100.0;
                    o["city"] = json!({"name": name, "lat": r(lat), "lon": r(lon)});
                }
            }
        }
        _ => {}
    }
    Some(o)
}

/// Repairs any layout (old file, newer file, page message) into a valid one.
pub fn sanitize(v: &Value) -> Value {
    if !v.is_object() {
        return default_layout();
    }
    let b = &v["bg"];
    let image = sanitize_image(&b["image"]);
    let mut kind = pick(&b["kind"], &["theme", "gradient", "image"], "theme");
    if kind == "image" && image.is_none() {
        kind = "theme".into();
    }
    let mut bg = json!({
        "kind": kind, "gradient": pick(&b["gradient"], &GRADIENTS, "aurora"),
        "dim": int(&b["dim"], 0, 80, 0), "blur": int(&b["blur"], 0, 40, 0),
    });
    if let Some(i) = image {
        bg["image"] = i;
    }
    let shortcuts: Vec<Value> = v["shortcuts"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let url = web_url(&s["url"])?;
                    let name = text(&s["name"], 60);
                    Some(shortcut(if name.is_empty() { host(&url) } else { &name }, &url))
                })
                .take(MAX_SHORTCUTS)
                .collect()
        })
        .unwrap_or_default();
    let mut seen = Vec::new();
    let widgets: Vec<Value> = v["widgets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(sanitize_widget)
                .filter(|w| {
                    let t = w["type"].as_str().unwrap_or("").to_string();
                    let new = !seen.contains(&t);
                    seen.push(t);
                    new
                })
                .take(MAX_WIDGETS)
                .collect()
        })
        .unwrap_or_default();
    json!({
        "v": VERSION, "bg": bg, "align": pick(&v["align"], &["center", "left"], "center"),
        "width": pick(&v["width"], &["narrow", "normal", "wide"], "normal"),
        "show": v["show"].as_bool().unwrap_or(true), "brand": v["brand"].as_bool().unwrap_or(true),
        "shortcuts": shortcuts, "widgets": widgets,
    })
}

fn widget<'a>(layout: &'a Value, t: &str) -> Option<&'a Value> {
    layout["widgets"].as_array()?.iter().find(|w| w["type"] == t)
}

/// "38.41,27.14" of the weather widget's city, `None` = nothing to ask for.
fn place_key(layout: &Value) -> Option<String> {
    let c = widget(layout, "weather")?.get("city")?;
    Some(format!("{},{}", c["lat"].as_f64()?, c["lon"].as_f64()?))
}

fn host(url: &str) -> &str {
    let r = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let r = r.split(['/', '?', '#']).next().unwrap_or(r);
    let r = r.rsplit('@').next().unwrap_or(r);
    r.strip_prefix("www.").unwrap_or(r)
}

/// Sites with the most different pages in the history, most first (desktop history keeps one entry
/// per page without a visit count).
fn top_sites(history: &[Entry], n: usize) -> Vec<Value> {
    let mut m: std::collections::HashMap<String, (usize, u64)> = std::collections::HashMap::new();
    for e in history {
        let origin: String = match e.url.find("://").and_then(|i| e.url[i + 3..].find(['/', '?', '#']).map(|j| i + 3 + j)) {
            Some(end) => e.url[..end].to_string(),
            None => e.url.clone(),
        };
        let x = m.entry(origin).or_default();
        x.0 += 1;
        x.1 = x.1.max(e.time);
    }
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by(|a, b| (b.1.0, b.1.1).cmp(&(a.1.0, a.1.1)).then_with(|| a.0.cmp(&b.0)));
    v.into_iter().take(n).map(|(u, _)| shortcut(host(&u), &u)).collect()
}

// ------------------------------------------------------------------ files

fn read(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

fn write(p: &Path, bytes: &[u8]) -> bool {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, p).is_ok()
}

/// Removes every metadata segment (EXIF with the place, XMP, IPTC, comments) from a JPEG. The page
/// already re-encodes the picture; this makes sure nothing is kept whatever the encoder wrote.
fn strip_jpeg(b: &[u8]) -> Option<Vec<u8>> {
    if b.len() < 4 || b[..2] != [0xFF, 0xD8] {
        return None;
    }
    let mut out = vec![0xFF, 0xD8];
    let mut i = 2;
    loop {
        if *b.get(i)? != 0xFF {
            return None;
        }
        let m = *b.get(i + 1)?;
        if m == 0xFF {
            i += 1; // fill byte
            continue;
        }
        if m == 0xD9 {
            return None; // no picture data
        }
        let len = u16::from_be_bytes([*b.get(i + 2)?, *b.get(i + 3)?]) as usize;
        let end = i + 2 + len;
        if len < 2 || end > b.len() {
            return None;
        }
        // APP0 (JFIF) and APP14 (Adobe colour transform) matter for decoding, other APPn and COM go.
        if !matches!(m, 0xE1..=0xED | 0xEF | 0xFE) {
            out.extend_from_slice(&b[i..end]);
        }
        i = end;
        if m == 0xDA {
            out.extend_from_slice(&b[i..]);
            return Some(out);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub id: u32,
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Closed {
    pub id: u32,
    pub url: String,
    pub title: String,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// State of the new tab page of this profile.
pub struct Home {
    dir: PathBuf,
    pub layout: Value,
    todos: Vec<Todo>,
    /// Newest first, this session only.
    closed: Vec<Closed>,
    next_closed: u32,
    /// `{key, at, data}` of the last good answer.
    weather: Value,
    weather_error: bool,
    weather_asked: Option<Instant>,
    cities: Value,
    top: (u64, Vec<Value>),
    /// Data JSON last sent to the open pages.
    sent: String,
    /// A new tab whose page is not painted yet, and the tab that stays visible until then.
    pub waiting: Option<(u32, Option<u32>)>,
}

impl Home {
    pub fn load(dir: &Path) -> Home {
        Home {
            dir: dir.to_path_buf(),
            layout: read(&dir.join("home.json")).map(|v| sanitize(&v)).unwrap_or_else(default_layout),
            todos: read(&dir.join("home_todos.json")).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default(),
            closed: Vec::new(),
            next_closed: 1,
            weather: read(&dir.join("home_weather.json")).unwrap_or(Value::Null),
            weather_error: false,
            weather_asked: None,
            cities: Value::Null,
            top: (u64::MAX, Vec::new()),
            sent: String::new(),
            waiting: None,
        }
    }

    /// [`Home::load`] for this process's profile: the served pages use its folder from now on.
    pub fn open(dir: &Path) -> Home {
        if let Ok(mut p) = PAGE.write() {
            p.dir = Some(dir.to_path_buf());
            p.token = crate::sync::new_note_id();
        }
        Home::load(dir)
    }

    fn save(&self) {
        if let Ok(j) = serde_json::to_vec_pretty(&self.layout) {
            write(&self.dir.join("home.json"), &j);
        }
    }

    fn save_todos(&self) {
        if let Ok(j) = serde_json::to_vec(&self.todos) {
            write(&self.dir.join("home_todos.json"), &j);
        }
    }

    /// Layout from the page. The picture facts stay ours: the page only switches and tunes it.
    fn set_layout(&mut self, v: &Value) {
        let mut v = v.clone();
        if !v.is_object() || !v["bg"].is_object() {
            return;
        }
        v["bg"]["image"] = self.layout["bg"]["image"].clone();
        let old = place_key(&self.layout);
        self.layout = sanitize(&v);
        if place_key(&self.layout) != old {
            self.weather_error = false;
            self.weather_asked = None;
            self.cities = Value::Null;
        }
        if place_key(&self.layout).is_none() && !self.weather.is_null() {
            self.weather = Value::Null;
            let _ = std::fs::remove_file(self.dir.join("home_weather.json"));
        }
        self.save();
    }

    /// `{jpeg, preview, color, lo, hi}` from the page's picture import.
    fn set_picture(&mut self, v: &Value) -> bool {
        let Some(b64) = v["jpeg"].as_str().filter(|s| s.len() <= MAX_PICTURE / 3 * 4) else { return false };
        let Some(jpeg) = base64::engine::general_purpose::STANDARD.decode(b64).ok().and_then(|b| strip_jpeg(&b)) else { return false };
        if !write(&self.dir.join("home_bg.jpg"), &jpeg) {
            return false;
        }
        let mut img = v.clone();
        img["rev"] = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1).into();
        let Some(img) = sanitize_image(&img) else { return false };
        self.layout["bg"]["image"] = img;
        self.layout["bg"]["kind"] = "image".into();
        self.save();
        true
    }

    /// The page as sync items see it; `picture` = the picture facts (the sync adds the file name).
    pub fn sync_state(&self) -> ferrow_core::items::Home {
        let img = &self.layout["bg"]["image"];
        let picture = if img.is_object() && self.dir.join("home_bg.jpg").is_file() {
            json!({"preview": img["preview"], "color": img["color"], "lo": img["lo"], "hi": img["hi"]})
        } else {
            Value::Null
        };
        ferrow_core::items::Home { layout: self.layout.clone(), default: default_layout(), todos: serde_json::to_value(&self.todos).unwrap_or_default(), picture }
    }

    /// Picture from another device (`jpeg` = the downloaded file), or none (`None`). False = not a picture.
    pub fn sync_picture(&mut self, jpeg: Option<&[u8]>, facts: &Value) -> bool {
        match jpeg {
            Some(b) => {
                let Some(clean) = strip_jpeg(b).filter(|c| c.len() <= MAX_PICTURE) else { return false };
                if !write(&self.dir.join("home_bg.jpg"), &clean) {
                    return false;
                }
                let mut f = facts.clone();
                f["rev"] = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1).into();
                let Some(img) = sanitize_image(&f) else { return false };
                self.layout["bg"]["image"] = img;
            }
            None => {
                let _ = std::fs::remove_file(self.dir.join("home_bg.jpg"));
                if let Some(b) = self.layout["bg"].as_object_mut() {
                    b.remove("image");
                }
            }
        }
        self.layout = sanitize(&self.layout);
        self.save();
        true
    }

    /// Layout and to-dos after a sync (to-dos without an `id` are new).
    pub fn sync_set(&mut self, layout: &Value, todos: &Value) {
        let mut l = layout.clone();
        if l["bg"].is_object() {
            l["bg"]["image"] = self.layout["bg"]["image"].clone();
        }
        self.layout = sanitize(&l);
        self.save();
        let mut next = self.todos.iter().map(|t| t.id).max().unwrap_or(0);
        let list: Vec<Todo> = todos
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                let text = text(&t["text"], 500);
                if text.is_empty() {
                    return None;
                }
                let id = t["id"].as_u64().map(|i| i as u32).unwrap_or_else(|| {
                    next += 1;
                    next
                });
                Some(Todo { id, text, done: t["done"] == true })
            })
            .take(MAX_TODOS)
            .collect();
        if list != self.todos {
            self.todos = list;
            self.save_todos();
        }
    }

    /// Back to the default page. Notes, to-dos and bookmarks are the user's data and stay.
    fn reset(&mut self) {
        self.layout = default_layout();
        self.weather = Value::Null;
        self.weather_error = false;
        self.cities = Value::Null;
        let _ = std::fs::remove_file(self.dir.join("home_bg.jpg"));
        let _ = std::fs::remove_file(self.dir.join("home_weather.json"));
        self.save();
    }

    /// Returns false for an unknown action.
    fn todo(&mut self, k: &str, id: u32, text_in: &str) -> bool {
        match k {
            "todoAdd" => {
                let t = text(&Value::String(text_in.into()), 500);
                if !t.is_empty() && self.todos.len() < MAX_TODOS {
                    let id = self.todos.iter().map(|t| t.id).max().unwrap_or(0) + 1;
                    self.todos.push(Todo { id, text: t, done: false });
                }
            }
            "todoDone" | "todoOpen" => {
                if let Some(t) = self.todos.iter_mut().find(|t| t.id == id) {
                    t.done = k == "todoDone";
                }
            }
            "todoDelete" => self.todos.retain(|t| t.id != id),
            "todoClear" => self.todos.retain(|t| !t.done),
            _ => return false,
        }
        self.save_todos();
        true
    }

    /// A normal tab was closed (callers pass only normal tabs' web pages).
    pub fn remember_closed(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) || is_internal(url) {
            return;
        }
        self.closed.retain(|c| c.url != url);
        self.closed.insert(0, Closed { id: self.next_closed, url: url.into(), title: title.into() });
        self.next_closed += 1;
        self.closed.truncate(25);
    }

    /// Browsing history was cleared.
    pub fn forget_closed(&mut self) {
        self.closed.clear();
    }

    /// The last closed tab, for "Reopen Closed Tab".
    pub fn take_closed(&mut self) -> Option<String> {
        (!self.closed.is_empty()).then(|| self.closed.remove(0).url)
    }
}

// ------------------------------------------------------------------ serving the page

struct Page {
    dir: Option<PathBuf>,
    /// Part of the picture's URL, so no web page can ask for it.
    token: String,
    layout: String,
    data: String,
}

/// What the protocol handlers put into the page (they run without access to [`App`]).
static PAGE: RwLock<Page> = RwLock::new(Page { dir: None, token: String::new(), layout: String::new(), data: String::new() });

/// True only for the new tab page itself, whatever its query or fragment is.
pub fn is_home(url: &str) -> bool {
    let u = logical_url(url);
    u.strip_prefix(HOME).is_some_and(|r| r.is_empty() || r.starts_with(['?', '#']))
}

/// JSON that is safe inside a `<script>` element.
fn script_json(s: &str) -> String {
    s.replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

fn html(private: bool) -> String {
    let state = match PAGE.read() {
        Ok(p) if !private && !p.layout.is_empty() => format!("{{\"token\":\"{}\",\"layout\":{},\"data\":{}}}", p.token, script_json(&p.layout), script_json(&p.data)),
        _ => format!("{{\"private\":{private}}}"),
    };
    look::inject(HOME_HTML).replacen("/*STATE*/", &format!("window.HOME={state};"), 1)
}

fn respond(private: bool, uri: &str) -> Response<Cow<'static, [u8]>> {
    let u = logical_url(uri);
    if let Some(rest) = u.strip_prefix("ferrow://home/bg-").filter(|_| !private) {
        let name = rest.split(['?', '#']).next().unwrap_or("");
        let file = PAGE.read().ok().filter(|p| name.split_once('-').is_some_and(|(_, t)| t.len() >= 16 && t == p.token)).and_then(|p| p.dir.clone());
        return match file.and_then(|d| std::fs::read(d.join("home_bg.jpg")).ok()) {
            Some(b) => Response::builder()
                .header("Content-Type", "image/jpeg")
                .header("Cache-Control", "private, max-age=86400")
                .header("Cross-Origin-Resource-Policy", "same-origin")
                .body(Cow::Owned(b))
                .unwrap(),
            None => Response::builder().status(404).body(Cow::Borrowed(&b""[..])).unwrap(),
        };
    }
    let nonce = crate::sync::new_note_id();
    let body = html(private).replace("__NONCE__", &nonce);
    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header(
            "Content-Security-Policy",
            format!("default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; img-src ferrow: http://ferrow.home data: blob:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
        )
        .header("X-Frame-Options", "DENY")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .body(Cow::Owned(body.into_bytes()))
        .unwrap()
}

/// `ferrow://` handler part for the home page of normal tabs.
pub fn serve(uri: &str) -> Response<Cow<'static, [u8]>> {
    respond(false, uri)
}

/// `ferrow://` handler of incognito tabs: the home page without anything of the user, other pages as usual.
pub fn serve_private(id: wry::WebViewId, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let uri = req.uri().to_string();
    if logical_url(&uri).starts_with(HOME) { respond(true, &uri) } else { crate::serve(id, req) }
}

// ------------------------------------------------------------------ weather (open-meteo.com, no key)

fn fetch(url: &str) -> Result<Value, String> {
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().new_agent();
    let s = agent
        .get(url)
        .header("User-Agent", "Ferrow")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&s).map_err(|e| e.to_string())
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn cities_url(q: &str) -> String {
    format!("https://geocoding-api.open-meteo.com/v1/search?name={}&count=6&language=en&format=json", encode(q))
}

fn forecast_url(key: &str) -> Option<String> {
    let (lat, lon) = key.split_once(',')?;
    Some(format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,apparent_temperature,weather_code,is_day&daily=weather_code,temperature_2m_max,temperature_2m_min&forecast_days=4&timezone=auto"
    ))
}

fn parse_cities(v: &Value) -> Vec<Value> {
    v["results"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    let name = text(&r["name"], 60);
                    let (lat, lon) = (r["latitude"].as_f64()?, r["longitude"].as_f64()?);
                    let area: Vec<String> = [text(&r["admin1"], 40), text(&r["country"], 40)].into_iter().filter(|s| !s.is_empty()).collect();
                    (!name.is_empty()).then(|| json!({"name": name, "area": area.join(", "), "lat": lat, "lon": lon}))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Forecast reduced to what the widget shows (Celsius; the page converts).
fn parse_forecast(v: &Value) -> Option<Value> {
    let c = &v["current"];
    let d = &v["daily"];
    let days: Vec<Value> = (0..4)
        .filter_map(|i| Some(json!({"date": d["time"][i].as_str()?, "code": d["weather_code"][i].as_i64()?, "max": d["temperature_2m_max"][i].as_f64()?, "min": d["temperature_2m_min"][i].as_f64()?})))
        .collect();
    Some(json!({"temp": c["temperature_2m"].as_f64()?, "feels": c["apparent_temperature"].as_f64(), "code": c["weather_code"].as_i64()?, "day": c["is_day"].as_i64() != Some(0), "days": days}))
}

// ------------------------------------------------------------------ app glue

impl App {
    /// Everything the widgets on the page show; widgets that are not there cost nothing.
    fn home_data(&mut self) -> Value {
        let l = &self.home.layout;
        let mut d = json!({});
        if widget(l, "stats").is_some() {
            let s = stats::snapshot();
            d["stats"] = json!({"today": s["today"], "week": s["week"], "total": s["total"], "last7": s["last7"]});
        }
        if widget(l, "notes").is_some() {
            d["notes"] = self.stores.notes.iter().take(30).map(|n| json!({"id": n.id, "text": n.text, "time": n.time})).collect();
        }
        if widget(l, "bookmarks").is_some() {
            d["bookmarks"] = self.stores.bookmarks.iter().take(40).map(|b| json!({"url": b.url, "title": b.title})).collect();
        }
        if widget(l, "closed").is_some() {
            d["closed"] = serde_json::to_value(&self.home.closed[..self.home.closed.len().min(12)]).unwrap_or_default();
        }
        if widget(l, "downloads").is_some() {
            // Incognito downloads never show up on a normal page.
            d["downloads"] = downloads::state()["items"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .chain(&crate::torrents::list())
                        .filter(|i| i["incognito"] != true && matches!(i["status"].as_str(), Some("queued" | "running" | "paused")))
                        .map(|i| json!({"id": i["id"], "name": i["name"], "status": i["status"], "done": i["done"], "total": i["total"], "speed": i["speed"], "eta": i["eta"]}))
                        .collect()
                })
                .unwrap_or_default();
        }
        if widget(l, "todo").is_some() {
            d["todo"] = serde_json::to_value(&self.home.todos).unwrap_or_default();
        }
        if widget(l, "shortcuts").is_some_and(|w| w["top"] == true) {
            if self.home.top.0 != self.stores.rev {
                self.home.top = (self.stores.rev, top_sites(&self.stores.history, 16));
            }
            d["top"] = self.home.top.1.clone().into();
        }
        if widget(&self.home.layout, "weather").is_some() {
            let key = place_key(&self.home.layout);
            let w = &self.home.weather;
            let mut o = json!({"cities": self.home.cities, "error": self.home.weather_error});
            if key.is_some() && w["key"].as_str() == key.as_deref() {
                o["now"] = w["data"].clone();
            }
            d["weather"] = o;
        }
        d
    }

    fn home_views(&self) -> impl Iterator<Item = &crate::Tab> {
        self.tabs.iter().filter(|t| !t.private && t.view.is_some() && is_home(&t.url))
    }

    /// Puts the current layout and data where the next served page finds them.
    pub fn home_publish(&mut self) -> String {
        let data = self.home_data().to_string();
        if let Ok(mut p) = PAGE.write() {
            p.layout = self.home.layout.to_string();
            p.data = data.clone();
        }
        data
    }

    /// Sends changed data to the open home pages; `layout` also sends the layout, except to tab `from`.
    pub fn home_push(&mut self, layout: bool, from: u32) {
        let data = self.home_publish();
        if !layout && data == self.home.sent {
            return;
        }
        for t in self.home_views() {
            let js = if layout && t.id != from { format!("window.F&&F.home({data},{})", self.home.layout) } else { format!("window.F&&F.home({data})") };
            if let Some(v) = &t.view {
                let _ = v.evaluate_script(&js);
            }
        }
        self.home.sent = data;
    }

    /// Once a second: refreshes the home page in front and its weather.
    pub fn home_tick(&mut self) {
        if !self.tabs.get(self.active).is_some_and(|t| !t.private && is_home(&t.url)) || self.window.is_minimized() {
            return;
        }
        self.home_weather();
        self.home_push(false, 0);
    }

    /// Asks for the forecast when the widget is on the page, has a city and the last answer is old.
    fn home_weather(&mut self) {
        let Some(key) = place_key(&self.home.layout) else { return };
        if self.home.weather["key"].as_str() == Some(&key) && now().saturating_sub(self.home.weather["at"].as_u64().unwrap_or(0)) < WEATHER_FRESH {
            return;
        }
        if self.home.weather_asked.is_some_and(|t| t.elapsed() < Duration::from_secs(300)) {
            return;
        }
        let Some(url) = forecast_url(&key) else { return };
        self.home.weather_asked = Some(Instant::now());
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            let r = fetch(&url).and_then(|v| parse_forecast(&v).ok_or_else(|| "unexpected answer".into()));
            let _ = p.send_event(Ev::Home(HomeEv::Weather(key, r)));
        });
    }

    pub fn on_home_ev(&mut self, ev: HomeEv) {
        match ev {
            HomeEv::Weather(key, r) => {
                if place_key(&self.home.layout).as_deref() != Some(&key) {
                    return; // another city (or none) by now
                }
                self.home.weather_error = r.is_err();
                if let Ok(data) = r {
                    self.home.weather = json!({"key": key, "at": now(), "data": data});
                    write(&self.home.dir.join("home_weather.json"), self.home.weather.to_string().as_bytes());
                }
                self.home_push(false, 0);
            }
            HomeEv::Cities(q, r) => {
                self.home.cities = match r {
                    Ok(v) => json!({"q": q, "items": v}),
                    Err(_) => json!({"q": q, "items": [], "error": true}),
                };
                self.home_push(false, 0);
            }
            HomeEv::Reveal(id) => self.home_reveal(Some(id)),
        }
    }

    /// Messages of the new tab page. `uri` is the sender's address as the webview reports it: only
    /// the home page of a normal tab is listened to, never another page, a panel or an incognito tab.
    pub fn on_home_msg(&mut self, tab: u32, m: &Msg, uri: &str) {
        let ok = is_home(uri) && self.index_of(tab).is_some_and(|i| !self.tabs[i].private && is_home(&self.tabs[i].url));
        if !ok {
            return;
        }
        match m.k.as_str() {
            "type" if self.tabs.get(self.active).is_some_and(|t| t.id == tab) && m.data.chars().count() <= 2 => self.focus_address(&m.data),
            "ready" => {
                self.home.sent.clear();
                self.home_weather();
                self.home_push(false, 0);
            }
            "save" => {
                if let Ok(v) = serde_json::from_str::<Value>(&m.data) {
                    self.home.set_layout(&v);
                    self.home_weather();
                    self.home_push(true, tab);
                }
            }
            "picture" => {
                let ok = serde_json::from_str::<Value>(&m.data).is_ok_and(|v| self.home.set_picture(&v));
                self.home_push(true, 0);
                if !ok {
                    if let Some(v) = self.index_of(tab).and_then(|i| self.tabs[i].view.as_ref()) {
                        let _ = v.evaluate_script("window.F&&F.pictureFailed()");
                    }
                }
            }
            "reset" => {
                self.home.reset();
                self.home_push(true, 0);
            }
            "city" => {
                let q = text(&Value::String(m.data.clone()), 80);
                // Only for a widget that is on the page: nothing is asked before the user adds it.
                if q.chars().count() < 2 || widget(&self.home.layout, "weather").is_none() {
                    return;
                }
                let p = self.proxy.clone();
                std::thread::spawn(move || {
                    let r = fetch(&cities_url(&q)).map(|v| parse_cities(&v));
                    let _ = p.send_event(Ev::Home(HomeEv::Cities(q, r)));
                });
            }
            "reopen" => {
                if let Some(i) = self.home.closed.iter().position(|c| c.id == m.id) {
                    let c = self.home.closed.remove(i);
                    self.new_tab(&c.url);
                }
            }
            "downloads" => self.toggle_downloads(),
            "stats" => self.open_page(crate::STATS),
            "noteAdd" => self.stores.add_note(&m.data),
            "noteSave" => self.stores.edit_note(m.id, &m.data),
            "noteDelete" => self.stores.delete_note(m.id),
            k if self.home.todo(k, m.id, &m.data) => {}
            _ => return,
        }
        if m.k.starts_with("note") {
            self.render_panel();
        }
        self.home_push(false, 0);
    }

    // -------------------------------------------------------------- no white flash

    /// A new home tab stays hidden until its page is there, the tab before it stays in view: an empty
    /// webview is white for a few frames. `old` = the tab to hide afterwards.
    pub fn home_hold(&mut self, id: u32, old: Option<u32>) {
        self.home.waiting = Some((id, old));
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let _ = p.send_event(Ev::Home(HomeEv::Reveal(id)));
        });
    }

    /// Shows the waiting tab (when it is still the active one) and hides the one it replaces.
    /// `id` = only if this tab waits, `None` = whatever waits (another tab is about to be shown).
    pub fn home_reveal(&mut self, id: Option<u32>) {
        if self.home.waiting.is_none_or(|w| id.is_some_and(|i| i != w.0)) {
            return;
        }
        let Some((new, old)) = self.home.waiting.take() else { return };
        let active = self.tabs.get(self.active).map(|t| t.id);
        if let Some(v) = self.index_of(new).filter(|_| active == Some(new)).and_then(|i| self.tabs[i].view.as_ref()) {
            let _ = v.set_visible(true);
        }
        if let Some(i) = old.filter(|o| active != Some(*o)).and_then(|o| self.index_of(o)) {
            self.park(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ferrow-home-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The same cases run against Android's `HomeLayout` (`HomeTest.kt`).
    #[test]
    fn layouts_match_the_shared_fixture() {
        let f: Value = serde_json::from_str(include_str!("home_fixture.json")).unwrap();
        assert_eq!(default_layout(), f["default"]);
        assert_eq!(sanitize(&f["default"]), f["default"]);
        for c in f["cases"].as_array().unwrap() {
            let out = sanitize(&c["in"]);
            assert_eq!(out, c["out"], "{}", c["name"]);
            assert_eq!(sanitize(&out), out, "stable: {}", c["name"]);
        }
    }

    #[test]
    fn only_the_home_page_itself_counts() {
        for ok in ["ferrow://home/", "ferrow://home/?incognito", "ferrow://home/#x", "http://ferrow.home/"] {
            assert!(is_home(ok), "{ok}");
        }
        for bad in ["ferrow://home.evil.com/", "http://ferrow.home.evil.com/", "http://ferrow.evil.com/", "https://ferrow.home/", "ferrow://settings/", "ferrow://homes/", "ferrow://home/bg-1", "https://x.example/ferrow://home/", ""] {
            assert!(!is_home(bad), "{bad}");
        }
    }

    #[test]
    fn served_page_is_safe_and_private_one_is_empty() {
        let d = tmp("serve");
        let h = Home::open(&d);
        std::fs::write(d.join("home_bg.jpg"), b"pic").unwrap();
        let token = {
            let mut p = PAGE.write().unwrap();
            p.layout = json!({"shortcuts": [{"name": "</script><img src=x onerror=alert(1)>"}]}).to_string();
            p.data = json!({"notes": "secret\u{2028}"}).to_string();
            p.token.clone()
        };
        let body = |r: Response<Cow<'static, [u8]>>| String::from_utf8(r.body().to_vec()).unwrap();
        let page = serve("ferrow://home/");
        let csp = page.headers()["Content-Security-Policy"].to_str().unwrap().to_string();
        assert!(csp.starts_with("default-src 'none'") && csp.contains("frame-ancestors 'none'") && !csp.contains("connect-src"));
        let s = body(page);
        assert!(s.contains("secret\\u2028") && s.contains("\\u003c/script>\\u003cimg") && !s.contains("</script><img"));
        assert!(!s.contains("__NONCE__") && !s.contains("/*STATE*/"));
        let p = body(respond(true, "ferrow://home/"));
        assert!(!p.contains("secret") && !p.contains("shortcuts\":") && !p.contains(&token) && p.contains("window.HOME={\"private\":true}"));
        assert_eq!(serve(&format!("ferrow://home/bg-5-{token}")).body().as_ref(), b"pic");
        assert_eq!(serve("ferrow://home/bg-5-").status(), 404);
        assert_eq!(serve("ferrow://home/bg-5-guess").status(), 404);
        assert!(body(respond(true, &format!("ferrow://home/bg-5-{token}"))).starts_with("<!doctype"));
        drop(h);
    }

    #[test]
    fn picture_is_checked_and_loses_its_metadata() {
        // SOI, JFIF, EXIF, comment, quantization table, scan + data, EOI.
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xE1, 0, 6];
        j.extend(b"GPS!");
        j.extend([0xFF, 0xFE, 0, 4, b'h', b'i', 0xFF, 0xDB, 0, 3, 9, 0xFF, 0xDA, 0, 2, 7, 7, 0xFF, 0xD9]);
        let s = strip_jpeg(&j).unwrap();
        assert_eq!(s, [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xDB, 0, 3, 9, 0xFF, 0xDA, 0, 2, 7, 7, 0xFF, 0xD9]);
        assert!(strip_jpeg(b"\x89PNG....").is_none() && strip_jpeg(&j[..9]).is_none() && strip_jpeg(&[0xFF, 0xD8, 0xFF, 0xD9]).is_none());
        let d = tmp("pic");
        let mut h = Home::load(&d);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&j);
        assert!(!h.set_picture(&json!({"jpeg": "bm90IGEganBlZw=="})));
        assert_eq!(h.layout["bg"]["kind"], "theme");
        assert!(h.set_picture(&json!({"jpeg": b64, "color": "#102030", "lo": 5, "hi": 250, "preview": "data:image/jpeg;base64,AAAA"})));
        assert_eq!(std::fs::read(d.join("home_bg.jpg")).unwrap(), s);
        // The page cannot replace the picture facts with its own.
        let mut l = h.layout.clone();
        l["bg"]["image"] = json!({"rev": 1, "color": "#FFFFFF"});
        l["bg"]["blur"] = 12.into();
        h.set_layout(&l);
        assert_eq!((h.layout["bg"]["blur"].as_i64(), h.layout["bg"]["image"]["color"].as_str()), (Some(12), Some("#102030")));
        let again = Home::load(&d);
        assert_eq!(again.layout, h.layout);
        h.reset();
        assert!(!d.join("home_bg.jpg").exists());
        assert_eq!(Home::load(&d).layout, default_layout());
    }

    #[test]
    fn todos_and_closed_tabs() {
        let d = tmp("todo");
        let mut h = Home::load(&d);
        assert!(h.todo("todoAdd", 0, " <b>milk</b> ") && h.todo("todoAdd", 0, "   ") && h.todo("todoAdd", 0, "tea"));
        assert!(h.todo("todoDone", 1, ""));
        assert!(!h.todo("evil", 1, ""));
        assert_eq!(Home::load(&d).todos, [Todo { id: 1, text: "<b>milk</b>".into(), done: true }, Todo { id: 2, text: "tea".into(), done: false }]);
        h.todo("todoClear", 0, "");
        assert_eq!(h.todos.len(), 1);
        h.remember_closed("https://a.example/", "A");
        h.remember_closed("ferrow://settings/", "Settings");
        h.remember_closed("https://b.example/", "B");
        h.remember_closed("https://a.example/", "A2");
        assert_eq!(h.closed.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["A2", "B"]);
        assert_eq!(h.take_closed().as_deref(), Some("https://a.example/"));
        assert_eq!(h.closed.len(), 1);
    }

    #[test]
    fn weather_asks_only_for_a_chosen_city() {
        let mut l = default_layout();
        assert_eq!(place_key(&l), None);
        l["widgets"].as_array_mut().unwrap().push(json!({"type": "weather", "size": "small"}));
        assert_eq!(place_key(&sanitize(&l)), None);
        l["widgets"][3]["city"] = json!({"name": "Izmir", "lat": 38.41273, "lon": 27.13838});
        let l = sanitize(&l);
        let key = place_key(&l).unwrap();
        assert_eq!(key, "38.41,27.14");
        assert!(forecast_url(&key).unwrap().starts_with("https://api.open-meteo.com/v1/forecast?latitude=38.41&longitude=27.14&"));
        assert_eq!(cities_url("São Paulo&x=1"), "https://geocoding-api.open-meteo.com/v1/search?name=S%C3%A3o%20Paulo%26x%3D1&count=6&language=en&format=json");
        let c = parse_cities(&json!({"results": [{"name": "Izmir", "admin1": "Izmir Province", "country": "Türkiye", "latitude": 1.0, "longitude": 2.0}, {"name": "x"}]}));
        assert_eq!(c, [json!({"name": "Izmir", "area": "Izmir Province, Türkiye", "lat": 1.0, "lon": 2.0})]);
        let f = parse_forecast(&json!({"current": {"temperature_2m": 14.1, "weather_code": 2, "is_day": 0}, "daily": {"time": ["2026-12-20"], "weather_code": [3], "temperature_2m_max": [17.3], "temperature_2m_min": [11.2]}})).unwrap();
        assert_eq!((f["day"].as_bool(), f["days"].as_array().unwrap().len()), (Some(false), 1));
        assert!(parse_forecast(&json!({"error": true})).is_none());
    }

    #[test]
    fn most_visited_groups_by_site() {
        let e = |u: &str, t| Entry { url: u.into(), title: String::new(), time: t };
        let h = [e("https://a.example/1", 1), e("https://www.b.example/x?y", 9), e("https://a.example/2", 2), e("https://c.example", 10)];
        let t = top_sites(&h, 2);
        assert_eq!(t, [json!({"name": "a.example", "url": "https://a.example"}), json!({"name": "c.example", "url": "https://c.example"})]);
    }

    /// Owner rules and requirement: user text never goes through HTML, corners <= 10 (sheets 16), no card outlines.
    #[test]
    fn page_follows_the_rules() {
        for bad in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "localStorage", "fetch(", "XMLHttpRequest", "https://fonts"] {
            assert!(!HOME_HTML.contains(bad), "{bad}");
        }
        let parts: Vec<&str> = HOME_HTML.split("border-radius:").collect();
        for (i, part) in parts.iter().enumerate().skip(1) {
            let sheet = parts[i - 1].ends_with("/*sheet*/");
            let v: String = part.chars().take_while(|c| !";}\"'".contains(*c)).collect();
            for px in v.split_whitespace().filter_map(|x| x.strip_suffix("px")).filter_map(|x| x.parse::<f64>().ok()) {
                assert!(px <= 10.0 || (px == 16.0 && sheet), "border-radius:{v}");
            }
        }
        for part in HOME_HTML.split("border:").skip(1) {
            assert!(part.starts_with('0'), "outline: {}", &part[..20]);
        }
    }
}
