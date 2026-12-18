//! Command-line front end of the download engine, used by the resume tests:
//! `ferrow-dl <state dir> <download dir> <url> [connections]`.
//! Continues an unfinished download of the same URL found in the state dir. Prints
//! `done <path> <sha256>` and exits 0, or `failed <error>` and exits 1.

use std::path::PathBuf;
use std::time::Duration;

use ferrow_core::download::{Config, Manager, Request, Status, sha256_file};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        eprintln!("usage: ferrow-dl <state dir> <download dir> <url> [connections]");
        std::process::exit(2);
    }
    let connections = a.get(4).and_then(|c| c.parse().ok()).unwrap_or(4);
    let m = Manager::new(&PathBuf::from(&a[1]), Config { dir: PathBuf::from(&a[2]), connections });
    m.resume_all();
    let id = match m.add(Request { url: a[3].clone(), cookie: std::env::var("FERROW_DL_COOKIE").unwrap_or_default(), ..Default::default() }) {
        Ok(id) => id,
        Err(e) => {
            println!("failed {e}");
            std::process::exit(1);
        }
    };
    println!("id {id}");
    let it = loop {
        let it = m.wait(id).expect("download vanished");
        if it.status == Status::Paused {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        break it;
    };
    match it.status {
        Status::Done => {
            let h = sha256_file(&it.path).unwrap_or_default();
            println!("done {} {h}", it.path.display());
        }
        _ => {
            println!("failed {}", it.error);
            std::process::exit(1);
        }
    }
}
