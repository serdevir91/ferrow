//! `cargo run -p ferrow-core --features torrent --example torrent_site -- <port> <work folder> [host] [KB/s]`
//! Serves a page with a magnet link and a `.torrent` file for made-up files and shares them, to try torrents
//! in Ferrow without the internet. `host` = this computer as the browser sees it (Android emulator: 10.0.2.2).

#[path = "../tests/common/swarm.rs"]
mod swarm;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (port, dir) = (a[1].parse().unwrap(), std::path::PathBuf::from(&a[2]));
    let host = a.get(3).cloned().unwrap_or("127.0.0.1".into());
    let up = a.get(4).and_then(|k| k.parse().ok()).unwrap_or(0);
    let one = dir.join("data/Test film.mp4");
    let many = dir.join("data/Test album");
    std::fs::create_dir_all(many.join("Extras")).unwrap();
    std::fs::write(&one, swarm::noise(1, 60 << 20)).unwrap();
    for (i, n) in ["01 First.mp3", "02 Second.mp3", "Extras/cover.jpg", "Extras/readme.txt"].iter().enumerate() {
        std::fs::write(many.join(n), swarm::noise(i as u64 + 5, [9 << 20, 7 << 20, 700_000, 900][i])).unwrap();
    }
    let site = swarm::site(port);
    let mut keep = Vec::new();
    for (i, p) in [&one, &many].into_iter().enumerate() {
        // Same torrent, two tracker addresses: the seeder reaches it at 127.0.0.1, the browser at `host`.
        let t = swarm::make(p, &format!("http://{host}:{}/announce", site.port));
        let s = swarm::seeder(&dir.join(format!("seed{i}")), p, &swarm::make(p, &format!("http://127.0.0.1:{}/announce", site.port)));
        s.set_config(ferrow_core::torrent::Config { up, ..s.config() });
        site.files.lock().unwrap().push((format!("{}.torrent", p.file_name().unwrap().to_string_lossy()), t));
        keep.push(s);
    }
    println!("ready http://{host}:{}/", site.port);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
