//! Site icons in the tab strip. The page is asked for its icon address once it has loaded; Ferrow
//! fetches the picture itself, without cookies, so the toolbar never loads anything from a site.
//! https pages of normal tabs only: an incognito tab leaves no extra request behind.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;

use crate::nav::NavEv;
use crate::{App, Ev};

/// Larger files are not icons.
const MAX: u64 = 200_000;
/// Icons kept in memory (one per address).
const KEEP: usize = 300;

/// The page's icon address: the one nearest to 32 px, an SVG first; without any, `/favicon.ico`.
const FIND_JS: &str = r#"(function(){try{
var best=null,score=1e9;
for(var l of document.querySelectorAll('link[rel~="icon" i],link[rel="apple-touch-icon" i]')){
if(!l.href||/dark/.test(l.media))continue;
var n=parseInt((l.getAttribute('sizes')||'').split('x')[0])||0,s=/svg/.test(l.type)||/\.svg($|\?)/.test(l.href)?0:n?(n>=32?n-32:200-n):90;
if(l.rel.indexOf('apple')===0)s+=60;
if(s<score){score=s;best=l.href}}
return best||location.origin+'/favicon.ico'}catch(e){return ''}})()"#;

/// Icons by number; pages and the tab strip only ever see the number and the picture.
#[derive(Default)]
pub struct Icons {
    numbers: HashMap<String, u32>,
    pictures: HashMap<u32, String>,
    last: u32,
}

impl Icons {
    fn add(&mut self, href: &str, uri: String) -> u32 {
        self.last += 1;
        self.numbers.insert(href.to_string(), self.last);
        self.pictures.insert(self.last, uri);
        self.last
    }
}

fn host(url: &str) -> Option<String> {
    url::Url::parse(url).ok().filter(|u| u.scheme() == "https")?.host_str().map(str::to_string)
}

/// Picture type by content; the server's own claim does not count.
fn kind(b: &[u8]) -> Option<&'static str> {
    if let Some(t) = ferrow_core::drive::photo_type(b) {
        return Some(t);
    }
    if b.starts_with(b"GIF8") {
        return Some("image/gif");
    }
    if b.starts_with(&[0, 0, 1, 0]) {
        return Some("image/x-icon");
    }
    let head = String::from_utf8_lossy(&b[..b.len().min(600)]).to_ascii_lowercase();
    let head = head.trim_start_matches('\u{feff}').trim_start();
    ((head.starts_with("<svg") || head.starts_with("<?xml") || head.starts_with("<!--")) && head.contains("<svg")).then_some("image/svg+xml")
}

/// The icon as a `data:` address, or "" (also remembered, so it is not asked for again).
fn fetch(href: &str) -> String {
    let agent: ureq::Agent = ureq::Agent::config_builder().https_only(true).max_redirects(4).timeout_global(Some(Duration::from_secs(15))).build().into();
    let bytes = agent.get(href).header("User-Agent", crate::ext::user_agent()).call().ok().and_then(|mut r| r.body_mut().with_config().limit(MAX).read_to_vec().ok());
    match bytes.as_deref().and_then(|b| Some((kind(b)?, b))) {
        Some((t, b)) => format!("data:{t};base64,{}", base64::engine::general_purpose::STANDARD.encode(b)),
        None => String::new(),
    }
}

impl App {
    /// A page of the tab starts: another site's icon goes away at once.
    pub fn icon_leave(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        if t.icon.0 != 0 && host(&t.url).as_deref() != Some(t.icon.1.as_str()) {
            t.icon = (0, String::new());
        }
    }

    /// The page has loaded: asks it where its icon is.
    pub fn icon_find(&self, i: usize) {
        let t = &self.tabs[i];
        let (Some(v), Some(h)) = (&t.view, host(&t.url)) else { return };
        if t.private {
            return;
        }
        let (id, p) = (t.id, self.proxy.clone());
        let _ = v.evaluate_script_with_callback(FIND_JS, move |r| {
            if let Ok(href) = serde_json::from_str::<String>(&r) {
                let _ = p.send_event(Ev::Nav(NavEv::IconAt(id, h.clone(), href)));
            }
        });
    }

    /// The page named its icon.
    pub fn icon_at(&mut self, id: u32, page: String, href: String) {
        if let Some(&n) = self.icons.numbers.get(&href) {
            return self.icon_set(id, page, n);
        }
        if href.len() > 4000 && !href.starts_with("data:image/") || href.len() as u64 > 2 * MAX {
            return;
        }
        if self.icons.numbers.len() > KEEP {
            let used: Vec<u32> = self.tabs.iter().map(|t| t.icon.0).collect();
            self.icons.numbers.retain(|_, n| used.contains(n));
            self.icons.pictures.retain(|n, _| used.contains(n));
        }
        if href.starts_with("data:image/") {
            let n = self.icons.add(&href, href.clone());
            return self.icon_set(id, page, n);
        }
        if !href.starts_with("https://") {
            return;
        }
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            let uri = fetch(&href);
            let _ = p.send_event(Ev::Nav(NavEv::Icon(id, page, href, uri)));
        });
    }

    /// The picture is here.
    pub fn icon_got(&mut self, id: u32, page: String, href: String, uri: String) {
        let n = match self.icons.numbers.get(&href) {
            Some(&n) => n,
            None => self.icons.add(&href, uri),
        };
        self.icon_set(id, page, n);
    }

    fn icon_set(&mut self, id: u32, page: String, n: u32) {
        let Some(i) = self.index_of(id) else { return };
        // The tab may be on another site by now. An empty picture: no icon.
        let t = &mut self.tabs[i];
        if host(&t.url).as_deref() != Some(page.as_str()) || t.failed {
            return;
        }
        let n = if self.icons.pictures.get(&n).is_some_and(|u| !u.is_empty()) { n } else { 0 };
        if t.icon.0 != n {
            t.icon = (n, page);
            self.render();
        }
    }

    /// The tab strip does not have this picture yet.
    pub fn send_icon(&self, n: u32) {
        if let Some(uri) = self.icons.pictures.get(&n) {
            self.send_chrome(&format!("window.F&&F.icon({n},{})", serde_json::Value::from(uri.as_str())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pictures_count() {
        assert_eq!(kind(b"\x89PNG\r\n\x1a\nxx"), Some("image/png"));
        assert_eq!(kind(&[0, 0, 1, 0, 1, 0]), Some("image/x-icon"));
        assert_eq!(kind(b"GIF89a"), Some("image/gif"));
        assert_eq!(kind("\u{feff} <?xml version=\"1.0\"?><svg xmlns=\"x\"/>".as_bytes()), Some("image/svg+xml"));
        assert_eq!(kind(b"<!doctype html><svg></svg>"), None);
        assert_eq!(kind(b""), None);
    }

    #[test]
    fn https_hosts_only() {
        assert_eq!(host("https://a.example/x").as_deref(), Some("a.example"));
        assert_eq!(host("http://a.example/x"), None);
        assert_eq!(host("ferrow://home/"), None);
    }
}
