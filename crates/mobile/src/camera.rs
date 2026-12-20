//! NativeActivity scanner. Only the worker owns camera handles. Dropping
//! the UI receiver ends capture even when Slint timers stop during pause.
use crate::Phone;
use anyhow::{Context, Result, ensure};
use jni::{JavaVM, objects::JObject};
use ndk_sys::*;
use scopeguard::defer;
use slint::{ComponentHandle, Rgb8Pixel, SharedPixelBuffer, Timer, TimerMode, android::AndroidApp};
use std::{
    cell::RefCell,
    ptr::null_mut,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

#[link(name = "camera2ndk")]
unsafe extern "C" {}

enum Event {
    Preview(SharedPixelBuffer<Rgb8Pixel>),
    Code(Result<String, ()>),
}

struct Capture {
    frames: Receiver<Event>,
    stop: Arc<AtomicBool>,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Scanner {
    activity: Option<AndroidApp>,
    active: bool,
    capture: Option<Capture>,
    failed: bool,
}
thread_local! { static STATE:RefCell<Scanner>=RefCell::default(); }

pub fn init(app: AndroidApp) {
    STATE.with_borrow_mut(|s| {
        *s = Scanner {
            activity: Some(app),
            ..Default::default()
        }
    });
}
pub fn active(active: bool) {
    STATE.with_borrow_mut(|s| {
        s.active = active;
        if !active {
            s.capture = None;
            s.failed = false;
        }
    });
}

enum Permission {
    Check,
    Request,
    Settings,
}
fn permission(app: &AndroidApp, action: Permission) -> Result<bool> {
    // AndroidApp holds the global activity reference for the entire call.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast())? };
    let mut env = vm.attach_current_thread()?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let result = env.with_local_frame(16, |env| -> Result<bool> {
        let name = env.new_string("android.permission.CAMERA")?;
        if env
            .call_method(
                &activity,
                "checkSelfPermission",
                "(Ljava/lang/String;)I",
                &[(&name).into()],
            )?
            .i()?
            == 0
        {
            return Ok(true);
        }
        match action {
            Permission::Request => {
                let permissions = env.new_object_array(1, "java/lang/String", &name)?;
                env.call_method(
                    &activity,
                    "requestPermissions",
                    "([Ljava/lang/String;I)V",
                    &[(&permissions).into(), 42.into()],
                )?;
            }
            Permission::Settings => {
                let data = env.new_string("package:io.github.isak3233.simplecoding")?;
                let uri = env
                    .call_static_method(
                        "android/net/Uri",
                        "parse",
                        "(Ljava/lang/String;)Landroid/net/Uri;",
                        &[(&data).into()],
                    )?
                    .l()?;
                let action = env.new_string("android.settings.APPLICATION_DETAILS_SETTINGS")?;
                let intent = env.new_object(
                    "android/content/Intent",
                    "(Ljava/lang/String;Landroid/net/Uri;)V",
                    &[(&action).into(), (&uri).into()],
                )?;
                env.call_method(
                    &activity,
                    "startActivity",
                    "(Landroid/content/Intent;)V",
                    &[(&intent).into()],
                )?;
            }
            Permission::Check => {}
        }
        Ok(false)
    });
    if env.exception_check()? {
        env.exception_clear()?;
    }
    result
}

fn vibrate(app: &AndroidApp) -> Result<()> {
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast())? };
    let mut env = vm.attach_current_thread()?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let result = env.with_local_frame(16, |env| -> Result<()> {
        let name = env.new_string("vibrator")?;
        let vibrator = env
            .call_method(
                &activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[(&name).into()],
            )?
            .l()?;
        if vibrator.is_null() {
            return Ok(());
        }
        let effect = env
            .call_static_method(
                "android/os/VibrationEffect",
                "createOneShot",
                "(JI)Landroid/os/VibrationEffect;",
                &[40i64.into(), (-1i32).into()],
            )?
            .l()?;
        env.call_method(
            &vibrator,
            "vibrate",
            "(Landroid/os/VibrationEffect;)V",
            &[(&effect).into()],
        )?;
        Ok(())
    });
    if env.exception_check()? {
        env.exception_clear()?;
    }
    result
}

pub fn bind(w: &Phone) -> Timer {
    w.set_camera_available(true);
    let weak = w.as_weak();
    w.on_scan(move |open| {
        let Some(w) = weak.upgrade() else { return };
        w.set_scanning(open);
        w.set_preview(Default::default());
        w.set_problem("".into());
        w.set_scan_message("".into());
        w.set_show_settings(false);
        STATE.with_borrow_mut(|s| {
            s.capture = None;
            s.failed = false;
            if open {
                let _ = permission(s.activity.as_ref().unwrap(), Permission::Request);
            } else {
                #[cfg(debug_assertions)]
                println!("e2e: scanner closed");
            }
        });
    });
    w.on_camera_settings(|| {
        STATE.with_borrow(|s| {
            let _ = permission(s.activity.as_ref().unwrap(), Permission::Settings);
        })
    });
    let timer = Timer::default();
    let weak = w.as_weak();
    timer.start(TimerMode::Repeated, Duration::from_millis(75), move || {
        if let Some(w) = weak.upgrade()
            && w.get_scanning()
            && let Some(code) = STATE.with_borrow_mut(|s| tick(s, &w))
        {
            #[cfg(debug_assertions)]
            println!("e2e: qr scanned");
            STATE.with_borrow(|s| {
                if let Some(app) = &s.activity {
                    let _ = vibrate(app);
                }
            });
            w.invoke_scan(false);
            w.invoke_connect(code.into());
        }
    });
    timer
}

fn tick(s: &mut Scanner, w: &Phone) -> Option<String> {
    if !s.active || s.failed {
        return None;
    }
    if s.capture.is_none() {
        if !permission(s.activity.as_ref()?, Permission::Check).unwrap_or(false) {
            w.set_scan_message(
                "Allow camera access to scan a QR code, or cancel and paste the code.".into(),
            );
            w.set_show_settings(true);
            return None;
        }
        w.set_show_settings(false);
        w.set_scan_message("Starting camera…".into());
        let (tx, rx) = mpsc::sync_channel(2);
        let stop = Arc::new(AtomicBool::new(false));
        s.capture = Some(Capture {
            frames: rx,
            stop: stop.clone(),
        });
        std::thread::spawn(move || {
            // Serialize quick cancel/reopen and permission transitions.
            static LOCK: Mutex<()> = Mutex::new(());
            let _guard = LOCK.lock().unwrap();
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if let Err(e) = capture(tx, &stop) {
                eprintln!("Camera unavailable: {e}");
            }
        });
    }
    loop {
        match s.capture.as_ref()?.frames.try_recv() {
            Ok(Event::Preview(buffer)) => {
                if w.get_scan_message() == "Starting camera…" {
                    w.set_scan_message("".into());
                }
                w.set_preview(slint::Image::from_rgb8(buffer));
                #[cfg(debug_assertions)]
                {
                    use std::sync::atomic::AtomicUsize;
                    static COUNT: AtomicUsize = AtomicUsize::new(0);
                    if COUNT.fetch_add(1, Ordering::Relaxed) == 4 {
                        println!("e2e: camera frames 5");
                    }
                }
            }
            Ok(Event::Code(Ok(code))) => return Some(code),
            Ok(Event::Code(Err(()))) => {
                w.set_scan_message("This is not a SimpleCoding pairing code".into())
            }
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => {
                s.failed = true;
                w.set_scan_message("Camera unavailable. Cancel to retry or paste the code.".into());
                return None;
            }
        }
    }
}

fn capture(tx: SyncSender<Event>, stop: &AtomicBool) -> Result<()> {
    // All pointers stay on this thread. Release successful allocations in
    // reverse order, including on partial initialization and disconnect.
    macro_rules! check {
        ($call:expr) => {{
            let status = $call.0;
            ensure!(status == 0, "{} returned {}", stringify!($call), status);
        }};
    }
    unsafe {
        let manager = ACameraManager_create();
        ensure!(!manager.is_null());
        defer! {ACameraManager_delete(manager);}
        let mut ids = null_mut();
        check!(ACameraManager_getCameraIdList(manager, &mut ids));
        defer! {ACameraManager_deleteCameraIdList(ids);}
        for i in 0..(*ids).numCameras {
            let id = *(*ids).cameraIds.add(i as usize);
            let mut meta = null_mut();
            check!(ACameraManager_getCameraCharacteristics(
                manager, id, &mut meta
            ));
            defer! {ACameraMetadata_free(meta);}
            let entry = |tag: acamera_metadata_tag| -> Result<ACameraMetadata_const_entry> {
                let mut e = std::mem::zeroed();
                check!(ACameraMetadata_getConstEntry(meta, tag.0, &mut e));
                ensure!(e.count > 0);
                Ok(e)
            };
            type Tag = acamera_metadata_tag;
            if *entry(Tag::ACAMERA_LENS_FACING)?.data.u8_ != 1 {
                continue;
            }
            let angle = *entry(Tag::ACAMERA_SENSOR_ORIENTATION)?.data.i32_;
            let configs = entry(Tag::ACAMERA_SCALER_AVAILABLE_STREAM_CONFIGURATIONS)?;
            let format = AIMAGE_FORMATS::AIMAGE_FORMAT_YUV_420_888.0 as i32;
            let size = std::slice::from_raw_parts(configs.data.i32_, configs.count as usize)
                .chunks_exact(4)
                .filter(|c| c[0] == format && c[3] == 0)
                .min_by_key(|c| c[1].abs_diff(1280) + c[2].abs_diff(720))
                .context("No YUV output")?;
            let mut reader = null_mut();
            check!(AImageReader_new(size[1], size[2], format, 3, &mut reader));
            defer! {AImageReader_delete(reader);}
            let mut window = null_mut();
            check!(AImageReader_getWindow(reader, &mut window));
            // No callbacks retain worker state. A stalled stream times out below.
            let mut callbacks = ACameraDevice_StateCallbacks {
                context: null_mut(),
                onDisconnected: Some(disconnected),
                onError: Some(error),
            };
            let mut device = null_mut();
            check!(ACameraManager_openCamera(
                manager,
                id,
                &mut callbacks,
                &mut device
            ));
            defer! {ACameraDevice_close(device);}
            let mut request = null_mut();
            check!(ACameraDevice_createCaptureRequest(
                device,
                ACameraDevice_request_template::TEMPLATE_PREVIEW,
                &mut request
            ));
            defer! {ACaptureRequest_free(request);}
            if let Ok(modes) = entry(Tag::ACAMERA_CONTROL_AF_AVAILABLE_MODES)
                && std::slice::from_raw_parts(modes.data.u8_, modes.count as usize).contains(&4)
            {
                check!(ACaptureRequest_setEntry_u8(
                    request,
                    Tag::ACAMERA_CONTROL_AF_MODE.0,
                    1,
                    &4
                ));
            }
            let mut target = null_mut();
            check!(ACameraOutputTarget_create(window, &mut target));
            defer! {ACameraOutputTarget_free(target);}
            check!(ACaptureRequest_addTarget(request, target));
            let mut output = null_mut();
            check!(ACaptureSessionOutput_create(window, &mut output));
            defer! {ACaptureSessionOutput_free(output);}
            let mut outputs = null_mut();
            check!(ACaptureSessionOutputContainer_create(&mut outputs));
            defer! {ACaptureSessionOutputContainer_free(outputs);}
            check!(ACaptureSessionOutputContainer_add(outputs, output));
            let mut session = null_mut();
            let state = ACameraCaptureSession_stateCallbacks {
                context: null_mut(),
                onClosed: Some(session_event),
                onReady: Some(session_event),
                onActive: Some(session_event),
            };
            check!(ACameraDevice_createCaptureSession(
                device,
                outputs,
                &state,
                &mut session
            ));
            defer! {ACameraCaptureSession_close(session);}
            let mut requests = [request];
            check!(ACameraCaptureSession_setRepeatingRequest(
                session,
                null_mut(),
                1,
                requests.as_mut_ptr(),
                null_mut()
            ));
            let mut last = Instant::now();
            let mut n = 0;
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(75));
                let mut image = null_mut();
                if AImageReader_acquireLatestImage(reader, &mut image).0 != 0 {
                    ensure!(last.elapsed() < Duration::from_secs(10), "Camera stalled");
                    continue;
                }
                defer! {AImage_delete(image);}
                last = Instant::now();
                let (mut width, mut height, mut stride, mut len) = (0, 0, 0, 0);
                let mut data = null_mut();
                check!(AImage_getWidth(image, &mut width));
                check!(AImage_getHeight(image, &mut height));
                check!(AImage_getPlaneRowStride(image, 0, &mut stride));
                check!(AImage_getPlaneData(image, 0, &mut data, &mut len));
                ensure!(
                    width > 0
                        && height > 0
                        && stride >= width
                        && len >= (height - 1) * stride + width
                );
                let y = std::slice::from_raw_parts(data, len as usize);
                let (w, h, stride) = (width as usize, height as usize, stride as usize);
                let (pw, ph) = if angle % 180 == 0 { (w, h) } else { (h, w) };
                let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(pw as u32, ph as u32);
                for (i, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
                    let (x, row) = (i % pw, i / pw);
                    let (sx, sy) = match angle {
                        90 => (row, h - 1 - x),
                        180 => (w - 1 - x, h - 1 - row),
                        270 => (w - 1 - row, x),
                        _ => (x, row),
                    };
                    let v = y[sy * stride + sx];
                    *pixel = Rgb8Pixel::new(v, v, v);
                }
                if tx.send(Event::Preview(buffer)).is_err() {
                    return Ok(());
                }
                n += 1;
                if n % 3 == 0
                    && let Some(code) = crate::qr::scan(y, w, h, stride)
                {
                    let done = code.is_ok();
                    if tx.send(Event::Code(code)).is_err() || done {
                        return Ok(());
                    }
                }
            }
            return Ok(());
        }
    }
    anyhow::bail!("No back camera")
}

unsafe extern "C" fn disconnected(_: *mut std::ffi::c_void, _: *mut ACameraDevice) {}
unsafe extern "C" fn error(_: *mut std::ffi::c_void, _: *mut ACameraDevice, _: i32) {}
unsafe extern "C" fn session_event(_: *mut std::ffi::c_void, _: *mut ACameraCaptureSession) {}
