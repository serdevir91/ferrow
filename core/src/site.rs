//! Registrable domains (eTLD+1) by the full Public Suffix List, private section included: saved
//! passwords and per-site rules must never cross owners on shared hosts (`a.duckdns.org` / `b.duckdns.org`).

/// Registrable domain of a host ("m.facebook.com" -> "facebook.com"). `None` for IPs, single
/// labels, public suffixes themselves and top-level domains the list does not know.
pub fn registrable_domain(host: &str) -> Option<String> {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() || h.contains([':', '/', '@', ' ']) || h.parse::<std::net::Ipv4Addr>().is_ok() {
        return None;
    }
    let d = psl::domain(h.as_bytes())?;
    if !d.suffix().is_known() {
        return None;
    }
    std::str::from_utf8(d.as_bytes()).ok().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::registrable_domain as rd;

    #[test]
    fn owners() {
        for (host, want) in [
            ("m.facebook.com", Some("facebook.com")),
            ("Example.COM.", Some("example.com")),
            ("www.garanti.com.tr", Some("garanti.com.tr")),
            ("a.b.co.uk", Some("b.co.uk")),
            ("evil.duckdns.org", Some("evil.duckdns.org")),
            ("x.evil.duckdns.org", Some("evil.duckdns.org")),
            ("foo.github.io", Some("foo.github.io")),
            ("me.r2.dev", Some("me.r2.dev")),
        ] {
            assert_eq!(rd(host).as_deref(), want, "{host}");
        }
        for host in ["", "localhost", "com", "co.uk", "github.io", "duckdns.org", "192.168.1.1", "::1", "[::1]", "nas.fritzbox"] {
            assert_eq!(rd(host), None, "{host}");
        }
    }
}
