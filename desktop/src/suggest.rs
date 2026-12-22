//! Suggestions while typing into the address field: bookmarks and history on this computer, never a
//! request to a search engine. The toolbar completes the text and owns the keys; the list is shown
//! by the menu window (`popup.rs`), on macOS only: there it does not take the keyboard focus.

use serde_json::{Value, json};

use crate::popup::Row;
use crate::sidebar::Entry;
use crate::{App, address};

/// Rows in the list, the first one is what Enter does.
pub const ROWS: usize = 7;

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub url: String,
    pub title: String,
    pub bookmark: bool,
}

/// Address as people type it: no scheme, no `www.`, no closing `/`.
fn bare(url: &str) -> &str {
    let u = url.split_once("://").map_or(url, |(_, r)| r);
    u.strip_prefix("www.").unwrap_or(u).trim_end_matches('/')
}

fn web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// Best matches for `q`: every word must be in the title or the address. Addresses that start with
/// `q` come first, then titles with a word that does, then the rest; newest first in each group.
pub fn find(q: &str, bookmarks: &[Entry], history: &[Entry], max: usize) -> Vec<Hit> {
    let q = q.trim().to_lowercase();
    let typed = bare(&q).to_string();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() || typed.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u8, usize, Hit)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (at, (e, bookmark)) in bookmarks.iter().map(|e| (e, true)).chain(history.iter().map(|e| (e, false))).enumerate() {
        if !web(&e.url) || e.url.len() > 2000 {
            continue;
        }
        let (addr, title) = (bare(&e.url).to_lowercase(), e.title.to_lowercase());
        let group = if addr.starts_with(&typed) {
            0
        } else if words.iter().all(|w| title.split(|c: char| !c.is_alphanumeric()).any(|t| t.starts_with(w)) || addr.contains(w)) {
            if title.contains(words[0]) { 1 } else { 2 }
        } else if words.iter().all(|w| title.contains(w) || addr.contains(w)) {
            3
        } else {
            continue;
        };
        if seen.insert(addr) {
            found.push((group, at, Hit { url: e.url.clone(), title: e.title.clone(), bookmark }));
        }
    }
    // A site's shortest address (its front page) before its inner pages.
    found.sort_by_key(|(g, at, h)| (*g, if *g == 0 { bare(&h.url).matches('/').count().min(1) } else { 0 }, *at));
    found.into_iter().take(max).map(|(_, _, h)| h).collect()
}

/// What the field can complete `q` to, and the address it stands for: the site's name first, its
/// path once the user types one.
pub fn complete(q: &str, hits: &[Hit]) -> Option<(String, String)> {
    let low = q.to_lowercase();
    if q.is_empty() || q.contains(char::is_whitespace) || q.contains("://") {
        return None;
    }
    let short = low.strip_prefix("www.").unwrap_or(&low);
    let h = hits.iter().find(|h| !short.is_empty() && bare(&h.url).to_lowercase().starts_with(short))?;
    let full = bare(&h.url);
    let (text, url) = if low.contains('/') {
        (full.to_string(), h.url.clone())
    } else {
        let site = full.split(['/', '?', '#']).next()?;
        let end = h.url.find(site)? + site.len();
        (site.to_string(), format!("{}/", &h.url[..end]))
    };
    let text = if low.starts_with("www.") { format!("www.{text}") } else { text };
    // Same letters as typed, then the rest.
    (text.len() > q.len() && text.is_char_boundary(q.len())).then(|| (format!("{q}{}", &text[q.len()..]), url))
}

impl App {
    /// The user typed `q`; `may_complete` = at the end of the text, not while deleting.
    pub fn suggest(&mut self, q: &str, may_complete: bool, rect: &str) {
        let hits = find(q, &self.stores.bookmarks, &self.stores.history, ROWS);
        let done = if may_complete { complete(q, &hits) } else { None };
        let mut rows = Vec::new();
        match &done {
            Some((text, url)) => {
                let front = hits.iter().find(|h| h.url.trim_end_matches('/') == url.trim_end_matches('/'));
                let title = front.map(|h| h.title.as_str()).filter(|t| !t.is_empty()).unwrap_or(text);
                rows.push(Row { url: url.clone(), text: title.into(), note: bare(url).into(), pic: "globe" });
            }
            None => {
                let Some(url) = crate::normalize(q) else { return self.suggest_end() };
                rows.push(if address::is_search(q) {
                    Row { url, text: q.trim().into(), note: format!("Search with {}", self.look.engine_name()), pic: "search" }
                } else {
                    Row { note: String::new(), text: bare(&url).into(), url, pic: "globe" }
                });
            }
        }
        for h in hits {
            if rows.len() < ROWS && h.url.trim_end_matches('/') != rows[0].url.trim_end_matches('/') {
                let (text, note) = if h.title.is_empty() { (bare(&h.url).to_string(), String::new()) } else { (h.title, bare(&h.url).to_string()) };
                rows.push(Row { url: h.url, text, note, pic: if h.bookmark { "star" } else { "history" } });
            }
        }
        let state = json!({
            "q": q, "done": done.map(|(text, url)| json!({"text": text, "url": url})),
            "rows": rows.iter().map(|r| json!({"url": r.url, "show": bare(&r.url)})).collect::<Vec<Value>>(),
        });
        let _ = self.ui.evaluate_script(&format!("window.F&&F.suggest({state})"));
        self.show_list(rect, rows, ROWS);
    }

    pub fn suggest_end(&mut self) {
        self.close_list();
    }

    /// A row of the list was clicked.
    pub fn suggest_pick(&mut self, url: &str) {
        let url = url.to_string();
        self.load_in_active(&url);
        let _ = self.ui.evaluate_script("document.activeElement&&document.activeElement.blur()");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(url: &str, title: &str) -> Entry {
        Entry { url: url.into(), title: title.into(), time: 1 }
    }

    #[test]
    fn addresses_first_then_titles() {
        let b = [e("https://news.example/", "Morning news")];
        let h = [e("https://github.com/serdevir91/ferrow", "Ferrow"), e("https://github.com/", "GitHub"), e("https://a.example/git", "Notes on git"), e("https://www.news.example", "x"), e("ferrow://home/", "git")];
        let got: Vec<_> = find("git", &b, &h, 9).into_iter().map(|h| h.url).collect();
        assert_eq!(got, ["https://github.com/", "https://github.com/serdevir91/ferrow", "https://a.example/git"]);
        // The same page once, as the bookmark.
        let got = find("NEWS", &b, &h, 9);
        assert_eq!((got.len(), got[0].bookmark), (1, true));
        assert_eq!(find("notes git", &b, &h, 9).len(), 1);
        assert!(find("  ", &b, &h, 9).is_empty() && find("https://", &b, &h, 9).is_empty());
    }

    #[test]
    fn completes_the_site_then_the_path() {
        let hits = find("gi", &[], &[e("https://www.github.com/serdevir91/ferrow", "")], 9);
        assert_eq!(complete("gi", &hits), Some(("github.com".into(), "https://www.github.com/".into())));
        assert_eq!(complete("Gi", &hits), Some(("Github.com".into(), "https://www.github.com/".into())));
        assert_eq!(complete("www.gi", &hits), Some(("www.github.com".into(), "https://www.github.com/".into())));
        assert_eq!(complete("github.com/ser", &hits), Some(("github.com/serdevir91/ferrow".into(), "https://www.github.com/serdevir91/ferrow".into())));
        assert_eq!(complete("github.com", &hits), None);
        assert_eq!(complete("gi x", &hits), None);
        assert_eq!(complete("tub", &hits), None);
        let local = find("nas", &[], &[e("http://nas.example:8080/x", "")], 9);
        assert_eq!(complete("nas", &local), Some(("nas.example:8080".into(), "http://nas.example:8080/".into())));
    }
}
