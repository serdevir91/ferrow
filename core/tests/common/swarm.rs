//! A small BitTorrent world on this computer: a tracker that also serves a page with a magnet link and a
//! `.torrent` download, and a seeder. Made-up files only. Used by `torrent_it.rs` and `examples/torrent_site.rs`.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ferrow_core::torrent::{Config, Torrents};

type Peers = Arc<Mutex<HashMap<String, HashSet<u16>>>>;
type Files = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

pub struct Site {
    pub port: u16,
    /// `name.torrent` -> content.
    #[allow(dead_code)]
    pub files: Files,
    /// Ports the tracker tells about nobody: they wait until somebody comes.
    #[allow(dead_code)]
    pub blind: Arc<Mutex<HashSet<u16>>>,
}

/// HTTP tracker (compact peers, always on 127.0.0.1) and the test page.
pub fn site(port: u16) -> Site {
    let l = TcpListener::bind(("0.0.0.0", port)).expect("port");
    let port = l.local_addr().unwrap().port();
    let files: Files = Arc::default();
    let blind: Arc<Mutex<HashSet<u16>>> = Arc::default();
    let (peers, f, b) = (Peers::default(), files.clone(), blind.clone());
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let (peers, f, b) = (peers.clone(), f.clone(), b.clone());
            std::thread::spawn(move || drop(answer(c, &peers, &f, &b)));
        }
    });
    Site { port, files, blind }
}

fn answer(mut c: TcpStream, peers: &Peers, files: &Files, blind: &Mutex<HashSet<u16>>) -> std::io::Result<()> {
    let mut b = vec![0; 8192];
    let n = c.read(&mut b)?;
    let head = String::from_utf8_lossy(&b[..n]).into_owned();
    let path = head.split(' ').nth(1).unwrap_or("/").to_string();
    let host = head.lines().find_map(|l| l.strip_prefix("Host: ").or(l.strip_prefix("host: "))).unwrap_or("127.0.0.1").split(':').next().unwrap_or("127.0.0.1").to_string();
    let (kind, extra, body) = if let Some(q) = path.strip_prefix("/announce?") {
        let get = |k: &str| q.split('&').find_map(|p| p.strip_prefix(k)?.strip_prefix('=')).unwrap_or_default().to_string();
        let port = get("port").parse::<u16>().unwrap_or(0);
        let mut g = peers.lock().unwrap();
        let set = g.entry(get("info_hash").to_lowercase()).or_default();
        // Peers are reached at the address the tracker was reached at (an emulator uses 10.0.2.2).
        let ip = host.parse::<std::net::Ipv4Addr>().unwrap_or(std::net::Ipv4Addr::LOCALHOST).octets();
        let list: Vec<u8> = set.iter().filter(|p| **p != port && !blind.lock().unwrap().contains(&port)).flat_map(|p| ip.into_iter().chain(p.to_be_bytes())).collect();
        if get("event") == "stopped" {
            set.remove(&port);
        } else {
            set.insert(port);
        }
        let mut out = format!("d8:intervali2e12:min intervali2e5:peers{}:", list.len()).into_bytes();
        out.extend(list);
        out.push(b'e');
        ("text/plain", String::new(), out)
    } else if let Some((name, data)) = files.lock().unwrap().iter().find(|(n, _)| path == format!("/get/{}", n.replace(' ', "%20"))) {
        ("application/x-bittorrent", format!("Content-Disposition: attachment; filename=\"{name}\"\r\n"), data.clone())
    } else {
        let mut page = "<!doctype html><title>Torrent test</title><body style='font:20px sans-serif'>".to_string();
        let t = Torrents::new(&std::env::temp_dir().join(format!("ferrow-site-{}", std::process::id())), Config::new(PathBuf::from("/nowhere")));
        for (i, (name, data)) in files.lock().unwrap().iter().enumerate() {
            let id = t.add_file(data, true).unwrap();
            let link = t.list().iter().find(|v| v["id"] == format!("a{id}")).map(|v| v["url"].as_str().unwrap().to_string()).unwrap();
            page.push_str(&format!("<p><a id=m{i} href=\"{}\">magnet {name}</a> <p><a id=f{i} href='/get/{name}'>file {name}</a> ", link.replace('&', "&amp;")));
            t.drop_add(id);
        }
        ("text/html", String::new(), page.into_bytes())
    };
    write!(c, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    c.write_all(&body)
}

/// `n` bytes that do not repeat.
pub fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed | 1;
    let mut v = Vec::with_capacity(n + 8);
    while v.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend(x.to_le_bytes());
    }
    v.truncate(n);
    v
}

pub fn make(path: &Path, tracker: &str) -> Vec<u8> {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let o = librqbit::CreateTorrentOptions { name: None, trackers: vec![tracker.into()], piece_length: Some(32 << 10) };
        librqbit::create_torrent(path, o, &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap().as_bytes().unwrap().to_vec()
    })
}

pub fn local(dir: &Path) -> Config {
    Config { dht: false, upnp: false, ..Config::new(dir.to_path_buf()) }
}

pub fn wait(t: &Torrents, what: &str, secs: u64, ok: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        let l = t.list();
        if let Some(v) = l.iter().find(|v| ok(v)) {
            return v.clone();
        }
        assert!(Instant::now() < end, "timeout: {what}: {l:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Shares `data` (a file or folder) from its own folder without limit.
pub fn seeder(state: &Path, data: &Path, torrent: &[u8]) -> Torrents {
    let t = Torrents::new(state, Config { ratio: -1.0, ..local(data.parent().unwrap()) });
    let id = t.add_file(torrent, false).unwrap();
    t.start(id, None, None).unwrap();
    wait(&t, "seeding", 60, |v| v["status"] == "seeding");
    t
}

/// The same seeder after a restart.
#[allow(dead_code)]
pub fn seeder_again(state: &Path, dir: &Path) -> Torrents {
    Torrents::new(state, Config { ratio: -1.0, ..local(dir) })
}
