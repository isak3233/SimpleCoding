//! Android bridge for live voice-to-text dictation, image picking, clipboard copy, and URL opening (`MediaActivity.java`).

use std::path::PathBuf;

#[cfg(target_os = "android")]
pub use android::init;

#[cfg(not(target_os = "android"))]
pub fn start_voice() -> Result<(), String> {
    Err("Voice dictation is available in the Android app.".into())
}

#[cfg(not(target_os = "android"))]
pub fn stop_voice() {}

#[cfg(not(target_os = "android"))]
pub fn is_voice_active() -> bool {
    false
}

#[cfg(not(target_os = "android"))]
pub fn start_image_pick() -> Result<(), String> {
    Err("Image picking is available in the Android app.".into())
}

#[cfg(not(target_os = "android"))]
pub fn take_voice_partial() -> Option<String> {
    None
}

#[cfg(not(target_os = "android"))]
pub fn take_voice_committed() -> Option<String> {
    None
}

#[cfg(not(target_os = "android"))]
pub fn take_voice() -> Option<String> {
    None
}

#[cfg(not(target_os = "android"))]
pub fn take_image() -> Option<(PathBuf, String, String)> {
    None
}

#[cfg(not(target_os = "android"))]
pub fn take_error() -> Option<String> {
    None
}

#[cfg(not(target_os = "android"))]
pub fn copy_text(_text: &str) -> bool {
    false
}

#[cfg(not(target_os = "android"))]
pub fn open_url(_url: &str) -> bool {
    false
}

#[cfg(target_os = "android")]
mod android {
    use anyhow::Result;
    use jni::objects::{JClass, JObject, JString};
    use jni::{JNIEnv, JavaVM};
    use slint::android::AndroidApp;
    use std::cell::RefCell;
    use std::path::PathBuf;

    const CLASS: &str = "io.github.isak3233.simplecoding.MediaActivity";
    const CONTEXT: &str = "Landroid/content/Context;";

    thread_local! {
        static ACTIVITY: RefCell<Option<AndroidApp>> = const { RefCell::new(None) };
    }

    pub fn init(app: AndroidApp) {
        ACTIVITY.with_borrow_mut(|slot| *slot = Some(app));
    }

    fn call<T>(f: impl FnOnce(&mut JNIEnv, &JClass, &JObject) -> Result<T>) -> Option<T> {
        let app = ACTIVITY.with_borrow(Clone::clone)?;
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.ok()?;
        let mut env = vm.attach_current_thread().ok()?;
        let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
        let result = env.with_local_frame(16, |env| -> Result<T> {
            let loader = env
                .call_method(
                    &activity,
                    "getClassLoader",
                    "()Ljava/lang/ClassLoader;",
                    &[],
                )?
                .l()?;
            let name = env.new_string(CLASS)?;
            let class = env
                .call_method(
                    &loader,
                    "loadClass",
                    "(Ljava/lang/String;)Ljava/lang/Class;",
                    &[(&name).into()],
                )?
                .l()?;
            f(env, &JClass::from(class), &activity)
        });
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        result.ok()
    }

    fn take_string(method: &str) -> Option<String> {
        let s = call(|env, class, _| {
            let value = env
                .call_static_method(class, method, "()Ljava/lang/String;", &[])?
                .l()?;
            if value.is_null() {
                return Ok(String::new());
            }
            Ok(env.get_string(&JString::from(value))?.into())
        })?;
        (!s.trim().is_empty()).then_some(s)
    }

    pub fn start_voice() -> Result<(), String> {
        call(|env, class, activity| {
            env.call_static_method(
                class,
                "startVoice",
                format!("({CONTEXT})V"),
                &[activity.into()],
            )?;
            Ok(())
        })
        .ok_or_else(|| "Could not start voice dictation.".into())
    }

    pub fn stop_voice() {
        let _ = call(|env, class, _| {
            env.call_static_method(class, "stopVoice", "()V", &[])?;
            Ok(())
        });
    }

    pub fn is_voice_active() -> bool {
        call(|env, class, _| {
            Ok(env
                .call_static_method(class, "isVoiceActive", "()Z", &[])?
                .z()?)
        })
        .unwrap_or(false)
    }

    pub fn start_image_pick() -> Result<(), String> {
        call(|env, class, activity| {
            env.call_static_method(
                class,
                "startImagePick",
                format!("({CONTEXT})V"),
                &[activity.into()],
            )?;
            Ok(())
        })
        .ok_or_else(|| "Could not open image picker.".into())
    }

    pub fn take_voice_partial() -> Option<String> {
        take_string("takeVoicePartial")
    }

    pub fn take_voice_committed() -> Option<String> {
        take_string("takeVoiceCommitted")
    }

    pub fn take_voice() -> Option<String> {
        take_string("takeVoice")
    }

    pub fn take_image() -> Option<(PathBuf, String, String)> {
        let raw = take_string("takeImage")?;
        let mut parts = raw.splitn(3, '\t');
        let path = parts.next()?.trim();
        let name = parts.next().unwrap_or("image").trim();
        let mime = parts.next().unwrap_or("image/png").trim();
        if path.is_empty() {
            return None;
        }
        Some((PathBuf::from(path), name.to_string(), mime.to_string()))
    }

    pub fn take_error() -> Option<String> {
        take_string("takeError")
    }

    pub fn copy_text(text: &str) -> bool {
        call(|env, class, activity| {
            let value = env.new_string(text)?;
            Ok(env
                .call_static_method(
                    class,
                    "copyText",
                    format!("({CONTEXT}Ljava/lang/String;)Z"),
                    &[activity.into(), (&value).into()],
                )?
                .z()?)
        })
        .unwrap_or(false)
    }

    pub fn open_url(url: &str) -> bool {
        call(|env, class, activity| {
            let value = env.new_string(url)?;
            Ok(env
                .call_static_method(
                    class,
                    "openUrl",
                    format!("({CONTEXT}Ljava/lang/String;)Z"),
                    &[activity.into(), (&value).into()],
                )?
                .z()?)
        })
        .unwrap_or(false)
    }
}

#[cfg(target_os = "android")]
pub use android::{
    copy_text, is_voice_active, open_url, start_image_pick, start_voice, stop_voice, take_error,
    take_image, take_voice, take_voice_committed, take_voice_partial,
};
