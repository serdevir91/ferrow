//! http links open over https first, as in Chrome and Safari. Many sites no longer answer on port 80 at all, so an old
//! `http://` link hung until the time ran out and the page looked dead. No https there (error, or no answer within
//! [`WAIT`]): the http address opens after all, and the host is left alone for a while.
//!
//! The engine hooks ask [`upgrade`] for each main-frame GET (`nav_mac.rs` policy, `loading.rs` on Windows).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const WAIT: Duration = Duration::from_secs(5);
/// How long a host without https is remembered.
const PLAIN: Duration = Duration::from_secs(600);
/// A page that sends https back to http by script would go round in circles.
const CIRCLE: Duration = Duration::from_secs(10);

struct Try {
    http: String,
    host: String,
    at: Instant,
    /// The page has begun to arrive.
    there: bool,
}

#[derive(Default)]
struct State {
    /// Running attempt of each tab.
    tries: HashMap<u32, Try>,
    plain: HashMap<String, Instant>,
    /// Upgrades of a host within [`CIRCLE`].
    count: HashMap<String, (u32, Instant)>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The https address and the host of an http page on the internet. Not for this network, bare IP addresses or a
/// port of its own: https is not to be expected there.
fn twin(url: &str) -> Option<(String, String)> {
    let mut u = url::Url::parse(url).ok()?;
    if u.scheme() != "http" || u.port().is_some() || crate::is_internal(url) || crate::address::is_local(url) {
        return None;
    }
    let host = u.domain()?.to_ascii_lowercase();
    u.set_scheme("https").ok()?;
    Some((u.into(), host))
}

impl State {
    fn upgrade(&mut self, tab: u32, url: &str, now: Instant) -> Option<String> {
        let (https, host) = twin(url)?;
        self.plain.retain(|_, t| now.duration_since(*t) < PLAIN);
        self.count.retain(|_, (_, t)| now.duration_since(*t) < CIRCLE);
        if self.plain.contains_key(&host) {
            return None;
        }
        let n = self.count.entry(host.clone()).or_insert((0, now));
        n.0 += 1;
        // The https address of this very page led back to http, or the page keeps doing that by script.
        if n.0 > 3 || self.tries.get(&tab).is_some_and(|t| !t.there && t.http == url) {
            self.tries.remove(&tab);
            self.plain.insert(host, now);
            return None;
        }
        self.tries.insert(tab, Try { http: url.into(), host, at: now, there: false });
        Some(https)
    }

    /// The attempt of `tab` came to nothing: the http address to open.
    fn give_up(&mut self, tab: u32, now: Instant) -> Option<String> {
        let t = self.tries.remove(&tab)?;
        self.plain.insert(t.host, now);
        Some(t.http)
    }
}

/// The address to load in place of `url`, if any.
pub fn upgrade(tab: u32, url: &str) -> Option<String> {
    state().upgrade(tab, url, Instant::now())
}

/// The tab's page begins to arrive (`done` = it is complete).
pub fn arrived(tab: u32, done: bool) {
    let mut s = state();
    if done {
        s.tries.remove(&tab);
    } else if let Some(t) = s.tries.get_mut(&tab) {
        t.there = true;
    }
}

/// `url` failed to load in `tab`: the http address to open in its place.
pub fn failed(tab: u32, url: &str) -> Option<String> {
    let mut s = state();
    let host = url::Url::parse(url).ok().filter(|u| u.scheme() == "https")?.domain()?.to_ascii_lowercase();
    if s.tries.get(&tab)?.host != host {
        return None;
    }
    s.give_up(tab, Instant::now())
}

/// [`WAIT`] is over: the http address to open when https has not answered.
pub fn late(tab: u32) -> Option<String> {
    let mut s = state();
    if s.tries.get(&tab).is_none_or(|t| t.there || t.at.elapsed() < WAIT) {
        return None;
    }
    s.give_up(tab, Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_on_the_internet() {
        assert_eq!(twin("http://obs.gazi.edu.tr/oibs/ina_app/?a=1#b").unwrap().0, "https://obs.gazi.edu.tr/oibs/ina_app/?a=1#b");
        assert_eq!(twin("http://a.example:80/").unwrap().0, "https://a.example/");
        for u in ["https://a.example/", "http://a.example:8080/", "http://192.168.1.1/", "http://93.184.215.14/", "http://localhost/", "http://nas.local/", "http://router/", "about:blank", ""] {
            assert!(twin(u).is_none(), "{u}");
        }
    }

    #[test]
    fn falls_back_once_and_remembers() {
        let (mut s, t) = (State::default(), Instant::now());
        assert_eq!(s.upgrade(1, "http://a.example/x", t).as_deref(), Some("https://a.example/x"));
        assert_eq!(s.give_up(1, t).as_deref(), Some("http://a.example/x"));
        assert_eq!(s.upgrade(1, "http://a.example/x", t), None);
        assert_eq!(s.upgrade(2, "http://a.example/y", t), None);
        assert!(s.upgrade(1, "http://a.example/x", t + PLAIN).is_some());
    }

    #[test]
    fn no_circles() {
        let (mut s, t) = (State::default(), Instant::now());
        // The server sends https back to http.
        assert!(s.upgrade(1, "http://a.example/", t).is_some());
        assert_eq!(s.upgrade(1, "http://a.example/", t), None);
        // The page does it by script, after it was there.
        let mut n = 0;
        while s.upgrade(1, "http://b.example/", t).is_some() {
            s.tries.get_mut(&1).unwrap().there = true;
            n += 1;
            assert!(n < 5);
        }
    }
}
