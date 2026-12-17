//! JNI bridge for com.erdevirlabs.ferrow.Native. Hand-written JNI (no JNA) to keep per-request cost low.

use std::sync::OnceLock;
use std::time::Instant;

use ferrow_core::blocker::{guess_type, Blocker};
use jni::objects::{JClass, JObjectArray, JString};
use jni::sys::{jboolean, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;

static BLOCKER: OnceLock<Blocker> = OnceLock::new();

fn jstr(env: &mut JNIEnv, s: &JString) -> String {
    if s.is_null() {
        return String::new();
    }
    env.get_string(s).map(Into::into).unwrap_or_default()
}

/// Builds the engine once from filter-list texts. Returns "rules=<n> ms=<t>".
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
    let blocker = Blocker::from_lists(texts.iter().map(String::as_str));
    let rules = blocker.rule_count;
    let _ = BLOCKER.set(blocker);
    let msg = format!("rules={rules} ms={}", start.elapsed().as_millis());
    env.new_string(msg).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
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
    let Some(b) = BLOCKER.get() else { return JNI_FALSE };
    let url = jstr(&mut env, &url);
    let source = jstr(&mut env, &source);
    let accept = jstr(&mut env, &accept);
    let kind = guess_type(&url, &accept, main_frame == JNI_TRUE);
    if b.should_block(&url, &source, kind) { JNI_TRUE } else { JNI_FALSE }
}
