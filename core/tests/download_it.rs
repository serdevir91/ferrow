//! Download engine against a local Python server (`dl_server.py`, written to a temp folder):
//! kill mid-download and continue from the saved offsets, a server without Range support, and a
//! 429-then-OK server. Needs `python3` on PATH.
#![cfg(feature = "download")]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ferrow_core::download::{parse_state, sha256_file};
use serde_json::Value;

const SERVER: &str = include_str!("dl_server.py");
const PROXY_VARS: [&str; 6] = ["http_proxy", "https_proxy", "all_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"];

struct Server {
    child: Child,
    port: u16,
    log: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ferrow-dl-it-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Deterministic pseudo-random bytes (xorshift), so a wrong offset changes the hash.
fn source(dir: &Path, name: &str, len: usize) -> PathBuf {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15 ^ len as u64;
    let mut v = Vec::with_capacity(len);
    while v.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.truncate(len);
    let p = dir.join(name);
    std::fs::write(&p, v).unwrap();
    p
}

fn server(work: &Path, root: &Path, mode: &str, rate: u32) -> Server {
    let script = work.join("dl_server.py");
    std::fs::write(&script, SERVER).unwrap();
    let port_file = work.join("port");
    let log = work.join("server.log");
    let child = Command::new("python3")
        .arg(&script)
        .arg(root)
        .arg(&port_file)
        .arg(&log)
        .arg(mode)
        .arg(rate.to_string())
        .stdout(Stdio::null())
        .spawn()
        .expect("python3");
    let mut srv = Server { child, port: 0, log };
    let t = Instant::now();
    loop {
        if let Ok(s) = std::fs::read_to_string(&port_file) {
            if let Ok(port) = s.trim().parse() {
                srv.port = port;
                return srv;
            }
        }
        assert!(t.elapsed() < Duration::from_secs(15), "server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn dl(state: &Path, out: &Path, url: &str, connections: u8) -> Child {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ferrow-dl"));
    c.arg(state).arg(out).arg(url).arg(connections.to_string()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    for v in PROXY_VARS {
        c.env_remove(v);
    }
    c.env("NO_PROXY", "*").env("no_proxy", "*");
    c.spawn().unwrap()
}

/// Waits for the process and returns its `done <path> <sha>` line parts.
fn finish(mut c: Child, limit: Duration) -> (PathBuf, String) {
    let t = Instant::now();
    loop {
        if let Some(st) = c.try_wait().unwrap() {
            let mut lines = Vec::new();
            for l in BufReader::new(c.stdout.take().unwrap()).lines() {
                lines.push(l.unwrap());
            }
            let last = lines.last().cloned().unwrap_or_default();
            assert!(st.success(), "ferrow-dl failed: {lines:?}");
            let rest = last.strip_prefix("done ").expect("done line");
            let (path, sha) = rest.rsplit_once(' ').unwrap();
            return (PathBuf::from(path), sha.to_string());
        }
        assert!(t.elapsed() < limit, "download took too long");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The only state file in `state` as (meta, segments).
fn state_of(state: &Path) -> Option<(ferrow_core::download::Meta, Vec<(u64, i64, u64)>)> {
    let f = std::fs::read_dir(state).ok()?.flatten().find(|f| f.path().extension().is_some_and(|e| e == "json"))?;
    let v: Value = serde_json::from_slice(&std::fs::read(f.path()).ok()?).ok()?;
    parse_state(&v)
}

fn log_lines(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// Kills the downloader once the saved state shows at least `min` bytes; returns the state.
fn kill_midway(mut c: Child, state: &Path, min: u64) -> (ferrow_core::download::Meta, Vec<(u64, i64, u64)>) {
    let t = Instant::now();
    loop {
        if let Some((m, segs)) = state_of(state) {
            let done: u64 = segs.iter().map(|&(s, _, p)| p - s).sum();
            if done >= min && m.total > 0 && done < m.total as u64 {
                c.kill().unwrap(); // SIGKILL: no chance to save anything more
                c.wait().unwrap();
                // Read again: the last checkpoint before the kill.
                return state_of(state).unwrap();
            }
        }
        assert!(c.try_wait().unwrap().is_none(), "download finished before it could be killed");
        assert!(t.elapsed() < Duration::from_secs(30), "no progress saved");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn resume_after_kill_with_ranges() {
    let w = temp("range");
    let (root, out, state) = (w.join("root"), w.join("out"), w.join("state"));
    std::fs::create_dir_all(&root).unwrap();
    let src = source(&root, "big.bin", 6 * 1024 * 1024 + 12345);
    let srv = server(&w, &root, "range", 600 * 1024);
    let url = format!("http://127.0.0.1:{}/big.bin", srv.port);

    let first = dl(&state, &out, &url, 4);
    let (meta, saved) = kill_midway(first, &state, 1536 * 1024);
    assert!(meta.ranges && meta.planned);
    assert_eq!(saved.len(), 4, "4 segments planned");
    assert!(out.join("big.bin.part").exists());
    let seen = log_lines(&srv.log).len();

    let second = dl(&state, &out, &url, 4);
    let (path, sha) = finish(second, Duration::from_secs(60));
    let after = &log_lines(&srv.log)[seen..];
    let ranges: Vec<String> = after.iter().filter_map(|e| e["range"].as_str().map(String::from)).collect();
    println!("saved segments: {saved:?}\nsecond run ranges: {ranges:?}");
    for &(s, e, p) in &saved {
        if p as i64 <= e {
            let want = format!("bytes={p}-{e}");
            assert!(ranges.contains(&want), "no request {want} after the restart (segment starting {s})");
        }
    }
    assert!(!ranges.iter().any(|r| r == "bytes=0-"), "second run must not start from 0: {ranges:?}");
    assert!(after.iter().all(|e| e["status"] == 206), "all resumed requests are partial");
    assert!(after.iter().all(|e| e["if_range"].as_str() == Some(meta.etag.as_str())), "If-Range sent with the ETag");
    assert_eq!(path, out.join("big.bin"));
    assert!(!out.join("big.bin.part").exists());
    assert_eq!(sha, sha256_file(&src).unwrap());
    println!("sha256 {sha}");
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn restart_from_zero_without_ranges() {
    let w = temp("norange");
    let (root, out, state) = (w.join("root"), w.join("out"), w.join("state"));
    std::fs::create_dir_all(&root).unwrap();
    let src = source(&root, "plain.bin", 5 * 1024 * 1024 + 7);
    let srv = server(&w, &root, "norange", 1500 * 1024);
    let url = format!("http://127.0.0.1:{}/plain.bin", srv.port);

    let first = dl(&state, &out, &url, 8);
    let (meta, saved) = kill_midway(first, &state, 1024 * 1024);
    assert!(!meta.ranges);
    assert_eq!(saved.len(), 1, "no ranges = one connection");
    let seen = log_lines(&srv.log).len();

    let second = dl(&state, &out, &url, 8);
    let (path, sha) = finish(second, Duration::from_secs(60));
    let after = &log_lines(&srv.log)[seen..];
    println!("saved {saved:?}, second run: {:?}", after.iter().map(|e| (e["range"].clone(), e["status"].clone())).collect::<Vec<_>>());
    assert_eq!(after.len(), 1, "one request for the whole file");
    assert_eq!(after[0]["status"], 200);
    assert!(after[0]["range"].is_null() || after[0]["range"] == "bytes=0-", "restart from byte 0");
    assert_eq!(path, out.join("plain.bin"));
    assert_eq!(sha, sha256_file(&src).unwrap());
    println!("sha256 {sha}");
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn rate_limited_then_ok() {
    let w = temp("429");
    let (root, out, state) = (w.join("root"), w.join("out"), w.join("state"));
    std::fs::create_dir_all(&root).unwrap();
    let src = source(&root, "busy.bin", 3 * 1024 * 1024 + 99);
    let srv = server(&w, &root, "429", 4 * 1024 * 1024);
    let url = format!("http://127.0.0.1:{}/busy.bin?cd=1", srv.port);

    let (path, sha) = finish(dl(&state, &out, &url, 4), Duration::from_secs(60));
    let log = log_lines(&srv.log);
    let codes: Vec<i64> = log.iter().map(|e| e["status"].as_i64().unwrap()).collect();
    println!("statuses {codes:?}");
    assert_eq!(&codes[..2], &[429, 429]);
    assert!(codes[2..].iter().all(|&c| c == 206), "then partial answers: {codes:?}");
    let gap = |a: usize, b: usize| log[b]["t"].as_f64().unwrap() - log[a]["t"].as_f64().unwrap();
    assert!(gap(0, 1) >= 0.9 && gap(1, 2) >= 0.9, "Retry-After: 1 honoured");
    // Name from Content-Disposition filename* (RFC 5987).
    assert_eq!(path, out.join("naïve file.bin"));
    assert_eq!(sha, sha256_file(&src).unwrap());
    println!("sha256 {sha}");
    let _ = std::fs::remove_dir_all(&w);
}

/// Downloads 4 MB in 4 parts from a server in `mode`; returns how long it took.
fn survives(mode: &str, limit: u64) -> Duration {
    let w = temp(mode);
    let (root, out, state) = (w.join("root"), w.join("out"), w.join("state"));
    std::fs::create_dir_all(&root).unwrap();
    let src = source(&root, "s.bin", 4 * 1024 * 1024 + 11);
    let srv = server(&w, &root, mode, 300 * 1024);
    let url = format!("http://127.0.0.1:{}/s.bin", srv.port);
    let t = Instant::now();
    let (_, sha) = finish(dl(&state, &out, &url, 4), Duration::from_secs(limit));
    let took = t.elapsed();
    println!("{mode}: {took:?}");
    assert_eq!(sha, sha256_file(&src).unwrap());
    let restarts = log_lines(&srv.log).iter().filter(|e| e["range"] == "bytes=0-").count();
    assert_eq!(restarts, 1, "never from byte 0 again");
    let _ = std::fs::remove_dir_all(&w);
    took
}

/// Connections that go silent without closing are replaced without a pause and resume by hand.
#[test]
fn silent_connections_are_replaced() {
    survives("stall", 45);
}

/// The same for connections that drop to almost nothing.
#[test]
fn crawling_connections_are_replaced() {
    survives("crawl", 60);
}

/// The network is gone for 45 s: the download waits and continues by itself.
#[test]
fn outage_does_not_fail_the_download() {
    survives("outage", 90);
}

/// A server that leaves extra connections without an answer must not fail or stop the download.
#[test]
fn unanswered_extra_connections() {
    survives("few", 60);
}

/// Pause, resume, cancel, a vanished `.part`, and a failed (404) download retried, all through
/// the in-process [`Manager`] API the desktop app uses.
#[test]
fn pause_resume_cancel_retry() {
    use ferrow_core::download::{Config, Manager, Request, Status};
    // ureq reads proxy variables when the agent is built; this test talks to 127.0.0.1 only.
    unsafe { std::env::set_var("NO_PROXY", "*") };
    let w = temp("manager");
    let (root, out, state) = (w.join("root"), w.join("out"), w.join("state"));
    std::fs::create_dir_all(&root).unwrap();
    let src = source(&root, "p.bin", 4 * 1024 * 1024 + 3);
    let src2 = source(&root, "c.bin", 4 * 1024 * 1024 + 5);
    let src3 = source(&root, "gone.bin", 3 * 1024 * 1024 + 1);
    let srv = server(&w, &root, "range", 300 * 1024);
    let base = format!("http://127.0.0.1:{}", srv.port);
    let m = Manager::new(&state, Config { dir: out.clone(), connections: 4 });
    let add = |path: &str| m.add(Request { url: format!("{base}{path}"), ..Default::default() }).unwrap();
    let wait_bytes = |id: u64, n: u64| {
        let t = Instant::now();
        while m.item(id).unwrap().done < n {
            assert!(t.elapsed() < Duration::from_secs(20), "no progress");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let state_segs = |id: u64| -> Vec<(u64, i64, u64)> {
        let v: Value = serde_json::from_slice(&std::fs::read(state.join(format!("{id}.json"))).unwrap()).unwrap();
        parse_state(&v).unwrap().1
    };

    // Pause: workers stop and no more requests go out.
    let id = add("/p.bin");
    wait_bytes(id, 512 * 1024);
    m.pause(id);
    let it = m.wait(id).unwrap();
    assert_eq!(it.status, Status::Paused);
    let saved = state_segs(id);
    assert_eq!(saved.iter().map(|&(s, _, p)| p - s).sum::<u64>(), it.done, "state holds the paused offsets");
    let seen = log_lines(&srv.log).len();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(log_lines(&srv.log).len(), seen, "no requests while paused");
    assert_eq!(m.item(id).unwrap().done, it.done);

    // Resume: Range from the saved offsets.
    m.resume(id);
    let it = m.wait(id).unwrap();
    assert_eq!(it.status, Status::Done, "{}", it.error);
    let ranges: Vec<String> = log_lines(&srv.log)[seen..].iter().filter_map(|e| e["range"].as_str().map(String::from)).collect();
    for &(_, e, p) in &saved {
        if p as i64 <= e {
            assert!(ranges.contains(&format!("bytes={p}-{e}")), "resume from {p}: {ranges:?}");
        }
    }
    assert_eq!(sha256_file(&it.path).unwrap(), sha256_file(&src).unwrap());

    // Cancel: .part and state file are deleted, the item leaves the list.
    let id2 = add("/c.bin");
    wait_bytes(id2, 256 * 1024);
    assert!(out.join("c.bin.part").exists());
    m.cancel(id2);
    let t = Instant::now();
    while m.item(id2).is_some() {
        assert!(t.elapsed() < Duration::from_secs(10), "cancel did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(1200)); // a late checkpoint must not bring it back
    assert!(!out.join("c.bin.part").exists(), "partial file deleted");
    assert!(!state.join(format!("{id2}.json")).exists(), "state deleted");
    assert!(!out.join("c.bin").exists());
    let _ = src2;

    // The .part vanishes while paused: start again from 0 instead of finishing with holes.
    let id3 = add("/gone.bin");
    wait_bytes(id3, 256 * 1024);
    m.pause(id3);
    assert_eq!(m.wait(id3).unwrap().status, Status::Paused);
    std::fs::remove_file(out.join("gone.bin.part")).unwrap();
    let seen = log_lines(&srv.log).len();
    m.resume(id3);
    let it = m.wait(id3).unwrap();
    assert_eq!(it.status, Status::Done, "{}", it.error);
    let after = &log_lines(&srv.log)[seen..];
    assert_eq!(after[0]["range"], "bytes=0-", "restart from 0 after the .part vanished");
    assert_eq!(sha256_file(&it.path).unwrap(), sha256_file(&src3).unwrap());

    // 404: failed; the file appears; retry finishes.
    let id4 = add("/later.bin");
    let it = m.wait(id4).unwrap();
    assert_eq!(it.status, Status::Failed);
    assert_eq!(it.error, "Server error 404");
    let src4 = source(&root, "later.bin", 100_000);
    m.retry(id4);
    let it = m.wait(id4).unwrap();
    assert_eq!(it.status, Status::Done, "{}", it.error);
    assert_eq!(it.path, out.join("later.bin"));
    assert_eq!(sha256_file(&it.path).unwrap(), sha256_file(&src4).unwrap());

    // SHA-256 on demand (shown in the details).
    m.hash(id4);
    let t = Instant::now();
    while m.item(id4).unwrap().sha256.is_empty() {
        assert!(t.elapsed() < Duration::from_secs(10), "no hash");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(m.item(id4).unwrap().sha256, sha256_file(&src4).unwrap());
    println!("sha256 {}", m.item(id4).unwrap().sha256);

    // Clear finished keeps the files.
    m.clear_finished();
    assert!(m.list().is_empty());
    assert!(out.join("p.bin").exists() && out.join("later.bin").exists());
    let _ = std::fs::remove_dir_all(&w);
}

/// Sites with one-time links: the webview's own request used the link up, so the engine gets a web page.
/// It opens the page of the link again and then gets the file; a web page is never saved as the file.
#[test]
fn used_one_time_links() {
    use ferrow_core::download::{Config, Manager, Request, Status};
    unsafe { std::env::set_var("NO_PROXY", "*") };
    // mode, with the page's address, finished?
    for (mode, page, ok) in [("once", true, true), ("oncer", false, true), ("once", false, false), ("page", true, false), ("label", true, true)] {
        let w = temp(&format!("once-{mode}-{page}"));
        let (root, out, state) = (w.join("root"), w.join("out"), w.join("state"));
        std::fs::create_dir_all(&root).unwrap();
        let src = source(&root, "0a1b.torrent", 87_110);
        let srv = server(&w, &root, mode, 4 * 1024 * 1024);
        let base = format!("http://127.0.0.1:{}", srv.port);
        let m = Manager::new(&state, Config { dir: out.clone(), connections: 4 });
        let referer = if page { format!("{base}/page.html") } else { String::new() };
        let id = m.add(Request { url: format!("{base}/0a1b.torrent"), referer, cookie: "sess=abc123".into(), name_hint: "Nice name.torrent".into(), ..Default::default() }).unwrap();
        let t = Instant::now();
        let it = loop {
            let it = m.item(id).unwrap();
            if matches!(it.status, Status::Done | Status::Failed) {
                break it;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "{mode}: no end");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(it.status == Status::Done, ok, "{mode} page {page}: {}", it.error);
        if ok {
            assert_eq!(sha256_file(&it.path).unwrap(), sha256_file(&src).unwrap(), "{mode}");
        } else {
            assert_eq!(it.error, "The site sent a web page instead of the file");
            assert_eq!(std::fs::read_dir(&out).map(|d| d.count()).unwrap_or(0), 0, "{mode}: nothing saved");
        }
        if mode == "once" && page {
            let visit = log_lines(&srv.log).into_iter().find(|e| e["path"] == "/page.html").unwrap();
            assert_eq!(visit["cookie"], "sess=abc123", "the same session");
        }
        let _ = std::fs::remove_dir_all(&w);
    }
}
