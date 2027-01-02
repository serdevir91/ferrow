//! Windows: puts the icons and the version into ferrow.exe. Without them Explorer, the taskbar and "Open with" show a
//! blank program icon for Ferrow and for every file it opens. Icon numbers: `system.rs` (`TYPES`), `packaging/windows/ferrow.nsi`.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The pages (`src/*.html`) as this build ships them, in `OUT_DIR/pages`. The Mac App Store build leaves out what it
/// does not offer: text between `nomas` marks (`<!--nomas-->`..`<!--/nomas-->`, `/*nomas*/`..`/*/nomas*/`) goes away,
/// `/*mas:`..`:mas*/` becomes code, and the extensions page is empty.
fn pages() {
    let mas = env::var_os("CARGO_FEATURE_MAS").is_some();
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("pages");
    fs::create_dir_all(&out).expect("pages");
    println!("cargo:rerun-if-changed=src");
    for e in fs::read_dir("src").expect("src").flatten() {
        let (path, name) = (e.path(), e.file_name());
        if path.extension().is_none_or(|x| x != "html") {
            continue;
        }
        let mut s = fs::read_to_string(&path).expect("page");
        if mas {
            let ids = |s: &str| s.split(" id=\"").skip(1).filter_map(|t| t.split('"').next().map(String::from)).collect::<Vec<_>>();
            let before = ids(&s);
            for (a, b) in [("<!--nomas-->", "<!--/nomas-->"), ("/*nomas*/", "/*/nomas*/")] {
                while let Some(i) = s.find(a) {
                    let j = i + s[i..].find(b).unwrap_or_else(|| panic!("{name:?}: {a} is not closed"));
                    s.replace_range(i..j + b.len(), "");
                }
                assert!(!s.contains(b), "{name:?}: {b} without a start");
            }
            // A script that still asks for an element that went away stops the whole page.
            let after = ids(&s);
            for id in before.iter().filter(|i| !after.contains(i)) {
                assert!(!s.contains(&format!("('{id}')")), "{name:?}: a script still uses #{id}");
            }
            s = s.replace("/*mas:", "").replace(":mas*/", "");
            if name == "extensions.html" {
                s.clear();
            }
        }
        fs::write(out.join(&name), s).expect("page");
    }
}

/// The PDF viewer (`src/pdf.rs`) is the one of the Android app: its files as a table, `OUT_DIR/pdf_files.rs`.
fn pdf_viewer() {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, PathBuf)>) {
        for e in fs::read_dir(dir).expect("pdf viewer").flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, root, out);
            } else if !e.file_name().to_string_lossy().starts_with('.') {
                out.push((p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), p));
            }
        }
    }
    let root = fs::canonicalize("../android/app/src/main/assets/pdf").expect("pdf viewer");
    println!("cargo:rerun-if-changed=../android/app/src/main/assets/pdf");
    let mut files = Vec::new();
    walk(&root, &root, &mut files);
    files.sort();
    let list: String = files.iter().map(|(name, path)| format!("({name:?}, include_bytes!({path:?})),\n")).collect();
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("pdf_files.rs");
    fs::write(out, format!("pub static FILES: &[(&str, &[u8])] = &[\n{list}];\n")).expect("pdf_files.rs");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    pages();
    pdf_viewer();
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
        "1 ICON \"{}\"\n112 ICON \"{}\"\n113 ICON \"{}\"\n114 ICON \"{}\"\n115 ICON \"{}\"\n\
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
