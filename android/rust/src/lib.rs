//! JNI bridge for com.erdevirlabs.ferrow.Native. Hand-written JNI (no JNA) to keep per-request cost low.

use std::sync::{Arc, RwLock};
use std::time::Instant;

use ferrow_core::blocker::{guess_type, Blocker};
use jni::objects::{JClass, JObjectArray, JString};
use jni::sys::{jboolean, jstring, JNI_FALSE, JNI_TRUE};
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

/// Builds a new engine from whole filter-list texts and swaps it in. Returns "rules=<n> ms=<t>".
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_initBlocker(
    mut env: JNIEnv,
    _: JClass,
    lists: JObjectArray,
) -> jstring {
    let start = Instant::now();
    let n = env.get_array_length(&lists).unwrap_or(0);
    let mut texts = Vec::with_capacity(n as usize);
    for i in 0..n {
        if let Ok(obj) = env.get_object_array_element(&lists, i) {
            let s = JString::from(obj);
            texts.push(jstr(&mut env, &s));
        }
    }
    let blocker = Blocker::new(texts.iter().map(String::as_str), None);
    let rules = blocker.rule_count;
    if let Ok(mut g) = BLOCKER.write() {
        *g = Some(Arc::new(blocker));
    }
    let msg = format!("rules={rules} ms={}", start.elapsed().as_millis());
    out(&mut env, &msg)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_erdevirlabs_ferrow_Native_shouldBlock(
    mut env: JNIEnv,
    _: JClass,
    url: JString,
    source: JString,
    accept: JString,
    main_frame: jboolean,
) -> jboolean {
    let Some(b) = current() else { return JNI_FALSE };
    let url = jstr(&mut env, &url);
    let source = jstr(&mut env, &source);
    let accept = jstr(&mut env, &accept);
    let kind = guess_type(&url, &accept, main_frame == JNI_TRUE);
    if b.should_block(&url, &source, kind) { JNI_TRUE } else { JNI_FALSE }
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
