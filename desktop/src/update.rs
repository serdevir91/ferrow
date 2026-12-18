//! Self-update from GitHub Releases: find a newer release, download its setup.exe, check it
//! against the release's SHA256SUMS.txt (the exe is not code-signed, so this is the integrity
//! check), then run it silently with `/UPDATE`, which starts Ferrow again when it is done.

use std::path::PathBuf;

use sha2::{Digest, Sha256};

use crate::blocking::is_newer;

const API: &str = "https://api.github.com/repos/serdevir91/ferrow/releases?per_page=1";

#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
    /// (file name, download URL) of the Windows installer.
    setup: Option<(String, String)>,
    sums: Option<String>,
}

fn get(url: &str) -> Result<Vec<u8>, String> {
    ureq::get(url)
        .header("User-Agent", "Ferrow")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(256 << 20)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

/// Newest release on GitHub when it is later than `current` (pre-releases count while in beta).
pub fn newer_release(current: &str) -> Option<Release> {
    let v: serde_json::Value = serde_json::from_slice(&get(API).ok()?).ok()?;
    let r = v.get(0)?;
    let tag = r.get("tag_name")?.as_str()?.to_string();
    if !is_newer(&tag, current) {
        return None;
    }
    let assets = r.get("assets")?.as_array()?;
    let find = |pred: &dyn Fn(&str) -> bool| {
        assets.iter().find_map(|a| {
            let name = a.get("name")?.as_str()?;
            let url = a.get("browser_download_url")?.as_str()?;
            pred(name).then(|| (name.to_string(), url.to_string()))
        })
    };
    let setup = find(&|n| n.ends_with("-windows-x64-setup.exe"));
    let sums = find(&|n| n == "SHA256SUMS.txt").map(|(_, url)| url);
    Some(Release { tag, setup, sums })
}

/// True when this exe was installed by the setup (not the portable zip), so the setup can replace it.
pub fn installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("Uninstall Ferrow.exe").exists()))
        .unwrap_or(false)
}

/// Downloads the installer into the temp dir and checks its SHA-256.
pub fn download(rel: &Release) -> Result<PathBuf, String> {
    let (name, url) = rel.setup.clone().ok_or("this release has no Windows installer")?;
    let sums = String::from_utf8_lossy(&get(rel.sums.as_deref().ok_or("this release has no SHA256SUMS.txt")?)?).into_owned();
    let want = sums
        .lines()
        .find_map(|l| {
            let mut it = l.split_whitespace();
            let hash = it.next()?;
            let file = it.last()?;
            (file.trim_start_matches('*') == name).then(|| hash.to_lowercase())
        })
        .ok_or("no checksum for the installer")?;
    let bytes = get(&url)?;
    if format!("{:x}", Sha256::digest(&bytes)) != want {
        return Err("checksum mismatch, download damaged".into());
    }
    let dir = std::env::temp_dir().join("ferrow-update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&name);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Starts the installer silently; it closes Ferrow, installs, and starts Ferrow again.
pub fn run_installer(path: &PathBuf) -> Result<(), String> {
    std::process::Command::new(path).args(["/S", "/UPDATE"]).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// `--update-test <version>`: pretend to be `version`, then download and start the newest
/// installer. Writes update.txt to `data`. Exit codes: 0 started, 5 no newer release, 6 failed.
pub fn self_test(fake_version: &str, data: &std::path::Path) -> i32 {
    let (code, report) = match newer_release(fake_version) {
        None => (5, "no newer release".to_string()),
        Some(rel) => match download(&rel).and_then(|p| run_installer(&p).map(|_| p)) {
            Ok(p) => (0, format!("started {} for {}", p.display(), rel.tag)),
            Err(e) => (6, format!("failed: {e}")),
        },
    };
    let _ = std::fs::write(data.join("update.txt"), format!("{report}\n"));
    println!("{report}");
    code
}
