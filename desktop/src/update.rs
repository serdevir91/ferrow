//! Self-update from GitHub Releases: find a newer release, download its setup.exe, check it
//! against the release's SHA256SUMS.txt, whose Ed25519 signature (`SHA256SUMS.txt.sig`) must come
//! from Ferrow's own release key (a stolen GitHub account cannot push an update), then run it silently with `/UPDATE`, which starts Ferrow again when it is done.
//!
//! macOS (`mac` below): the release's `Ferrow-<v>-macos-universal.zip` (or `-macos-arm64.zip`) is
//! checked the same way, unpacked with `ditto` next to Ferrow.app, swapped in by two renames
//! (the old bundle stays as `.Ferrow-old.app` until the new Ferrow reports that it started, and
//! comes back if it does not), then the new Ferrow is started.

#[cfg(not(target_os = "macos"))]
use std::path::PathBuf;

use sha2::{Digest, Sha256};

use crate::blocking::is_newer;

const API: &str = "https://api.github.com/repos/serdevir91/ferrow/releases?per_page=1";

#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
    /// (file name, download URL) of the Windows installer (macOS: the app zip).
    setup: Option<(String, String)>,
    sums: Option<String>,
    /// Ed25519 signature of the sums file.
    sig: Option<String>,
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

/// Downloads the release's app package and returns its bytes. Refused unless the checksum list is
/// signed with Ferrow's release key, lists this file, and the file belongs to the offered version
/// (an old signed release must not come back under a newer tag).
fn verified_asset(rel: &Release) -> Result<(String, Vec<u8>), String> {
    let (name, url) = rel.setup.clone().ok_or("this release has no package for this system")?;
    if !name.starts_with(&format!("Ferrow-{}-", rel.tag.trim_start_matches('v'))) {
        return Err("the package does not belong to this version".into());
    }
    let sums = get(rel.sums.as_deref().ok_or("this release has no SHA256SUMS.txt")?)?;
    let sig = get(rel.sig.as_deref().ok_or("this release is not signed")?)?;
    if !ferrow_core::verify::release_sums(&sums, &String::from_utf8_lossy(&sig)) {
        return Err("the release signature is not valid".into());
    }
    let want = checksum(&String::from_utf8_lossy(&sums), &name).ok_or("no checksum for the package")?;
    let bytes = get(&url)?;
    if format!("{:x}", Sha256::digest(&bytes)) != want {
        return Err("checksum mismatch, download damaged".into());
    }
    Ok((name, bytes))
}

fn checksum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let hash = it.next()?;
        let file = it.last()?;
        (file.trim_start_matches('*') == name).then(|| hash.to_lowercase())
    })
}

/// Newest release on GitHub when it is later than `current` (pre-releases count while in beta).
/// Never for the Microsoft Store package: the Store updates it (Store policy).
pub fn newer_release(current: &str) -> Option<Release> {
    if store_package() {
        return None;
    }
    newer_release_from(API, current)
}

/// True when Ferrow runs from an MSIX package (Microsoft Store install).
#[cfg(windows)]
pub fn store_package() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentPackageFullName(len: *mut u32, name: *mut u16) -> u32;
    }
    const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;
    let mut len = 0u32;
    // Packaged: ERROR_INSUFFICIENT_BUFFER for the length query; unpackaged: APPMODEL_ERROR_NO_PACKAGE.
    unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) != APPMODEL_ERROR_NO_PACKAGE }
}

/// True in the Mac App Store build (the App Store updates it).
#[cfg(not(windows))]
pub fn store_package() -> bool {
    cfg!(feature = "mas")
}

fn newer_release_from(api: &str, current: &str) -> Option<Release> {
    let v: serde_json::Value = serde_json::from_slice(&get(api).ok()?).ok()?;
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
    #[cfg(not(target_os = "macos"))]
    let setup = find(&|n| n.ends_with("-windows-x64-setup.exe"));
    #[cfg(target_os = "macos")]
    let setup = mac::ASSETS.iter().find_map(|suffix| find(&|n| n.ends_with(suffix)));
    let sums = find(&|n| n == "SHA256SUMS.txt").map(|(_, url)| url);
    let sig = find(&|n| n == "SHA256SUMS.txt.sig").map(|(_, url)| url);
    // A release without a Mac app is no update for Ferrow for Mac.
    #[cfg(target_os = "macos")]
    if setup.is_none() {
        return None;
    }
    Some(Release { tag, setup, sums, sig })
}

/// True when this exe was installed by the setup (not the portable zip), so the setup can replace it.
#[cfg(not(target_os = "macos"))]
pub fn installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("Uninstall Ferrow.exe").exists()))
        .unwrap_or(false)
}

/// Downloads the installer into the temp dir after the signature and SHA-256 check.
#[cfg(not(target_os = "macos"))]
pub fn download(rel: &Release) -> Result<PathBuf, String> {
    let (name, bytes) = verified_asset(rel)?;
    let dir = std::env::temp_dir().join("ferrow-update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&name);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Starts the installer silently; it closes Ferrow, installs, and starts Ferrow again.
#[cfg(not(target_os = "macos"))]
pub fn run_installer(path: &PathBuf) -> Result<(), String> {
    std::process::Command::new(path).args(["/S", "/UPDATE"]).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// `--update-test <version>`: pretend to be `version`, then download and start the newest
/// installer. Writes update.txt to `data`. Exit codes: 0 started, 5 no newer release, 6 failed.
#[cfg(not(target_os = "macos"))]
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

#[cfg(target_os = "macos")]
pub use mac::{download, installed, run_installer, self_test};

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{newer_release_from, verified_asset, Release, API};

    /// Mac release assets, best first.
    pub const ASSETS: &[&str] = if cfg!(target_arch = "aarch64") {
        &["-macos-universal.zip", "-macos-arm64.zip"]
    } else {
        &["-macos-universal.zip", "-macos-x86_64.zip"]
    };
    const BACKUP: &str = ".Ferrow-old.app";
    const STAGE: &str = ".Ferrow-update";
    /// How long the new Ferrow has to start before the old bundle comes back.
    const START_TIMEOUT: Duration = Duration::from_secs(45);

    /// The running Ferrow.app (None when not started from a bundle, e.g. `cargo run`).
    fn bundle() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
        let app = exe.parent()?.parent()?.parent()?.to_path_buf();
        (app.extension().is_some_and(|e| e == "app") && exe.parent()?.ends_with("Contents/MacOS")).then_some(app)
    }

    /// True when Ferrow can replace its own bundle: started from Ferrow.app, not from a
    /// translocated (quarantined, read-only) copy, and the folder holding it is writable.
    pub fn installed() -> bool {
        let Some(app) = bundle() else { return false };
        if app.to_string_lossy().contains("/AppTranslocation/") {
            return false;
        }
        let Some(dir) = app.parent() else { return false };
        let probe = dir.join(".ferrow-write-test");
        let ok = std::fs::write(&probe, b"").is_ok();
        let _ = std::fs::remove_file(probe);
        ok
    }

    /// Downloads the app zip, checks its signature and SHA-256 and unpacks it next to the running bundle.
    /// Returns the unpacked Ferrow.app.
    pub fn download(rel: &Release) -> Result<PathBuf, String> {
        let app = bundle().ok_or("Ferrow is not running from Ferrow.app")?;
        let dir = app.parent().ok_or("no app folder")?.to_path_buf();
        let (name, bytes) = verified_asset(rel)?;
        // Same folder as the app, so the swap is a rename on one volume.
        let stage = dir.join(STAGE);
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
        let zip = stage.join(&name);
        std::fs::write(&zip, bytes).map_err(|e| e.to_string())?;
        // ditto keeps permissions, symlinks and the code signature.
        let ok = Command::new("/usr/bin/ditto").arg("-x").arg("-k").arg(&zip).arg(&stage).status().map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&zip);
        let new_app = stage.join("Ferrow.app");
        if !ok.success() || !new_app.join("Contents/MacOS/ferrow").is_file() {
            let _ = std::fs::remove_dir_all(&stage);
            return Err("the downloaded zip has no Ferrow.app".into());
        }
        Ok(new_app)
    }

    /// Swaps the unpacked app in, starts it and waits until it reports that it started. On
    /// success the old bundle is deleted and this Ferrow should quit; otherwise everything is put
    /// back as it was.
    pub fn run_installer(new_app: &PathBuf) -> Result<(), String> {
        let app = bundle().ok_or("Ferrow is not running from Ferrow.app")?;
        let dir = app.parent().ok_or("no app folder")?.to_path_buf();
        let backup = dir.join(BACKUP);
        let stage = new_app.parent().map(Path::to_path_buf);
        let _ = std::fs::remove_dir_all(&backup);
        std::fs::rename(&app, &backup).map_err(|e| format!("could not move the old app: {e}"))?;
        if let Err(e) = std::fs::rename(new_app, &app) {
            let _ = std::fs::rename(&backup, &app);
            return Err(format!("could not move the new app in place: {e}"));
        }
        if let Some(s) = &stage {
            let _ = std::fs::remove_dir_all(s);
        }
        let marker = std::env::temp_dir().join(format!("ferrow-update-{}.started", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let started = Command::new(app.join("Contents/MacOS/ferrow"))
            .arg("--update-marker")
            .arg(&marker)
            // Same profile as this process (several profiles may run).
            .args(crate::profiles::profile_args())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let ok = match started {
            Ok(mut child) => {
                let t = Instant::now();
                loop {
                    if marker.exists() {
                        break true;
                    }
                    if t.elapsed() > START_TIMEOUT || child.try_wait().ok().flatten().is_some() {
                        let _ = child.kill();
                        break false;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            Err(_) => false,
        };
        let _ = std::fs::remove_file(&marker);
        if ok {
            let _ = std::fs::remove_dir_all(&backup);
            Ok(())
        } else {
            // Put the old app back.
            let _ = std::fs::remove_dir_all(&app);
            let _ = std::fs::rename(&backup, &app);
            Err("the new version did not start; the old one was put back".into())
        }
    }

    /// `--update-test <version>`: pretend to be `version`, then download the newest Mac app, swap it
    /// in and start it (the started Ferrow keeps running). `FERROW_UPDATE_API` points the release
    /// check elsewhere (only here, for tests). Writes update.txt to `data`. Exit codes: 0 updated
    /// and started, 5 no newer release, 6 failed.
    pub fn self_test(fake_version: &str, data: &Path) -> i32 {
        let api = std::env::var("FERROW_UPDATE_API").unwrap_or_else(|_| API.to_string());
        let (code, report) = match newer_release_from(&api, fake_version) {
            None => (5, "no newer release".to_string()),
            Some(rel) => match download(&rel).and_then(|p| run_installer(&p)) {
                Ok(()) => (0, format!("updated {} to {} and started it", bundle().unwrap_or_default().display(), rel.tag)),
                Err(e) => (6, format!("failed: {e}")),
            },
        };
        let _ = std::fs::write(data.join("update.txt"), format!("{report}\n"));
        println!("{report}");
        code
    }
}
