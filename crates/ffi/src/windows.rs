// SPDX-License-Identifier: GPL-3.0-or-later
//! The one hand-written JNI entry point: turns an Android `Surface` into an
//! `ANativeWindow` that `MapView::attach_surface` can draw into. UniFFI
//! cannot pass a `Surface`, so Kotlin gets a registry id instead.

use jni::EnvUnowned;
use jni::objects::{JClass, JObject};
use jni::sys::jlong;
use ndk::native_window::NativeWindow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

/// Windows acquired but not attached yet. The app attaches each window right
/// after acquiring it, so this stays tiny; past this many, `acquire` fails
/// instead of growing the registry.
const MAX_PENDING_WINDOWS: usize = 8;

static WINDOWS: LazyLock<Mutex<HashMap<u64, NativeWindow>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Stores `window` and returns its id (≥ 1), or 0 if the registry is full.
fn register(window: NativeWindow) -> u64 {
    let mut windows = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    if windows.len() >= MAX_PENDING_WINDOWS {
        return 0; // `window` is released here.
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    windows.insert(id, window);
    id
}

/// Takes window `id` out of the registry: each window is attached once.
pub(crate) fn take(id: u64) -> Option<NativeWindow> {
    WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id)
}

/// `NativeWindows.acquire(surface: Surface): Long` in Kotlin. Returns the
/// registry id of the surface's native window, or 0 on failure.
// SAFETY (no_mangle): the JNI name is unique to this class and method, so it
// clashes with no other symbol in the library.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_brumie_app_map_NativeWindows_acquire<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    surface: JObject<'caller>,
) -> jlong {
    // `with_env` runs the closure inside `catch_unwind`: a panic never
    // unwinds into the JVM, it becomes 0 like any other failure.
    let outcome = env.with_env(|env| -> jni::errors::Result<jlong> {
        if surface.is_null() {
            return Ok(0);
        }
        // SAFETY: `env` is the JNIEnv of this native call, valid for its
        // duration, and `surface` is a non-null local reference to the
        // `android.view.Surface` argument (the Kotlin signature only accepts
        // a Surface). `from_surface` acquires its own reference on the
        // window, released when the `NativeWindow` drops. jni 0.22 uses
        // jni-sys 0.4 and ndk jni-sys 0.3: both are the same C types, so the
        // pointer casts change nothing.
        let window =
            unsafe { NativeWindow::from_surface(env.get_raw().cast(), surface.as_raw().cast()) };
        Ok(window.map_or(0, |w| register(w) as jlong))
    });
    match outcome.into_outcome() {
        jni::Outcome::Ok(id) => id,
        jni::Outcome::Err(_) | jni::Outcome::Panic(_) => 0,
    }
}
