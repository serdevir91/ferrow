//! Torrents end to end on this computer: tracker, seeder and downloader (`common/swarm.rs`).
#![cfg(feature = "torrent")]

#[path = "common/swarm.rs"]
mod swarm;

use std::path::{Path, PathBuf};
use std::time::Duration;

use ferrow_core::torrent::{Config, Torrents};
use swarm::*;

struct World {
    dir: PathBuf,
    torrent: Vec<u8>,
    seed: Torrents,
    _site: Site,
}

const A: usize = 3_000_017;
const B: usize = 1_500_003;

fn world(name: &str) -> World {
    let dir = std::env::temp_dir().join(format!("ferrow-bt-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("seed/My set");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    std::fs::write(data.join("a.bin"), noise(1, A)).unwrap();
    std::fs::write(data.join("sub/b.bin"), noise(2, B)).unwrap();
    std::fs::write(data.join("sub/c.txt"), noise(3, 1000)).unwrap();
    let s = site(0);
    let torrent = make(&data, &format!("http://127.0.0.1:{}/announce", s.port));
    let seed = seeder(&dir.join("seed-state"), &data, &torrent);
    World { dir, torrent, seed, _site: s }
}

impl World {
    fn client(&self, n: &str) -> Torrents {
        Torrents::new(&self.dir.join(format!("state-{n}")), Config { ratio: 0.0, ..local(&self.out(n)) })
    }
    fn out(&self, n: &str) -> PathBuf {
        let d = self.dir.join(format!("out-{n}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn index(&self, t: &Torrents, id: &str, name: &str) -> usize {
        t.files(id).as_array().unwrap().iter().find(|f| f["path"].as_str().unwrap().ends_with(name)).unwrap()["i"].as_u64().unwrap() as usize
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.seed.shutdown(Duration::from_secs(1));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn same(p: &Path, seed: u64, n: usize) -> bool {
    std::fs::read(p).is_ok_and(|b| b == noise(seed, n))
}

#[test]
fn torrent_file_downloads_all_and_stops() {
    let w = world("all");
    let (t, out) = (w.client("x"), w.out("x"));
    let id = t.add_file(&w.torrent, false).unwrap();
    let rows = t.files(&format!("a{id}"));
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert!(std::fs::read_dir(&out).unwrap().next().is_none(), "nothing on disk before the user starts it");
    let hash = t.start(id, None, None).unwrap();
    let v = wait(&t, "done", 60, |v| v["status"] == "done");
    assert_eq!((v["done"].as_u64(), v["name"].as_str(), v["files"].as_u64()), (Some((A + B + 1000) as u64), Some("My set"), Some(3)));
    assert_eq!(t.finished(), [hash.clone()]);
    let root = out.join("My set");
    assert!(same(&root.join("a.bin"), 1, A) && same(&root.join("sub/b.bin"), 2, B) && same(&root.join("sub/c.txt"), 3, 1000));
    assert_eq!(t.path(&hash, None).unwrap(), root);
    assert!(t.add_file(&w.torrent, false).is_err(), "already in the list");
    // Still in the list after a restart, and nothing runs.
    t.shutdown(Duration::from_secs(1));
    let t = w.client("x");
    assert_eq!(t.list()[0]["status"], "done");
    assert!(!t.pending());
    t.remove(&hash, true);
    assert!(!root.exists() && out.exists() && t.list().is_empty());
}

#[test]
fn magnet_shows_files_then_downloads_the_chosen_one() {
    let w = world("magnet");
    let (t, out) = (w.client("x"), w.out("x"));
    let link = w.seed.list()[0]["url"].as_str().unwrap().replace("magnet:", "MAGNET:");
    assert!(ferrow_core::torrent::is_magnet(&link));
    let id = t.add_magnet(&link, false).unwrap();
    let v = wait(&t, "file list", 60, |v| v["status"] != "looking");
    assert_eq!((v["status"].as_str(), v["name"].as_str()), (Some("ready"), Some("My set")), "{v}");
    let a = w.index(&t, &format!("a{id}"), "b.bin");
    assert!(t.start(id, Some(&[]), None).is_err());
    let hash = t.start(id, Some(&[a]), None).unwrap();
    wait(&t, "done", 60, |v| v["status"] == "done");
    let root = out.join("My set");
    assert!(same(&root.join("sub/b.bin"), 2, B));
    // Pieces at the edge of the other files stay out of the folder.
    assert!(!root.join("a.bin").exists() && !root.join("sub/c.txt").exists());
    // The user wants everything after all.
    let rest: Vec<usize> = (0..3).collect();
    t.choose(&hash, &rest).unwrap();
    wait(&t, "done again", 60, |v| v["status"] == "done" && v["chosen"] == 3);
    assert!(same(&root.join("a.bin"), 1, A) && same(&root.join("sub/c.txt"), 3, 1000) && same(&root.join("sub/b.bin"), 2, B));
    t.shutdown(Duration::from_secs(1));
}

#[test]
fn choice_changes_while_it_runs() {
    let w = world("choose");
    let (t, out) = (w.client("x"), w.out("x"));
    t.set_config(Config { down: 400, ..t.config() });
    let id = t.add_file(&w.torrent, false).unwrap();
    let b = w.index(&t, &format!("a{id}"), "b.bin");
    let a = w.index(&t, &format!("a{id}"), "a.bin");
    let hash = t.start(id, Some(&[b]), None).unwrap();
    wait(&t, "running", 30, |v| v["done"].as_u64() > Some(200_000));
    t.choose(&hash, &[a]).unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    t.set_config(Config { down: 0, ..t.config() });
    wait(&t, "done", 60, |v| v["status"] == "done");
    assert!(same(&out.join("My set/a.bin"), 1, A));
    t.shutdown(Duration::from_secs(1));
}

#[test]
fn pause_and_restart_keep_the_bytes() {
    let w = world("resume");
    let (t, out) = (w.client("x"), w.out("x"));
    t.set_config(Config { down: 500, ..t.config() });
    let id = t.add_file(&w.torrent, false).unwrap();
    let hash = t.start(id, None, None).unwrap();
    wait(&t, "running", 30, |v| v["done"].as_u64() > Some(700_000));
    t.pause(&hash);
    std::thread::sleep(Duration::from_millis(1200));
    let v = &t.list()[0];
    let before = v["done"].as_u64().unwrap();
    assert!(v["status"] == "paused" && before > 0 && before < (A + B) as u64, "{v}");
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(t.list()[0]["done"].as_u64().unwrap(), before, "paused means paused");
    t.shutdown(Duration::from_secs(1));

    let t = w.client("x");
    assert_eq!(t.list()[0]["status"], "paused");
    assert!(!t.pending());
    t.set_config(Config { down: 500, ..t.config() });
    t.resume(&hash);
    let v = wait(&t, "running again", 30, |v| v["status"] == "running" && v["done"].as_u64() > Some(0));
    assert!(v["done"].as_u64().unwrap() + 100_000 >= before, "started over: {v}, had {before}");
    t.set_config(Config { down: 0, ..t.config() });
    wait(&t, "done", 60, |v| v["status"] == "done");
    assert!(same(&out.join("My set/a.bin"), 1, A) && same(&out.join("My set/sub/b.bin"), 2, B));
    t.shutdown(Duration::from_secs(1));
}

#[test]
fn hold_waits_and_goes_on() {
    let w = world("hold");
    let t = w.client("x");
    t.set_hold(true);
    let id = t.add_file(&w.torrent, false).unwrap();
    t.start(id, None, None).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(t.list()[0]["status"], "queued");
    assert!(t.pending());
    t.set_hold(false);
    wait(&t, "done", 60, |v| v["status"] == "done");
    t.shutdown(Duration::from_secs(1));
}

#[test]
fn incognito_leaves_nothing_and_foreign_files_stay() {
    let w = world("private");
    let (t, out) = (w.client("x"), w.out("x"));
    // A file of the user with the name of the torrent's folder content.
    std::fs::create_dir_all(out.join("My set")).unwrap();
    std::fs::write(out.join("My set/a.bin"), b"mine").unwrap();
    t.set_config(Config { down: 500, ..t.config() });
    let id = t.add_file(&w.torrent, true).unwrap();
    t.start(id, None, None).unwrap();
    wait(&t, "running", 30, |v| v["done"].as_u64() > Some(300_000));
    assert!(out.join("My set (1)/a.bin").exists());
    let state = w.dir.join("state-x");
    let names = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
    assert!(names(&state).iter().all(|n| n.len() < 40), "{:?}", names(&state));
    assert!(names(&state.join("engine")).is_empty());
    t.shutdown(Duration::from_secs(1));
    assert!(!out.join("My set (1)").exists(), "unfinished incognito files are gone");
    assert_eq!(std::fs::read(out.join("My set/a.bin")).unwrap(), b"mine");
    assert!(names(&state.join("parts")).is_empty());
}

#[test]
fn shares_after_the_download_until_told_to_stop() {
    let w = world("share");
    let t = Torrents::new(&w.dir.join("state-x"), Config { ratio: 1.0, ..local(&w.out("x")) });
    let id = t.add_file(&w.torrent, false).unwrap();
    let hash = t.start(id, None, None).unwrap();
    wait(&t, "seeding", 60, |v| v["status"] == "seeding");
    // The first seeder leaves; the next one gets everything from this one.
    w.seed.shutdown(Duration::from_secs(1));
    let t2 = w.client("y");
    let id = t2.add_file(&w.torrent, false).unwrap();
    t2.start(id, None, None).unwrap();
    wait(&t2, "done", 60, |v| v["status"] == "done");
    assert!(same(&w.out("y").join("My set/a.bin"), 1, A));
    // It gave away its size once: ratio 1 is reached and it stops by itself.
    let v = wait(&t, "ratio reached", 20, |v| v["status"] == "done");
    assert!(v["uploaded"].as_u64().unwrap() >= (A + B) as u64, "{v}");
    t.seed(&hash);
    wait(&t, "seeding again", 20, |v| v["status"] == "seeding");
    t.pause(&hash);
    wait(&t, "stopped", 20, |v| v["status"] == "done");
    // Files deleted by the user are not loaded again by sharing.
    std::fs::remove_dir_all(w.out("x").join("My set")).unwrap();
    t.seed(&hash);
    std::thread::sleep(Duration::from_millis(1500));
    let v = &t.list()[0];
    assert!(v["status"] == "done" && v["exists"] == false, "{v}");
    assert!(!w.out("x").join("My set").exists());
    t.shutdown(Duration::from_secs(1));
    t2.shutdown(Duration::from_secs(1));
}

#[test]
fn bad_input_is_refused() {
    let d = std::env::temp_dir().join(format!("ferrow-bt-bad-{}", std::process::id()));
    let t = Torrents::new(&d, local(&d));
    assert!(t.add_file(b"<html>not found</html>", false).is_err());
    assert!(t.add_magnet("magnet:?dn=x", false).is_err());
    // Out of the folder by name.
    let evil = b"d4:infod5:filesld6:lengthi1e4:pathl2:..5:x.exeeee4:name1:n12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";
    assert!(t.add_file(evil, false).is_err());
    let odd = b"d4:infod5:filesld6:lengthi1e4:pathl2:C:5:x.LNKeed6:lengthi1e4:pathl2:c:5:x.lnkeee4:name4:a:b?12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";
    let id = t.add_file(odd, false).unwrap();
    let f = t.files(&format!("a{id}"));
    assert_eq!((f[0]["path"].as_str(), f[1]["path"].as_str()), (Some("C_/x.LNK.download"), Some("c_/x.lnk (1).download")));
    assert_eq!(t.list()[0]["name"], "a_b_");
    let _ = std::fs::remove_dir_all(&d);
}
