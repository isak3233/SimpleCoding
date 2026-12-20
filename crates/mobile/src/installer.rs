//! NativeActivity doesn't replace getIntent() on singleTop delivery. Use
//! Android's installer UI directly with a read grant for an owned Downloads URI.
use anyhow::Result;
use jni::{
    JNIEnv, JavaVM,
    objects::{JObject, JValue},
};
use std::{fs::File, os::fd::FromRawFd};

pub fn install(url: &str, progress: impl Fn(String)) -> Result<String> {
    let ctx = ndk_context::android_context();
    // Android owns the VM and application global reference.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast())? };
    let mut env = vm.attach_current_thread()?;
    let application = unsafe { JObject::from_raw(ctx.context().cast()) };
    let result = run(&mut env, &application, url, progress);
    if env.exception_check()? {
        env.exception_describe()?;
        env.exception_clear()?;
    }
    result
}
fn run(
    env: &mut JNIEnv,
    application: &JObject,
    url: &str,
    progress: impl Fn(String),
) -> Result<String> {
    let sdk = env
        .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
        .i()?;
    let pm = env
        .call_method(
            application,
            "getPackageManager",
            "()Landroid/content/pm/PackageManager;",
            &[],
        )?
        .l()?;
    let allowed = env
        .call_method(pm, "canRequestPackageInstalls", "()Z", &[])?
        .z()?;
    if !allowed || sdk < 29 {
        let (action, data, message) = if !allowed {
            (
                "android.settings.MANAGE_UNKNOWN_APP_SOURCES",
                "package:io.github.isak3233.simplecoding",
                "Allow installs from SimpleCoding, then tap Update again.",
            )
        } else {
            (
                "android.intent.action.VIEW",
                url,
                "Open the downloaded APK to install.",
            )
        };
        let data = env.new_string(data)?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[(&data).into()],
            )?
            .l()?;
        let action = env.new_string(action)?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;Landroid/net/Uri;)V",
            &[(&action).into(), (&uri).into()],
        )?;
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(0x10000000)],
        )?;
        env.call_method(
            application,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[(&intent).into()],
        )?;
        return Ok(message.into());
    }
    let dir = env
        .call_method(application, "getCacheDir", "()Ljava/io/File;", &[])?
        .l()?;
    let path = env
        .call_method(dir, "getAbsolutePath", "()Ljava/lang/String;", &[])?
        .l()?;
    let path: String = env.get_string(&path.into())?.into();
    let apk = std::path::Path::new(&path).join("update.apk");
    super::update::download(url, &apk, progress)?;
    let resolver = env
        .call_method(
            application,
            "getContentResolver",
            "()Landroid/content/ContentResolver;",
            &[],
        )?
        .l()?;
    let downloads = env
        .get_static_field(
            "android/provider/MediaStore$Downloads",
            "EXTERNAL_CONTENT_URI",
            "Landroid/net/Uri;",
        )?
        .l()?;
    let values = env.new_object("android/content/ContentValues", "()V", &[])?;
    let mime = env.new_string("application/vnd.android.package-archive")?;
    let name = env.new_string("SimpleCoding.apk")?;
    for (column, value) in [("_display_name", &name), ("mime_type", &mime)] {
        let key = env.new_string(column)?;
        env.call_method(
            &values,
            "put",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[(&key).into(), value.into()],
        )?;
    }
    let uri = env
        .call_method(
            &resolver,
            "insert",
            "(Landroid/net/Uri;Landroid/content/ContentValues;)Landroid/net/Uri;",
            &[(&downloads).into(), (&values).into()],
        )?
        .l()?;
    let mode = env.new_string("w")?;
    let pfd = env
        .call_method(
            resolver,
            "openFileDescriptor",
            "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
            &[(&uri).into(), (&mode).into()],
        )?
        .l()?;
    let fd = env.call_method(pfd, "detachFd", "()I", &[])?.i()?;
    // detachFd transfers ownership to the caller. Close before starting the installer.
    std::io::copy(&mut File::open(&apk)?, &mut unsafe {
        File::from_raw_fd(fd)
    })?;
    std::fs::remove_file(apk)?;
    let view = env.new_string("android.intent.action.VIEW")?;
    let intent = env.new_object(
        "android/content/Intent",
        "(Ljava/lang/String;)V",
        &[(&view).into()],
    )?;
    env.call_method(
        &intent,
        "setDataAndType",
        "(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;",
        &[(&uri).into(), (&mime).into()],
    )?;
    env.call_method(
        &intent,
        "addFlags",
        "(I)Landroid/content/Intent;",
        &[JValue::Int(0x10000000 | 1)],
    )?;
    env.call_method(
        application,
        "startActivity",
        "(Landroid/content/Intent;)V",
        &[(&intent).into()],
    )?;
    Ok("Confirm the update in Android.".into())
}
