//! Torrents for the Android app (`ferrow_core::torrent`): one JSON call for everything (`Torrents.kt`).
//! The engine lives in the main process only and starts held: it downloads while `DownloadJob` runs.

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::OnceLock;

use ferrow_core::torrent::{Config, MAX_TORRENT_FILE, Torrents};
use serde_json::{Value, json};

static ENGINE: OnceLock<Torrents> = OnceLock::new();

fn read(path: &str) -> Result<Vec<u8>, String> {
    let mut b = Vec::new();
    let f = std::fs::File::open(path).map_err(|e| format!("Cannot open the torrent file: {e}"))?;
    f.take(MAX_TORRENT_FILE + 1).read_to_end(&mut b).map_err(|e| format!("Cannot read the torrent file: {e}"))?;
    if b.len() as u64 > MAX_TORRENT_FILE { Err("This torrent file is too big.".into()) } else { Ok(b) }
}

fn run(v: &Value) -> Result<Value, String> {
    let s = |k: &str| v[k].as_str().unwrap_or_default();
    let op = s("op");
    if op == "init" {
        let cfg = Config::new(PathBuf::from(s("dir"))).read(&v["cfg"]);
        match ENGINE.get() {
            Some(t) => t.set_config(cfg),
            None => {
                let t = Torrents::new(&PathBuf::from(s("state")), cfg);
                t.set_hold(true);
                let _ = ENGINE.set(t);
            }
        }
        return Ok(json!({}));
    }
    let t = ENGINE.get().ok_or("not started")?;
    let add = v["add"].as_u64().unwrap_or(0);
    let files: Option<Vec<usize>> = v["files"].as_array().map(|a| a.iter().filter_map(|n| n.as_u64().map(|n| n as usize)).collect());
    let incognito = v["incognito"] == true;
    let hash = s("hash");
    match op {
        "hold" => t.set_hold(v["on"] == true),
        "addFile" => return Ok(json!({"add": t.add_file(&read(s("path"))?, incognito)?})),
        "addMagnet" => return Ok(json!({"add": t.add_magnet(&s("url").trim().replace(' ', "%20"), incognito)?})),
        "start" => return Ok(json!({"hash": t.start(add, files.as_deref(), Some(s("dir")).filter(|d| !d.is_empty()).map(std::path::Path::new))?})),
        "drop" => t.drop_add(add),
        "list" => return Ok(json!({"rows": t.list()})),
        "files" => return Ok(json!({"files": t.files(s("id"))})),
        "pause" => t.pause(hash),
        "resume" => t.resume(hash),
        "seed" => t.seed(hash),
        "choose" => t.choose(hash, &files.unwrap_or_default())?,
        "remove" => t.remove(hash, v["delete"] == true),
        "clear" => t.clear_finished(),
        "path" => return Ok(json!({"path": t.path(hash, v["i"].as_u64().map(|i| i as usize)).map(|p| p.to_string_lossy().into_owned())})),
        "paths" => return Ok(json!({"paths": t.paths(hash).iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()})),
        "status" => return Ok(json!({"pending": t.pending()})),
        "finished" => return Ok(json!({"finished": t.finished()})),
        _ => return Err("op".into()),
    }
    Ok(json!({}))
}

pub fn call(req: &str) -> String {
    let v: Value = serde_json::from_str(req).unwrap_or(Value::Null);
    run(&v).unwrap_or_else(|e| json!({ "error": e })).to_string()
}

/// HTTPS trackers are checked by Android's own certificate store: the verifier needs the app's context and the class
/// `org.rustls.platformverifier.CertificateVerifier` (in the Kotlin sources). It speaks a newer `jni` than this crate.
#[cfg(target_os = "android")]
pub fn init_tls(env: *mut jni::sys::JNIEnv, ctx: jni::sys::jobject) -> bool {
    use jni_new::errors::Error;
    use jni_new::objects::JObject;
    // SAFETY: both pointers come from the running native call and are used only inside it.
    let mut env = unsafe { jni_new::EnvUnowned::from_raw(env.cast()) };
    let done = env.with_env(|env| -> Result<(), Error> {
        let ctx = unsafe { JObject::from_raw(env, ctx.cast()) };
        rustls_platform_verifier::android::init_with_env(env, ctx)
    });
    matches!(done.into_outcome(), jni_new::Outcome::Ok(()))
}

#[cfg(not(target_os = "android"))]
pub fn init_tls(_: *mut jni::sys::JNIEnv, _: jni::sys::jobject) -> bool {
    true
}
