//! JNI bridge for com.erdevirlabs.ferrow.Native. Hand-written JNI (no JNA) to keep per-request cost low.

mod torrents;

use std::sync::{Arc, RwLock};
use std::time::Instant;

use ferrow_core::blocker::{guess_type, Blocker};
use ferrow_core::sync;
use jni::objects::{JByteArray, JClass, JObject, JObjectArray, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;

static BLOCKER: RwLock<Option<Arc<Blocker>>> = RwLock::new(None);

fn current() -> Option<Arc<Blocker>> {
    BLOCKER.read().ok().and_then(|g| g.clone())
}

fn jstr(env: &mut JNIEnv, s: &JString) -> String {
    if s.is_null() {
        return String::new();
    }
    env.get_string(s).map(Into::into).unwrap_or_default()
}

fn out(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

/// Builds a new engine from filter-list files and swaps it in. Returns "rules=<n> ms=<t>".
/// Files are read here so the lists never pass through the Java heap. `resources` = path of the
/// scriptlet/redirect resources JSON (scripts/make_resources.mjs), empty or missing = none.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_initBlockerFiles(
    mut env: JNIEnv,
    _: JClass,
    paths: JObjectArray,
    resources: JString,
) -> jstring {
    let start = Instant::now();
    let res_path = jstr(&mut env, &resources);
    let res = if res_path.is_empty() { None } else { std::fs::read_to_string(&res_path).ok() };
    let n = env.get_array_length(&paths).unwrap_or(0);
    let mut texts = Vec::with_capacity(n as usize);
    for i in 0..n {
        if let Ok(obj) = env.get_object_array_element(&paths, i) {
            let s = JString::from(obj);
            let path = jstr(&mut env, &s);
            if let Ok(bytes) = std::fs::read(&path) {
                // uBlock Origin's own lists (Filters.kt REMOTE names) may use its `trusted-*` scriptlets.
                let trusted = std::path::Path::new(&path).file_name().is_some_and(|n| n.to_string_lossy().starts_with("ubo-"));
                texts.push((String::from_utf8_lossy(&bytes).into_owned(), trusted));
            }
        }
    }
    let blocker = Blocker::with_trust(texts.iter().map(|(t, trusted)| (t.as_str(), *trusted)), res.as_deref());
    drop(texts);
    let rules = blocker.rule_count;
    if let Ok(mut g) = BLOCKER.write() {
        *g = Some(Arc::new(blocker));
    }
    let msg = format!("rules={rules} ms={}", start.elapsed().as_millis());
    out(&mut env, &msg)
}

/// 0 = allow; otherwise the blocked request's kind: 1 script, 2 image, 3 frame, 4 XHR/fetch,
/// 5 other (style, font, media), 6 page.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_check(
    mut env: JNIEnv,
    _: JClass,
    url: JString,
    source: JString,
    accept: JString,
    main_frame: jboolean,
) -> jint {
    let Some(b) = current() else { return 0 };
    let url = jstr(&mut env, &url);
    let source = jstr(&mut env, &source);
    let accept = jstr(&mut env, &accept);
    let kind = guess_type(&url, &accept, main_frame == JNI_TRUE);
    if !b.should_block(&url, &source, kind) {
        return 0;
    }
    match kind {
        "script" => 1,
        "image" => 2,
        "sub_frame" => 3,
        "xmlhttprequest" => 4,
        "document" => 6,
        _ => 5,
    }
}

/// For a blocked request: the `$redirect` body to serve instead ("data:<mime>;base64,..."), or "".
/// Called only after [check] said "blocked", so normal requests pay nothing extra.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_redirect(
    mut env: JNIEnv,
    _: JClass,
    url: JString,
    source: JString,
    accept: JString,
    main_frame: jboolean,
) -> jstring {
    let url = jstr(&mut env, &url);
    let source = jstr(&mut env, &source);
    let accept = jstr(&mut env, &accept);
    let kind = guess_type(&url, &accept, main_frame == JNI_TRUE);
    let r = current().and_then(|b| b.check(&url, &source, kind).1).unwrap_or_default();
    out(&mut env, &r)
}

/// CSS hiding generic class/id rules for the names seen on a page (JSON string arrays).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_genericCss(
    mut env: JNIEnv,
    _: JClass,
    url: JString,
    classes: JString,
    ids: JString,
) -> jstring {
    let url = jstr(&mut env, &url);
    let classes = jstr(&mut env, &classes);
    let ids = jstr(&mut env, &ids);
    let css = current().map(|b| b.generic_css(&url, &classes, &ids)).unwrap_or_default();
    out(&mut env, &css)
}

/// JavaScript that applies cosmetic filters for a page; empty when nothing applies.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_pageScript(
    mut env: JNIEnv,
    _: JClass,
    url: JString,
) -> jstring {
    let url = jstr(&mut env, &url);
    let js = current().map(|b| b.page_script(&url)).unwrap_or_default();
    out(&mut env, &js)
}

/// Nullable/empty passphrase = none.
fn passphrase(env: &mut JNIEnv, p: &JString) -> Option<String> {
    Some(jstr(env, p)).filter(|s| !s.is_empty())
}

fn bytes(env: &JNIEnv, a: &JByteArray) -> Option<Vec<u8>> {
    if a.is_null() {
        return None;
    }
    env.convert_byte_array(a).ok()
}

/// Sync merge (`ferrow_core::sync::merge_json`): `local` = JSON record array, `remotes` = raw sync
/// files of the other devices. Returns `{"apply_local","upload","devices","errors"}` or `{"error"}`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_syncMerge(
    mut env: JNIEnv,
    _: JClass,
    local: JString,
    remotes: JObjectArray,
    me: JString,
    now: jlong,
    pass: JString,
) -> jstring {
    let local = jstr(&mut env, &local);
    let me = jstr(&mut env, &me);
    let pass = passphrase(&mut env, &pass);
    let n = if remotes.is_null() { 0 } else { env.get_array_length(&remotes).unwrap_or(0) };
    let mut files = Vec::with_capacity(n as usize);
    for i in 0..n {
        if let Ok(obj) = env.get_object_array_element(&remotes, i) {
            let a = JByteArray::from(obj);
            // A null entry still takes its index, so error indexes match the Kotlin array.
            files.push(bytes(&env, &a).unwrap_or_default());
            let _ = env.delete_local_ref(a);
        }
    }
    let r = sync::merge_json(&local, &files, &me, now, pass.as_deref());
    out(&mut env, &r)
}

/// Sync items (`ferrow_core::items::items_json`): diff, apply and settle of the new tab page,
/// settings and lists. JSON in, JSON out (`{"error"}` on bad input).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_syncItems(mut env: JNIEnv, _: JClass, input: JString) -> jstring {
    let input = jstr(&mut env, &input);
    let r = ferrow_core::items::items_json(&input);
    out(&mut env, &r)
}

/// Payment cards and addresses in the sync (`ferrow_core::sync::sealed::sealed_json`): "prepare" and "settle".
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_syncSealed(mut env: JNIEnv, _: JClass, input: JString) -> jstring {
    let input = jstr(&mut env, &input);
    out(&mut env, &sync::sealed::sealed_json(&input))
}

/// Rules and page scripts for saved cards and addresses (`ferrow_core::forms::forms_json`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_forms(mut env: JNIEnv, _: JClass, input: JString) -> jstring {
    let input = jstr(&mut env, &input);
    out(&mut env, &ferrow_core::forms::forms_json(&input))
}

/// Sync file bytes for this device's snapshot JSON (`{"device","name","platform","written","records"}`).
/// Passwords are encrypted with the passphrase, or left out without one. null on bad input.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_syncEncode(
    mut env: JNIEnv,
    _: JClass,
    snapshot: JString,
    pass: JString,
) -> jbyteArray {
    let snapshot = jstr(&mut env, &snapshot);
    let pass = passphrase(&mut env, &pass);
    match sync::encode_json(&snapshot, pass.as_deref()) {
        Ok(b) => env.byte_array_from_slice(&b).map(|a| a.into_raw()).unwrap_or(std::ptr::null_mut()),
        Err(_) => std::ptr::null_mut(),
    }
}

/// One sync file to snapshot JSON (passwords decrypted with the passphrase), or `{"error"}`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_syncDecode(
    mut env: JNIEnv,
    _: JClass,
    file: JByteArray,
    pass: JString,
) -> jstring {
    let pass = passphrase(&mut env, &pass);
    let r = match bytes(&env, &file) {
        Some(b) => sync::decode_json(&b, pass.as_deref()),
        None => r#"{"error":"corrupt","message":"no data"}"#.to_owned(),
    };
    out(&mut env, &r)
}

/// Everything about torrents (`torrents.rs`). JSON in, JSON out (`{"error"}`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_torrent(mut env: JNIEnv, _: JClass, input: JString) -> jstring {
    let input = jstr(&mut env, &input);
    out(&mut env, &torrents::call(&input))
}

/// Certificate checks for HTTPS trackers; once, before the first torrent.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_torrentTls(env: JNIEnv, _: JClass, ctx: JObject) -> jboolean {
    torrents::init_tls(env.get_raw(), ctx.as_raw()).into()
}

/// Unpacks a .crx / .zip (`ferrow_core::crx::unpack`) into `root/<id>/`. `store` = Web Store id it
/// came from ("" = none; its public key keeps the id). Returns `{"id","name","version","dir"}` or `{"error"}`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_crxUnpack(
    mut env: JNIEnv,
    _: JClass,
    file: JByteArray,
    store: JString,
    root: JString,
) -> jstring {
    let store = jstr(&mut env, &store);
    let root = jstr(&mut env, &root);
    let r = match bytes(&env, &file) {
        Some(b) => match ferrow_core::crx::unpack(&b, (!store.is_empty()).then_some(store.as_str()), std::path::Path::new(&root)) {
            Ok(u) => serde_json::json!({"id": u.id, "name": u.name, "version": u.version, "dir": u.dir.to_string_lossy()}),
            Err(e) => serde_json::json!({ "error": e }),
        },
        None => serde_json::json!({"error": "No data."}),
    };
    out(&mut env, &r.to_string())
}

/// Registrable domain (eTLD+1) of a host by the Public Suffix List; "" for IPs, single labels and
/// public suffixes (`ferrow_core::site`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_registrableDomain(mut env: JNIEnv, _: JClass, host: JString) -> jstring {
    let h = jstr(&mut env, &host);
    out(&mut env, &ferrow_core::site::registrable_domain(&h).unwrap_or_default())
}

/// Signature check of a release's `SHA256SUMS.txt` for the GitHub flavor's updater (`ferrow_core::verify`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_releaseSums(mut env: JNIEnv, _: JClass, sums: JString, sig: JString) -> jboolean {
    let (sums, sig) = (jstr(&mut env, &sums), jstr(&mut env, &sig));
    ferrow_core::verify::release_sums(sums.as_bytes(), &sig).into()
}
