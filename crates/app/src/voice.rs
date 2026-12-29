//! Voice-to-text input helper for desktop with live partial transcription.
//!
//! - When `SIMPLECODING_STT_CMD` (or `whisper-cli` / `whisper`) is available:
//!   - On Windows: captures real-time 16kHz 16-bit mono PCM via `winmm` `waveIn*`.
//!   - On Unix: streams raw 16kHz S16_LE mono PCM from `arecord`, `rec`, or `pw-record`.
//!   - Periodically writes the buffered PCM to a temporary WAV and transcribes it on a
//!     background thread so words stream live into the chat input box.
//! - On Windows without a local STT binary, triggers native Windows Voice Typing (`Win+H`)
//!   into the focused chat input box (live streaming, zero setup, Swedish & English).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const SAMPLE_RATE: u32 = 16_000;
const MIN_SAMPLES_FOR_PARTIAL: usize = (SAMPLE_RATE as usize) / 2;

pub struct Recording {
    samples: Arc<Mutex<Vec<i16>>>,
    stop: Arc<AtomicBool>,
    capture_thread: Option<std::thread::JoinHandle<()>>,
    partial_thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(not(windows))]
    child: Arc<Mutex<Option<std::process::Child>>>,
    wav: PathBuf,
    stt_cmd: String,
}

pub enum StartResult {
    Recording(Recording),
    #[cfg_attr(not(windows), allow(dead_code))]
    NativeDeferred(&'static str),
    #[cfg_attr(windows, allow(dead_code))]
    Unavailable(String),
}

fn find_whisper() -> Option<String> {
    if let Ok(custom) = std::env::var("SIMPLECODING_STT_CMD")
        && !custom.trim().is_empty()
    {
        return Some(custom);
    }
    for bin in ["whisper-cli", "whisper"] {
        if let Some(p) = sc_adapters::discover::find(bin) {
            return Some(p.path.display().to_string());
        }
    }
    None
}

/// Writes mono 16-bit PCM samples as a standard 44-byte RIFF/WAV file.
pub fn write_pcm16_wav(path: &Path, samples: &[i16]) -> Result<(), String> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, buf).map_err(|e| format!("Could not write audio file: {e}"))
}

fn has_speech_energy(samples: &[i16]) -> bool {
    if samples.is_empty() {
        return false;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let f = s as f64;
            f * f
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt() > 180.0
}

#[cfg(windows)]
pub fn trigger_windows_voice_typing() -> bool {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeybdInput {
        w_vk: u16,
        w_scan: u16,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    union InputUnion {
        ki: KeybdInput,
        _pad: [u64; 4],
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Input {
        kind: u32,
        u: InputUnion,
    }
    const INPUT_KEYBOARD: u32 = 1;
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    const VK_LWIN: u16 = 0x5B;
    const VK_H: u16 = 0x48;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
    }

    let key = |vk: u16, flags: u32| Input {
        kind: INPUT_KEYBOARD,
        u: InputUnion {
            ki: KeybdInput {
                w_vk: vk,
                w_scan: 0,
                dw_flags: flags,
                time: 0,
                dw_extra_info: 0,
            },
        },
    };
    let seq = [
        key(VK_LWIN, 0),
        key(VK_H, 0),
        key(VK_H, KEYEVENTF_KEYUP),
        key(VK_LWIN, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe {
        SendInput(
            seq.len() as u32,
            seq.as_ptr(),
            std::mem::size_of::<Input>() as i32,
        )
    };
    sent == seq.len() as u32
}

#[cfg(not(windows))]
pub fn trigger_windows_voice_typing() -> bool {
    false
}

#[cfg(windows)]
fn spawn_windows_wave_in(
    samples: Arc<Mutex<Vec<i16>>>,
    stop: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    #[repr(C)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }
    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveInOpen(
            phwi: *mut isize,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveInPrepareHeader(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInUnprepareHeader(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInAddBuffer(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInStart(hwi: isize) -> u32;
        fn waveInReset(hwi: isize) -> u32;
        fn waveInClose(hwi: isize) -> u32;
    }
    const WAVE_MAPPER: u32 = u32::MAX;
    const WAVE_FORMAT_PCM: u16 = 1;
    const WHDR_DONE: u32 = 0x0000_0001;

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    let handle = std::thread::spawn(move || {
        let fmt = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: 1,
            n_samples_per_sec: SAMPLE_RATE,
            n_avg_bytes_per_sec: SAMPLE_RATE * 2,
            n_block_align: 2,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let mut hwi: isize = 0;
        let open = unsafe { waveInOpen(&mut hwi, WAVE_MAPPER, &fmt, 0, 0, 0) };
        if open != 0 || hwi == 0 {
            let _ = ready_tx.send(false);
            return;
        }
        const BUF_COUNT: usize = 3;
        const BUF_BYTES: usize = (SAMPLE_RATE as usize / 5) * 2; // 200 ms chunks
        let mut bufs: Vec<Box<[u8]>> = (0..BUF_COUNT)
            .map(|_| vec![0u8; BUF_BYTES].into_boxed_slice())
            .collect();
        let mut hdrs: Vec<WaveHdr> = bufs
            .iter_mut()
            .map(|b| WaveHdr {
                lp_data: b.as_mut_ptr(),
                dw_buffer_length: BUF_BYTES as u32,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: std::ptr::null_mut(),
                reserved: 0,
            })
            .collect();
        let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
        for hdr in &mut hdrs {
            unsafe {
                let _ = waveInPrepareHeader(hwi, hdr, hdr_size);
                let _ = waveInAddBuffer(hwi, hdr, hdr_size);
            }
        }
        if unsafe { waveInStart(hwi) } != 0 {
            for hdr in &mut hdrs {
                unsafe {
                    let _ = waveInUnprepareHeader(hwi, hdr, hdr_size);
                }
            }
            unsafe {
                let _ = waveInClose(hwi);
            }
            let _ = ready_tx.send(false);
            return;
        }
        let _ = ready_tx.send(true);
        while !stop.load(Ordering::Acquire) {
            for hdr in &mut hdrs {
                if (hdr.dw_flags & WHDR_DONE) != 0 {
                    let n = (hdr.dw_bytes_recorded as usize) / 2;
                    if n > 0 {
                        let slice =
                            unsafe { std::slice::from_raw_parts(hdr.lp_data as *const u8, n * 2) };
                        let mut guard = samples.lock().unwrap();
                        for pair in slice.as_chunks::<2>().0 {
                            guard.push(i16::from_le_bytes(*pair));
                        }
                    }
                    hdr.dw_bytes_recorded = 0;
                    hdr.dw_flags &= !WHDR_DONE;
                    unsafe {
                        let _ = waveInAddBuffer(hwi, hdr, hdr_size);
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        unsafe {
            let _ = waveInReset(hwi);
            for hdr in &mut hdrs {
                let _ = waveInUnprepareHeader(hwi, hdr, hdr_size);
            }
            let _ = waveInClose(hwi);
        }
    });
    if ready_rx.recv().unwrap_or(false) {
        Some(handle)
    } else {
        let _ = handle.join();
        None
    }
}

pub fn start(mut on_partial: impl FnMut(String) + Send + 'static) -> StartResult {
    if let Some(stt_cmd) = find_whisper() {
        let wav = std::env::temp_dir().join(format!("sc-voice-{}.wav", uuid::Uuid::new_v4()));
        let samples = Arc::new(Mutex::new(Vec::<i16>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        let capture_thread = spawn_windows_wave_in(samples.clone(), stop.clone());
        #[cfg(not(windows))]
        let (capture_thread, child_slot) = {
            let candidates: &[(&str, &[&str])] = &[
                (
                    "arecord",
                    &["-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "raw", "-"],
                ),
                (
                    "rec",
                    &[
                        "-q", "-t", "raw", "-e", "signed", "-b", "16", "-r", "16000", "-c", "1",
                        "-",
                    ],
                ),
                (
                    "pw-record",
                    &["--format", "s16", "--rate", "16000", "--channels", "1", "-"],
                ),
            ];
            let mut started = None;
            for (prog, base_args) in candidates {
                if let Some(found) = sc_adapters::discover::find(prog) {
                    let mut cmd = Command::new(&found.path);
                    cmd.args(&found.prefix_args)
                        .args(*base_args)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::null());
                    if let Ok(mut child) = cmd.spawn() {
                        let stdout = child.stdout.take();
                        let child_arc = Arc::new(Mutex::new(Some(child)));
                        let s_clone = samples.clone();
                        let stop_clone = stop.clone();
                        let thread = std::thread::spawn(move || {
                            use std::io::Read;
                            let Some(mut out) = stdout else { return };
                            let mut buf = [0u8; 4096];
                            let mut carry: Option<u8> = None;
                            while !stop_clone.load(Ordering::Acquire) {
                                let Ok(n) = out.read(&mut buf) else { break };
                                if n == 0 {
                                    break;
                                }
                                let mut guard = s_clone.lock().unwrap();
                                let mut i = 0;
                                if let Some(b0) = carry.take() {
                                    guard.push(i16::from_le_bytes([b0, buf[0]]));
                                    i = 1;
                                }
                                while i + 1 < n {
                                    guard.push(i16::from_le_bytes([buf[i], buf[i + 1]]));
                                    i += 2;
                                }
                                if i < n {
                                    carry = Some(buf[i]);
                                }
                            }
                        });
                        started = Some((Some(thread), child_arc));
                        break;
                    }
                }
            }
            started.unwrap_or_else(|| (None, Arc::new(Mutex::new(None))))
        };
        if let Some(cap) = capture_thread {
            let p_samples = samples.clone();
            let p_stop = stop.clone();
            let p_wav = wav.clone();
            let p_cmd = stt_cmd.clone();
            let partial_thread = std::thread::spawn(move || {
                let mut last_len = 0usize;
                while !p_stop.load(Ordering::Acquire) {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    if p_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let snap = p_samples.lock().unwrap().clone();
                    if snap.len() < MIN_SAMPLES_FOR_PARTIAL || snap.len() <= last_len {
                        continue;
                    }
                    last_len = snap.len();
                    if !has_speech_energy(&snap) {
                        continue;
                    }
                    if write_pcm16_wav(&p_wav, &snap).is_ok()
                        && let Ok(text) = transcribe(&p_wav, Some(&p_cmd))
                        && !p_stop.load(Ordering::Acquire)
                    {
                        on_partial(text);
                    }
                }
            });
            return StartResult::Recording(Recording {
                samples,
                stop,
                capture_thread: Some(cap),
                partial_thread: Some(partial_thread),
                #[cfg(not(windows))]
                child: child_slot,
                wav,
                stt_cmd,
            });
        }
    }
    #[cfg(windows)]
    {
        StartResult::NativeDeferred("Windows Voice Typing active — speak now.")
    }
    #[cfg(not(windows))]
    StartResult::Unavailable(
        "Install whisper-cli (with a microphone recorder) or set SIMPLECODING_STT_CMD.".into(),
    )
}

pub fn stop_and_transcribe(mut rec: Recording) -> Result<String, String> {
    rec.stop.store(true, Ordering::Release);
    #[cfg(not(windows))]
    {
        if let Some(mut child) = rec.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    if let Some(t) = rec.capture_thread.take() {
        let _ = t.join();
    }
    if let Some(t) = rec.partial_thread.take() {
        let _ = t.join();
    }
    let samples = rec.samples.lock().unwrap().clone();
    if samples.is_empty() {
        let _ = std::fs::remove_file(&rec.wav);
        return Err("No speech detected.".into());
    }
    write_pcm16_wav(&rec.wav, &samples)?;
    let result = transcribe(&rec.wav, Some(&rec.stt_cmd));
    let _ = std::fs::remove_file(&rec.wav);
    result
}

fn transcribe(wav: &Path, stt_cmd: Option<&str>) -> Result<String, String> {
    let cmd_str = stt_cmd.ok_or("No speech-to-text command configured")?;
    let mut cmd = if cmd_str.contains("{file}") {
        let expanded = cmd_str.replace("{file}", &wav.display().to_string());
        if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", &expanded]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", &expanded]);
            c
        }
    } else {
        let mut c = Command::new(cmd_str);
        if cmd_str.to_ascii_lowercase().contains("whisper-cli") {
            c.args(["-f", &wav.display().to_string(), "--no-timestamps"]);
        } else {
            c.arg(wav);
        }
        c
    };
    sc_adapters::process::clean_env(&mut cmd);
    sc_adapters::process::hide_console(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("Could not run speech-to-text: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Transcription failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        Err("No speech detected.".into())
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_valid_pcm16_wav_header() {
        let path = std::env::temp_dir().join(format!("sc-wav-test-{}.wav", uuid::Uuid::new_v4()));
        let samples = vec![0i16, 1000, -1000, 500];
        write_pcm16_wav(&path, &samples).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(bytes.len(), 44 + samples.len() * 2);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            SAMPLE_RATE
        );
        assert_eq!(
            u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
            (samples.len() * 2) as u32
        );
    }
}
