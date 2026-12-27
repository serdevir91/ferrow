//! Windows: puts the icons and the version into ferrow.exe. Without them Explorer, the taskbar and "Open with" show a
//! blank program icon for Ferrow and for every file it opens. Icon numbers: `system.rs` (`TYPES`), `packaging/windows/ferrow.nsi`.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../assets/ferrow.ico");
    println!("cargo:rerun-if-changed=../assets/filetypes");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu") {
        println!("cargo:warning=no icons in this ferrow.exe: releases are built with mingw-w64 (scripts/build_windows.sh)");
        return;
    }
    let assets = fs::canonicalize("../assets").expect("assets");
    let at = |p: &str| assets.join(p).to_string_lossy().replace('\\', "/");
    let v = env::var("CARGO_PKG_VERSION").unwrap();
    let nums = v.split(['.', '-']).take(3).collect::<Vec<_>>().join(",");
    let rc = format!(
        "1 ICON \"{}\"\n102 ICON \"{}\"\n103 ICON \"{}\"\n104 ICON \"{}\"\n105 ICON \"{}\"\n\
         1 VERSIONINFO\nFILEVERSION {nums},0\nPRODUCTVERSION {nums},0\nFILEOS 0x40004\nFILETYPE 1\nBEGIN\n\
         BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904b0\"\nBEGIN\n\
         VALUE \"CompanyName\", \"Erdevir Labs\"\nVALUE \"FileDescription\", \"Ferrow\"\nVALUE \"FileVersion\", \"{v}\"\n\
         VALUE \"InternalName\", \"ferrow\"\nVALUE \"OriginalFilename\", \"ferrow.exe\"\nVALUE \"ProductName\", \"Ferrow\"\nVALUE \"ProductVersion\", \"{v}\"\n\
         END\nEND\nBLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x409, 1200\nEND\nEND\n",
        at("ferrow.ico"), at("filetypes/pdf.ico"), at("filetypes/html.ico"), at("filetypes/svg.ico"), at("filetypes/torrent.ico"),
    );
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let (src, obj) = (out.join("ferrow.rc"), out.join("ferrow-res.o"));
    fs::write(&src, rc).expect("ferrow.rc");
    let tool = if cfg!(windows) { "windres" } else { "x86_64-w64-mingw32-windres" };
    let ok = Command::new(tool).arg(&src).arg("-O").arg("coff").arg("-o").arg(&obj).status().is_ok_and(|s| s.success());
    assert!(ok, "{tool} could not build the icons");
    println!("cargo:rustc-link-arg-bins={}", obj.display());
}
