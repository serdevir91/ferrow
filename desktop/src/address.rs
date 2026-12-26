//! What the user typed into the address field: an address or a search. Also: is an address part of this
//! computer or its network (no https there, and not reachable for extensions without a permission).

use std::net::{Ipv4Addr, Ipv6Addr};

/// Search engines as (id, name, address with `%s`), same list as Android `Engine`.
pub const ENGINES: [(&str, &str, &str); 7] = [
    ("google", "Google", "https://www.google.com/search?q=%s"),
    ("duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q=%s"),
    ("bing", "Bing", "https://www.bing.com/search?q=%s"),
    ("brave", "Brave Search", "https://search.brave.com/search?q=%s"),
    ("startpage", "Startpage", "https://www.startpage.com/do/search?query=%s"),
    ("ecosia", "Ecosia", "https://www.ecosia.org/search?q=%s"),
    ("yandex", "Yandex", "https://yandex.com/search/?text=%s"),
];

pub fn known_engine(id: &str) -> bool {
    ENGINES.iter().any(|e| e.0 == id)
}

/// An own search address: a web address with one `%s`, not in the host.
pub fn custom_template(t: &str) -> Option<String> {
    let t = t.trim();
    let u = url::Url::parse(&t.replacen("%s", "ferrow", 1)).ok()?;
    let host_ok = !t.split("://").nth(1)?.split(['/', '?', '#']).next()?.contains("%s");
    (t.matches("%s").count() == 1 && host_ok && matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none() && t.len() < 500).then(|| t.to_string())
}

/// The `%s` address of an engine id (unknown: Google).
pub fn template(id: &str) -> &'static str {
    ENGINES.iter().find(|e| e.0 == id).unwrap_or(&ENGINES[0]).2
}

pub fn search_url(q: &str, template: &str) -> String {
    let q: String = q
        .trim()
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    template.replace("%s", &q)
}

fn local_v4(a: Ipv4Addr) -> bool {
    // 0.0.0.0/8 reaches this computer too; 100.64.0.0/10 = carrier NAT and private overlay networks.
    let o = a.octets();
    a.is_loopback() || a.is_private() || a.is_link_local() || o[0] == 0 || (o[0] == 100 && (64..128).contains(&o[1])) || a.is_broadcast() || a.is_multicast()
}

fn local_v6(a: Ipv6Addr) -> bool {
    let s = a.segments();
    if let Some(v4) = a.to_ipv4_mapped() {
        return local_v4(v4);
    }
    a.is_loopback() || a.is_unspecified() || a.is_multicast() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
}

/// An address on this computer or the local network.
pub fn is_local(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    match u.host() {
        Some(url::Host::Ipv4(a)) => local_v4(a),
        Some(url::Host::Ipv6(a)) => local_v6(a),
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            !d.contains('.') || [".localhost", ".local", ".lan", ".home.arpa", ".internal"].iter().any(|s| d.ends_with(s))
        }
        None => false,
    }
}

/// Address for what the user typed; `None` = nothing. Words, e-mail addresses and names with an unknown
/// ending become a search with `template`.
pub fn normalize(input: &str, template: &str) -> Option<String> {
    let t = input.trim();
    if t.is_empty() {
        return None;
    }
    let low = t.to_ascii_lowercase();
    // `javascript:` and `data:` text from somewhere else must not run: it is searched.
    if !t.contains(char::is_whitespace) && (low.starts_with("about:") || low.starts_with("mailto:") || low.starts_with("tel:")) {
        return Some(t.to_string());
    }
    if low.starts_with("magnet:?") {
        return Some(t.replace(' ', "%20"));
    }
    if low.split_once("://").is_some_and(|(s, _)| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))) {
        return Some(t.replace(' ', "%20"));
    }
    Some(site(t).unwrap_or_else(|| search_url(t, template)))
}

/// Whether [`normalize`] makes a search of it.
pub fn is_search(input: &str) -> bool {
    const T: &str = "search:%s";
    normalize(input, T).is_some_and(|u| u == search_url(input, T))
}

/// `t` without a scheme as an address, if it is one.
fn site(t: &str) -> Option<String> {
    let host_end = t.find(['/', '?', '#']).unwrap_or(t.len());
    let (authority, rest) = t.split_at(host_end);
    if authority.is_empty() || authority.contains(|c: char| c.is_whitespace() || c == '@') {
        return None;
    }
    let probe = url::Url::parse(&format!("http://{authority}/")).ok()?;
    let host = probe.host_str()?.to_string();
    let port = authority.rsplit_once(':').filter(|(h, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (!h.contains(':') || h.ends_with(']'))).map(|(_, p)| p);
    // "1.5" and "3" parse as IPv4 addresses, but nobody means one.
    let number = authority.bytes().all(|b| b.is_ascii_digit() || b == b'.') && authority.split('.').count() != 4;
    if number {
        return None;
    }
    let ip = matches!(probe.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)));
    let local = is_local(probe.as_str());
    let known = ferrow_core::site::registrable_domain(&host).is_some();
    let single = !host.contains('.') && !ip;
    // One word is a search, unless it has a port, is followed by a path or is localhost.
    let ok = ip || known || (local && !single) || host == "localhost" || (port.is_some() && !authority.starts_with(':')) || (rest.starts_with('/') && single && rest.len() > 1 && !rest.contains(' '));
    if !ok {
        return None;
    }
    let secure = match port {
        Some("443" | "8443") => true,
        Some(_) => false,
        None => !local,
    };
    Some(format!("{}://{authority}{}", if secure { "https" } else { "http" }, rest.replace(' ', "%20")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = "https://www.google.com/search?q=%s";

    fn n(s: &str) -> String {
        normalize(s, G).unwrap_or_default()
    }

    #[test]
    fn addresses_and_searches() {
        for (typed, want) in [
            ("example.com", "https://example.com"),
            ("example.com/a b?q=1", "https://example.com/a%20b?q=1"),
            ("www.garanti.com.tr", "https://www.garanti.com.tr"),
            ("http://example.com/x", "http://example.com/x"),
            ("localhost", "http://localhost"),
            ("localhost:3000/app", "http://localhost:3000/app"),
            ("192.168.1.1", "http://192.168.1.1"),
            ("8.8.8.8", "https://8.8.8.8"),
            ("nas:5000", "http://nas:5000"),
            ("nas.local", "http://nas.local"),
            ("example.com:8080", "http://example.com:8080"),
            ("example.com:8443", "https://example.com:8443"),
            ("[::1]:80", "http://[::1]:80"),
            ("about:blank", "about:blank"),
            ("mailto:a@b.co", "mailto:a@b.co"),
        ] {
            assert_eq!(n(typed), want, "{typed}");
        }
        for typed in ["weather", "what is 3.5", "3.14", "node.js tutorial", "someone@example.com", "foo.notatld", "c++", "a: b", "javascript:alert(1)", "what is http://", "1/2 cup in ml"] {
            assert!(n(typed).starts_with("https://www.google.com/search?q="), "{typed} -> {}", n(typed));
        }
        assert_eq!(normalize("  ", G), None);
        assert!(is_search("weather today") && !is_search("example.com") && !is_search("about:blank") && !is_search(""));
        assert!(custom_template("https://s.example/?q=%s").is_some());
        for t in ["", "https://s.example/", "javascript:alert(%s)", "https://%s.example/", "https://a:b@s.example/%s", "https://s.example/%s%s"] {
            assert_eq!(custom_template(t), None, "{t}");
        }
        assert_eq!(normalize("a b&c", template("duckduckgo")).as_deref(), Some("https://duckduckgo.com/?q=a+b%26c"));
    }

    #[test]
    fn local_addresses() {
        for u in ["http://localhost:1/", "http://127.0.0.1/", "http://10.1.2.3/", "http://192.168.0.1/", "http://169.254.169.254/", "http://[::1]/", "http://[fd00::1]/", "http://[::ffff:127.0.0.1]/", "http://router/", "http://nas.local/", "http://0/", "http://2130706433/", "http://100.100.1.1/"] {
            assert!(is_local(u), "{u}");
        }
        for u in ["https://example.com/", "http://8.8.8.8/", "http://[2606:4700::1111]/", "http://localhost.example.com/", "nonsense"] {
            assert!(!is_local(u), "{u}");
        }
    }
}
